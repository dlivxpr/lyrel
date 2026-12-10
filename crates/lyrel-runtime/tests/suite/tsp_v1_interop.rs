//! Seam 1 end-to-end tests for M3a TSP v1 interoperability (#615).
//!
//! Spawns real `lyrel-holder` + `lyrel-runtime` + `lyrel-client` processes and
//! runs the unmodified pinned upstream `tern-sdk` (v0.2.0, MIT) demo binary.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::push::SurfaceFrame;
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size};
use serde_json::{Value, json};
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
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
        {
            return val;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for result json at {}", path.display());
}

fn spawn_demo_terminal(
    client: &mut PushClient,
    mode: &str,
    out_path: &Path,
) -> lyrel_wire::terminal::Terminal {
    let demo = demo_binary_path();
    let launch = Launch {
        argv: vec![
            demo.to_string_lossy().into_owned(),
            mode.to_owned(),
            out_path.to_string_lossy().into_owned(),
        ],
        cwd: None,
        size: Size { cols: 80, rows: 24 },
    };
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::Open(launch))
        .expect("open terminal")
    else {
        panic!("expected Opened");
    };
    terminal
}

#[test]
fn single_buffer_hello_and_da1_orders_hello_first_and_captures_pre_apc_flow_anchor() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state");
    let out = sandbox.path().join("single-buffer.json");
    let runtime = TestRuntime::start(&state, &[]);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut client, "single-buffer", &out);
    client
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    let result = wait_for_json(&out, Duration::from_secs(8));
    assert_eq!(
        result["order"],
        json!(["hello", "da1"]),
        "TSP hello reply must arrive strictly before DA1 reply; got: {result}"
    );
    assert_eq!(result["hello_term"], "lyrel");

    // Fetch the anchored `flow` surface snapshot and verify it attached to the
    // exact pre-APC logical line anchor (line 2: after PRE_LINE_0 and PRE_LINE_1,
    // NOT after POST_LINE_1 / POST_LINE_2).
    let (_, snap_bytes) = client
        .read_surface_snapshot("anchored-flow".into())
        .expect("read anchored-flow snapshot");
    let snap: Value = serde_json::from_slice(&snap_bytes).unwrap();
    assert_eq!(snap["mode"], "flow");
    assert_eq!(
        snap["anchor"].as_u64(),
        Some(2),
        "flow surface must attach to exact pre-APC logical line anchor 2, got: {snap}"
    );

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn unmodified_tern_sdk_handshake_enforces_zero_trust_kinds_and_blobs_and_falls_back_when_disabled()
{
    // Part 1: TSP enabled -> unmodified tern-sdk connects, gets zero-trust kinds, round-trips blobs.
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state-enabled");
    let out = sandbox.path().join("handshake.json");
    let runtime = TestRuntime::start(&state, &[]);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut client, "handshake", &out);
    client
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    let result = wait_for_json(&out, Duration::from_secs(8));
    assert_eq!(
        result["connected"], true,
        "tern-sdk failed to connect: {result}"
    );
    assert_eq!(result["term"], "lyrel");
    assert_eq!(result["has_web"], false, "web must not be advertised");
    assert_eq!(result["has_media"], false, "media must not be advertised");
    assert_eq!(
        result["has_ast_diff"], true,
        "lyrel.ast_diff must be advertised in M4"
    );
    assert_eq!(
        result["has_markdown"], true,
        "lyrel.markdown must be advertised in M4"
    );
    let advertised: Vec<&str> = result["kinds"]
        .as_array()
        .expect("tern-sdk hello kinds array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let expected_core: &[&str] = &[
        "col",
        "row",
        "card",
        "section",
        "rule",
        "spacer",
        "text",
        "md",
        "code",
        "diff",
        "ansi",
        "rows",
        "kv",
        "stats",
        "table",
        "badge",
        "kbd",
        "icon",
        "image",
        "list",
        "item",
        "tabs",
        "picker",
        "spinner",
        "shimmer",
        "elapsed",
        "progress",
        "meter",
        "effort",
        "editor",
        "input",
        "button",
        "status",
        "seg",
        "toast",
        "overlay",
        "tool",
        "agent",
        "checklist",
        "block",
        "buttons",
        "scroll",
        "message",
        "el",
        "lyrel.ast_diff",
        "lyrel.markdown",
    ];
    assert_eq!(
        advertised, expected_core,
        "unmodified tern-sdk must see only the narrowed natively crafted whitelist"
    );
    for uncrafted in [
        "tree",
        "json",
        "rate",
        "chart",
        "select",
        "switch",
        "slider",
        "field",
        "otp",
        "avatar",
        "avatars",
        "breadcrumb",
        "pager",
        "empty",
        "skeleton",
        "menu",
        "menubar",
        "nav",
        "split",
        "carousel",
        "attachment",
        "trace",
        "stacktrace",
        "suggestions",
        "questions",
    ] {
        assert!(
            !advertised.contains(&uncrafted),
            "uncrafted long-tail kind {uncrafted} must not be advertised"
        );
    }
    let blob_id = result["blob_id"].as_str().unwrap();
    assert_eq!(result["blobs_have"], json!([blob_id]));
    // Close terminals before shutdown so holders exit cleanly.
    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);

    // Part 2: TSP disabled -> DA1 arrives without tsp;r, unmodified tern-sdk falls back to ANSI.
    let state_off = sandbox.path().join("state-disabled");
    let out_off = sandbox.path().join("fallback.json");
    let runtime_off = TestRuntime::start(&state_off, &[("LYREL_TSP_DISABLED", "1")]);
    let mut client_off = PushClient::connect(&state_off).unwrap();
    let term_off = spawn_demo_terminal(&mut client_off, "handshake", &out_off);
    client_off
        .attach(term_off, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    let fallback = wait_for_json(&out_off, Duration::from_secs(8));
    assert_eq!(fallback["connected"], false);
    assert_eq!(fallback["fallback"], "ansi");
    runtime_off.shutdown(&state_off);
}

