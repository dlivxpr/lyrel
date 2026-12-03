//! Real daemon + PTY integration tests for multi-client read-only observation,
//! explicit takeover, bounded sequence catch-up with full-checkpoint fallback,
//! and batched attach tickets (#569).

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::daemon::control::{ControlClient, ControlHello, feature};
use lyrel_core::daemon::protocol::{
    CatchUpPayload, ClientMsg, DaemonMsg, FEATURE_MULTI_CLIENT, FEATURE_VIEWPORT_ATTACH,
    ViewportCheckpoint, WinSize, negotiate_pane,
};
use lyrel_core::daemon::transport::{self, Stream};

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
        let hello = ControlHello::host_rpc("test-client-token", "test-host");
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

fn ws(cols: u16, rows: u16) -> WinSize {
    WinSize {
        cols,
        rows,
        cell_w: 8,
        cell_h: 16,
    }
}

fn spawn_multi_client_controller(daemon: &DaemonInstance, size: WinSize) -> (u64, Stream) {
    let mut stream = daemon.connect();
    let version = negotiate_pane(&mut stream).expect("negotiate");
    assert!(version.has_feature(FEATURE_VIEWPORT_ATTACH));
    assert!(version.has_feature(FEATURE_MULTI_CLIENT));
    ClientMsg::SubscribeViewportAttach
        .encode(&mut stream)
        .unwrap();
    ClientMsg::SubscribeMultiClient.encode(&mut stream).unwrap();
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 4 * 1024 * 1024,
        decoded_bytes: 16 * 1024 * 1024,
        offers: false,
    }
    .encode(&mut stream)
    .unwrap();
    let shell = lyrel_core::daemon::protocol::ShellSpec {
        program: if cfg!(windows) {
            "cmd.exe".into()
        } else {
            "/bin/sh".into()
        },
        args: Vec::new(),
        args_are_lyrel_defaults: false,
    };
    ClientMsg::Spawn {
        cwd: None,
        size,
        shell: Some(shell),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut stream)
    .unwrap();
    stream.flush().unwrap();

    let mut pane_id = None;
    let mut got_role = false;
    let deadline = Instant::now() + STREAM_WITHIN;
    while Instant::now() < deadline && (pane_id.is_none() || !got_role) {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Spawned { pane_id: id } => pane_id = Some(id),
            DaemonMsg::ControlRole {
                controlling: true, ..
            } => got_role = true,
            DaemonMsg::Error(e) => panic!("spawn failed: {e}"),
            _ => {}
        }
    }
    let pane_id = pane_id.expect("Spawned received");
    assert!(
        got_role,
        "multi-client controller must receive ControlRole(true)"
    );
    (pane_id, stream)
}

enum ObserveInitial {
    Checkpoint(ViewportCheckpoint),
    CatchUp(CatchUpPayload),
}

fn open_observer(
    daemon: &DaemonInstance,
    pane_id: u64,
    size: WinSize,
    since_seq: Option<u64>,
    ticket: Option<String>,
) -> (Stream, ObserveInitial) {
    let mut stream = daemon.connect();
    let version = negotiate_pane(&mut stream).expect("negotiate observer");
    assert!(version.has_feature(FEATURE_MULTI_CLIENT));
    ClientMsg::SubscribeViewportAttach
        .encode(&mut stream)
        .unwrap();
    ClientMsg::SubscribeMultiClient.encode(&mut stream).unwrap();
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 4 * 1024 * 1024,
        decoded_bytes: 16 * 1024 * 1024,
        offers: false,
    }
    .encode(&mut stream)
    .unwrap();
    ClientMsg::ObserveSince {
        pane_id,
        size,
        since_seq,
        ticket,
    }
    .encode(&mut stream)
    .unwrap();
    stream.flush().unwrap();

    let mut initial = None;
    let mut got_role = false;
    let deadline = Instant::now() + STREAM_WITHIN;
    while Instant::now() < deadline && (initial.is_none() || !got_role) {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::ViewportCheckpoint(cp) => initial = Some(ObserveInitial::Checkpoint(cp)),
            DaemonMsg::CatchUp(cu) => initial = Some(ObserveInitial::CatchUp(cu)),
            DaemonMsg::ControlRole {
                controlling: false, ..
            } => got_role = true,
            DaemonMsg::Error(e) => panic!("observer attach failed: {e}"),
            _ => {}
        }
    }
    assert!(got_role, "observer must receive ControlRole(false)");
    (stream, initial.expect("initial checkpoint or catch-up"))
}

