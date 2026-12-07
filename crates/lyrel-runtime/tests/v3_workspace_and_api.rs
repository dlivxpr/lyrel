use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::PushClient;
use lyrel_wire::methods::{Idempotency, PermissionScope};
use lyrel_wire::push::{SURFACE_MAX_BYTES, SurfaceFrame, VERSION, VERSION_V3};
use lyrel_wire::terminal::{ClientRequest, Terminal};
use lyrel_wire::workspace::{
    Axis, Block, LayoutNode, ReceiptOutcome, RemoteTarget, UnknownBlock, WorkspaceMutation,
    WorkspaceOp,
};
use tempfile::TempDir;
use uuid::Uuid;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path, host_id: Option<&str>) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
        cmd.arg(state).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(id) = host_id {
            cmd.env("LYREL_NEXT_HOST_ID", id);
        }
        let child = cmd.spawn().expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !state.join("terminal-runtime-v2.json").exists() {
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

struct FixtureState {
    _sandbox: TempDir,
    root: PathBuf,
}

impl FixtureState {
    fn path(&self) -> &Path {
        &self.root
    }
}

fn fixture_state() -> FixtureState {
    let sandbox = tempfile::Builder::new()
        .prefix("lyrel-v3-test-")
        .tempdir()
        .unwrap();
    let root = sandbox.path().join("next-state");
    FixtureState {
        _sandbox: sandbox,
        root,
    }
}

fn cli_binary_path() -> PathBuf {
    let runtime_exe = PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"));
    let dir = runtime_exe.parent().expect("runtime exe parent");
    dir.join(format!("lyrel{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn v4_and_v3_clients_coexist_on_live_runtime_with_surface_channel() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("local-v3-host"));

    let mut v4 = PushClient::connect(state.path()).unwrap();
    assert_eq!(v4.protocol_version(), VERSION);

    let mut v3 = PushClient::connect_v3(state.path()).unwrap();
    assert_eq!(v3.protocol_version(), VERSION_V3);

    // v4 accepts lightweight JSON SURFACE frames <= 64 KiB and rejects > 64 KiB.
    v4.send_surface(&SurfaceFrame::PaintAck {
        surface_id: "surf-live".into(),
        seq: 1,
    })
    .unwrap();
    let oversize = SurfaceFrame::Ops {
        surface_id: "surf-oversize".into(),
        seq: 2,
        payload: serde_json::Value::String("a".repeat(SURFACE_MAX_BYTES)),
    };
    assert!(v4.send_surface(&oversize).is_err());

    // v3 connection still supports SURFACE = 4.
    v3.send_surface(&SurfaceFrame::PaintAck {
        surface_id: "surf-v3".into(),
        seq: 1,
    })
    .unwrap();

    // Live self-describing methods! API over v4.
    let catalog = v4.api_list().unwrap();
    assert_eq!(catalog.protocol_version, VERSION);
    assert!(catalog.capabilities.iter().any(|c| c == "v4"));
    assert!(catalog.capabilities.iter().any(|c| c == "v3"));
    assert!(catalog.capabilities.iter().any(|c| c == "workspace"));
    assert!(
        catalog
            .methods
            .iter()
            .any(|m| m.name == "workspace.split_block")
    );

    let split_desc = v4
        .api_describe("workspace.split_block")
        .unwrap()
        .expect("workspace.split_block descriptor");
    assert_eq!(split_desc.idempotency, Idempotency::OpId);
    assert_eq!(
        split_desc.permissions,
        vec![PermissionScope::MutateWorkspace]
    );
    assert!(v4.api_describe("does.not.exist").unwrap().is_none());

    drop(v3);
    drop(v4);
    runtime.shutdown(state.path());
}

#[test]
fn live_cli_api_list_and_describe_against_runtime() {
    let cli = cli_binary_path();
    if !cli.exists() {
        // Build `lyrel` CLI binary when running `cargo test -p lyrel-runtime` standalone.
        let status = Command::new("cargo")
            .args(["build", "-p", "lyrel-cli", "--bin", "lyrel"])
            .status()
            .expect("build lyrel-cli");
        assert!(status.success(), "building lyrel-cli failed");
    }

    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("cli-api-host"));

    // 1. `lyrel api list --json`
    let list_out = Command::new(&cli)
        .args(["--json", "api", "list", "--runtime-dir"])
        .arg(state.path())
        .output()
        .expect("run lyrel api list");
    assert!(
        list_out.status.success(),
        "lyrel api list failed: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_json: serde_json::Value =
        serde_json::from_slice(&list_out.stdout).expect("valid JSON from api list");
    assert_eq!(list_json["protocol_version"], serde_json::json!(VERSION));
    let methods = list_json["methods"].as_array().expect("methods array");
    assert!(
        methods
            .iter()
            .any(|m| m["name"] == "workspace.split_block" && m["idempotency"] == "op_id")
    );

    // 2. `lyrel api describe workspace.split_block --json`
    let desc_out = Command::new(&cli)
        .args([
            "--json",
            "api",
            "describe",
            "workspace.split_block",
            "--runtime-dir",
        ])
        .arg(state.path())
        .output()
        .expect("run lyrel api describe");
    assert!(
        desc_out.status.success(),
        "lyrel api describe failed: {}",
        String::from_utf8_lossy(&desc_out.stderr)
    );
    let desc_json: serde_json::Value =
        serde_json::from_slice(&desc_out.stdout).expect("valid JSON from api describe");
    assert_eq!(desc_json["protocol_version"], serde_json::json!(VERSION));
    assert_eq!(desc_json["method"]["name"], "workspace.split_block");
    assert_eq!(desc_json["method"]["idempotency"], "op_id");
    assert_eq!(
        desc_json["method"]["permissions"],
        serde_json::json!(["mutate_workspace"])
    );
    assert!(desc_json["method"]["params_schema"].is_object());
    assert!(desc_json["method"]["result_schema"].is_object());

    // 3. Unknown method exits non-zero.
    let bad_out = Command::new(&cli)
        .args(["api", "describe", "no.such.method", "--runtime-dir"])
        .arg(state.path())
        .output()
        .expect("run lyrel api describe unknown");
    assert!(!bad_out.status.success());

    runtime.shutdown(state.path());
}

#[test]
fn two_clients_atomic_workspace_ops_conflicts_receipts_and_unknown_block() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("local-ws-host"));

    let mut client_a = PushClient::connect(state.path()).unwrap();
    let mut client_b = PushClient::connect(state.path()).unwrap();

    let workspace_id = Uuid::new_v4();
    let block_1 = Uuid::new_v4();
    let block_unknown = Uuid::new_v4();
    let block_3 = Uuid::new_v4();

    let snap0 = client_a.workspace_snapshot(workspace_id).unwrap();
    assert_eq!(snap0.layout_rev, 0);
    assert_eq!(snap0.owner_host, "local-ws-host");
    assert!(snap0.root.is_none());

    // Client A inserts root Terminal block (rev 0 -> 1).
    let op1 = Uuid::new_v4();
    let term_1 = Terminal {
        id: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    let r1 = client_a
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: op1,
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_1,
                block: Block::Terminal { terminal: term_1 },
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);
    assert_eq!(r1.layout_rev, 1);

    // Client A splits with an UnknownBlock carrying an exact opaque payload (rev 1 -> 2).
    let raw_unknown = r#"{"future_version":9,"nested":[true,null,"keep-exact-bytes"]}"#.to_owned();
    let op2 = Uuid::new_v4();
    let r2 = client_a
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: op2,
            expected_layout_rev: 1,
            operation: WorkspaceOp::SplitBlock {
                anchor: Some(block_1),
                new_block_id: block_unknown,
                block: Block::Unknown(UnknownBlock {
                    kind: "future.canvas".into(),
                    raw_payload: raw_unknown.clone(),
                }),
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r2.outcome, ReceiptOutcome::Applied);
    assert_eq!(r2.layout_rev, 2);

    // Client B submits with stale expected_layout_rev = 1 -> Conflict!
    let stale_op = Uuid::new_v4();
    let stale_receipt = client_b
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: stale_op,
            expected_layout_rev: 1,
            operation: WorkspaceOp::SplitBlock {
                anchor: Some(block_1),
                new_block_id: block_3,
                block: Block::Remote {
                    host_id: "remote-box".into(),
                    target: RemoteTarget {
                        host_id: "remote-box".into(),
                        workspace_id: None,
                        block_id: Uuid::new_v4(),
                    },
                },
                axis: Axis::Vertical,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(
        stale_receipt.outcome,
        ReceiptOutcome::Conflict {
            current_layout_rev: 2
        }
    );
    assert_eq!(stale_receipt.layout_rev, 2);

    // Client B refreshes and submits SplitBlock with Remote block at rev 2 -> 3.
    let snap2 = client_b.workspace_snapshot(workspace_id).unwrap();
    assert_eq!(snap2.layout_rev, 2);
    let remote_target = RemoteTarget {
        host_id: "remote-box".into(),
        workspace_id: Some(Uuid::new_v4()),
        block_id: Uuid::new_v4(),
    };
    let op3 = Uuid::new_v4();
    let op3_mutation = WorkspaceMutation {
        workspace_id,
        op_id: op3,
        expected_layout_rev: 2,
        operation: WorkspaceOp::SplitBlock {
            anchor: Some(block_1),
            new_block_id: block_3,
            block: Block::Remote {
                host_id: "remote-box".into(),
                target: remote_target.clone(),
            },
            axis: Axis::Vertical,
            first: false,
        },
    };
    let r3 = client_b.mutate_workspace(op3_mutation.clone()).unwrap();
    assert_eq!(r3.outcome, ReceiptOutcome::Applied);
    assert_eq!(r3.layout_rev, 3);

    // Client A moves block_3 relative to block_unknown (rev 3 -> 4).
    let op4 = Uuid::new_v4();
    let r4 = client_a
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: op4,
            expected_layout_rev: 3,
            operation: WorkspaceOp::MoveBlock {
                block_id: block_3,
                anchor: block_unknown,
                axis: Axis::Vertical,
                first: true,
            },
        })
        .unwrap();
    assert_eq!(r4.outcome, ReceiptOutcome::Applied);
    assert_eq!(r4.layout_rev, 4);

    // Client B disconnects and reconnects, retrieving original receipts by op_id.
    drop(client_b);
    let mut client_b2 = PushClient::connect(state.path()).unwrap();

    // Re-submitting exact same op3 returns the original receipt (rev 3, Applied) idempotently.
    let replayed = client_b2.mutate_workspace(op3_mutation).unwrap();
    assert_eq!(replayed, r3);

    // Re-using op3 with a DIFFERENT payload is rejected as OpIdReused.
    let reused = client_b2
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: op3,
            expected_layout_rev: 4,
            operation: WorkspaceOp::CloseBlockLeaf { block_id: block_3 },
        })
        .unwrap();
    assert_eq!(reused.outcome, ReceiptOutcome::OpIdReused);

    // Direct receipt lookup for op4 returns r4.
    assert_eq!(
        client_b2.workspace_receipt(workspace_id, op4).unwrap(),
        Some(r4)
    );

    // Client B2 closes block_3 (rev 4 -> 5).
    let op5 = Uuid::new_v4();
    let r5 = client_b2
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: op5,
            expected_layout_rev: 4,
            operation: WorkspaceOp::CloseBlockLeaf { block_id: block_3 },
        })
        .unwrap();
    assert_eq!(r5.outcome, ReceiptOutcome::Applied);
    assert_eq!(r5.layout_rev, 5);

    // Non-reusable BlockId: trying to re-insert closed block_3 is Invalid.
    let reuse_block_receipt = client_b2
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 5,
            operation: WorkspaceOp::SplitBlock {
                anchor: Some(block_1),
                new_block_id: block_3,
                block: Block::Terminal { terminal: term_1 },
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert!(matches!(
        reuse_block_receipt.outcome,
        ReceiptOutcome::Invalid { .. }
    ));

    // Verify UnknownBlock payload survived all edits byte-for-byte.
    let final_snap = client_b2.workspace_snapshot(workspace_id).unwrap();
    assert_eq!(final_snap.layout_rev, 5);
    assert_eq!(final_snap.blocks.len(), 2);
    assert_eq!(
        final_snap.blocks.get(&block_unknown),
        Some(&Block::Unknown(UnknownBlock {
            kind: "future.canvas".into(),
            raw_payload: raw_unknown,
        }))
    );

    drop(client_a);
    drop(client_b2);
    runtime.shutdown(state.path());
}