#[test]
fn unknown_surface_frame_emits_surface_specific_error_and_reopens_cleanly() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state-unknown-surface");
    let out = sandbox.path().join("unknown-surface.json");
    let runtime = TestRuntime::start(&state, &[]);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut client, "unknown-surface-recovery", &out);
    client
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    let result = wait_for_json(&out, Duration::from_secs(8));
    assert_eq!(
        result["error_msg"], "unknown surface lost-sf",
        "unknown-surface error event must include the surface id so programs can recover: {result}"
    );
    assert_eq!(result["reopened"], true, "program must reopen lost surface");

    let (_, snap_bytes) = client
        .read_surface_snapshot("lost-sf".into())
        .expect("read reopened surface snapshot");
    let snap: Value = serde_json::from_slice(&snap_bytes).unwrap();
    assert_eq!(snap["id"], "lost-sf");
    assert_eq!(snap["open"], true);
    assert_eq!(snap["seq"], 1);
    assert_eq!(
        snap["main"][0]["p"]["text"], "recovered-after-unknown-surface",
        "reopened surface must accept frames cleanly: {snap}"
    );

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn large_surface_snapshot_and_blob_transfer_over_16kib_bulk_without_oversize_errors() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state-large");
    let out = sandbox.path().join("large.json");
    let runtime = TestRuntime::start(&state, &[]);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut client, "large-snapshot", &out);
    client
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    let result = wait_for_json(&out, Duration::from_secs(10));
    assert_eq!(result["connected"], true, "got: {result}");
    let blob_id = result["blob_id"].as_str().unwrap().to_owned();

    // Drain surface notices: large update must arrive as SnapshotAvailable, never oversize frame error.
    let mut saw_snapshot_available = false;
    let mut seen_notices = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                let _ = client.acknowledge_display();
            }
            Some(PushNotice::Surface(frame)) => {
                if let SurfaceFrame::SnapshotAvailable {
                    ref surface_id,
                    bytes,
                    ..
                } = frame
                    && surface_id == "big-screen"
                    && bytes > 64 * 1024
                {
                    saw_snapshot_available = true;
                    break;
                }
                seen_notices.push(format!("{frame:?}"));
            }
            _ => {}
        }
    }
    let snap_res = client.read_surface_snapshot("big-screen".into());
    if !saw_snapshot_available {
        let _ = client.request(ClientRequest::Close);
        runtime.shutdown(&state);
        panic!(
            "large surface (>64 KiB) did not advertise SnapshotAvailable; seen_notices={seen_notices:?}; direct_snap_len={:?}",
            snap_res.as_ref().map(|(seq, b)| (*seq, b.len()))
        );
    }
    let (_, snap_bytes) = snap_res.expect("bulk read large surface snapshot");
    assert!(
        snap_bytes.len() > 64 * 1024,
        "expected snapshot > 64 KiB, got {} bytes",
        snap_bytes.len()
    );
    let snap: Value = serde_json::from_slice(&snap_bytes).unwrap();
    assert_eq!(snap["id"], "big-screen");
    assert_eq!(snap["mode"], "screen");

    // Fetch 96 KiB Blob over BULK = 3 (16 KiB fragments)
    let (mime, blob_bytes) = client.read_blob(blob_id).expect("bulk read 96 KiB blob");
    assert_eq!(mime.as_deref(), Some("application/octet-stream"));
    assert_eq!(blob_bytes.len(), 96 * 1024);

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn settled_flow_eviction_leaves_tombstone_at_anchor_without_corrupting_terminal_history() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state-tombstone");
    let out = sandbox.path().join("tombstone.json");
    let runtime = TestRuntime::start(&state, &[("LYREL_TSP_SETTLED_BYTES", "1024")]);
    let mut client = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut client, "tombstone", &out);
    client
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    let result = wait_for_json(&out, Duration::from_secs(8));
    assert_eq!(result["emitted"], true);

    // Pump display so terminal text is up to date.
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if let Some(PushNotice::Display { .. }) = client.next(Duration::from_millis(50)).unwrap() {
            let _ = client.acknowledge_display();
        }
        if client.text().contains("AFTER_FLOW_2") {
            break;
        }
    }
    let text = client.text();
    assert!(text.contains("BEFORE_FLOW_1"), "history corrupted: {text}");
    assert!(text.contains("BETWEEN_FLOWS"), "history corrupted: {text}");
    assert!(text.contains("AFTER_FLOW_2"), "history corrupted: {text}");

    let (_, snap1_bytes) = client
        .read_surface_snapshot("flow-1".into())
        .expect("read evicted flow-1 tombstone");
    let snap1: Value = serde_json::from_slice(&snap1_bytes).unwrap();
    assert_eq!(
        snap1["tombstone"], true,
        "flow-1 should be evicted to tombstone: {snap1}"
    );
    assert_eq!(
        snap1["anchor"], 1,
        "flow-1 logical line anchor must remain intact"
    );
    assert!(snap1["main"].as_array().is_none_or(Vec::is_empty));

    let (_, snap2_bytes) = client
        .read_surface_snapshot("flow-2".into())
        .expect("read retained flow-2");
    let snap2: Value = serde_json::from_slice(&snap2_bytes).unwrap();
    assert_eq!(snap2["tombstone"], false);
    assert_eq!(snap2["anchor"], 2);

    let _ = client.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn controller_only_interaction_events_and_c1_escaped_osc877_reach_tern_sdk() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state-events");
    let out = sandbox.path().join("events.json");
    let runtime = TestRuntime::start(&state, &[]);

    let mut controller = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut controller, "ack-and-events", &out);
    controller
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();

    let mut observer = PushClient::connect(&state).unwrap();
    observer
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    // Wait for `ack-inline` frame 1 to arrive on controller (either incremental Ops or initial SnapshotAvailable).
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < deadline {
        match controller.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                let _ = controller.acknowledge_display();
            }
            Some(PushNotice::Surface(
                SurfaceFrame::Ops {
                    surface_id, seq, ..
                }
                | SurfaceFrame::SnapshotAvailable {
                    surface_id, seq, ..
                },
            )) if surface_id == "ack-inline" && seq >= 1 => {
                ready = true;
                break;
            }
            _ => {}
        }
    }
    assert!(ready, "did not receive ack-inline frame 1");

    // 1. Read-only observer tries to submit an interactive click -> MUST be rejected/ignored!
    observer
        .send_surface_event(
            "ack-inline".into(),
            json!({
                "ev": "action",
                "id": "main.0",
                "act": "click",
                "note": "observer-should-be-blocked",
            }),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        !out.exists(),
        "read-only observer must not be able to trigger interactive TSP events"
    );

    // 2. Controller paints and sends PaintAck + interactive event containing C1 U+0085 / U+009F
    controller
        .send_surface_paint_ack("ack-inline".into(), 1)
        .unwrap();
    let c1_note = format!("ctrl{}ok{}", '\u{0085}', '\u{009f}');
    controller
        .send_surface_event(
            "ack-inline".into(),
            json!({
                "ev": "action",
                "id": "main.0",
                "act": "click",
                "note": c1_note,
            }),
        )
        .unwrap();

    let result = wait_for_json(&out, Duration::from_secs(8));
    assert_eq!(result["connected"], true);
    assert_eq!(
        result["clicked"], true,
        "controller click did not reach tern-sdk: {result}"
    );
    assert_eq!(
        result["received_c1_text"].as_str(),
        Some(c1_note.as_str()),
        "C1 codepoints must survive reverse framing (OSC 877 escaping on Windows ConPTY)"
    );

    // Close terminals before shutdown so holders exit cleanly.
    let _ = controller.request(ClientRequest::Close);
    runtime.shutdown(&state);
}

