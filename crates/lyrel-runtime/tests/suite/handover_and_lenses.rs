//! Seam 1 end-to-end tests for M3a #616:
//! - Holder memory-state handover (`disk_history = false`) > 2.25 MiB (zero disk writes, `screen = "exact"`)
//! - Per-terminal memory handover budget overflow clean abort while old runtime keeps serving
//! - Mid-chunk TSP handover freeze/replay & real surface/blob integrity verification
//! - `OSC 7501` per-terminal program status projection
//! - `OSC 133` & zero-copy folded Command Lenses (`git status`, `cargo test`, JSON viewer)

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Precision, Size, Terminal};
use serde_json::Value;
use tempfile::TempDir;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path, envs: &[(&str, &str)]) -> Self {
        crate::ensure_sibling_binaries();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
        cmd.arg(state).stdout(Stdio::null()).stderr(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let child = cmd.spawn().expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.join("runtime-endpoint.json").exists() {
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child }
    }

    fn wait_exit(mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("source runtime did not exit after handover");
            }
            std::thread::sleep(Duration::from_millis(15));
        }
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

fn fixture_binary_path() -> PathBuf {
    let runtime_exe = PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"));
    let dir = runtime_exe.parent().expect("runtime exe parent");
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let path = dir
        .join("examples")
        .join(format!("handover_lens_fixture{suffix}"));
    assert!(
        path.exists(),
        "handover_lens_fixture example binary not found at {}; build it with --example handover_lens_fixture",
        path.display()
    );
    path
}

fn spawn_fixture(client: &mut PushClient, marker: Option<&Path>) -> Terminal {
    let exe = fixture_binary_path();
    let mut argv = vec![exe.to_string_lossy().into_owned()];
    if let Some(m) = marker {
        argv.push(m.to_string_lossy().into_owned());
    }
    let launch = Launch {
        argv,
        cwd: None,
        size: Size {
            cols: 100,
            rows: 30,
        },
    };
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::Open(launch))
        .expect("open memory-only terminal")
    else {
        panic!("expected Opened");
    };
    terminal
}

fn wait_for_text(client: &mut PushClient, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if client.text().contains(needle) {
            return;
        }
        match client.next(Duration::from_millis(25)).unwrap() {
            Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
            Some(PushNotice::Event(ev)) => client.acknowledge_event(ev.cursor).unwrap(),
            _ => {}
        }
    }
    panic!(
        "timed out waiting for {needle:?}; screen text was:\n{}",
        client.text()
    );
}

fn assert_no_disk_history_files(root: &Path) {
    for entry in std::fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            assert_no_disk_history_files(&path);
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.starts_with("terminal-checkpoint-")
                && !name.starts_with("terminal-hibernation-")
                && !name.starts_with("terminal-cold-"),
            "unexpected disk history artifact {name} when disk_history=false"
        );
    }
}

#[test]
fn memory_only_handover_transfers_surface_over_2_25_mib_without_disk_writes() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let source = TestRuntime::start(&state, &[]);

    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_fixture(&mut client, None);
    client
        .attach(
            terminal,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .unwrap();
    client.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut client, "FIXTURE_READY", Duration::from_secs(8));

    // Create an in-memory TSP surface exceeding 2.25 MiB (3 MiB raw payload -> > 3 MiB JSON).
    client
        .request(ClientRequest::Input(b"big_surface 3145728\r".to_vec()))
        .unwrap();
    wait_for_text(&mut client, "BIG_SURFACE_READY", Duration::from_secs(15));

    assert_no_disk_history_files(&state);

    // Planned handover must succeed purely in memory (bypassing 3 MiB Base64 LogicalCheckpoint cap).
    let handover_resp = client.request(ClientRequest::Handover).unwrap();
    assert!(
        matches!(handover_resp, ClientResponse::Transferred { .. }),
        "expected Transferred for >2.25 MiB memory-only TSP surface, got: {handover_resp:?}"
    );
    drop(client);
    source.wait_exit();
    assert_no_disk_history_files(&state);

    // Start successor runtime and verify screen == Precision::Exact and full >2.25 MiB surface intact.
    let target = TestRuntime::start(&state, &[]);
    let mut client2 = PushClient::connect(&state).unwrap();
    client2
        .attach(
            terminal,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .unwrap();
    wait_for_text(&mut client2, "BIG_SURFACE_READY", Duration::from_secs(8));
    let screen = client2.screen().expect("screen after handover");
    assert_eq!(
        screen.precision,
        Precision::Exact,
        "handover must complete with screen = exact"
    );

    let (_, snap_bytes) = client2
        .read_surface_snapshot("big-surface".into())
        .expect("read big-surface snapshot on successor runtime");
    assert!(
        snap_bytes.len() > 3 * 1024 * 1024,
        "expected > 3 MiB surface snapshot after handover, got {} bytes",
        snap_bytes.len()
    );
    let snap: Value = serde_json::from_slice(&snap_bytes).unwrap();
    assert_eq!(snap["id"], "big-surface");
    assert_eq!(snap["mode"], "flow");
    assert_no_disk_history_files(&state);

    let _ = client2.request(ClientRequest::Close);
    target.shutdown(&state);
}

