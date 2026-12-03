//! Automated #575 Joint Handoff 1, 2, and 3 integration tests verifying that
//! Spec #544 capabilities compose cleanly across real daemon, PTY, and
//! protocol boundaries.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::core::machine::PaneSeed;
use lyrel_core::daemon::control::{ControlClient, ControlHello, ControlRequest, ReplyOk};
use lyrel_core::daemon::protocol::{
    CatchUpPayload, ClientMsg, DaemonMsg, FEATURE_MULTI_CLIENT, FEATURE_VIEWPORT_ATTACH,
    RestoreFrom, ShellSpec, ViewportCheckpoint, WinSize, negotiate_pane,
};
use lyrel_core::daemon::transport::{self, Stream};
use lyrel_core::host::transfer::{BatchTransferSummary, FileTransferResult, TransferOutcome};

const READY_WITHIN: Duration = Duration::from_secs(30);
const STREAM_WITHIN: Duration = Duration::from_secs(30);

struct DaemonInstance {
    dir: tempfile::TempDir,
    child: Child,
}

impl DaemonInstance {
    fn start(extra_env: &[(&str, &str)]) -> Self {
        let dir = tempfile::TempDir::new().unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-server"));
        cmd.arg("--daemon")
            .arg("--config-dir")
            .arg(dir.path())
            .env("LYREL_DATA_DIR", dir.path())
            .env("LYREL_CONTROL_SOCK", dir.path().join("control.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for &(k, v) in extra_env {
            cmd.env(k, v);
        }
        let child = cmd.spawn().expect("spawn lyrel-server --daemon");
        let inst = Self { dir, child };
        let deadline = Instant::now() + READY_WITHIN;
        while Instant::now() < deadline {
            if let Ok(mut stream) = transport::connect_endpoint_at(&inst.endpoint()) {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                if negotiate_pane(&mut stream).is_ok() {
                    return inst;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("lyrel-server daemon did not become ready within {READY_WITHIN:?}");
    }

    fn endpoint(&self) -> PathBuf {
        #[cfg(unix)]
        let name = "daemon.sock";
        #[cfg(windows)]
        let name = "daemon.port";
        self.dir.path().join(name)
    }

    fn control_endpoint(&self) -> PathBuf {
        #[cfg(unix)]
        let name = "control.sock";
        #[cfg(windows)]
        let name = "control.port";
        self.dir.path().join(name)
    }

    fn connect(&self) -> Stream {
        let stream = transport::connect_endpoint_at(&self.endpoint()).expect("connect to daemon");
        stream
            .set_read_timeout(Some(STREAM_WITHIN))
            .expect("set read timeout");
        stream
    }

    fn connect_control(&self) -> ControlClient {
        let deadline = Instant::now() + READY_WITHIN;
        let stream = loop {
            #[cfg(unix)]
            let attempt = std::os::unix::net::UnixStream::connect(self.control_endpoint());
            #[cfg(windows)]
            let attempt = transport::connect_endpoint_at(&self.control_endpoint());
            match attempt {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => panic!("failed to connect control endpoint: {e}"),
            }
        };
        let reader = stream.try_clone().expect("clone control reader");
        let hello = ControlHello::host_rpc("joint-handoffs", "joint-handoffs");
        ControlClient::connect(reader, stream, &hello, Box::new(|_| {}))
            .expect("handshake ControlClient")
    }
}

impl Drop for DaemonInstance {
    fn drop(&mut self) {
        if let Ok(mut stream) = transport::connect_endpoint_at(&self.endpoint()) {
            let _ = ClientMsg::Shutdown.encode(&mut stream);
            let _ = stream.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ws() -> WinSize {
    WinSize {
        cols: 80,
        rows: 24,
        cell_w: 8,
        cell_h: 16,
    }
}

fn interactive_shell() -> ShellSpec {
    ShellSpec {
        program: if cfg!(windows) {
            "cmd.exe".into()
        } else {
            "/bin/sh".into()
        },
        args: Vec::new(),
        args_are_lyrel_defaults: false,
    }
}

fn send_cmd(stream: &mut Stream, cmd: &str) {
    let line = format!("{cmd}\r\n");
    ClientMsg::Input(line.into_bytes()).encode(stream).unwrap();
    stream.flush().unwrap();
}

fn read_until_text(stream: &mut Stream, needle: &str, timeout: Duration) -> (String, u64) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut last_seq = 0u64;
    while Instant::now() < deadline {
        match DaemonMsg::read(stream) {
            Ok(DaemonMsg::OutputSeq { seq, bytes }) => {
                assert!(
                    seq >= last_seq,
                    "sequence must be monotonic: prev={last_seq}, got={seq}"
                );
                last_seq = seq;
                buf.extend_from_slice(&bytes);
                let text = String::from_utf8_lossy(&buf);
                if text.contains(needle) {
                    return (text.into_owned(), last_seq);
                }
            }
            Ok(DaemonMsg::Output(bytes)) | Ok(DaemonMsg::Snapshot(bytes)) => {
                buf.extend_from_slice(&bytes);
                let text = String::from_utf8_lossy(&buf);
                if text.contains(needle) {
                    return (text.into_owned(), last_seq);
                }
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => panic!(
                "stream read failed while waiting for {needle:?}: {e}; seen so far: {:?}",
                String::from_utf8_lossy(&buf)
            ),
        }
    }
    panic!(
        "timed out waiting for {needle:?}; seen so far: {:?}",
        String::from_utf8_lossy(&buf)
    );
}

/// Joint Handoff 1 (#575): Remote drag-and-drop (#571) and `lyrel cp` (#572)
/// share the unified `TransferOutcome` / `BatchTransferSummary` contract for
/// completed, failed, and ambiguous-commit (`ResultUnknown`) outcomes.
#[test]
fn joint_handoff_1_transfer_outcomes_consistent_across_drop_and_cp() {
    // Completed batch: every item is Completed, needs no verification, and
    // serializes the stable snake_case wire label.
    let completed = BatchTransferSummary::new(vec![
        FileTransferResult::completed(
            "local/a.txt",
            Some("/remote/a.txt".into()),
            128,
            Some("sha256:aaa".into()),
            Some("etag-a".into()),
        ),
        FileTransferResult::completed(
            "local/b.txt",
            Some("/remote/b.txt".into()),
            256,
            Some("sha256:bbb".into()),
            Some("etag-b".into()),
        ),
    ]);
    assert!(completed.all_completed());
    assert_eq!(
        completed.files.iter().filter(|f| f.is_completed()).count(),
        2
    );
    assert!(completed.files.iter().all(|f| f.outcome.is_completed()));
    assert!(
        completed
            .files
            .iter()
            .all(|f| !f.outcome.needs_verification())
    );
    assert_eq!(TransferOutcome::Completed.as_str(), "completed");

    // Failed batch: failed item is never treated as completed.
    let failed = BatchTransferSummary::new(vec![
        FileTransferResult::completed("local/a.txt", Some("/remote/a.txt".into()), 128, None, None),
        FileTransferResult::with_outcome(
            "local/b.txt",
            Some("/remote/b.txt".into()),
            TransferOutcome::Failed,
            0,
            Some("permission denied".into()),
        ),
    ]);
    assert!(!failed.all_completed());
    assert_eq!(failed.files.iter().filter(|f| f.is_completed()).count(), 1);
    assert!(!failed.files[1].outcome.is_completed());
    assert!(!failed.files[1].outcome.needs_verification());
    assert_eq!(TransferOutcome::Failed.as_str(), "failed");

    // Ambiguous commit (link drop during atomic replace): ResultUnknown never
    // collapses into success and explicitly flags needs_verification().
    let unknown_outcome = TransferOutcome::ResultUnknown;
    assert!(!unknown_outcome.is_completed());
    assert!(unknown_outcome.needs_verification());
    assert_eq!(unknown_outcome.as_str(), "result_unknown");

    let ambiguous_batch = BatchTransferSummary::new(vec![
        FileTransferResult::completed("local/a.txt", Some("/remote/a.txt".into()), 128, None, None),
        FileTransferResult::with_outcome(
            "local/c.txt",
            Some("/remote/c.txt".into()),
            unknown_outcome,
            512,
            Some("link dropped awaiting rename ack".into()),
        ),
    ]);
    assert!(!ambiguous_batch.all_completed());
    assert!(
        ambiguous_batch
            .files
            .iter()
            .any(|f| f.outcome.needs_verification())
    );

    // JSON round-trip preserves exact snake_case outcome tags for both CLI JSON
    // output and GUI delivery/fallback consumers.
    let json = serde_json::to_string(&ambiguous_batch).expect("serialize summary");
    assert!(json.contains("\"completed\""));
    assert!(json.contains("\"result_unknown\""));
    let roundtrip: BatchTransferSummary = serde_json::from_str(&json).expect("deserialize summary");
    assert_eq!(roundtrip, ambiguous_batch);
}

/// Joint Handoff 2 (#575): Idle pane reclamation (#568, original process stays
/// alive) and explicit two-phase tab hibernation (#545, new shell restores
/// history) operate together on a real `lyrel-server` + PTY without
/// interference.
#[test]
fn joint_handoff_2_idle_reclamation_and_two_phase_hibernation_coexist() {
    let daemon = DaemonInstance::start(&[("LYREL_IDLE_RECLAIM_MS", "200")]);
    let control = daemon.connect_control();

    let ReplyOk::WorkspaceTree(ws_tree) = control
        .call(ControlRequest::WorkspaceCreate {
            name: Some("jh2-ws".into()),
            workspace: None,
        })
        .expect("create workspace")
    else {
        panic!("expected WorkspaceTree");
    };

    // Spawn Pane A (stays alive across idle reclamation) and Pane B (will be
    // explicitly hibernated via two-phase tab hibernation).
    let spawn_pane = || -> (u64, Stream) {
        let mut s = daemon.connect();
        let _ = negotiate_pane(&mut s).expect("negotiate");
        ClientMsg::Spawn {
            cwd: None,
            size: ws(),
            shell: Some(interactive_shell()),
            owner: None,
            workspace: None,
            restore: None,
            allow_remote_clipboard_write: false,
            await_claim: false,
        }
        .encode(&mut s)
        .unwrap();
        s.flush().unwrap();
        loop {
            match DaemonMsg::read(&mut s).unwrap() {
                DaemonMsg::Spawned { pane_id } => return (pane_id, s),
                DaemonMsg::Error(e) => panic!("spawn failed: {e}"),
                _ => {}
            }
        }
    };

    let (pane_a, mut stream_a) = spawn_pane();
    let (pane_b, mut stream_b) = spawn_pane();

    let ReplyOk::TabTree(_tab_a) = control
        .call(ControlRequest::TabCreate {
            workspace: ws_tree.id,
            at: None,
            pane: PaneSeed::bare(pane_a),
            tab: None,
            focus: true,
        })
        .expect("create tab A")
    else {
        panic!("expected TabTree A");
    };
    let ReplyOk::TabTree(tab_b) = control
        .call(ControlRequest::TabCreate {
            workspace: ws_tree.id,
            at: None,
            pane: PaneSeed::bare(pane_b),
            tab: None,
            focus: false,
        })
        .expect("create tab B")
    else {
        panic!("expected TabTree B");
    };

    // Establish shell-local state in Pane A so we can prove the exact same
    // shell process stays alive across idle reclamation and Tab B hibernation.
    if cfg!(windows) {
        send_cmd(&mut stream_a, "set LYREL_JH2_TOKEN=STILL_SAME_PROC");
        send_cmd(&mut stream_a, "echo JH2_A_READY_%LYREL_JH2_TOKEN%");
    } else {
        send_cmd(&mut stream_a, "export LYREL_JH2_TOKEN=STILL_SAME_PROC");
        send_cmd(&mut stream_a, "echo JH2_A_READY_$LYREL_JH2_TOKEN");
    }
    read_until_text(
        &mut stream_a,
        "JH2_A_READY_STILL_SAME_PROC",
        Duration::from_secs(15),
    );

    // Emit pre-hibernation output in Pane B.
    send_cmd(&mut stream_b, "echo lyrel_jh2_before_hibernate");
    read_until_text(
        &mut stream_b,
        "lyrel_jh2_before_hibernate",
        Duration::from_secs(15),
    );

    // Let Pane A sit idle past the 200ms idle reclamation threshold.
    std::thread::sleep(Duration::from_millis(450));

    // Hibernate Tab B via two-phase hibernation while Pane A is idle.
    drop(stream_b);
    let ReplyOk::Panes(retired) = control
        .call(ControlRequest::TabSetHibernated {
            workspace: ws_tree.id,
            tab: tab_b.id,
            hibernated: true,
        })
        .expect("hibernate tab B")
    else {
        panic!("expected retired panes");
    };
    assert_eq!(retired, vec![pane_b]);

    // Wake Pane B in a new shell and verify saved history + visual separator.
    let mut wake_stream = daemon.connect();
    let _ = negotiate_pane(&mut wake_stream).expect("negotiate wake");
    ClientMsg::Spawn {
        cwd: None,
        size: ws(),
        shell: Some(interactive_shell()),
        owner: None,
        workspace: None,
        restore: Some(RestoreFrom {
            pane_id: pane_b,
            banner: Some("── the shell below is new ──".into()),
        }),
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut wake_stream)
    .unwrap();
    wake_stream.flush().unwrap();
    let woken_id = loop {
        match DaemonMsg::read(&mut wake_stream).unwrap() {
            DaemonMsg::Spawned { pane_id } => break pane_id,
            DaemonMsg::Error(e) => panic!("wake spawn failed: {e}"),
            _ => {}
        }
    };
    assert_ne!(woken_id, pane_b, "woken pane must be a new shell process");
    let (replayed, _) = read_until_text(
        &mut wake_stream,
        "── the shell below is new ──",
        Duration::from_secs(15),
    );
    assert!(
        replayed.contains("lyrel_jh2_before_hibernate"),
        "woken pane must replay saved history before separator; got:\n{replayed}"
    );

    // Now wake Pane A with new input and prove the original shell process (and
    // its in-memory environment variable) survived both idle reclamation and
    // Tab B's hibernation/wake cycle untouched.
    if cfg!(windows) {
        send_cmd(&mut stream_a, "echo JH2_A_AFTER_%LYREL_JH2_TOKEN%");
    } else {
        send_cmd(&mut stream_a, "echo JH2_A_AFTER_$LYREL_JH2_TOKEN");
    }
    read_until_text(
        &mut stream_a,
        "JH2_A_AFTER_STILL_SAME_PROC",
        Duration::from_secs(15),
    );
}

/// Joint Handoff 3 (#575): Multi-client observer catch-up (#569) and
/// interactive viewport-first attach (#552) share the same `seq` and
/// `ViewportCheckpoint` model in one disconnect/reconnect cycle covering
/// replay, live output, and explicit control takeover on a real `lyrel-server`
/// + PTY.
#[test]
fn joint_handoff_3_observer_catchup_and_viewport_first_attach_share_sequence_model() {
    let daemon = DaemonInstance::start(&[]);

    // 1. Spawn a real PTY pane as Controller 1 with viewport-attach + multi-client.
    let mut ctrl = daemon.connect();
    let version = negotiate_pane(&mut ctrl).expect("negotiate ctrl");
    assert!(version.has_feature(FEATURE_VIEWPORT_ATTACH));
    assert!(version.has_feature(FEATURE_MULTI_CLIENT));
    ClientMsg::SubscribeViewportAttach
        .encode(&mut ctrl)
        .unwrap();
    ClientMsg::SubscribeMultiClient.encode(&mut ctrl).unwrap();
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 4 * 1024 * 1024,
        decoded_bytes: 16 * 1024 * 1024,
        offers: false,
    }
    .encode(&mut ctrl)
    .unwrap();
    ClientMsg::Spawn {
        cwd: None,
        size: ws(),
        shell: Some(interactive_shell()),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut ctrl)
    .unwrap();
    ctrl.flush().unwrap();

    let mut pane_id = None;
    let mut got_ctrl_role = false;
    let deadline = Instant::now() + STREAM_WITHIN;
    while Instant::now() < deadline && (pane_id.is_none() || !got_ctrl_role) {
        match DaemonMsg::read(&mut ctrl).unwrap() {
            DaemonMsg::Spawned { pane_id: id } => pane_id = Some(id),
            DaemonMsg::ControlRole {
                controlling: true, ..
            } => got_ctrl_role = true,
            DaemonMsg::Error(e) => panic!("spawn failed: {e}"),
            _ => {}
        }
    }
    let pane_id = pane_id.expect("Spawned received");
    assert!(got_ctrl_role);

    // Produce initial output so the daemon advances its monotonic output seq.
    send_cmd(&mut ctrl, "echo JH3_INITIAL_LINE");
    let (_, initial_seq) = read_until_text(&mut ctrl, "JH3_INITIAL_LINE", Duration::from_secs(15));
    assert!(initial_seq > 0, "sequenced output must advance seq");

    // 2. Observer attaches fresh (since_seq = None) -> receives ViewportCheckpoint
    //    on the same seq timeline and ControlRole(false).
    let open_observer =
        |since_seq: Option<u64>| -> (Stream, Option<ViewportCheckpoint>, Option<CatchUpPayload>) {
            let mut s = daemon.connect();
            let v = negotiate_pane(&mut s).expect("negotiate observer");
            assert!(v.has_feature(FEATURE_VIEWPORT_ATTACH));
            assert!(v.has_feature(FEATURE_MULTI_CLIENT));
            ClientMsg::SubscribeViewportAttach.encode(&mut s).unwrap();
            ClientMsg::SubscribeMultiClient.encode(&mut s).unwrap();
            ClientMsg::GraphicsCapacity {
                encoded_bytes: 4 * 1024 * 1024,
                decoded_bytes: 16 * 1024 * 1024,
                offers: false,
            }
            .encode(&mut s)
            .unwrap();
            ClientMsg::ObserveSince {
                pane_id,
                size: ws(),
                since_seq,
                ticket: None,
            }
            .encode(&mut s)
            .unwrap();
            s.flush().unwrap();

            let mut cp = None;
            let mut cu = None;
            let mut got_role = false;
            let deadline = Instant::now() + STREAM_WITHIN;
            while Instant::now() < deadline && ((cp.is_none() && cu.is_none()) || !got_role) {
                match DaemonMsg::read(&mut s).unwrap() {
                    DaemonMsg::ViewportCheckpoint(c) => cp = Some(c),
                    DaemonMsg::CatchUp(c) => cu = Some(c),
                    DaemonMsg::ControlRole {
                        controlling: false, ..
                    } => got_role = true,
                    DaemonMsg::Error(e) => panic!("observer attach failed: {e}"),
                    _ => {}
                }
            }
            assert!(got_role, "observer must start read-only");
            (s, cp, cu)
        };

    let (mut obs, cp, _) = open_observer(None);
    let checkpoint = cp.expect("fresh observer must receive ViewportCheckpoint");
    assert!(
        checkpoint.checkpoint_seq >= initial_seq,
        "checkpoint seq {} must be >= controller seq {}",
        checkpoint.checkpoint_seq,
        initial_seq
    );

    // 3. Live output is delivered with monotonic seq to both controller and observer.
    send_cmd(&mut ctrl, "echo JH3_LIVE_SHARED");
    let (_, ctrl_live_seq) = read_until_text(&mut ctrl, "JH3_LIVE_SHARED", Duration::from_secs(15));
    let (_, obs_live_seq) = read_until_text(&mut obs, "JH3_LIVE_SHARED", Duration::from_secs(15));
    assert!(obs_live_seq >= checkpoint.checkpoint_seq);
    assert_eq!(
        obs_live_seq, ctrl_live_seq,
        "observer and controller must observe the same sequence number"
    );

    // 4. Observer disconnects while controller emits missed output, then
    //    reconnects with ObserveSince(obs_live_seq) and catches up seamlessly.
    drop(obs);
    send_cmd(&mut ctrl, "echo JH3_MISSED_WHILE_OFFLINE");
    let (_, after_offline_seq) = read_until_text(
        &mut ctrl,
        "JH3_MISSED_WHILE_OFFLINE",
        Duration::from_secs(15),
    );
    assert!(after_offline_seq > obs_live_seq);

    let (mut obs2, cp2, cu2) = open_observer(Some(obs_live_seq));
    let catchup_text = if let Some(cu) = cu2 {
        assert!(
            cu.to_seq >= after_offline_seq,
            "catch-up to_seq {} must cover offline output {}",
            cu.to_seq,
            after_offline_seq
        );
        let mut combined = Vec::new();
        for seg in &cu.segments {
            combined.extend_from_slice(&seg.bytes);
        }
        String::from_utf8_lossy(&combined).into_owned()
    } else if let Some(cp) = cp2 {
        assert!(cp.checkpoint_seq >= after_offline_seq);
        let mut combined = Vec::new();
        for seg in &cp.segments {
            combined.extend_from_slice(&seg.bytes);
        }
        String::from_utf8_lossy(&combined).into_owned()
    } else {
        panic!("expected CatchUp or ViewportCheckpoint on reconnect");
    };
    assert!(
        catchup_text.contains("JH3_MISSED_WHILE_OFFLINE"),
        "reconnected observer must catch up missed output; got:\n{catchup_text}"
    );

    // 5. Observer explicitly takes control; old controller is demoted and new
    //    controller drives live PTY output observed by both.
    ClientMsg::TakeControl {
        allow_remote_clipboard_write: false,
    }
    .encode(&mut obs2)
    .unwrap();
    obs2.flush().unwrap();

    let wait_role = |s: &mut Stream, expected: bool| {
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            match DaemonMsg::read(s) {
                Ok(DaemonMsg::ControlRole { controlling, .. }) if controlling == expected => return,
                Ok(_) => {}
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => panic!("failed waiting for ControlRole({expected}): {e}"),
            }
        }
        panic!("timed out waiting for ControlRole({expected})");
    };
    wait_role(&mut obs2, true);
    wait_role(&mut ctrl, false);

    send_cmd(&mut obs2, "echo JH3_AFTER_TAKEOVER");
    read_until_text(&mut obs2, "JH3_AFTER_TAKEOVER", Duration::from_secs(15));
    read_until_text(&mut ctrl, "JH3_AFTER_TAKEOVER", Duration::from_secs(15));
}