fn send_cmd(stream: &mut Stream, cmd: &str) {
    let line = format!("{cmd}\r\n");
    ClientMsg::Input(line.into_bytes()).encode(stream).unwrap();
    stream.flush().unwrap();
}

fn read_output_until(stream: &mut Stream, needle: &str, timeout: Duration) -> (String, u64) {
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
            Ok(DaemonMsg::Output(bytes)) => {
                buf.extend_from_slice(&bytes);
                let text = String::from_utf8_lossy(&buf);
                if text.contains(needle) {
                    return (text.into_owned(), last_seq);
                }
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => panic!("stream read failed waiting for {needle:?}: {e}"),
        }
    }
    panic!(
        "did not observe {needle:?} within {timeout:?}; saw {:?}",
        String::from_utf8_lossy(&buf)
    );
}

fn expect_error(stream: &mut Stream, timeout: Duration) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match DaemonMsg::read(stream) {
            Ok(DaemonMsg::Error(msg)) => return msg,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => panic!("stream ended while expecting Error: {e}"),
        }
    }
    panic!("did not receive DaemonMsg::Error within {timeout:?}");
}

fn pane_size(daemon: &DaemonInstance, pane_id: u64) -> WinSize {
    let control = daemon.connect_control();
    let (tickets, _) = control
        .request_attach_tickets(vec![pane_id])
        .expect("query pane ticket for size");
    tickets
        .into_iter()
        .next()
        .and_then(|t| t.size)
        .expect("pane size present")
}

#[test]
fn multi_client_observers_do_not_disrupt_controller_or_pty_size() {
    let daemon = DaemonInstance::start(&[("LYREL_OBSERVER_BUDGET_BYTES", "8192")]);
    let (pane_id, mut ctrl) = spawn_multi_client_controller(&daemon, ws(80, 24));
    send_cmd(&mut ctrl, "echo CTRL-READY-569");
    read_output_until(&mut ctrl, "CTRL-READY-569", Duration::from_secs(15));

    // Attach two observers with different local viewport sizes.
    let (mut obs1, _) = open_observer(&daemon, pane_id, ws(120, 40), None, None);
    let (obs2_slow, _) = open_observer(&daemon, pane_id, ws(60, 18), None, None);

    // Observer 1 attempts Resize and Input: both must be refused and PTY stays 80x24.
    ClientMsg::Resize(ws(120, 40)).encode(&mut obs1).unwrap();
    obs1.flush().unwrap();
    let err = expect_error(&mut obs1, Duration::from_secs(5));
    assert!(err.contains("read-only"), "unexpected resize error: {err}");
    assert_eq!(pane_size(&daemon, pane_id).cols, 80);
    assert_eq!(pane_size(&daemon, pane_id).rows, 24);

    ClientMsg::Input(b"echo OBS1-INJECTED\r\n".to_vec())
        .encode(&mut obs1)
        .unwrap();
    obs1.flush().unwrap();
    let err = expect_error(&mut obs1, Duration::from_secs(5));
    assert!(err.contains("read-only"), "unexpected input error: {err}");

    // Observer 2 never reads (slow reader), while controller produces >16 KiB
    // (exceeding obs2's 8 KiB budget). Controller input/output stays uninterrupted.
    let burst_cmd = if cfg!(windows) {
        "for /L %i in (1,1,200) do @echo SLOW-OBS-BURST-LINE-012345678901234567890123456789-%i"
    } else {
        "i=1; while [ $i -le 200 ]; do echo SLOW-OBS-BURST-LINE-012345678901234567890123456789-$i; i=$((i+1)); done"
    };
    send_cmd(&mut ctrl, burst_cmd);
    send_cmd(&mut ctrl, "echo CTRL-AFTER-SLOW-OBS");
    let (text, _) = read_output_until(&mut ctrl, "CTRL-AFTER-SLOW-OBS", Duration::from_secs(20));
    assert!(!text.contains("OBS1-INJECTED"));

    // Observer 1 disconnects; controller still unaffected and PTY still 80x24.
    let _ = ClientMsg::Detach.encode(&mut obs1);
    drop(obs1);
    drop(obs2_slow);

    send_cmd(&mut ctrl, "echo CTRL-STILL-ALIVE-569");
    read_output_until(&mut ctrl, "CTRL-STILL-ALIVE-569", Duration::from_secs(15));
    assert_eq!(pane_size(&daemon, pane_id).cols, 80);
    assert_eq!(pane_size(&daemon, pane_id).rows, 24);
}