#[test]
fn memory_handover_budget_overflow_cleanly_aborts_and_keeps_old_runtime_serving() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    // Configure a tight 512 KiB per-terminal memory handover budget for the test.
    let source = TestRuntime::start(
        &state,
        &[("LYREL_RUNTIME_MEMORY_HANDOVER_BUDGET", "524288")],
    );

    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_fixture(&mut client, None);
    client
        .attach(
            terminal,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .unwrap();
    client.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut client, "FIXTURE_READY", Duration::from_secs(8));

    // Create a ~1 MiB TSP surface exceeding the 512 KiB budget.
    client
        .request(ClientRequest::Input(b"big_surface 1048576\r".to_vec()))
        .unwrap();
    wait_for_text(&mut client, "BIG_SURFACE_READY", Duration::from_secs(10));

    let resp = client.request(ClientRequest::Handover).unwrap();
    match resp {
        ClientResponse::HandoverBlocked { blockers } => {
            assert!(
                blockers
                    .iter()
                    .any(|b| b.reason == lyrel_wire::terminal::RecoveryReason::CheckpointQuota),
                "expected CheckpointQuota blocker on memory handover budget overflow, got: {blockers:?}"
            );
        }
        other => panic!("expected HandoverBlocked, got: {other:?}"),
    }

    // Old runtime must remain alive and serving live I/O!
    client
        .request(ClientRequest::Input(b"ping STILL_ALIVE\r".to_vec()))
        .unwrap();
    wait_for_text(&mut client, "PONG STILL_ALIVE", Duration::from_secs(8));
    assert_no_disk_history_files(&state);

    let _ = client.request(ClientRequest::Close);
    source.shutdown(&state);
}

#[test]
fn mid_chunk_tsp_handover_freezes_before_open_apc_and_replays_tail_losslessly() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let marker = sandbox.path().join("chunk1.marker");
    let source = TestRuntime::start(&state, &[]);

    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_fixture(&mut client, Some(&marker));
    client
        .attach(
            terminal,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .unwrap();
    client.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut client, "FIXTURE_READY", Duration::from_secs(8));

    // Start a chunked TSP frame (`c=chk1;m=1`) without finishing it.
    client
        .request(ClientRequest::Input(b"mid_chunk_start\r".to_vec()))
        .unwrap();
    wait_for_text(&mut client, "CHUNK_PRE_READY", Duration::from_secs(8));
    let marker_deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(
            Instant::now() < marker_deadline,
            "chunk1 marker not written"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    // Give the runtime a moment to ingest chunk 1 into TspEngine's open chunk buffer.
    std::thread::sleep(Duration::from_millis(120));

    // Initiate handover mid-chunk: must freeze at the parser-safe cut BEFORE chunk 1.
    let resp = client.request(ClientRequest::Handover).unwrap();
    assert!(
        matches!(resp, ClientResponse::Transferred { .. }),
        "expected Transferred during mid-chunk handover, got: {resp:?}"
    );
    drop(client);
    source.wait_exit();

    // Start successor runtime: replays pinned chunk 1 tail from Holder.
    let target = TestRuntime::start(&state, &[]);
    let mut client2 = PushClient::connect(&state).unwrap();
    client2
        .attach(
            terminal,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .unwrap();
    client2.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut client2, "CHUNK_PRE_READY", Duration::from_secs(8));
    assert_eq!(
        client2.screen().expect("screen").precision,
        Precision::Exact
    );

    // Send chunk 2 (`c=chk1;m=0`) on the successor runtime to complete the chunked frame!
    client2
        .request(ClientRequest::Input(b"mid_chunk_finish\r".to_vec()))
        .unwrap();
    wait_for_text(&mut client2, "CHUNK_POST_READY", Duration::from_secs(8));

    let (_, snap_bytes) = client2
        .read_surface_snapshot("chunked-sf".into())
        .expect("read chunked-sf snapshot after mid-chunk handover");
    let snap: Value = serde_json::from_slice(&snap_bytes).unwrap();
    let main_json = serde_json::to_string(&snap["main"]).unwrap();
    assert!(
        main_json.contains("before-cut") && main_json.contains("after-cut-complete"),
        "expected both pre-cut and reassembled post-cut nodes, got: {main_json}"
    );
    assert_eq!(
        client2.screen().expect("screen").precision,
        Precision::Exact
    );

    let _ = client2.request(ClientRequest::Close);
    target.shutdown(&state);
}

