use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{PushClient, PushNotice};
use lyrel_transport::Endpoint;
use lyrel_wire::frame::decode_payload;
use lyrel_wire::push::{
    CONTROL, Change, Command as PushCommand, Control, SURFACE, SurfaceFrame, VERSION, VERSION_V3,
    WORKSPACE_EVENTS, WorkspaceEvent,
};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size, WriteOutcome};
use lyrel_wire::workspace::{
    Axis, Block, ReceiptOutcome, UnknownBlock, WorkspaceMutation, WorkspaceOp,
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
        .prefix("lyrel-v4-test-")
        .tempdir()
        .unwrap();
    let root = sandbox.path().join("next-state");
    FixtureState {
        _sandbox: sandbox,
        root,
    }
}

#[test]
fn v4_hello_capabilities_unknown_command_error_and_v3_coexistence() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("local-v4-host"));

    // 1. Default PushClient negotiates v4 and completes Hello { capabilities } handshake.
    let v4 = PushClient::connect(state.path()).unwrap();
    assert_eq!(v4.protocol_version(), VERSION);
    let caps = v4.server_capabilities();
    assert!(caps.iter().any(|c| c == "v4"), "missing v4 cap: {caps:?}");
    assert!(
        caps.iter().any(|c| c == "v3-fallback"),
        "missing v3-fallback cap: {caps:?}"
    );
    assert!(
        caps.iter().any(|c| c == "workspace-events"),
        "missing workspace-events cap: {caps:?}"
    );
    assert!(
        caps.iter().any(|c| c == "geometry-rev-pointer"),
        "missing geometry-rev-pointer cap: {caps:?}"
    );

    // 2. Sending an unrecognized command on a raw v4 Mux returns structured Control::Error
    //    WITHOUT tearing down the connection.
    let endpoint = Endpoint::push_runtime(state.path()).unwrap();
    let mut raw_v4 = endpoint.connect_push().unwrap();
    assert_eq!(raw_v4.version(), VERSION);
    raw_v4.read_timeout(Duration::from_secs(3)).unwrap();

    // Explicit Hello handshake on raw v4 connection.
    raw_v4
        .send(
            CONTROL,
            &PushCommand::Hello {
                capabilities: vec!["v4".into(), "workspace-events".into()],
            },
        )
        .unwrap();
    let hello_reply = loop {
        if let Some((ch, bytes)) = raw_v4.receive().unwrap() {
            assert_eq!(ch, CONTROL);
            break decode_payload::<Control>(bytes).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    match hello_reply {
        Control::Hello {
            protocol_version,
            capabilities,
        } => {
            assert_eq!(protocol_version, VERSION);
            assert!(capabilities.iter().any(|c| c == "v4"));
        }
        other => panic!("expected Control::Hello, got {other:?}"),
    }

    // Send unknown command variant JSON on CONTROL.
    raw_v4
        .send(
            CONTROL,
            &serde_json::json!({ "FutureUnknownCommand": { "foo": 42 } }),
        )
        .unwrap();
    let err_reply = loop {
        if let Some((ch, bytes)) = raw_v4.receive().unwrap() {
            assert_eq!(ch, CONTROL);
            break decode_payload::<Control>(bytes).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    match err_reply {
        Control::Error { code, message } => {
            assert_eq!(code, "UnknownCommand");
            assert!(!message.is_empty());
        }
        other => panic!("expected structured Control::Error, got {other:?}"),
    }

    // Connection MUST still be alive after unknown command!
    raw_v4.send(CONTROL, &PushCommand::ApiList).unwrap();
    let api_reply = loop {
        if let Some((ch, bytes)) = raw_v4.receive().unwrap() {
            assert_eq!(ch, CONTROL);
            break decode_payload::<Control>(bytes).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(
        matches!(api_reply, Control::ApiList(catalog) if catalog.protocol_version == VERSION),
        "expected ApiList after unknown command error"
    );

    // 3. v3 client coexists cleanly on v4 runtime, can still use SURFACE, cannot use WORKSPACE_EVENTS.
    let mut v3 = PushClient::connect_v3(state.path()).unwrap();
    assert_eq!(v3.protocol_version(), VERSION_V3);
    assert!(v3.server_capabilities().is_empty());
    v3.send_surface(&SurfaceFrame::PaintAck {
        surface_id: "surf-v3".into(),
        seq: 1,
    })
    .unwrap();
    let v3_catalog = v3.api_list().unwrap();
    assert_eq!(v3_catalog.protocol_version, VERSION_V3);

    // Raw v3 connection cannot send on WORKSPACE_EVENTS = 5.
    let mut raw_v3 = endpoint.connect_push_version(VERSION_V3).unwrap();
    assert_eq!(raw_v3.version(), VERSION_V3);
    assert!(
        raw_v3
            .send(
                WORKSPACE_EVENTS,
                &serde_json::json!({ "kind": "layout_updated" })
            )
            .is_err()
    );
    // Raw v3 connection CAN still send on SURFACE = 4.
    raw_v3
        .send(
            SURFACE,
            &SurfaceFrame::PaintAck {
                surface_id: "surf-v3-raw".into(),
                seq: 2,
            },
        )
        .unwrap();

    drop(raw_v3);
    drop(raw_v4);
    drop(v3);
    drop(v4);
    runtime.shutdown(state.path());
}

fn echo_command() -> Vec<String> {
    #[cfg(unix)]
    return [
        "/bin/sh",
        "-c",
        r#"printf 'ready:%s\n' "$$"; while IFS= read -r line; do printf 'echo:%s\n' "$line"; done"#,
    ]
    .map(str::to_owned)
    .to_vec();
    #[cfg(windows)]
    return [
        "pwsh.exe",
        "-NoLogo",
        "-NoProfile",
        "-Command",
        r#"[Console]::WriteLine("ready:$PID"); while ($null -ne ($line = [Console]::ReadLine())) { [Console]::WriteLine(('echo:{0}' -f $line)) }"#,
    ]
    .map(str::to_owned)
    .to_vec();
}

#[test]
fn v4_workspace_event_stream_works_without_terminals_and_preserves_terminal_event_continuity() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("local-ws-stream-host"));

    let workspace_id = Uuid::new_v4();
    let block_code = Uuid::new_v4();
    let block_diff = Uuid::new_v4();

    // 1. Zero-terminal workspace subscription: `sub` is NOT attached to any terminal.
    let mut sub = PushClient::connect(state.path()).unwrap();
    let initial = sub.subscribe_workspace(workspace_id).unwrap();
    assert_eq!(initial.workspace_id, workspace_id);
    assert_eq!(initial.layout_rev, 0);
    assert!(initial.blocks.is_empty());

    let mut writer = PushClient::connect(state.path()).unwrap();
    let r1 = writer
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_code,
                block: Block::Unknown(UnknownBlock {
                    kind: "core.code".into(),
                    raw_payload: r#"{"path":"src/lib.rs"}"#.into(),
                }),
                axis: Axis::Horizontal,
                first: true,
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);
    assert_eq!(r1.layout_rev, 1);

    // Wait for live push of rev 1 on the zero-terminal subscriber.
    let deadline = Instant::now() + Duration::from_secs(5);
    let rev1 = loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for workspace rev 1"
        );
        if let Some(PushNotice::WorkspaceEvent(WorkspaceEvent::LayoutUpdated { layout })) =
            sub.next(Duration::from_millis(50)).unwrap()
        {
            break layout;
        }
    };
    assert_eq!(rev1.workspace_id, workspace_id);
    assert_eq!(rev1.layout_rev, 1);
    assert!(rev1.blocks.contains_key(&block_code));

    // Close the block leaf -> rev 2.
    let r2 = writer
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 1,
            operation: WorkspaceOp::CloseBlockLeaf {
                block_id: block_code,
            },
        })
        .unwrap();
    assert_eq!(r2.outcome, ReceiptOutcome::Applied);
    assert_eq!(r2.layout_rev, 2);

    let deadline = Instant::now() + Duration::from_secs(5);
    let rev2 = loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for workspace rev 2"
        );
        if let Some(PushNotice::WorkspaceEvent(WorkspaceEvent::LayoutUpdated { layout })) =
            sub.next(Duration::from_millis(50)).unwrap()
        {
            break layout;
        }
    };
    assert_eq!(rev2.layout_rev, 2);
    assert!(rev2.blocks.is_empty());

    sub.unsubscribe_workspace(workspace_id).unwrap();

    // 2. Terminal-attached v4 client subscribed to workspace + v3 client on same terminal:
    //    workspace events must NOT break per-terminal EventCursor continuity or leak to v3.
    let ClientResponse::Opened(terminal) = writer
        .request(ClientRequest::Open(Launch {
            argv: echo_command(),
            cwd: None,
            size: Size { cols: 80, rows: 24 },
        }))
        .unwrap()
    else {
        panic!("expected Opened");
    };

    let mut v4_term = PushClient::connect(state.path()).unwrap();
    let v4_att = v4_term
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    let ws_snap = v4_term.subscribe_workspace(workspace_id).unwrap();
    assert_eq!(ws_snap.layout_rev, 2);

    let mut v3_term = PushClient::connect_v3(state.path()).unwrap();
    let v3_att = v3_term
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    // Mutate workspace (rev 2 -> 3) AND take control on terminal (produces Change::Controller).
    let r3 = writer
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 2,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                new_block_id: block_diff,
                block: Block::Unknown(UnknownBlock {
                    kind: "core.diff".into(),
                    raw_payload: r#"{"path":"README.md"}"#.into(),
                }),
                axis: Axis::Vertical,
                first: true,
            },
        })
        .unwrap();
    assert_eq!(r3.layout_rev, 3);

    v4_term.request(ClientRequest::TakeControl).unwrap();

    // v4_term must observe both the workspace layout update (rev 3) and the continuous terminal event.
    let mut got_ws_rev3 = false;
    let mut got_v4_controller = false;
    let mut last_v4_seq = v4_att.cursor.sequence;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(got_ws_rev3 && got_v4_controller) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for v4 workspace+terminal events (ws={got_ws_rev3}, ctrl={got_v4_controller})"
        );
        match v4_term.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::WorkspaceEvent(WorkspaceEvent::LayoutUpdated { layout }))
                if layout.layout_rev == 3 =>
            {
                got_ws_rev3 = true;
            }
            Some(PushNotice::Event(ev)) => {
                assert_eq!(ev.cursor.sequence, last_v4_seq + 1);
                last_v4_seq = ev.cursor.sequence;
                v4_term.acknowledge_event(ev.cursor).unwrap();
                if matches!(ev.change, Change::Controller(Some(id)) if id == v4_att.client) {
                    got_v4_controller = true;
                }
            }
            Some(PushNotice::Display { .. }) => {
                let _ = v4_term.acknowledge_display();
            }
            _ => {}
        }
    }

    // v3_term must observe the continuous terminal event without any v4-only variants or gaps.
    let mut got_v3_controller = false;
    let mut last_v3_seq = v3_att.cursor.sequence;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !got_v3_controller {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for v3 controller event"
        );
        match v3_term.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Event(ev)) => {
                assert_eq!(ev.cursor.sequence, last_v3_seq + 1);
                last_v3_seq = ev.cursor.sequence;
                v3_term.acknowledge_event(ev.cursor).unwrap();
                if matches!(ev.change, Change::Controller(Some(id)) if id == v4_att.client) {
                    got_v3_controller = true;
                }
            }
            Some(PushNotice::Display { .. }) => {
                let _ = v3_term.acknowledge_display();
            }
            Some(PushNotice::WorkspaceEvent(_)) => {
                panic!("v3 client must never receive v4 WorkspaceEvent");
            }
            _ => {}
        }
    }

    drop(v3_term);
    drop(v4_term);
    drop(writer);
    drop(sub);
    runtime.shutdown(state.path());
}