#[test]
fn ev_ack_pauses_when_detached_or_hidden_and_resumes_on_reattach_with_observer_fallback() {
    let sandbox = TempDir::new().unwrap();
    let state = sandbox.path().join("state-ack-pause");
    let out = sandbox.path().join("ack-pause.json");
    let runtime = TestRuntime::start(&state, &[]);

    let mut controller = PushClient::connect(&state).unwrap();
    let terminal = spawn_demo_terminal(&mut controller, "ack-pause", &out);
    controller
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();

    // Wait for frames 1 and 2 (credits = 2); frame 3 must be held by tern-sdk until ack arrives!
    let mut max_seq = 0u64;
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && max_seq < 2 {
        match controller.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                let _ = controller.acknowledge_display();
            }
            Some(PushNotice::Surface(
                SurfaceFrame::Ops {
                    surface_id, seq, ..
                }
                | SurfaceFrame::SnapshotAvailable {
                    surface_id, seq, ..
                },
            )) if surface_id == "pause-sf" => {
                max_seq = max_seq.max(seq);
            }
            _ => {}
        }
    }
    assert_eq!(max_seq, 2, "expected frames 1 and 2 before ack");

    // Hide controller (all windows hidden): PaintAck from hidden window must NOT emit ev: ack!
    controller.set_surface_visibility(false).unwrap();
    controller
        .send_surface_paint_ack("pause-sf".into(), 2)
        .unwrap();
    std::thread::sleep(Duration::from_millis(250));
    while let Some(notice) = controller.next(Duration::from_millis(20)).unwrap() {
        if let PushNotice::Surface(SurfaceFrame::Ops {
            surface_id, seq, ..
        }) = notice
            && surface_id == "pause-sf"
        {
            max_seq = max_seq.max(seq);
        }
    }
    assert_eq!(
        max_seq, 2,
        "ev: ack must pause when all windows are hidden/detached (frame 3 must remain blocked)"
    );

    // Attach a visible read-only observer while controller is hidden -> observer fallback emits ack!
    let mut observer = PushClient::connect(&state).unwrap();
    observer
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    observer
        .send_surface_paint_ack("pause-sf".into(), 2)
        .unwrap();

    // Frame 3 should now flush from tern-sdk!
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && max_seq < 3 {
        match controller.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                let _ = controller.acknowledge_display();
            }
            Some(PushNotice::Surface(
                SurfaceFrame::Ops {
                    surface_id, seq, ..
                }
                | SurfaceFrame::SnapshotAvailable {
                    surface_id, seq, ..
                },
            )) if surface_id == "pause-sf" => {
                max_seq = max_seq.max(seq);
            }
            _ => {}
        }
    }
    assert_eq!(
        max_seq, 3,
        "visible observer fallback PaintAck must resume ev: ack and release frame 3"
    );

    std::fs::write(out.with_extension("done"), b"ok").unwrap();
    let result = wait_for_json(&out, Duration::from_secs(5));
    assert_eq!(result["connected"], true);

    let _ = controller.request(ClientRequest::Close);
    runtime.shutdown(&state);
}