#[test]
fn osc7501_program_status_parsed_and_projected_cleanly_per_terminal_instance() {
    use lyrel_wire::push::{BlockedKind, Change, ProgramState};

    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut c1 = PushClient::connect(&state).unwrap();
    let t1 = spawn_fixture(&mut c1, None);
    c1.attach(
        t1,
        Size {
            cols: 100,
            rows: 30,
        },
        None,
    )
    .unwrap();
    c1.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut c1, "FIXTURE_READY", Duration::from_secs(8));

    let mut c2 = PushClient::connect(&state).unwrap();
    let t2 = spawn_fixture(&mut c2, None);
    c2.attach(
        t2,
        Size {
            cols: 100,
            rows: 30,
        },
        None,
    )
    .unwrap();
    c2.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut c2, "FIXTURE_READY", Duration::from_secs(8));

    // Terminal 1 emits hierarchical OSC 7501 status updates.
    c1.request(ClientRequest::Input(
        b"osc7501 state=working;app=agent-one;title=Build;progress=40\r".to_vec(),
    ))
    .unwrap();
    c1.request(ClientRequest::Input(
        b"osc7501 id=task/1;state=blocked;kind=permission;message=Need approval\r".to_vec(),
    ))
    .unwrap();

    // Terminal 2 emits an independent status update.
    c2.request(ClientRequest::Input(
        b"osc7501 state=done;app=agent-two;title=Finished\r".to_vec(),
    ))
    .unwrap();

    let collect_latest_status = |client: &mut PushClient, expected_records: usize| {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut latest = None;
        while Instant::now() < deadline {
            if let Some(ref snap) = latest
                && snap_len(snap) >= expected_records
            {
                return snap.clone();
            }
            match client.next(Duration::from_millis(30)).unwrap() {
                Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
                Some(PushNotice::Event(ev)) => {
                    client.acknowledge_event(ev.cursor).unwrap();
                    if let Change::ProgramStatus(snap) = ev.change {
                        latest = Some(snap);
                    }
                }
                _ => {}
            }
        }
        panic!("timed out waiting for OSC 7501 ProgramStatus snapshot");
    };
    fn snap_len(s: &lyrel_wire::push::ProgramStatusSnapshot) -> usize {
        s.records.len()
    }

    let snap1 = collect_latest_status(&mut c1, 2);
    assert_eq!(snap1.records.len(), 2);
    let root1 = snap1.records.iter().find(|r| r.id.is_empty()).unwrap();
    assert_eq!(root1.state, ProgramState::Working);
    assert_eq!(root1.app.as_deref(), Some("agent-one"));
    assert_eq!(root1.progress, Some(40));
    let child1 = snap1.records.iter().find(|r| r.id == "task/1").unwrap();
    assert_eq!(child1.state, ProgramState::Blocked);
    assert_eq!(child1.kind, Some(BlockedKind::Permission));
    assert_eq!(child1.app.as_deref(), Some("agent-one"));

    let snap2 = collect_latest_status(&mut c2, 1);
    assert_eq!(snap2.records.len(), 1);
    assert_eq!(snap2.records[0].state, ProgramState::Done);
    assert_eq!(snap2.records[0].app.as_deref(), Some("agent-two"));

    let _ = c1.request(ClientRequest::Close);
    let _ = c2.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn osc133_command_lenses_match_simple_commands_and_leave_piped_or_alt_screen_raw() {
    use lyrel_wire::push::SurfaceFrame;

    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let runtime = TestRuntime::start(&state, &[]);

    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_fixture(&mut client, None);
    client
        .attach(
            terminal,
            Size {
                cols: 100,
                rows: 30,
            },
            None,
        )
        .unwrap();
    client.request(ClientRequest::TakeControl).unwrap();
    wait_for_text(&mut client, "FIXTURE_READY", Duration::from_secs(8));

    let mut lens_surfaces: Vec<(String, Value)> = Vec::new();
    let mut drain_until_cmd_done = |client: &mut PushClient, expected_marker: &str| {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut saw_marker = false;
        while Instant::now() < deadline {
            if client.text().contains(expected_marker) {
                saw_marker = true;
            }
            match client.next(Duration::from_millis(30)).unwrap() {
                Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
                Some(PushNotice::Event(ev)) => client.acknowledge_event(ev.cursor).unwrap(),
                Some(PushNotice::Surface(SurfaceFrame::Ops {
                    surface_id,
                    payload,
                    ..
                })) => {
                    if payload.get("op").and_then(Value::as_str) == Some("open")
                        && let Some(snap) = payload.get("snapshot")
                    {
                        lens_surfaces.push((surface_id, snap.clone()));
                    }
                }
                _ => {
                    if saw_marker {
                        break;
                    }
                }
            }
        }
        assert!(saw_marker, "timed out waiting for {expected_marker}");
    };

    // 1. Simple `git status` -> triggers builtin.git_status TSP flow surface AND keeps raw bytes in grid!
    client
        .request(ClientRequest::Input(
            b"osc133 git_status git status\r".to_vec(),
        ))
        .unwrap();
    drain_until_cmd_done(&mut client, "On branch main");
    assert!(
        client.text().contains("modified:   src/lib.rs"),
        "raw git status output must remain in authoritative lyrel-vt grid"
    );

    // 2. Simple `cargo test` -> triggers builtin.cargo_test TSP flow surface.
    client
        .request(ClientRequest::Input(
            b"osc133 cargo_test cargo test\r".to_vec(),
        ))
        .unwrap();
    drain_until_cmd_done(&mut client, "2 passed");

    // 3. Simple JSON emitter -> triggers builtin.json TSP flow surface.
    client
        .request(ClientRequest::Input(
            b"osc133 json cat health.json\r".to_vec(),
        ))
        .unwrap();
    drain_until_cmd_done(&mut client, "healthy");

    // 4. Piped, chained, redirected, and alt-screen mid-command -> MUST NOT create lenses!
    let count_before_rejected = lens_surfaces.len();
    for cmd in [
        b"osc133 git_status git status | head -n 5\r".as_slice(),
        b"osc133 cargo_test cargo test && echo ok\r".as_slice(),
        b"osc133 json cat health.json > out.json\r".as_slice(),
        b"osc133 alt_screen_mid git status\r".as_slice(),
    ] {
        client.request(ClientRequest::Input(cmd.to_vec())).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        while let Some(notice) = client.next(Duration::from_millis(20)).unwrap() {
            match notice {
                PushNotice::Display { .. } => client.acknowledge_display().unwrap(),
                PushNotice::Event(ev) => client.acknowledge_event(ev.cursor).unwrap(),
                PushNotice::Surface(SurfaceFrame::Ops {
                    surface_id,
                    payload,
                    ..
                }) => {
                    if payload.get("op").and_then(Value::as_str) == Some("open")
                        && let Some(snap) = payload.get("snapshot")
                    {
                        lens_surfaces.push((surface_id, snap.clone()));
                    }
                }
                _ => {}
            }
        }
    }

    assert_eq!(
        count_before_rejected, 3,
        "expected exactly 3 built-in lens surfaces (git_status, cargo_test, json), got: {lens_surfaces:?}"
    );
    assert_eq!(
        lens_surfaces.len(),
        3,
        "piped, chained, redirected, and mid-command alt-screen commands must NOT trigger lenses"
    );

    let lens_ids: Vec<&str> = lens_surfaces
        .iter()
        .filter_map(|(_, snap)| snap["lens_id"].as_str())
        .collect();
    assert_eq!(
        lens_ids,
        vec!["builtin.git_status", "builtin.cargo_test", "builtin.json"]
    );
    for (_, snap) in &lens_surfaces {
        assert_eq!(snap["mode"], "flow");
        assert!(snap["fold_start"].as_u64().is_some());
        assert!(snap["fold_end"].as_u64().is_some());
        assert!(snap["fold_end"].as_u64().unwrap() >= snap["fold_start"].as_u64().unwrap());
    }

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}