#[test]
fn controller_disconnect_keeps_observers_read_only_until_explicit_takeover() {
    let daemon = DaemonInstance::start(&[]);
    let (pane_id, mut ctrl) = spawn_multi_client_controller(&daemon, ws(80, 24));
    send_cmd(&mut ctrl, "echo INIT-569");
    read_output_until(&mut ctrl, "INIT-569", Duration::from_secs(15));

    let (mut obs1, _) = open_observer(&daemon, pane_id, ws(80, 24), None, None);
    let (mut obs2, _) = open_observer(&daemon, pane_id, ws(80, 24), None, None);

    // Controller disconnects.
    let _ = ClientMsg::Detach.encode(&mut ctrl);
    let _ = ctrl.flush();
    drop(ctrl);
    std::thread::sleep(Duration::from_millis(200));

    // Both observers MUST remain read-only (never auto-promote).
    ClientMsg::Input(b"echo SHOULD-FAIL-1\r\n".to_vec())
        .encode(&mut obs1)
        .unwrap();
    obs1.flush().unwrap();
    assert!(expect_error(&mut obs1, Duration::from_secs(5)).contains("read-only"));

    ClientMsg::Input(b"echo SHOULD-FAIL-2\r\n".to_vec())
        .encode(&mut obs2)
        .unwrap();
    obs2.flush().unwrap();
    assert!(expect_error(&mut obs2, Duration::from_secs(5)).contains("read-only"));

    // Observer 1 explicitly takes over control.
    ClientMsg::TakeControl {
        allow_remote_clipboard_write: false,
    }
    .encode(&mut obs1)
    .unwrap();
    obs1.flush().unwrap();

    let _ = obs1.set_read_timeout(Some(Duration::from_millis(500)));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut promoted = false;
    while Instant::now() < deadline {
        if let Ok(DaemonMsg::ControlRole {
            controlling: true, ..
        }) = DaemonMsg::read(&mut obs1)
        {
            promoted = true;
            break;
        }
    }
    assert!(
        promoted,
        "obs1 must receive ControlRole(true) after TakeControl"
    );

    // obs1 can now send input and resize; obs2 sees output and stays read-only.
    ClientMsg::Resize(ws(100, 30)).encode(&mut obs1).unwrap();
    send_cmd(&mut obs1, "echo OBS1-NOW-CONTROLS");
    read_output_until(&mut obs1, "OBS1-NOW-CONTROLS", Duration::from_secs(15));
    read_output_until(&mut obs2, "OBS1-NOW-CONTROLS", Duration::from_secs(15));
    assert_eq!(pane_size(&daemon, pane_id).cols, 100);
    assert_eq!(pane_size(&daemon, pane_id).rows, 30);

    ClientMsg::Input(b"echo OBS2-STILL-RO\r\n".to_vec())
        .encode(&mut obs2)
        .unwrap();
    obs2.flush().unwrap();
    assert!(expect_error(&mut obs2, Duration::from_secs(5)).contains("read-only"));
}

