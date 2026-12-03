//! Daemon-owned 60-second pending-close retention, disconnect-independent
//! deadlines, expiry termination, closed-tab history fallback, and immediate
//! termination (#547).

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::client::{ControlClient, PaneClient};
use lyrel_core::core::machine::{Axis, PENDING_CLOSE_TTL_ENV, PaneNode, PaneSeed};
use lyrel_core::daemon::control::{ControlHello, ControlRequest, ReplyOk, feature};
use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg, RestoreFrom, ShellSpec, WinSize};
use lyrel_core::daemon::transport;

const READY_WITHIN: Duration = Duration::from_secs(30);
const STREAM_WITHIN: Duration = Duration::from_secs(15);

struct Instance {
    dir: tempfile::TempDir,
}

impl Instance {
    fn new() -> Self {
        Self {
            dir: tempfile::TempDir::new().unwrap(),
        }
    }

    fn path(&self) -> &std::path::Path {
        self.dir.path()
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

    fn panes(&self) -> PaneClient {
        PaneClient::at(self.endpoint())
    }

    fn start(&self, ttl_ms: Option<u64>) -> Running {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-server"));
        cmd.arg("--daemon")
            .arg("--config-dir")
            .arg(self.path())
            .env("LYREL_DATA_DIR", self.path())
            .env("LYREL_CONTROL_SOCK", self.path().join("control.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(ms) = ttl_ms {
            cmd.env(PENDING_CLOSE_TTL_ENV, ms.to_string());
        }
        let child = cmd.spawn().expect("start lyrel-server --daemon");
        let running = Running { child };
        let deadline = Instant::now() + READY_WITHIN;
        loop {
            if self.panes().version().is_ok() && self.control_endpoint().exists() {
                return running;
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not open endpoints within {READY_WITHIN:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn connect_control(&self, name: &str) -> ControlClient {
        let deadline = Instant::now() + READY_WITHIN;
        loop {
            match ControlClient::connect_at(
                &self.control_endpoint(),
                &ControlHello::host_rpc(name, "undo-close-test"),
            ) {
                Ok(client) => return client,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => panic!("could not connect control client: {e}"),
            }
        }
    }

    fn spawn_pane(&self) -> u64 {
        let mut stream =
            transport::connect_endpoint_at(&self.endpoint()).expect("connect to spawn");
        lyrel_core::daemon::protocol::negotiate_pane(&mut stream).expect("negotiate pane");
        ClientMsg::Spawn {
            cwd: None,
            size: size(),
            shell: Some(interactive_shell()),
            owner: None,
            workspace: None,
            restore: None,
            allow_remote_clipboard_write: false,
            await_claim: false,
        }
        .encode(&mut stream)
        .expect("send Spawn");
        match DaemonMsg::read(&mut stream) {
            Ok(DaemonMsg::Spawned { pane_id }) => pane_id,
            other => panic!("expected Spawned, got {other:?}"),
        }
    }

    fn send_and_expect_output(&self, pane_id: u64, command: &str, expected: &[u8]) {
        let mut stream =
            transport::connect_endpoint_at(&self.endpoint()).expect("connect to attach");
        stream.set_read_timeout(Some(STREAM_WITHIN)).unwrap();
        lyrel_core::daemon::protocol::negotiate_pane(&mut stream).expect("negotiate pane");
        ClientMsg::Attach {
            pane_id,
            size: size(),
            allow_remote_clipboard_write: false,
        }
        .encode(&mut stream)
        .expect("send Attach");

        let line = format!("{command}\r\n");
        ClientMsg::Input(line.into_bytes())
            .encode(&mut stream)
            .expect("send Input");
        stream.flush().ok();

        let deadline = Instant::now() + STREAM_WITHIN;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            match DaemonMsg::read(&mut stream) {
                Ok(DaemonMsg::Output(bytes)) | Ok(DaemonMsg::Snapshot(bytes)) => {
                    seen.extend_from_slice(&bytes);
                    if windows_contain(&seen, expected) {
                        return;
                    }
                }
                Ok(_) => {}
                Err(e) => panic!(
                    "failed reading output from pane {pane_id}: {e}; seen so far: {:?}",
                    String::from_utf8_lossy(&seen)
                ),
            }
        }
        panic!(
            "timed out waiting for {:?} from pane {pane_id}; seen: {:?}",
            String::from_utf8_lossy(expected),
            String::from_utf8_lossy(&seen)
        );
    }

    fn spawn_restoring(&self, dead: u64) -> (u64, Vec<u8>) {
        let mut stream =
            transport::connect_endpoint_at(&self.endpoint()).expect("connect to spawn restore");
        lyrel_core::daemon::protocol::negotiate_pane(&mut stream).expect("negotiate pane");
        ClientMsg::Spawn {
            cwd: None,
            size: size(),
            shell: Some(interactive_shell()),
            owner: None,
            workspace: None,
            restore: Some(RestoreFrom {
                pane_id: dead,
                banner: Some("the shell below is new".to_string()),
            }),
            allow_remote_clipboard_write: false,
            await_claim: false,
        }
        .encode(&mut stream)
        .expect("send Spawn");
        let pane_id = match DaemonMsg::read(&mut stream) {
            Ok(DaemonMsg::Spawned { pane_id }) => pane_id,
            other => panic!("expected Spawned, got {other:?}"),
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut replayed = Vec::new();
        while let Ok(msg) = DaemonMsg::read(&mut stream) {
            match msg {
                DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                    replayed.extend_from_slice(&bytes);
                }
                _ => {}
            }
        }
        (pane_id, replayed)
    }

    fn pane_pid(&self, client: &ControlClient, pane_id: u64) -> Option<u32> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(ReplyOk::PaneProcs(procs)) =
                client.request(ControlRequest::PaneProcs { pane_id })
                && let Some(first) = procs.procs.first()
            {
                return Some(first.pid);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn pane_exists(&self, pane_id: u64) -> bool {
        self.panes()
            .list()
            .map(|list| list.into_iter().any(|p| p.pane_id == pane_id))
            .unwrap_or(false)
    }
}

struct Running {
    child: Child,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn size() -> WinSize {
    WinSize {
        cols: 100,
        rows: 30,
        cell_w: 8,
        cell_h: 16,
    }
}

fn interactive_shell() -> ShellSpec {
    #[cfg(unix)]
    let program = "/bin/sh";
    #[cfg(windows)]
    let program = "cmd.exe";
    ShellSpec {
        program: program.to_string(),
        args: Vec::new(),
        args_are_lyrel_defaults: false,
    }
}

fn windows_contain(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn undo_close_tab_restores_same_pid_accepting_input_and_producing_output() {
    let instance = Instance::new();
    let _running = instance.start(None);
    let client = instance.connect_control("undo-tab");
    assert!(
        client
            .hello()
            .features
            .iter()
            .any(|f| f == feature::UNDO_CLOSE),
        "daemon with machine tree + panes must advertise undo-close-v1"
    );

    let ReplyOk::WorkspaceTree(ws) = client
        .request(ControlRequest::WorkspaceCreate {
            name: Some("undo-ws".into()),
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected WorkspaceTree");
    };

    let pane_a = instance.spawn_pane();
    let pane_b = instance.spawn_pane();
    let pid_b = instance
        .pane_pid(&client, pane_b)
        .expect("live pane_b has PID");

    let ReplyOk::TabTree(_tab_a) = client
        .request(ControlRequest::TabCreate {
            workspace: ws.id,
            at: None,
            pane: PaneSeed::bare(pane_a),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected TabTree");
    };
    let ReplyOk::TabTree(tab_b) = client
        .request(ControlRequest::TabCreate {
            workspace: ws.id,
            at: None,
            pane: PaneSeed::bare(pane_b),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected TabTree");
    };

    // Normal close into 60s pending-close retention.
    let ReplyOk::PendingClose(pending) = client
        .request(ControlRequest::TabClosePending {
            workspace: ws.id,
            tab: tab_b.id,
            panes: vec![pane_b],
        })
        .unwrap()
    else {
        panic!("expected PendingClose");
    };
    assert_eq!(pending.pane_ids, vec![pane_b]);
    assert!(pending.remaining_ms > 50_000);
    assert_eq!(
        instance.pane_pid(&client, pane_b),
        Some(pid_b),
        "process and PID must stay alive during pending-close retention"
    );

    // Undo within the retention window restores the tab with the exact same PID.
    let ReplyOk::UndoneClose(Some(undone)) = client
        .request(ControlRequest::UndoClose {
            workspace: ws.id,
            id: Some(pending.id),
        })
        .unwrap()
    else {
        panic!("expected UndoneClose");
    };
    assert_eq!(undone.tab.id, tab_b.id);
    assert_eq!(undone.tab_index, 1);
    assert_eq!(undone.tab.root.pane_ids(), vec![pane_b]);
    assert_eq!(
        instance.pane_pid(&client, pane_b),
        Some(pid_b),
        "restored tab must keep the exact same PID"
    );

    // Restored process still accepts input and produces output.
    instance.send_and_expect_output(pane_b, "echo UNDO_TAB_ALIVE_547", b"UNDO_TAB_ALIVE_547");
}

#[test]
fn undo_close_split_pane_restores_same_pid_in_original_split_position() {
    let instance = Instance::new();
    let _running = instance.start(None);
    let client = instance.connect_control("undo-pane");

    let ReplyOk::WorkspaceTree(ws) = client
        .request(ControlRequest::WorkspaceCreate {
            name: Some("split-ws".into()),
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected WorkspaceTree");
    };

    let pane_left = instance.spawn_pane();
    let pane_right = instance.spawn_pane();
    let pid_right = instance
        .pane_pid(&client, pane_right)
        .expect("live pane_right has PID");

    let ReplyOk::TabTree(tab) = client
        .request(ControlRequest::TabCreate {
            workspace: ws.id,
            at: None,
            pane: PaneSeed::bare(pane_left),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected TabTree");
    };

    client
        .request(ControlRequest::PaneSplit {
            workspace: ws.id,
            pane: pane_left,
            axis: Axis::Vertical,
            ratio: 0.4,
            new: PaneSeed::bare(pane_right),
            first: false,
            focus: true,
        })
        .unwrap();

    // Normal close of split pane retains it in pending-close.
    let ReplyOk::PendingClose(pending) = client
        .request(ControlRequest::PaneClosePending {
            workspace: ws.id,
            pane: pane_right,
        })
        .unwrap()
    else {
        panic!("expected PendingClose");
    };
    assert_eq!(pending.pane_ids, vec![pane_right]);
    assert_eq!(instance.pane_pid(&client, pane_right), Some(pid_right));

    // Undo restores the split pane in its original split layout with the same PID.
    let ReplyOk::UndoneClose(Some(undone)) = client
        .request(ControlRequest::UndoClose {
            workspace: ws.id,
            id: None,
        })
        .unwrap()
    else {
        panic!("expected UndoneClose");
    };
    assert_eq!(undone.tab.id, tab.id);
    assert_eq!(undone.tab.root.pane_ids(), vec![pane_left, pane_right]);
    match &undone.tab.root {
        PaneNode::Split { axis, ratio, .. } => {
            assert_eq!(*axis, Axis::Vertical);
            assert!((*ratio - 0.4).abs() < 1e-5);
        }
        other => panic!("expected restored split, got {other:?}"),
    }
    assert_eq!(instance.pane_pid(&client, pane_right), Some(pid_right));
    instance.send_and_expect_output(
        pane_right,
        "echo UNDO_PANE_ALIVE_547",
        b"UNDO_PANE_ALIVE_547",
    );
}

#[test]
fn pending_close_deadline_counts_across_disconnect_and_expiry_kills_and_keeps_history() {
    let instance = Instance::new();
    // 3-second retention window for deterministic real-clock verification.
    let _running = instance.start(Some(3_000));
    let client1 = instance.connect_control("client-1");

    let ReplyOk::WorkspaceTree(ws) = client1
        .request(ControlRequest::WorkspaceCreate {
            name: Some("disconnect-ws".into()),
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected WorkspaceTree");
    };

    let pane_id = instance.spawn_pane();
    instance.send_and_expect_output(
        pane_id,
        "echo HISTORY_AFTER_EXPIRY_547",
        b"HISTORY_AFTER_EXPIRY_547",
    );
    let ReplyOk::TabTree(tab) = client1
        .request(ControlRequest::TabCreate {
            workspace: ws.id,
            at: None,
            pane: PaneSeed::bare(pane_id),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected TabTree");
    };

    client1
        .request(ControlRequest::TabClosePending {
            workspace: ws.id,
            tab: tab.id,
            panes: vec![pane_id],
        })
        .unwrap();

    // Disconnect client1 and wait ~1.2s (~40% of TTL).
    drop(client1);
    std::thread::sleep(Duration::from_millis(1_200));

    // Reconnect client2: daemon kept counting while disconnected.
    let client2 = instance.connect_control("client-2");
    let ReplyOk::PendingCloses(mid_list) = client2
        .request(ControlRequest::PendingCloseList { workspace: ws.id })
        .unwrap()
    else {
        panic!("expected PendingCloses");
    };
    assert_eq!(mid_list.len(), 1);
    assert!(
        mid_list[0].remaining_ms < 2_500 && mid_list[0].remaining_ms > 200,
        "expected daemon countdown to continue during disconnect, got {}ms",
        mid_list[0].remaining_ms
    );

    // Disconnect client2 and wait past the 3s deadline.
    drop(client2);
    std::thread::sleep(Duration::from_millis(2_400));

    // Reconnect client3 after expiry: no undo offered, process terminated,
    // and closed tab remains reopenable from 24-hour history with saved screen.
    let client3 = instance.connect_control("client-3");
    let ReplyOk::PendingCloses(after_list) = client3
        .request(ControlRequest::PendingCloseList { workspace: ws.id })
        .unwrap()
    else {
        panic!("expected PendingCloses");
    };
    assert!(
        after_list.is_empty(),
        "reconnecting after expiry must offer no undo"
    );

    let ReplyOk::UndoneClose(undone) = client3
        .request(ControlRequest::UndoClose {
            workspace: ws.id,
            id: None,
        })
        .unwrap()
    else {
        panic!("expected UndoneClose");
    };
    assert!(undone.is_none());

    // Wait briefly for reaper/finalize if needed, verify process is gone.
    let kill_deadline = Instant::now() + Duration::from_secs(5);
    while instance.pane_exists(pane_id) {
        assert!(
            Instant::now() < kill_deadline,
            "expired pending-close pane {pane_id} must be terminated by daemon"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Reopen from existing 24-hour closed-tab history restores layout and saved screen.
    let ReplyOk::ReopenedTab(Some(reserved)) = client3
        .request(ControlRequest::TabReopen {
            workspace: ws.id,
            tab: None,
        })
        .unwrap()
    else {
        panic!("expired closed tab must remain reopenable in per-workspace history");
    };
    assert_eq!(reserved.tab.id, tab.id);
    assert_eq!(reserved.tab.root.pane_ids(), vec![pane_id]);

    let ReplyOk::ReopenedTab(Some(_accepted)) = client3
        .request(ControlRequest::TabAcceptReopen {
            workspace: ws.id,
            tab: reserved.tab.id,
            attempt: reserved.attempt,
            at: 0,
        })
        .unwrap()
    else {
        panic!("expected TabAcceptReopen");
    };

    let (next_pane, replayed) = instance.spawn_restoring(pane_id);
    assert_ne!(next_pane, pane_id, "history reopen spawns a fresh shell");
    assert!(
        windows_contain(&replayed, b"HISTORY_AFTER_EXPIRY_547"),
        "history reopen must restore saved screen; got: {:?}",
        String::from_utf8_lossy(&replayed)
    );
}

#[test]
fn explicit_immediate_termination_bypasses_pending_window() {
    let instance = Instance::new();
    let _running = instance.start(None);
    let client = instance.connect_control("immediate-kill");

    let ReplyOk::WorkspaceTree(ws) = client
        .request(ControlRequest::WorkspaceCreate {
            name: Some("kill-ws".into()),
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected WorkspaceTree");
    };

    let pane_id = instance.spawn_pane();
    assert!(instance.pane_exists(pane_id));

    let ReplyOk::TabTree(_tab) = client
        .request(ControlRequest::TabCreate {
            workspace: ws.id,
            at: None,
            pane: PaneSeed::bare(pane_id),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected TabTree");
    };

    // Explicit CLI / Terminate-now path: PaneClose + ClientMsg::Kill.
    let ReplyOk::Panes(orphans) = client
        .request(ControlRequest::PaneClose {
            workspace: ws.id,
            pane: pane_id,
        })
        .unwrap()
    else {
        panic!("expected Panes");
    };
    assert_eq!(orphans, vec![pane_id]);

    let mut stream = transport::connect_endpoint_at(&instance.endpoint()).unwrap();
    stream.set_read_timeout(Some(STREAM_WITHIN)).unwrap();
    ClientMsg::Kill { pane_id }.encode(&mut stream).unwrap();
    let mut drain = Vec::new();
    let _ = std::io::Read::read_to_end(&mut stream, &mut drain);

    assert!(
        !instance.pane_exists(pane_id),
        "explicit immediate termination must end the process immediately"
    );

    let ReplyOk::PendingCloses(list) = client
        .request(ControlRequest::PendingCloseList { workspace: ws.id })
        .unwrap()
    else {
        panic!("expected PendingCloses");
    };
    assert!(
        list.is_empty(),
        "immediate termination must not create a pending-close entry"
    );
}
