//! Real-process integration tests for M4b-2 (#627):
//! 1. `SURFACE = 4` `InjectPty` scope enforcement & rejection of client-forged `lyrel.*` events.
//! 2. `CONTROL`-channel `MutateWorkspace`-gated Patch Approval Card RPC:
//!    - Raw disk byte Baseline Fingerprint (`sha256:<hex>` and `absent`)
//!    - Normalized `patch_sha256` verification
//!    - Pure-Rust zero-fuzz applier (identical in Git and non-Git directories, no external `git`)
//!    - All-or-nothing multi-file batches
//!    - Single-use idempotency by `(surface_id, node_id, patch_sha256)` + `op_id`
//!    - Secondary confirmation for out-of-workspace, cross-host, `.git/`, `.gitmodules`,
//!      `.vscode/tasks.json`, and symlink-traversing paths
//!    - Runtime-signed trusted `lyrel.patch_result` delivery back to the terminal process
//!    - Read-only observer and restricted-scope rejection

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::PushClient;
use lyrel_wire::methods::PermissionScope;
use lyrel_wire::patch::{
    PatchApplyRequest, PatchApplyStatus, PatchBaseline, PatchEdit, PatchFileEdit, PatchOrigin,
    SensitiveReason, compute_patch_sha256,
};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size, Terminal};
use lyrel_wire::workspace::{Axis, Block, DiffBlock, WorkspaceMutation, WorkspaceOp};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path) -> Self {
        crate::ensure_sibling_binaries();
        let mut child = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.join("runtime-endpoint.json").exists() {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("lyrel-runtime exited prematurely with {status}");
            }
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child }
    }

    fn shutdown(mut self, state: &Path) {
        if let Ok(mut client) = PushClient::connect(state) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn demo_binary_path() -> PathBuf {
    let runtime_exe = PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"));
    let dir = runtime_exe.parent().expect("runtime exe parent");
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let path = dir.join("examples").join(format!("tern_sdk_demo{suffix}"));
    assert!(
        path.exists(),
        "tern_sdk_demo example binary not found at {}; build it with --example tern_sdk_demo",
        path.display()
    );
    path
}

fn wait_for_json(path: &Path, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(bytes) = fs::read(path)
            && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
        {
            return val;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for result json at {}", path.display());
}

fn wait_for_surface(client: &mut PushClient, surface_id: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if client.read_surface_snapshot(surface_id.to_owned()).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for TSP surface {surface_id}");
}

#[test]
fn surface_channel_enforces_inject_pty_and_blocks_forged_lyrel_events_while_patch_rpc_delivers_trusted_result()
 {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let workspace = sandbox.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let target_file = workspace.join("demo.rs");
    fs::write(&target_file, "fn main() {\n    println!(\"old\");\n}\n").unwrap();
    let out = sandbox.path().join("patch-events.json");

    let runtime = TestRuntime::start(&state);
    let mut controller = PushClient::connect(&state).unwrap();

    let demo = demo_binary_path();
    let ClientResponse::Opened(terminal) = controller
        .request(ClientRequest::Open(Launch {
            argv: vec![
                demo.to_string_lossy().into_owned(),
                "patch-events".into(),
                out.to_string_lossy().into_owned(),
            ],
            cwd: Some(workspace.to_string_lossy().into_owned()),
            size: Size { cols: 80, rows: 24 },
        }))
        .expect("open demo terminal")
    else {
        panic!("expected Opened");
    };
    controller
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();
    wait_for_surface(&mut controller, "patch-sf", Duration::from_secs(6));

    // 1. Even a connection that IS the controller, once restricted to ReadStatus + MutateWorkspace
    //    (NO InjectPty), must be blocked on SURFACE = 4 SurfaceFrame::Event!
    let mut no_inject = PushClient::connect(&state).unwrap();
    no_inject
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    no_inject.request(ClientRequest::TakeControl).unwrap();
    no_inject
        .restrict_scopes(&[
            PermissionScope::ReadStatus,
            PermissionScope::MutateWorkspace,
        ])
        .unwrap();
    let _ = no_inject.send_surface_event(
        "patch-sf".into(),
        json!({ "ev": "action", "id": "patch-1", "act": "restricted_bypass" }),
    );
    // Restore controller to our full-scope client.
    controller.request(ClientRequest::TakeControl).unwrap();

    // 2. Even the controller with InjectPty cannot forge a reserved `lyrel.*` event over SURFACE = 4.
    controller
        .send_surface_event(
            "patch-sf".into(),
            json!({
                "ev": "lyrel.patch_result",
                "id": "patch-1",
                "status": "forged_applied",
            }),
        )
        .unwrap();

    // 2b. A read-only observer (non-controller) cannot approve a patch on this terminal.
    let mut observer = PushClient::connect(&state).unwrap();
    observer
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    let original_bytes = fs::read(&target_file).unwrap();
    let files = vec![PatchFileEdit {
        path: "demo.rs".into(),
        baseline: PatchBaseline::of_bytes(Some(&original_bytes)),
        edit: PatchEdit::UnifiedDiff {
            diff: "@@ -1,3 +1,3 @@\n fn main() {\n-    println!(\"old\");\n+    println!(\"new\");\n }\n"
                .into(),
        },
    }];
    let patch_sha256 = compute_patch_sha256(&files);
    let obs_res = observer
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "patch-sf".into(),
            node_id: "patch-1".into(),
            origin: PatchOrigin::TspSurface,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .expect("observer apply_patch RPC");
    assert_eq!(obs_res.status, PatchApplyStatus::ReadOnlyRejected);

    // 2c. Even the controller MUST be rejected if `surface_id` does not match a live TSP surface
    //     on this terminal (forged surface_id bypass guard).
    let forged_sf_res = controller
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "forged-nonexistent-sf".into(),
            node_id: "patch-1".into(),
            origin: PatchOrigin::TspSurface,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .expect("forged surface apply_patch RPC");
    assert_eq!(forged_sf_res.status, PatchApplyStatus::ReadOnlyRejected);

    // 3. Approve a real patch over CONTROL `patch.apply` -> applies on disk and delivers
    //    a runtime-signed `lyrel.patch_result` trusted event to the terminal process.
    let result = controller
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "patch-sf".into(),
            node_id: "patch-1".into(),
            origin: PatchOrigin::TspSurface,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files,
            confirmed_sensitive: false,
        })
        .expect("apply_patch RPC");
    assert_eq!(result.status, PatchApplyStatus::Applied);
    assert!(result.trusted_event_delivered);
    assert_eq!(
        fs::read_to_string(&target_file).unwrap(),
        "fn main() {\n    println!(\"new\");\n}\n"
    );

    // 4. Signal the demo process to finish and flush all received events.
    controller
        .send_surface_event(
            "patch-sf".into(),
            json!({ "ev": "action", "id": "patch-1", "act": "finish" }),
        )
        .unwrap();

    let recorded = wait_for_json(&out, Duration::from_secs(8));
    let events = recorded["events"].as_array().expect("events array");

    assert!(
        !events.iter().any(|e| e["act"] == "restricted_bypass"),
        "restricted client without InjectPty bypassed SURFACE = 4: {events:?}"
    );
    assert!(
        !events.iter().any(|e| e["status"] == "forged_applied"),
        "client-forged lyrel.* event reached PTY: {events:?}"
    );
    let trusted = events
        .iter()
        .find(|e| e["ev"] == "lyrel.patch_result" && e["status"] == "applied")
        .unwrap_or_else(|| panic!("expected runtime-signed lyrel.patch_result in {events:?}"));
    assert_eq!(trusted["id"], "patch-1");
    assert_eq!(trusted["patch_sha256"], patch_sha256);

    let _ = controller.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

fn open_controlled_terminal(client: &mut PushClient, cwd: &Path, disk_history: bool) -> Terminal {
    let argv = if cfg!(windows) {
        vec!["cmd.exe".to_owned()]
    } else {
        vec!["sh".to_owned()]
    };
    let launch = Launch {
        argv,
        cwd: Some(cwd.to_string_lossy().into_owned()),
        size: Size { cols: 80, rows: 24 },
    };
    let req = if disk_history {
        ClientRequest::OpenWithDiskHistory(launch)
    } else {
        ClientRequest::Open(launch)
    };
    let ClientResponse::Opened(terminal) = client.request(req).expect("open managed terminal")
    else {
        panic!("expected Opened");
    };
    client
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .expect("attach managed terminal");
    client
        .request(ClientRequest::TakeControl)
        .expect("take control");
    terminal
}

fn register_diff_block(client: &mut PushClient, path: &str) -> PatchOrigin {
    let block_id = Uuid::new_v4();
    let workspace_id = Uuid::new_v4();
    let receipt = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_id,
                block: Block::Diff(DiffBlock::new(path)),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .expect("register diff block");
    assert_eq!(
        receipt.outcome,
        lyrel_wire::workspace::ReceiptOutcome::Applied
    );
    PatchOrigin::DiffBlock { block_id }
}

#[test]
fn patch_approval_validates_baselines_applies_zero_fuzz_and_enforces_atomic_batch_and_idempotency()
{
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    // Pure non-Git directory (no `.git` folder) to prove zero external `git` dependency.
    let workspace = sandbox.path().join("non-git-workspace");
    fs::create_dir_all(&workspace).unwrap();

    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut client, &workspace, true);
    let diff_origin = register_diff_block(&mut client, "hello.txt");

    // 1. Create a new file using `PatchBaseline::Absent`.
    let create_files = vec![PatchFileEdit {
        path: "hello.txt".into(),
        baseline: PatchBaseline::Absent,
        edit: PatchEdit::UnifiedDiff {
            diff: "@@ -0,0 +1,2 @@\n+line 1\n+line 2\n".into(),
        },
    }];
    let create_hash = compute_patch_sha256(&create_files);
    let create_op = Uuid::new_v4();
    let created = client
        .apply_patch(PatchApplyRequest {
            op_id: create_op,
            surface_id: "sf-1".into(),
            node_id: "node-create".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: create_hash.clone(),
            files: create_files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(created.status, PatchApplyStatus::Applied);
    assert!(!created.idempotent_replay);
    assert_eq!(created.files[0].previous_fingerprint, "absent");
    assert!(created.files[0].new_fingerprint.is_some());
    assert_eq!(
        fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "line 1\nline 2\n"
    );
    assert!(
        state.join("patch-approvals-v1.json").exists(),
        "disk_history=true terminal should persist patch approvals"
    );

    // 2. Same `(surface_id, node_id, patch_sha256)` + same `op_id` -> idempotent replay.
    let replayed = client
        .apply_patch(PatchApplyRequest {
            op_id: create_op,
            surface_id: "sf-1".into(),
            node_id: "node-create".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: create_hash.clone(),
            files: create_files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(replayed.status, PatchApplyStatus::Applied);
    assert!(replayed.idempotent_replay);

    // 3. Same `(surface_id, node_id, patch_sha256)` + DIFFERENT `op_id` -> AlreadyConsumed.
    let duplicate = client
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-1".into(),
            node_id: "node-create".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: create_hash,
            files: create_files,
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(duplicate.status, PatchApplyStatus::AlreadyConsumed);

    // 4. Hash mismatch -> HashMismatch, file untouched.
    let raw_hello = fs::read(workspace.join("hello.txt")).unwrap();
    let mismatch = client
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-1".into(),
            node_id: "node-mismatch".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                .into(),
            files: vec![PatchFileEdit {
                path: "hello.txt".into(),
                baseline: PatchBaseline::of_bytes(Some(&raw_hello)),
                edit: PatchEdit::UnifiedDiff {
                    diff: "@@ -1,2 +1,2 @@\n-line 1\n+LINE 1\n line 2\n".into(),
                },
            }],
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(mismatch.status, PatchApplyStatus::HashMismatch);

    // 5. Fuzzy/offset diff (wrong line start / wrong context) -> FuzzRejected.
    let fuzzy_files = vec![PatchFileEdit {
        path: "hello.txt".into(),
        baseline: PatchBaseline::of_bytes(Some(&raw_hello)),
        edit: PatchEdit::UnifiedDiff {
            // Line 2 is `line 2`, NOT `line 1` (offset by 1 -> must be rejected with zero fuzz).
            diff: "@@ -2,1 +2,1 @@\n-line 1\n+LINE 1\n".into(),
        },
    }];
    let fuzzy = client
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-1".into(),
            node_id: "node-fuzzy".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: compute_patch_sha256(&fuzzy_files),
            files: fuzzy_files,
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(fuzzy.status, PatchApplyStatus::FuzzRejected);
    assert_eq!(
        fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "line 1\nline 2\n"
    );

    // 6. All-or-nothing multi-file batch: file 1 valid, file 2 stale -> entire batch rejected.
    fs::write(workspace.join("second.txt"), "alpha\n").unwrap();
    let batch_stale_files = vec![
        PatchFileEdit {
            path: "hello.txt".into(),
            baseline: PatchBaseline::of_bytes(Some(&raw_hello)),
            edit: PatchEdit::UnifiedDiff {
                diff: "@@ -1,2 +1,2 @@\n-line 1\n+CHANGED\n line 2\n".into(),
            },
        },
        PatchFileEdit {
            path: "second.txt".into(),
            baseline: PatchBaseline::of_bytes(Some(b"stale-content\n")),
            edit: PatchEdit::UnifiedDiff {
                diff: "@@ -1,1 +1,1 @@\n-alpha\n+beta\n".into(),
            },
        },
    ];
    let batch_stale = client
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-1".into(),
            node_id: "node-batch-stale".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: compute_patch_sha256(&batch_stale_files),
            files: batch_stale_files,
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(batch_stale.status, PatchApplyStatus::Stale);
    // File 1 MUST remain untouched!
    assert_eq!(
        fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "line 1\nline 2\n"
    );

    // 7. Read-only connection without `MutateWorkspace` is rejected with PermissionDenied.
    let mut readonly = PushClient::connect(&state).unwrap();
    readonly
        .restrict_scopes(&[PermissionScope::ReadStatus])
        .unwrap();
    let valid_files = vec![PatchFileEdit {
        path: "hello.txt".into(),
        baseline: PatchBaseline::of_bytes(Some(&raw_hello)),
        edit: PatchEdit::UnifiedDiff {
            diff: "@@ -1,2 +1,2 @@\n-line 1\n+CHANGED\n line 2\n".into(),
        },
    }];
    let perm_err = readonly
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-1".into(),
            node_id: "node-ro".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: compute_patch_sha256(&valid_files),
            files: valid_files,
            confirmed_sensitive: false,
        })
        .unwrap_err();
    assert!(
        perm_err.to_string().contains("PermissionDenied"),
        "expected PermissionDenied, got: {perm_err:#}"
    );

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[cfg(unix)]
#[test]
fn patch_approval_supports_confirmed_write_beside_symlinked_workspace() {
    let sandbox = TempDir::new().unwrap();
    let real_parent = sandbox.path().join("actual");
    let workspace = real_parent.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let alias_parent = sandbox.path().join("alias");
    std::os::unix::fs::symlink(&real_parent, &alias_parent).unwrap();
    let aliased_workspace = alias_parent.join("workspace");
    let state = sandbox.path().join("state");

    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut client, &workspace, true);
    let diff_origin = register_diff_block(&mut client, "normal.txt");
    let files = vec![PatchFileEdit {
        path: "../outside.txt".into(),
        baseline: PatchBaseline::Absent,
        edit: PatchEdit::CreateFile {
            content: "outside\n".into(),
        },
    }];
    let request = PatchApplyRequest {
        op_id: Uuid::new_v4(),
        surface_id: "sf-symlinked-root".into(),
        node_id: "outside".into(),
        origin: diff_origin,
        terminal: Some(terminal),
        target_host_id: None,
        workspace_root: Some(aliased_workspace.to_string_lossy().into_owned()),
        patch_sha256: compute_patch_sha256(&files),
        files,
        confirmed_sensitive: false,
    };
    let unconfirmed = client.apply_patch(request.clone()).unwrap();
    assert_eq!(unconfirmed.status, PatchApplyStatus::ConfirmationRequired);

    let confirmed = client
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            confirmed_sensitive: true,
            ..request
        })
        .unwrap();
    assert_eq!(
        confirmed.status,
        PatchApplyStatus::Applied,
        "confirmed write beside symlinked workspace failed: {}",
        confirmed.message
    );
    assert_eq!(
        fs::read_to_string(real_parent.join("outside.txt")).unwrap(),
        "outside\n"
    );

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn patch_approval_enforces_secondary_confirmation_for_sensitive_and_cross_host_paths() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let workspace = sandbox.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut client, &workspace, true);
    let diff_origin = register_diff_block(&mut client, "normal.txt");

    let cases: &[(&str, Option<&str>, SensitiveReason)] = &[
        ("../outside.txt", None, SensitiveReason::OutsideWorkspace),
        (".git/hooks/pre-commit", None, SensitiveReason::GitInternal),
        (".gitmodules", None, SensitiveReason::SubmoduleConfig),
        (".vscode/tasks.json", None, SensitiveReason::VscodeTasks),
        (
            "normal.txt",
            Some("other-host-id"),
            SensitiveReason::CrossHost,
        ),
    ];

    for (idx, (rel_path, target_host, expected_reason)) in cases.iter().enumerate() {
        let files = vec![PatchFileEdit {
            path: (*rel_path).to_owned(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::CreateFile {
                content: format!("case {idx}\n"),
            },
        }];
        let patch_sha256 = compute_patch_sha256(&files);
        let unconfirmed = client
            .apply_patch(PatchApplyRequest {
                op_id: Uuid::new_v4(),
                surface_id: "sf-sec".into(),
                node_id: format!("sec-{idx}"),
                origin: diff_origin,
                terminal: Some(terminal),
                target_host_id: target_host.map(str::to_owned),
                workspace_root: Some(workspace.to_string_lossy().into_owned()),
                patch_sha256: patch_sha256.clone(),
                files: files.clone(),
                confirmed_sensitive: false,
            })
            .unwrap();
        assert_eq!(
            unconfirmed.status,
            PatchApplyStatus::ConfirmationRequired,
            "path {rel_path} (host={target_host:?}) must require secondary confirmation"
        );
        assert!(
            unconfirmed
                .sensitive_reasons
                .iter()
                .any(|w| w.reason == *expected_reason),
            "expected {:?} in {:?}",
            expected_reason,
            unconfirmed.sensitive_reasons
        );

        // Explicitly confirming allows the write to succeed.
        let confirmed = client
            .apply_patch(PatchApplyRequest {
                op_id: Uuid::new_v4(),
                surface_id: "sf-sec".into(),
                node_id: format!("sec-{idx}"),
                origin: diff_origin,
                terminal: Some(terminal),
                target_host_id: target_host.map(str::to_owned),
                workspace_root: Some(workspace.to_string_lossy().into_owned()),
                patch_sha256,
                files,
                confirmed_sensitive: true,
            })
            .unwrap();
        assert_eq!(
            confirmed.status,
            PatchApplyStatus::Applied,
            "confirmed case {idx} ({rel_path}, host={target_host:?}) failed: {}",
            confirmed.message
        );
    }

    // Symlink traversal check (when OS permits creating symlinks in temp dir).
    let external_dir = sandbox.path().join("external-target");
    fs::create_dir_all(&external_dir).unwrap();
    let link_dir = workspace.join("linked-dir");
    #[cfg(unix)]
    let symlink_created = std::os::unix::fs::symlink(&external_dir, &link_dir).is_ok();
    #[cfg(windows)]
    let symlink_created = std::os::windows::fs::symlink_dir(&external_dir, &link_dir).is_ok();
    if symlink_created {
        let sym_files = vec![PatchFileEdit {
            path: "linked-dir/escaped.txt".into(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::CreateFile {
                content: "via symlink\n".into(),
            },
        }];
        let sym_hash = compute_patch_sha256(&sym_files);
        let sym_res = client
            .apply_patch(PatchApplyRequest {
                op_id: Uuid::new_v4(),
                surface_id: "sf-sec".into(),
                node_id: "sec-symlink".into(),
                origin: diff_origin,
                terminal: Some(terminal),
                target_host_id: None,
                workspace_root: Some(workspace.to_string_lossy().into_owned()),
                patch_sha256: sym_hash,
                files: sym_files,
                confirmed_sensitive: false,
            })
            .unwrap();
        assert_eq!(sym_res.status, PatchApplyStatus::ConfirmationRequired);
        assert!(
            sym_res
                .sensitive_reasons
                .iter()
                .any(|w| w.reason == SensitiveReason::SymlinkTraversal),
            "expected SymlinkTraversal in {:?}",
            sym_res.sensitive_reasons
        );
    }

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn patch_approval_blocks_terminal_none_and_forged_uuid_bypass_and_keeps_disk_history_false_in_memory()
 {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let workspace = sandbox.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let secret_file = workspace.join("secret.txt");
    fs::write(&secret_file, "initial\n").unwrap();

    let runtime = TestRuntime::start(&state);

    // Controller opens a memory-only (disk_history = false) terminal.
    let mut controller = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut controller, &workspace, false);
    let diff_origin = register_diff_block(&mut controller, "secret.txt");

    let orig = fs::read(&secret_file).unwrap();
    let files = vec![PatchFileEdit {
        path: "secret.txt".into(),
        baseline: PatchBaseline::of_bytes(Some(&orig)),
        edit: PatchEdit::UnifiedDiff {
            diff: "@@ -1,1 +1,1 @@\n-initial\n+tampered\n".into(),
        },
    }];
    let patch_sha256 = compute_patch_sha256(&files);

    // Attack 1: Unattached non-controller sends `terminal: None` -> MUST be ReadOnlyRejected.
    let mut attacker_none = PushClient::connect(&state).unwrap();
    let res_none = attacker_none
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-privacy".into(),
            node_id: "attack-none".into(),
            origin: diff_origin,
            terminal: None,
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(res_none.status, PatchApplyStatus::ReadOnlyRejected);
    assert_eq!(fs::read_to_string(&secret_file).unwrap(), "initial\n");

    // Attack 2: Non-controller sends forged random Terminal UUID -> MUST be ReadOnlyRejected.
    let mut attacker_forged = PushClient::connect(&state).unwrap();
    let forged = Terminal {
        id: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    let res_forged = attacker_forged
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-privacy".into(),
            node_id: "attack-forged".into(),
            origin: diff_origin,
            terminal: Some(forged),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(res_forged.status, PatchApplyStatus::ReadOnlyRejected);
    assert_eq!(fs::read_to_string(&secret_file).unwrap(), "initial\n");

    // Attack 3: Controller passes nonexistent TSP surface_id -> MUST be ReadOnlyRejected.
    let res_missing_sf = controller
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "missing-tsp-surface".into(),
            node_id: "attack-sf".into(),
            origin: PatchOrigin::TspSurface,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(res_missing_sf.status, PatchApplyStatus::ReadOnlyRejected);

    // Attack 4: Controller passes forged DiffBlock UUID -> MUST be ReadOnlyRejected.
    let res_forged_block = controller
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-privacy".into(),
            node_id: "attack-diff-block".into(),
            origin: PatchOrigin::DiffBlock {
                block_id: Uuid::new_v4(),
            },
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(res_forged_block.status, PatchApplyStatus::ReadOnlyRejected);

    // Legitimate controller on `disk_history = false` terminal applies patch:
    // MUST succeed, MUST preserve memory idempotency, and MUST NOT write `patch-approvals-v1.json`.
    let op_id = Uuid::new_v4();
    let applied = controller
        .apply_patch(PatchApplyRequest {
            op_id,
            surface_id: "sf-privacy".into(),
            node_id: "privacy-1".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(applied.status, PatchApplyStatus::Applied);
    assert_eq!(fs::read_to_string(&secret_file).unwrap(), "tampered\n");
    assert!(
        !state.join("patch-approvals-v1.json").exists(),
        "disk_history=false MUST NOT write plaintext patch-approvals-v1.json to disk"
    );

    // Same op_id replays idempotently from memory; new op_id is AlreadyConsumed.
    let replayed = controller
        .apply_patch(PatchApplyRequest {
            op_id,
            surface_id: "sf-privacy".into(),
            node_id: "privacy-1".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256: patch_sha256.clone(),
            files: files.clone(),
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(replayed.status, PatchApplyStatus::Applied);
    assert!(replayed.idempotent_replay);

    let consumed = controller
        .apply_patch(PatchApplyRequest {
            op_id: Uuid::new_v4(),
            surface_id: "sf-privacy".into(),
            node_id: "privacy-1".into(),
            origin: diff_origin,
            terminal: Some(terminal),
            target_host_id: None,
            workspace_root: Some(workspace.to_string_lossy().into_owned()),
            patch_sha256,
            files,
            confirmed_sensitive: false,
        })
        .unwrap();
    assert_eq!(consumed.status, PatchApplyStatus::AlreadyConsumed);
    assert!(!state.join("patch-approvals-v1.json").exists());

    let _ = controller.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn surface_journal_wraparound_resyncs_slow_client_and_removes_ghost_surfaces() {
    use lyrel_client::PushNotice;
    use lyrel_wire::push::SurfaceFrame;
    use std::collections::HashSet;

    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let out = sandbox.path().join("burst-resync.json");
    let start_trigger = sandbox.path().join("start.trigger");
    let burst_trigger = sandbox.path().join("burst.trigger");
    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();

    let demo = demo_binary_path();
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::Open(Launch {
            argv: vec![
                demo.to_string_lossy().into_owned(),
                "burst-resync".into(),
                out.to_string_lossy().into_owned(),
                start_trigger.to_string_lossy().into_owned(),
                burst_trigger.to_string_lossy().into_owned(),
            ],
            cwd: None,
            size: Size {
                cols: 120,
                rows: 30,
            },
        }))
        .expect("open burst demo")
    else {
        panic!("expected Opened");
    };
    client
        .attach(
            terminal,
            Size {
                cols: 120,
                rows: 30,
            },
            None,
        )
        .expect("attach");

    // Phase 1: both surfaces open; drain until the client has learned both
    // (which also means the push connection queued them -> known surfaces).
    std::fs::write(&start_trigger, b"go").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut learned: HashSet<String> = HashSet::new();
    while learned.len() < 2 && Instant::now() < deadline {
        if let Ok(Some(PushNotice::Surface(SurfaceFrame::Ops {
            surface_id,
            payload,
            ..
        }))) = client.next(Duration::from_millis(200))
            && payload.get("op").and_then(Value::as_str) == Some("open")
        {
            learned.insert(surface_id);
        }
    }
    assert!(
        learned.contains("burst-a") && learned.contains("burst-b"),
        "client must learn both surfaces before the burst: {learned:?}"
    );

    // Phase 2: a 1200-frame burst (far beyond the 256-entry surface journal)
    // with a mid-burst close of `burst-b`. The client reads nothing until the
    // burst settles, so entries are evicted before they are queued: the push
    // connection must detect the wrap-around, synthesize a close for the
    // disappeared surface, and fall back to SnapshotAvailable for the
    // still-active one.
    std::fs::write(&burst_trigger, b"go").unwrap();
    let result = wait_for_json(&out, Duration::from_secs(20));
    assert_eq!(result["emitted"], true);
    std::thread::sleep(Duration::from_millis(400));

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut quiet = 0u32;
    let mut saw_snapshot_a = false;
    let mut saw_close_b = false;
    let mut live: HashSet<String> = learned.clone();
    while Instant::now() < deadline {
        match client.next(Duration::from_millis(200)) {
            Ok(Some(PushNotice::Surface(SurfaceFrame::SnapshotAvailable {
                surface_id, ..
            }))) => {
                quiet = 0;
                if surface_id == "burst-a" {
                    saw_snapshot_a = true;
                }
                live.insert(surface_id);
            }
            Ok(Some(PushNotice::Surface(SurfaceFrame::Ops {
                surface_id,
                payload,
                ..
            }))) => {
                quiet = 0;
                match payload.get("op").and_then(Value::as_str) {
                    Some("open" | "adopt") => {
                        live.insert(surface_id);
                    }
                    Some("close") => {
                        if surface_id == "burst-b" {
                            saw_close_b = true;
                        }
                        live.remove(&surface_id);
                    }
                    _ => {}
                }
            }
            Ok(Some(_)) => {
                quiet = 0;
            }
            Ok(None) | Err(_) => {
                quiet += 1;
                if saw_snapshot_a && quiet >= 2 {
                    break;
                }
            }
        }
    }

    assert!(
        saw_snapshot_a,
        "journal wrap-around must trigger a SnapshotAvailable resync for the active surface"
    );
    assert!(
        saw_close_b,
        "the surface closed mid-burst must be explicitly closed after resync"
    );
    assert!(live.contains("burst-a"), "burst-a must remain live");
    assert!(
        !live.contains("burst-b"),
        "no ghost surfaces: burst-b must be removed on the client"
    );

    // The resynchronized snapshot is authoritative for the final frame.
    let (_, bytes) = client
        .read_surface_snapshot("burst-a".to_owned())
        .expect("burst-a snapshot after resync");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("frame-01200"),
        "resynced snapshot must reflect the final burst frame: {text}"
    );

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn surface_journal_wraparound_does_not_reclose_surface_closed_before_the_gap() {
    use lyrel_client::PushNotice;
    use lyrel_wire::push::SurfaceFrame;
    use std::collections::HashSet;

    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let out = sandbox.path().join("burst-close-first.json");
    let start_trigger = sandbox.path().join("start.trigger");
    let close_trigger = sandbox.path().join("close.trigger");
    let burst_trigger = sandbox.path().join("burst.trigger");
    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();

    let demo = demo_binary_path();
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::Open(Launch {
            argv: vec![
                demo.to_string_lossy().into_owned(),
                "burst-close-first".into(),
                out.to_string_lossy().into_owned(),
                start_trigger.to_string_lossy().into_owned(),
                close_trigger.to_string_lossy().into_owned(),
                burst_trigger.to_string_lossy().into_owned(),
            ],
            cwd: None,
            size: Size {
                cols: 120,
                rows: 30,
            },
        }))
        .expect("open burst-close-first demo")
    else {
        panic!("expected Opened");
    };
    client
        .attach(
            terminal,
            Size {
                cols: 120,
                rows: 30,
            },
            None,
        )
        .expect("attach");

    // Phase 1: both surfaces open; drain until this connection learned both
    // (which also means the push connection queued them -> known surfaces).
    std::fs::write(&start_trigger, b"go").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut learned: HashSet<String> = HashSet::new();
    while learned.len() < 2 && Instant::now() < deadline {
        if let Ok(Some(PushNotice::Surface(SurfaceFrame::Ops {
            surface_id,
            payload,
            ..
        }))) = client.next(Duration::from_millis(200))
            && payload.get("op").and_then(Value::as_str) == Some("open")
        {
            learned.insert(surface_id);
        }
    }
    assert!(
        learned.contains("burst-a") && learned.contains("burst-b"),
        "client must learn both surfaces before the close: {learned:?}"
    );

    // Phase 2: a NORMAL close of burst-b, received by this connection long
    // before the evicted window. The push connection must prune it from its
    // known surfaces now, not rediscover it as a ghost during a later gap.
    std::fs::write(&close_trigger, b"go").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut normal_close_seen = false;
    while !normal_close_seen && Instant::now() < deadline {
        if let Ok(Some(PushNotice::Surface(SurfaceFrame::Ops {
            surface_id,
            payload,
            ..
        }))) = client.next(Duration::from_millis(200))
            && surface_id == "burst-b"
            && payload.get("op").and_then(Value::as_str) == Some("close")
        {
            normal_close_seen = true;
        }
    }
    assert!(
        normal_close_seen,
        "the normal close of burst-b must be delivered before the burst"
    );

    // Phase 3: a 1200-frame burst (far beyond the 256-entry surface journal)
    // forces a wrap-around resync. The resync must refresh the surviving
    // surface without re-closing burst-b: its close was already delivered
    // normally, long before the evicted range.
    std::fs::write(&burst_trigger, b"go").unwrap();
    let result = wait_for_json(&out, Duration::from_secs(20));
    assert_eq!(result["emitted"], true);
    std::thread::sleep(std::time::Duration::from_millis(400));

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut quiet = 0u32;
    let mut saw_snapshot_a = false;
    let mut stale_close_b = false;
    while Instant::now() < deadline {
        match client.next(Duration::from_millis(200)) {
            Ok(Some(PushNotice::Surface(SurfaceFrame::SnapshotAvailable {
                surface_id, ..
            }))) => {
                quiet = 0;
                if surface_id == "burst-a" {
                    saw_snapshot_a = true;
                }
            }
            Ok(Some(PushNotice::Surface(SurfaceFrame::Ops {
                surface_id,
                payload,
                ..
            }))) => {
                quiet = 0;
                if surface_id == "burst-b"
                    && payload.get("op").and_then(Value::as_str) == Some("close")
                {
                    stale_close_b = true;
                }
            }
            Ok(Some(_)) => {
                quiet = 0;
            }
            Ok(None) | Err(_) => {
                quiet += 1;
                if saw_snapshot_a && quiet >= 2 {
                    break;
                }
            }
        }
    }

    assert!(
        saw_snapshot_a,
        "journal wrap-around must trigger a SnapshotAvailable resync for the active surface"
    );
    assert!(
        !stale_close_b,
        "burst-b closed normally before the gap must not be re-closed by the resync"
    );

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn patch_approval_rejects_windows_aliases_normalizes_trailing_dots_and_anchors_writes() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let workspace = sandbox.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut client, &workspace, true);
    let diff_origin = register_diff_block(&mut client, "alias.txt");

    let apply = |client: &mut PushClient, rel_path: &str, node: &str, confirmed: bool| {
        let files = vec![PatchFileEdit {
            path: rel_path.to_owned(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::CreateFile {
                content: format!("{node}\n"),
            },
        }];
        let patch_sha256 = compute_patch_sha256(&files);
        client
            .apply_patch(PatchApplyRequest {
                op_id: Uuid::new_v4(),
                surface_id: "sf-alias".into(),
                node_id: node.to_owned(),
                origin: diff_origin,
                terminal: Some(terminal),
                target_host_id: None,
                workspace_root: Some(workspace.to_string_lossy().into_owned()),
                patch_sha256,
                files,
                confirmed_sensitive: confirmed,
            })
            .unwrap()
    };

    // 1. NTFS alternate data streams are a hard error, never confirmable
    //    (#650 user story 16 scopes ADS/8.3 rejection to Windows; the same
    //    spellings are legal Unix names, covered by the counterpart test).
    #[cfg(windows)]
    for (idx, (rel_path, tag)) in [
        ("src/main.rs:secret", "ads"),
        ("SRC/PROGRA~1.TXT", "short-name"),
    ]
    .iter()
    .enumerate()
    {
        let rejected = apply(&mut client, rel_path, &format!("{tag}-{idx}-a"), false);
        assert_eq!(
            rejected.status,
            PatchApplyStatus::Invalid,
            "{rel_path} must be rejected as Invalid"
        );
        let confirmed = apply(&mut client, rel_path, &format!("{tag}-{idx}-b"), true);
        assert_eq!(
            confirmed.status,
            PatchApplyStatus::Invalid,
            "{rel_path} must stay Invalid even with secondary confirmation"
        );
    }

    // 2. Trailing dots/spaces alias the canonical sensitive names and trigger
    //    the same mandatory secondary confirmation (ADR-0012, #650 user story
    //    17 scopes this NTFS behavior to Windows).
    #[cfg(windows)]
    for (idx, (rel_path, expected)) in [
        (".git./config", SensitiveReason::GitInternal),
        (".git /hooks/pre-commit", SensitiveReason::GitInternal),
        (".gitmodules.", SensitiveReason::SubmoduleConfig),
        (".vscode./tasks.json.", SensitiveReason::VscodeTasks),
    ]
    .iter()
    .enumerate()
    {
        let unconfirmed = apply(&mut client, rel_path, &format!("trailing-{idx}-a"), false);
        assert_eq!(
            unconfirmed.status,
            PatchApplyStatus::ConfirmationRequired,
            "{rel_path} must require secondary confirmation"
        );
        assert!(
            unconfirmed
                .sensitive_reasons
                .iter()
                .any(|w| w.reason == *expected),
            "{rel_path}: expected {expected:?} in {:?}",
            unconfirmed.sensitive_reasons
        );
        let confirmed = apply(&mut client, rel_path, &format!("trailing-{idx}-b"), true);
        if confirmed.status != PatchApplyStatus::Applied {
            panic!("{rel_path} confirmed apply failed: {}", confirmed.message);
        }
    }

    // 3. Control: ordinary paths still apply cleanly.
    let control = apply(&mut client, "src/plain.txt", "control", false);
    assert_eq!(control.status, PatchApplyStatus::Applied);

    // 4. Anchored writes refuse symlink-traversing parents even after the
    //    user confirms the sensitive path: no write-through, fail closed.
    let external_dir = sandbox.path().join("alias-external");
    fs::create_dir_all(&external_dir).unwrap();
    let link_dir = workspace.join("alias-linked");
    #[cfg(unix)]
    let symlink_created = std::os::unix::fs::symlink(&external_dir, &link_dir).is_ok();
    #[cfg(windows)]
    let symlink_created = std::os::windows::fs::symlink_dir(&external_dir, &link_dir).is_ok();
    if symlink_created {
        let refused = apply(&mut client, "alias-linked/escaped.txt", "escape", true);
        assert_eq!(
            refused.status,
            PatchApplyStatus::Error,
            "anchored write through a symlinked parent must fail closed"
        );
        assert!(
            !external_dir.join("escaped.txt").exists(),
            "no file may land in the external directory"
        );
    }

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

/// #650 user story 16 rejects ADS/8.3 aliases only in components the patch
/// author controls. The GitHub Actions Windows runner places `%TEMP%` under
/// the `RUNNER~1` 8.3 short name, so a legal workspace root has an
/// environment-owned `~1` ancestor there: such a patch must apply (CI run
/// 48481749151 regression), while a `~N` component in the declared target
/// stays a hard `Invalid`.
#[test]
#[cfg(windows)]
fn patch_approval_ignores_env_owned_83_ancestors_but_still_rejects_declared_aliases() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    // Simulate the runner layout: the workspace root lives below an 8.3
    // short-name directory the patch author does not control.
    let workspace = sandbox.path().join("RUNNER~1").join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut client, &workspace, true);
    let diff_origin = register_diff_block(&mut client, "root-alias.txt");

    let apply = |client: &mut PushClient, rel_path: &str, node: &str| {
        let files = vec![PatchFileEdit {
            path: rel_path.to_owned(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::CreateFile {
                content: format!("{node}\n"),
            },
        }];
        let patch_sha256 = compute_patch_sha256(&files);
        client
            .apply_patch(PatchApplyRequest {
                op_id: Uuid::new_v4(),
                surface_id: "sf-root-alias".into(),
                node_id: node.to_owned(),
                origin: diff_origin,
                terminal: Some(terminal),
                target_host_id: None,
                workspace_root: Some(workspace.to_string_lossy().into_owned()),
                patch_sha256,
                files,
                confirmed_sensitive: false,
            })
            .unwrap()
    };

    // Legal target: applies despite the RUNNER~1 ancestor of the root.
    let legal = apply(&mut client, "src/main.rs", "legal");
    assert_eq!(
        legal.status,
        PatchApplyStatus::Applied,
        "legal patch must apply below a workspace root with an 8.3 ancestor: {}",
        legal.message
    );
    assert_eq!(
        fs::read_to_string(workspace.join("src/main.rs")).unwrap(),
        "legal\n"
    );

    // Malicious 8.3 component inside the declared target: still Invalid,
    // even under a root whose own ancestors carry a short name.
    let evil = apply(&mut client, "evil~1/out.txt", "evil");
    assert_eq!(
        evil.status,
        PatchApplyStatus::Invalid,
        "declared 8.3 short-name components must stay Invalid"
    );
    assert!(!workspace.join("evil~1").exists());

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

/// #650 user stories 16-17 scope ADS/8.3/trailing-dot handling to Windows:
/// on Unix those spellings are legal file names and must apply cleanly, while
/// the canonical sensitive-path and symlink protections stay fully enforced.
#[test]
#[cfg(not(windows))]
fn patch_approval_accepts_legal_unix_alias_names_and_keeps_sensitive_guards() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let workspace = sandbox.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let runtime = TestRuntime::start(&state);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = open_controlled_terminal(&mut client, &workspace, true);
    let diff_origin = register_diff_block(&mut client, "alias.txt");

    let apply = |client: &mut PushClient, rel_path: &str, node: &str, confirmed: bool| {
        let files = vec![PatchFileEdit {
            path: rel_path.to_owned(),
            baseline: PatchBaseline::Absent,
            edit: PatchEdit::CreateFile {
                content: format!("{node}\n"),
            },
        }];
        let patch_sha256 = compute_patch_sha256(&files);
        client
            .apply_patch(PatchApplyRequest {
                op_id: Uuid::new_v4(),
                surface_id: "sf-alias".into(),
                node_id: node.to_owned(),
                origin: diff_origin,
                terminal: Some(terminal),
                target_host_id: None,
                workspace_root: Some(workspace.to_string_lossy().into_owned()),
                patch_sha256,
                files,
                confirmed_sensitive: confirmed,
            })
            .unwrap()
    };

    // Names that would be Windows aliases are ordinary files here.
    for (idx, rel_path) in [
        "src/data~1.txt",
        "SRC/PROGRA~1.TXT",
        "src/main.rs:secret",
        ".git./config",
        ".gitmodules.",
    ]
    .iter()
    .enumerate()
    {
        let applied = apply(&mut client, rel_path, &format!("unix-alias-{idx}"), false);
        assert_eq!(
            applied.status,
            PatchApplyStatus::Applied,
            "{rel_path} is a legal Unix name and must apply cleanly"
        );
    }

    // Canonical sensitive names stay confirmation-gated on every platform.
    for (idx, (rel_path, expected)) in [
        (".git/config", SensitiveReason::GitInternal),
        (".gitmodules", SensitiveReason::SubmoduleConfig),
        (".vscode/tasks.json", SensitiveReason::VscodeTasks),
    ]
    .iter()
    .enumerate()
    {
        let unconfirmed = apply(
            &mut client,
            rel_path,
            &format!("unix-sensitive-{idx}-a"),
            false,
        );
        assert_eq!(
            unconfirmed.status,
            PatchApplyStatus::ConfirmationRequired,
            "{rel_path} must require secondary confirmation"
        );
        assert!(
            unconfirmed
                .sensitive_reasons
                .iter()
                .any(|w| w.reason == *expected),
            "{rel_path}: expected {expected:?} in {:?}",
            unconfirmed.sensitive_reasons
        );
        let confirmed = apply(
            &mut client,
            rel_path,
            &format!("unix-sensitive-{idx}-b"),
            true,
        );
        if confirmed.status != PatchApplyStatus::Applied {
            panic!("{rel_path} confirmed apply failed: {}", confirmed.message);
        }
    }

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}