#[test]
fn former_controller_reconnects_read_only_and_must_explicitly_take_over() {
    let daemon = DaemonInstance::start(&[]);
    let (pane_id, mut ctrl) = spawn_multi_client_controller(&daemon, ws(80, 24));
    send_cmd(&mut ctrl, "echo BEFORE-RECONNECT");
    read_output_until(&mut ctrl, "BEFORE-RECONNECT", Duration::from_secs(15));

    // Former controller disconnects.
    let _ = ClientMsg::Detach.encode(&mut ctrl);
    let _ = ctrl.flush();
    drop(ctrl);
    std::thread::sleep(Duration::from_millis(150));

    // Reconnects read-only via ObserveSince.
    let (mut reconnected, _) = open_observer(&daemon, pane_id, ws(80, 24), None, None);

    // Must be refused input and resize until explicit takeover.
    ClientMsg::Input(b"echo REFUSED-ON-RECONNECT\r\n".to_vec())
        .encode(&mut reconnected)
        .unwrap();
    reconnected.flush().unwrap();
    assert!(expect_error(&mut reconnected, Duration::from_secs(5)).contains("read-only"));

    ClientMsg::Resize(ws(92, 28))
        .encode(&mut reconnected)
        .unwrap();
    reconnected.flush().unwrap();
    assert!(expect_error(&mut reconnected, Duration::from_secs(5)).contains("read-only"));
    assert_eq!(pane_size(&daemon, pane_id).cols, 80);

    // Explicitly take control again.
    ClientMsg::TakeControl {
        allow_remote_clipboard_write: false,
    }
    .encode(&mut reconnected)
    .unwrap();
    reconnected.flush().unwrap();

    let _ = reconnected.set_read_timeout(Some(Duration::from_millis(500)));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_ctrl = false;
    while Instant::now() < deadline {
        if let Ok(DaemonMsg::ControlRole {
            controlling: true, ..
        }) = DaemonMsg::read(&mut reconnected)
        {
            got_ctrl = true;
            break;
        }
    }
    assert!(
        got_ctrl,
        "reconnected former controller must receive ControlRole(true)"
    );

    ClientMsg::Resize(ws(92, 28))
        .encode(&mut reconnected)
        .unwrap();
    send_cmd(&mut reconnected, "echo RECLAIMED-OK");
    read_output_until(&mut reconnected, "RECLAIMED-OK", Duration::from_secs(15));
    assert_eq!(pane_size(&daemon, pane_id).cols, 92);
    assert_eq!(pane_size(&daemon, pane_id).rows, 28);
}

#[test]
fn short_disconnect_catches_up_and_expired_gap_resyncs_from_checkpoint() {
    // 64 KiB bounded replay ring so we can deterministically overflow it.
    let daemon = DaemonInstance::start(&[("LYREL_HISTORY_CAP_BYTES", "65536")]);
    let (pane_id, mut ctrl) = spawn_multi_client_controller(&daemon, ws(80, 24));
    send_cmd(&mut ctrl, "echo BASELINE-569");
    read_output_until(&mut ctrl, "BASELINE-569", Duration::from_secs(15));

    // Observer attaches and records sequence cursor at disconnect.
    let (mut obs, initial) = open_observer(&daemon, pane_id, ws(80, 24), None, None);
    let base_seq = match initial {
        ObserveInitial::Checkpoint(cp) => cp.checkpoint_seq,
        ObserveInitial::CatchUp(_) => {
            panic!("initial attach without since_seq must send ViewportCheckpoint")
        }
    };
    let _ = ClientMsg::Detach.encode(&mut obs);
    drop(obs);

    // Controller produces a short burst while observer is disconnected.
    send_cmd(&mut ctrl, "echo MISSED-SHORT-1-569");
    send_cmd(&mut ctrl, "echo MISSED-SHORT-2-569");
    read_output_until(&mut ctrl, "MISSED-SHORT-2-569", Duration::from_secs(15));

    // Short disconnect reconnects with since_seq -> must receive CatchUp (not ViewportCheckpoint).
    let (mut obs_short, initial_short) =
        open_observer(&daemon, pane_id, ws(80, 24), Some(base_seq), None);
    let cu = match initial_short {
        ObserveInitial::CatchUp(cu) => cu,
        ObserveInitial::Checkpoint(_) => {
            panic!("short disconnect within bounded queue must deliver CatchUp")
        }
    };
    assert_eq!(cu.from_seq, base_seq);
    assert!(cu.to_seq > base_seq);
    let cu_text = String::from_utf8_lossy(
        &cu.segments
            .iter()
            .flat_map(|s| s.bytes.iter().copied())
            .collect::<Vec<_>>(),
    )
    .into_owned();
    assert!(
        cu_text.contains("MISSED-SHORT-1-569"),
        "cu_text={cu_text:?}"
    );
    assert!(
        cu_text.contains("MISSED-SHORT-2-569"),
        "cu_text={cu_text:?}"
    );

    // Live output after catch-up continues cleanly at seq > cu.to_seq without duplicates.
    send_cmd(&mut ctrl, "echo LIVE-AFTER-CATCHUP-569");
    let (live_text, live_seq) = read_output_until(
        &mut obs_short,
        "LIVE-AFTER-CATCHUP-569",
        Duration::from_secs(15),
    );
    assert!(live_seq > cu.to_seq);
    assert!(!live_text.contains("MISSED-SHORT-1-569"));
    let _ = ClientMsg::Detach.encode(&mut obs_short);
    drop(obs_short);

    // Now overflow the 64 KiB ring so `base_seq` expires.
    let overflow_cmd = if cfg!(windows) {
        "for /L %i in (1,1,1500) do @echo OVERFLOW-RING-PADDING-LINE-012345678901234567890123456789-%i"
    } else {
        "i=1; while [ $i -le 3000 ]; do printf 'OVERFLOW-RING-PADDING-LINE-012345678901234567890123456789-%d\\n' $i; i=$((i+1)); done"
    };
    send_cmd(&mut ctrl, overflow_cmd);
    let done_cmd = if cfg!(windows) {
        "echo OVERFLOW-DONE-569"
    } else {
        "printf 'OVERFLOW-%s-569\\n' DONE"
    };
    send_cmd(&mut ctrl, done_cmd);
    read_output_until(&mut ctrl, "OVERFLOW-DONE-569", Duration::from_secs(25));

    // Reconnecting with expired `base_seq` must fall back to full ViewportCheckpoint resync.
    let (_obs_expired, initial_expired) =
        open_observer(&daemon, pane_id, ws(80, 24), Some(base_seq), None);
    match initial_expired {
        ObserveInitial::Checkpoint(cp) => {
            assert!(
                cp.oldest_seq > base_seq,
                "oldest_seq={} should exceed expired base_seq={base_seq}",
                cp.oldest_seq
            );
            assert!(cp.checkpoint_seq > cp.oldest_seq);
        }
        ObserveInitial::CatchUp(_) => {
            panic!("expired gap must fall back to full ViewportCheckpoint, not CatchUp")
        }
    }
}