#[test]
fn managed_remote_workspace_roams_across_devices_and_runtime_restart() {
    let remote_state = fixture_state();
    let remote_runtime = TestRuntime::start(remote_state.path(), Some("remote-devbox-1"));

    let remote_ws = Uuid::new_v4();
    let block_a = Uuid::new_v4();
    let block_b = Uuid::new_v4();
    let op_a = Uuid::new_v4();
    let op_b = Uuid::new_v4();

    // Device 1 connects to remote host's runtime and builds a split layout.
    let mut device_1 = PushClient::connect(remote_state.path()).unwrap();
    let term_a = Terminal {
        id: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };
    let ra = device_1
        .mutate_workspace(WorkspaceMutation {
            workspace_id: remote_ws,
            op_id: op_a,
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_a,
                block: Block::Terminal { terminal: term_a },
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(ra.outcome, ReceiptOutcome::Applied);

    let rb = device_1
        .mutate_workspace(WorkspaceMutation {
            workspace_id: remote_ws,
            op_id: op_b,
            expected_layout_rev: 1,
            operation: WorkspaceOp::SplitBlock {
                anchor: Some(block_a),
                new_block_id: block_b,
                block: Block::Unknown(UnknownBlock {
                    kind: "remote.diff".into(),
                    raw_payload: r#"{"file":"src/main.rs"}"#.into(),
                }),
                axis: Axis::Vertical,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(rb.outcome, ReceiptOutcome::Applied);
    assert_eq!(rb.layout_rev, 2);
    drop(device_1);

    // Restart the remote host's runtime to prove durable host-owned authority.
    remote_runtime.shutdown(remote_state.path());
    let remote_runtime_restarted = TestRuntime::start(remote_state.path(), Some("remote-devbox-1"));

    // Device 2 connects to the remote host and observes exact layout + receipts.
    let mut device_2 = PushClient::connect(remote_state.path()).unwrap();
    let list = device_2.list_workspaces().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].workspace_id, remote_ws);
    assert_eq!(list[0].owner_host, "remote-devbox-1");
    assert_eq!(list[0].layout_rev, 2);
    assert_eq!(list[0].block_count, 2);

    let roamed = device_2.workspace_snapshot(remote_ws).unwrap();
    assert_eq!(roamed.owner_host, "remote-devbox-1");
    assert_eq!(roamed.layout_rev, 2);
    assert!(matches!(
        roamed.root,
        Some(LayoutNode::Split {
            axis: Axis::Vertical,
            ..
        })
    ));
    assert_eq!(
        roamed.root.as_ref().unwrap().block_ids(),
        vec![block_a, block_b]
    );
    assert_eq!(
        device_2.workspace_receipt(remote_ws, op_a).unwrap(),
        Some(ra)
    );
    assert_eq!(
        device_2.workspace_receipt(remote_ws, op_b).unwrap(),
        Some(rb)
    );

    // Local mixed workspace on Device 2 references the remote block via (HostId, RemoteTarget).
    let local_state = fixture_state();
    let local_runtime = TestRuntime::start(local_state.path(), Some("laptop-2"));
    let mut local_client = PushClient::connect(local_state.path()).unwrap();
    let mixed_ws = Uuid::new_v4();
    let local_ref_block = Uuid::new_v4();
    let r_mixed = local_client
        .mutate_workspace(WorkspaceMutation {
            workspace_id: mixed_ws,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: local_ref_block,
                block: Block::Remote {
                    host_id: "remote-devbox-1".into(),
                    target: RemoteTarget {
                        host_id: "remote-devbox-1".into(),
                        workspace_id: Some(remote_ws),
                        block_id: block_a,
                    },
                },
                axis: Axis::Horizontal,
                first: false,
            },
        })
        .unwrap();
    assert_eq!(r_mixed.outcome, ReceiptOutcome::Applied);
    let mixed_snap = local_client.workspace_snapshot(mixed_ws).unwrap();
    assert_eq!(mixed_snap.owner_host, "laptop-2");
    assert_eq!(
        mixed_snap.blocks.get(&local_ref_block),
        Some(&Block::Remote {
            host_id: "remote-devbox-1".into(),
            target: RemoteTarget {
                host_id: "remote-devbox-1".into(),
                workspace_id: Some(remote_ws),
                block_id: block_a,
            },
        })
    );

    drop(local_client);
    drop(device_2);
    local_runtime.shutdown(local_state.path());
    remote_runtime_restarted.shutdown(remote_state.path());
}

#[test]
fn m4_multimodal_plugin_blocks_preserve_raw_payload_and_roam_optimistically() {
    use lyrel_client::PushNotice;
    use lyrel_wire::push::WorkspaceEvent;
    use lyrel_wire::workspace::{
        BLOCK_KIND_CODE, CodeBlock, DiffBlock, DocumentBlock, MarkdownBlock, PluginBlock,
        WebviewBlock,
    };

    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("roam-host"));

    let mut client_a = PushClient::connect(state.path()).unwrap();
    let mut client_b = PushClient::connect(state.path()).unwrap();

    let workspace_id = Uuid::new_v4();
    let initial_b = client_b.subscribe_workspace(workspace_id).unwrap();
    assert_eq!(initial_b.layout_rev, 0);

    // 1. Insert a Code Block deserialized from an M3-compatible envelope with
    // non-canonical key order and future unknown fields, and verify retrying the
    // exact same op_id does NOT trigger OpIdReused.
    let raw_code_payload =
        r#"{"z_future_flag":true,"path":"src/main.rs","a_extra":42,"host_id":"roam-host"}"#;
    let code_block: Block = serde_json::from_value(serde_json::json!({
        "type": "unknown",
        "kind": BLOCK_KIND_CODE,
        "raw_payload": raw_code_payload,
    }))
    .unwrap();
    let code_id = Uuid::new_v4();
    let op_code = Uuid::new_v4();
    let code_mutation = WorkspaceMutation {
        workspace_id,
        op_id: op_code,
        expected_layout_rev: 0,
        operation: WorkspaceOp::SplitBlock {
            anchor: None,
            new_block_id: code_id,
            block: code_block,
            axis: Axis::Horizontal,
            first: false,
        },
    };
    let r1 = client_a.mutate_workspace(code_mutation.clone()).unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);
    assert_eq!(r1.layout_rev, 1);

    // Retry with identical op_id after round-tripping through serde_json:
    let retry_mutation: WorkspaceMutation =
        serde_json::from_slice(&serde_json::to_vec(&code_mutation).unwrap()).unwrap();
    let r1_retry = client_a.mutate_workspace(retry_mutation).unwrap();
    assert_eq!(
        r1_retry, r1,
        "byte-exact raw_payload must not trigger OpIdReused"
    );

    // 2. Mount the remaining native multimodal types (Diff, Markdown, Document, Webview, Terminal) + Plugin.
    let diff_id = Uuid::new_v4();
    let md_id = Uuid::new_v4();
    let doc_id = Uuid::new_v4();
    let web_id = Uuid::new_v4();
    let plugin_id = Uuid::new_v4();
    let term_id = Uuid::new_v4();
    let term_handle = Terminal {
        id: Uuid::new_v4(),
        generation: Uuid::new_v4(),
    };

    let blocks_to_mount: Vec<(Uuid, Block)> = vec![
        (diff_id, Block::Diff(DiffBlock::new("src/main.rs"))),
        (
            md_id,
            Block::Markdown(MarkdownBlock::new(Some("README.md".into()))),
        ),
        (doc_id, Block::Document(DocumentBlock::new("spec.pdf"))),
        (
            web_id,
            Block::Webview(WebviewBlock::new("http://127.0.0.1:8080")),
        ),
        (
            plugin_id,
            Block::Plugin(PluginBlock::new(
                "demo-plugin",
                "status_card",
                "CI Status",
                vec![serde_json::json!({
                    "id": "btn-refresh",
                    "k": "button",
                    "p": { "label": "Refresh", "ev": "refresh" }
                })],
                serde_json::json!({ "clicks": 0 }),
            )),
        ),
        (
            term_id,
            Block::Terminal {
                terminal: term_handle,
            },
        ),
    ];

    let mut rev = 1u64;
    for (new_id, block) in blocks_to_mount {
        let receipt = client_a
            .mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id: Uuid::new_v4(),
                expected_layout_rev: rev,
                operation: WorkspaceOp::SplitBlock {
                    anchor: Some(code_id),
                    new_block_id: new_id,
                    block,
                    axis: Axis::Horizontal,
                    first: false,
                },
            })
            .unwrap();
        assert_eq!(receipt.outcome, ReceiptOutcome::Applied);
        rev = receipt.layout_rev;
    }
    assert_eq!(rev, 7);

    // Client B receives live v4 WORKSPACE_EVENTS update with all 7 blocks.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut latest_b = None;
    while std::time::Instant::now() < deadline {
        if let Some(PushNotice::WorkspaceEvent(WorkspaceEvent::LayoutUpdated { layout })) = client_b
            .next(std::time::Duration::from_millis(100))
            .unwrap()
        {
            latest_b = Some(layout);
            if latest_b.as_ref().is_some_and(|l| l.layout_rev == 7) {
                break;
            }
        }
    }
    let layout_b = latest_b.expect("client_b must receive live v4 WorkspaceEvent");
    assert_eq!(layout_b.layout_rev, 7);
    assert_eq!(layout_b.blocks.len(), 7);
    match layout_b.blocks.get(&code_id) {
        Some(Block::Code(c)) => assert_eq!(c.raw_payload(), Some(raw_code_payload)),
        other => panic!("expected Code block with preserved raw_payload, got {other:?}"),
    }

    // 3. Optimistic concurrent collaboration on non-terminal blocks:
    // Client A updates Plugin block (rev 0 -> 1) while Client B concurrently updates
    // Diff block (rev 0 -> 1) using stale expected_layout_rev = 7; both succeed!
    let mut updated_plugin = PluginBlock::new(
        "demo-plugin",
        "status_card",
        "CI Status",
        vec![serde_json::json!({
            "id": "btn-refresh",
            "k": "button",
            "p": { "label": "Refresh (1)", "ev": "refresh" }
        })],
        serde_json::json!({ "clicks": 1 }),
    );
    updated_plugin.set_block_rev(1);
    let r_plug = client_a
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 7,
            operation: WorkspaceOp::UpdateBlock {
                block_id: plugin_id,
                expected_block_rev: Some(0),
                block: Block::Plugin(updated_plugin),
            },
        })
        .unwrap();
    assert_eq!(r_plug.outcome, ReceiptOutcome::Applied);

    let mut updated_diff = DiffBlock::new("src/main.rs");
    updated_diff.set_staged(true);
    let r_diff = client_b
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 7, // intentionally older than layout_rev=8!
            operation: WorkspaceOp::UpdateBlock {
                block_id: diff_id,
                expected_block_rev: Some(0),
                block: Block::Diff(updated_diff),
            },
        })
        .unwrap();
    assert_eq!(r_diff.outcome, ReceiptOutcome::Applied);

    // Racing on the SAME Plugin block with stale expected_block_rev = 0 returns Conflict.
    let stale_plugin = client_b
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: r_diff.layout_rev,
            operation: WorkspaceOp::UpdateBlock {
                block_id: plugin_id,
                expected_block_rev: Some(0),
                block: Block::Plugin(PluginBlock::new(
                    "demo-plugin",
                    "status_card",
                    "Stale",
                    vec![],
                    serde_json::json!({}),
                )),
            },
        })
        .unwrap();
    assert!(matches!(
        stale_plugin.outcome,
        ReceiptOutcome::Conflict { .. }
    ));

    // Terminal blocks cannot be optimistically replaced via UpdateBlock (single-controller).
    let term_update = client_b
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: r_diff.layout_rev,
            operation: WorkspaceOp::UpdateBlock {
                block_id: term_id,
                expected_block_rev: Some(0),
                block: Block::Code(CodeBlock::new("hijack.rs")),
            },
        })
        .unwrap();
    assert!(matches!(
        term_update.outcome,
        ReceiptOutcome::Invalid { .. }
    ));

    drop(client_a);
    drop(client_b);
    runtime.shutdown(state.path());
}