fn wait_for_screen<F>(client: &mut PushClient, timeout: Duration, mut pred: F) -> u64
where
    F: FnMut(&PushClient) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if pred(client) {
            return client.screen().expect("screen present").geometry_rev;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for screen predicate; screen={:?}, text={:?}",
            client
                .screen()
                .map(|s| (s.rev, s.geometry_rev, s.controlling)),
            client.text()
        );
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                let _ = client.acknowledge_display();
            }
            Some(PushNotice::Event(ev)) => {
                let _ = client.acknowledge_event(ev.cursor);
            }
            _ => {}
        }
    }
}

#[test]
fn take_control_and_resize_increment_geometry_rev_and_drop_stale_pointer_input() {
    let state = fixture_state();
    let runtime = TestRuntime::start(state.path(), Some("local-geom-host"));

    let mut client_a = PushClient::connect(state.path()).unwrap();
    let ClientResponse::Opened(terminal) = client_a
        .request(ClientRequest::Open(Launch {
            argv: echo_command(),
            cwd: None,
            size: Size { cols: 80, rows: 24 },
        }))
        .unwrap()
    else {
        panic!("expected Opened");
    };

    client_a
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();
    let mut client_b = PushClient::connect(state.path()).unwrap();
    client_b
        .attach(terminal, Size { cols: 80, rows: 24 }, None)
        .unwrap();

    // Wait for initial frame and process ready line.
    let rev0 = wait_for_screen(&mut client_a, Duration::from_secs(8), |c| {
        c.screen().is_some() && c.text().contains("ready:")
    });
    let _ = wait_for_screen(&mut client_b, Duration::from_secs(5), |c| {
        c.screen().is_some()
    });

    // 1. Client A TakeControl atomically increments geometry_rev.
    client_a.request(ClientRequest::TakeControl).unwrap();
    let rev1 = wait_for_screen(&mut client_a, Duration::from_secs(5), |c| {
        c.screen()
            .is_some_and(|s| s.controlling && s.geometry_rev > rev0)
    });
    assert!(rev1 > rev0, "TakeControl must increment geometry_rev");

    // 2. Stale PointerInput (rev0) is silently dropped; fresh PointerInput (rev1) is delivered.
    assert_eq!(
        client_a
            .pointer_input(rev0, b"STALE_BEFORE_TAKE\r\n".to_vec())
            .unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
    assert_eq!(
        client_a
            .pointer_input(rev1, b"FRESH_AFTER_TAKE\r\n".to_vec())
            .unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
    wait_for_screen(&mut client_a, Duration::from_secs(5), |c| {
        c.text().contains("echo:FRESH_AFTER_TAKE")
    });
    assert!(
        !client_a.text().contains("STALE_BEFORE_TAKE"),
        "stale PointerInput before TakeControl must be silently dropped: {:?}",
        client_a.text()
    );

    // 3. Resize atomically increments geometry_rev.
    client_a
        .request(ClientRequest::Resize(Size {
            cols: 100,
            rows: 30,
        }))
        .unwrap();
    let rev2 = wait_for_screen(&mut client_a, Duration::from_secs(5), |c| {
        c.screen().is_some_and(|s| s.geometry_rev > rev1)
    });
    assert!(rev2 > rev1, "Resize must increment geometry_rev");

    // 4. Stale PointerInput (rev1) after Resize is silently dropped, while keyboard Input continues unblocked.
    assert_eq!(
        client_a
            .pointer_input(rev1, b"STALE_AFTER_RESIZE\r\n".to_vec())
            .unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
    assert_eq!(
        client_a
            .request(ClientRequest::Input(b"KEYBOARD_UNBLOCKED\r\n".to_vec()))
            .unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
    wait_for_screen(&mut client_a, Duration::from_secs(5), |c| {
        c.text().contains("echo:KEYBOARD_UNBLOCKED")
    });
    assert!(
        !client_a.text().contains("STALE_AFTER_RESIZE"),
        "stale PointerInput after Resize must be silently dropped: {:?}",
        client_a.text()
    );

    // 5. Client B TakeControl increments geometry_rev again; stale rev2 is dropped while rev3 succeeds.
    client_b.request(ClientRequest::TakeControl).unwrap();
    let rev3 = wait_for_screen(&mut client_b, Duration::from_secs(5), |c| {
        c.screen()
            .is_some_and(|s| s.controlling && s.geometry_rev > rev2)
    });
    assert!(
        rev3 > rev2,
        "Client B TakeControl must increment geometry_rev"
    );
    assert_eq!(
        client_b
            .pointer_input(rev2, b"STALE_AFTER_HANDOFF\r\n".to_vec())
            .unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
    assert_eq!(
        client_b
            .pointer_input(rev3, b"FRESH_AFTER_HANDOFF\r\n".to_vec())
            .unwrap(),
        ClientResponse::Written(WriteOutcome::Applied)
    );
    wait_for_screen(&mut client_b, Duration::from_secs(5), |c| {
        c.text().contains("echo:FRESH_AFTER_HANDOFF")
    });
    assert!(
        !client_b.text().contains("STALE_AFTER_HANDOFF"),
        "stale PointerInput after handoff must be silently dropped: {:?}",
        client_b.text()
    );

    drop(client_b);
    drop(client_a);
    runtime.shutdown(state.path());
}