#[test]
fn batched_attach_tickets_issue_in_one_control_rpc_with_separate_timings() {
    let daemon = DaemonInstance::start(&[]);
    let (p1, _c1) = spawn_multi_client_controller(&daemon, ws(80, 24));
    let (p2, _c2) = spawn_multi_client_controller(&daemon, ws(90, 26));
    let (p3, _c3) = spawn_multi_client_controller(&daemon, ws(100, 28));
    let missing_pane = 999_999u64;

    let control = daemon.connect_control();
    assert!(
        control.hello().has_feature(feature::MULTI_CLIENT),
        "control daemon must advertise {}",
        feature::MULTI_CLIENT
    );

    // One batched control RPC for all 3 visible panes + 1 missing pane.
    let (tickets, control_request_duration) = control
        .request_attach_tickets(vec![p1, p2, p3, missing_pane])
        .expect("batched attach tickets");
    assert_eq!(tickets.len(), 4);
    assert!(tickets[0].ticket.is_some());
    assert!(tickets[1].ticket.is_some());
    assert!(tickets[2].ticket.is_some());
    assert!(tickets[3].ticket.is_none());
    assert_eq!(tickets[0].size, Some(ws(80, 24)));
    assert_eq!(tickets[1].size, Some(ws(90, 26)));
    assert_eq!(tickets[2].size, Some(ws(100, 28)));
    assert!(tickets[0].has_controller);

    // Open read-only data connections separately, timing data connect independently.
    let mut data_connect_durations = Vec::new();
    let t1_token = tickets[0].ticket.clone().unwrap();
    for entry in &tickets[..3] {
        let t0 = Instant::now();
        let (_stream, _) = open_observer(
            &daemon,
            entry.pane_id,
            ws(80, 24),
            None,
            entry.ticket.clone(),
        );
        data_connect_durations.push((entry.pane_id, t0.elapsed()));
    }
    assert_eq!(data_connect_durations.len(), 3);
    // Both control request time and data connect time are recorded separately.
    let _ = (control_request_duration, &data_connect_durations);

    // Reusing a single-use ticket must be refused.
    let mut reuse = daemon.connect();
    negotiate_pane(&mut reuse).unwrap();
    ClientMsg::SubscribeViewportAttach
        .encode(&mut reuse)
        .unwrap();
    ClientMsg::SubscribeMultiClient.encode(&mut reuse).unwrap();
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 1024 * 1024,
        decoded_bytes: 4 * 1024 * 1024,
        offers: false,
    }
    .encode(&mut reuse)
    .unwrap();
    ClientMsg::ObserveSince {
        pane_id: p1,
        size: ws(80, 24),
        since_seq: None,
        ticket: Some(t1_token),
    }
    .encode(&mut reuse)
    .unwrap();
    reuse.flush().unwrap();
    let err = expect_error(&mut reuse, Duration::from_secs(5));
    assert!(
        err.contains("invalid or expired attach ticket"),
        "expected ticket refusal, got: {err}"
    );
}