#[test]
fn v4_app_callbacks_and_runtime_status_route_through_runtime() {
    use lyrel_client::PushNotice;
    use lyrel_wire::push::WorkspaceEvent;

    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("app-cb-host"));

    let mut caller = PushClient::connect(state.path()).unwrap();
    let status = caller.runtime_status().unwrap();
    assert_eq!(status.host_id, "app-cb-host");
    assert_eq!(status.app_subscribers, 0);

    // Without any subscribed desktop client, callbacks report delivered = false.
    assert!(
        !caller
            .gui_open(Some("/tmp/proj".into()), None, None)
            .unwrap()
    );
    assert!(
        !caller
            .browser_open(None, None, "http://localhost:3000")
            .unwrap()
    );
    assert!(
        !caller
            .preview(None, None, "http://localhost:5173", None)
            .unwrap()
    );

    // Subscribe a desktop app receiver on a second connection.
    let mut desktop = PushClient::connect(state.path()).unwrap();
    desktop.subscribe_app_events().unwrap();
    assert_eq!(caller.runtime_status().unwrap().app_subscribers, 1);

    let ws = Uuid::new_v4();
    let block = Uuid::new_v4();
    assert!(
        caller
            .gui_open(Some("/tmp/proj".into()), Some(ws), None)
            .unwrap()
    );
    assert!(
        caller
            .browser_open(Some(ws), Some(block), "http://localhost:3000/cb")
            .unwrap()
    );
    assert!(
        caller
            .preview(Some(ws), Some(block), "http://localhost:5173", None)
            .unwrap()
    );

    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while received.len() < 3 && Instant::now() < deadline {
        if let Some(PushNotice::WorkspaceEvent(ev)) =
            desktop.next(Duration::from_millis(100)).unwrap()
        {
            received.push(ev);
        }
    }
    assert_eq!(received.len(), 3);
    assert!(matches!(
        &received[0],
        WorkspaceEvent::GuiOpen { path: Some(p), workspace: Some(w), .. }
            if p == "/tmp/proj" && *w == ws
    ));
    assert!(matches!(
        &received[1],
        WorkspaceEvent::BrowserOpen { workspace: Some(w), block: Some(b), url }
            if *w == ws && *b == block && url == "http://localhost:3000/cb"
    ));
    assert!(matches!(
        &received[2],
        WorkspaceEvent::Preview { workspace: Some(w), block: Some(b), url, file: None }
            if *w == ws && *b == block && url == "http://localhost:5173"
    ));

    // Read-only connection cannot trigger GuiOpen / BrowserOpen.
    let mut ro = PushClient::connect(state.path()).unwrap();
    ro.restrict_scopes(&[PermissionScope::ReadStatus]).unwrap();
    assert!(ro.gui_open(None, None, None).is_err());
    assert!(
        ro.browser_open(None, None, "http://localhost:3000")
            .is_err()
    );
    assert_eq!(ro.runtime_status().unwrap().app_subscribers, 1);

    // Unsubscribing drops subscriber count back to 0.
    desktop.unsubscribe_app_events().unwrap();
    assert!(!caller.gui_open(None, None, None).unwrap());

    drop(ro);
    drop(desktop);
    drop(caller);
    runtime.shutdown(state.path());
}
