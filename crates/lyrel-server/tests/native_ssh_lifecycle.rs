//! Real native shell-channel lifetime, separate from routed remote-daemon PTYs.
use lyrel_test_support::native_ssh as fixture;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fixture::{NativeSshFixture, STREAM_WITHIN, win_size};
use lyrel_core::client::ControlClient;
use lyrel_core::client::PaneClient;
use lyrel_core::core::machine::PaneSeed;
use lyrel_core::daemon::control::{ControlHello, ControlRequest, ReplyOk};
use lyrel_core::daemon::protocol::{self, ClientMsg, DaemonMsg, RestoreFrom, SshPhase};
use lyrel_core::daemon::transport::{self, Stream};

struct NativePane {
    endpoint: PathBuf,
    id: u64,
    stream: Stream,
}

fn endpoint(fixture: &NativeSshFixture, name: &str) -> PathBuf {
    let ext = if cfg!(windows) { "port" } else { "sock" };
    fixture.local_config_dir().join(format!("{name}.{ext}"))
}

fn send_spawn(
    fixture: &NativeSshFixture,
    restore: Option<RestoreFrom>,
    reopen_retry: bool,
) -> Stream {
    let endpoint = endpoint(fixture, "daemon");
    let mut stream = transport::connect_endpoint_at(&endpoint).unwrap();
    stream.set_read_timeout(Some(STREAM_WITHIN)).unwrap();
    protocol::negotiate_pane(&mut stream).unwrap();
    ClientMsg::GraphicsCapacity {
        encoded_bytes: 64 << 20,
        decoded_bytes: 128 << 20,
        offers: false,
    }
    .encode(&mut stream)
    .unwrap();
    let mut spec = fixture.spec();
    spec.shell_integration = true;
    // The literal ready marker never appears in terminal input echo.
    spec.login_script = vec!["stty -echo; printf 'LIFECYCLE_%s\\n' READY".into()];
    ClientMsg::SpawnNativeSsh {
        cwd: Some(fixture.remote_home().into()),
        size: win_size(),
        spec: Box::new(spec),
        restore,
        reopen_retry,
    }
    .encode(&mut stream)
    .unwrap();
    stream
}

impl NativePane {
    fn spawn(fixture: &NativeSshFixture) -> Self {
        let endpoint = endpoint(fixture, "daemon");
        let mut stream = send_spawn(fixture, None, false);
        let id = match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Spawned { pane_id } => pane_id,
            other => panic!("expected native shell-channel pane, got {other:?}"),
        };
        let mut pane = Self {
            endpoint,
            id,
            stream,
        };
        let mut output = Vec::new();
        loop {
            match pane.recv() {
                DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => output.extend(bytes),
                DaemonMsg::Exited { code } => {
                    panic!("native shell exited during startup: {code:?}")
                }
                _ => {}
            }
            if contains(&output, b"LIFECYCLE_READY") {
                return pane;
            }
        }
    }

    fn recv(&mut self) -> DaemonMsg {
        let message = DaemonMsg::read(&mut self.stream).expect("bounded real native SSH stream");
        match &message {
            DaemonMsg::AuthPrompt { .. } => panic!("fixed key/pin fixture must never prompt"),
            DaemonMsg::SshStatus {
                phase: SshPhase::Failed { reason },
            } => panic!("native SSH failed: {reason}"),
            DaemonMsg::Error(reason) => panic!("native pane failed: {reason}"),
            _ => {}
        }
        message
    }

    fn kill(&self) {
        let mut stream = transport::connect_endpoint_at(&self.endpoint).unwrap();
        protocol::negotiate_pane(&mut stream).unwrap();
        ClientMsg::Kill { pane_id: self.id }
            .encode(&mut stream)
            .unwrap();
        let deadline = Instant::now() + STREAM_WITHIN;
        while PaneClient::at(self.endpoint.clone())
            .list()
            .unwrap()
            .iter()
            .any(|pane| pane.pane_id == self.id && pane.alive)
        {
            assert!(
                Instant::now() < deadline,
                "native SSH pane remained alive after Kill"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn assert_no_competing_exit(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(1);
        self.stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .unwrap();
        while Instant::now() < deadline {
            match DaemonMsg::read(&mut self.stream) {
                Ok(DaemonMsg::Exited { .. }) => {
                    panic!("termination must not publish a competing Exited")
                }
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) => {}
                Err(_) => break,
            }
        }
    }
}

impl Drop for NativePane {
    fn drop(&mut self) {
        if let Ok(mut stream) = transport::connect_endpoint_at(&self.endpoint) {
            let _ = protocol::negotiate_pane(&mut stream);
            let _ = ClientMsg::Kill { pane_id: self.id }.encode(&mut stream);
        }
    }
}

fn contains(bytes: &[u8], marker: &[u8]) -> bool {
    bytes.windows(marker.len()).any(|part| part == marker)
}

#[test]
#[ignore = "requires explicit isolated SSH endpoint, public host pin, identity and Linux fixture; run alone"]
fn native_shell_channel_drains_final_output_and_intentional_shutdown_is_silent() {
    let fixture = NativeSshFixture::start(Path::new(env!("CARGO_BIN_EXE_lyrel-server")));
    let mut natural = NativePane::spawn(&fixture);
    ClientMsg::Input(b"printf 'LIFECYCLE_%s\\n' FINAL; exit 7\n".to_vec())
        .encode(&mut natural.stream)
        .unwrap();
    let mut output = Vec::new();
    loop {
        match natural.recv() {
            DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => output.extend(bytes),
            DaemonMsg::Exited { code } => {
                assert!(
                    contains(&output, b"LIFECYCLE_FINAL"),
                    "native bridge must drain before Exited"
                );
                // Native SSH forwards the remote channel's exit-status (#527).
                assert_eq!(code, Some(7));
                break;
            }
            _ => {}
        }
    }
    natural.assert_no_competing_exit();

    let mut intentional = NativePane::spawn(&fixture);
    intentional.kill();
    intentional.assert_no_competing_exit();
}

#[test]
#[ignore = "requires explicit isolated SSH endpoint, public host pin, identity and Linux fixture; run alone"]
fn native_reopen_reuses_the_shell_after_an_unread_spawned_reply() {
    let fixture = NativeSshFixture::start(Path::new(env!("CARGO_BIN_EXE_lyrel-server")));
    let mut original = NativePane::spawn(&fixture);
    let panes = PaneClient::at(original.endpoint.clone());
    let control = ControlClient::connect_at(
        &endpoint(&fixture, "control"),
        &ControlHello::host_rpc("native-reopen", "native-reopen"),
    )
    .unwrap();
    let ReplyOk::WorkspaceTree(workspace) = control
        .request(ControlRequest::WorkspaceCreate {
            name: None,
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected a workspace");
    };
    let workspace = workspace.id;
    let ReplyOk::TabTree(tab) = control
        .request(ControlRequest::TabCreate {
            workspace,
            at: None,
            pane: PaneSeed::bare(original.id),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected a tab");
    };

    ClientMsg::Input(b"printf 'NATIVE_REOPEN_%s\\n' OLD_SCREEN\n".to_vec())
        .encode(&mut original.stream)
        .unwrap();
    collect_native_until(&mut original.stream, b"NATIVE_REOPEN_OLD_SCREEN");
    control
        .request(ControlRequest::TabCloseRemembered {
            workspace,
            tab: tab.id,
            panes: vec![original.id],
        })
        .unwrap();
    let ReplyOk::ReopenedTab(Some(reopen)) = control
        .request(ControlRequest::TabReopen {
            workspace,
            tab: Some(tab.id),
        })
        .unwrap()
    else {
        panic!("expected a reserved tab");
    };
    let restore = RestoreFrom {
        pane_id: original.id,
        banner: Some("New remote shell".into()),
    };
    let mut unaccepted = send_spawn(&fixture, Some(restore.clone()), true);
    assert!(matches!(
        DaemonMsg::read(&mut unaccepted).unwrap(),
        DaemonMsg::Error(message) if message.contains("no accepted tab reopen")
    ));
    drop(unaccepted);
    control
        .request(ControlRequest::TabAcceptReopen {
            workspace,
            tab: tab.id,
            attempt: reopen.attempt,
            at: 0,
        })
        .unwrap();

    let unread = send_spawn(&fixture, Some(restore.clone()), false);
    // Use a separate production client as the publication barrier. Discard
    // the original connection without reading any byte of its Spawned reply.
    let deadline = Instant::now() + STREAM_WITHIN;
    let offered = loop {
        if let Some(pane) = panes
            .list()
            .unwrap()
            .into_iter()
            .find(|pane| pane.alive && pane.pane_id != original.id)
        {
            break pane.pane_id;
        }
        assert!(
            Instant::now() < deadline,
            "native successor was not published"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(unread);

    let mut retry = send_spawn(&fixture, Some(restore), true);
    assert_eq!(
        DaemonMsg::read(&mut retry).unwrap(),
        DaemonMsg::Spawned { pane_id: offered }
    );
    let output = collect_native_until(&mut retry, b"LIFECYCLE_READY");
    // The old shell printed the same ready marker. Wait for a new command's
    // reply before counting or checking the complete recovery baseline.
    ClientMsg::Input(
        b"lyrel_reopen=survived; printf 'NATIVE_%s:%s\\n' \"$lyrel_reopen\" \"$$\"\n".to_vec(),
    )
    .encode(&mut retry)
    .unwrap();
    let later = collect_native_until(&mut retry, b"NATIVE_survived:");
    let output = [output, later].concat();
    assert_eq!(
        output
            .windows(b"NATIVE_REOPEN_OLD_SCREEN".len())
            .filter(|w| *w == b"NATIVE_REOPEN_OLD_SCREEN")
            .count(),
        1
    );
    assert!(contains(&output, b"New remote shell"));
    assert_eq!(
        panes
            .list()
            .unwrap()
            .into_iter()
            .filter(|pane| pane.alive)
            .map(|pane| pane.pane_id)
            .collect::<Vec<_>>(),
        [offered],
    );
}

#[test]
#[ignore = "requires explicit isolated SSH endpoint, public host pin, identity and Linux fixture; run alone"]
fn native_ssh_hibernated_pane_wake_restores_saved_history_screen() {
    let fixture = NativeSshFixture::start(Path::new(env!("CARGO_BIN_EXE_lyrel-server")));
    let mut original = NativePane::spawn(&fixture);
    let original_id = original.id;
    let control = ControlClient::connect_at(
        &endpoint(&fixture, "control"),
        &ControlHello::host_rpc("native-wake", "native-wake"),
    )
    .unwrap();
    let ReplyOk::WorkspaceTree(workspace) = control
        .request(ControlRequest::WorkspaceCreate {
            name: None,
            workspace: None,
        })
        .unwrap()
    else {
        panic!("expected a workspace");
    };
    let ReplyOk::TabTree(tab) = control
        .request(ControlRequest::TabCreate {
            workspace: workspace.id,
            at: None,
            pane: PaneSeed::bare(original_id),
            tab: None,
            focus: true,
        })
        .unwrap()
    else {
        panic!("expected a tab");
    };

    ClientMsg::Input(b"printf 'NATIVE_WAKE_%s\\n' BEFORE_SLEEP\n".to_vec())
        .encode(&mut original.stream)
        .unwrap();
    collect_native_until(&mut original.stream, b"NATIVE_WAKE_BEFORE_SLEEP");

    let ReplyOk::Panes(retired) = control
        .request(ControlRequest::TabSetHibernated {
            workspace: workspace.id,
            tab: tab.id,
            hibernated: true,
        })
        .unwrap()
    else {
        panic!("expected retired panes from hibernation");
    };
    assert_eq!(retired, vec![original_id]);
    // TabSetHibernated already stopped `original_id` while preserving its
    // scrollback; dropping `NativePane` would send `ClientMsg::Kill` and
    // explicitly discard the saved screen.
    std::mem::forget(original);

    let restore = RestoreFrom {
        pane_id: original_id,
        banner: Some("New remote shell".into()),
    };
    let mut woken = send_spawn(&fixture, Some(restore), false);
    let woken_id = match DaemonMsg::read(&mut woken).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("expected Spawned on native SSH wake, got {other:?}"),
    };
    assert_ne!(woken_id, original_id);

    let restored = collect_native_until(&mut woken, b"LIFECYCLE_READY");
    ClientMsg::Input(b"printf 'NATIVE_WAKE_%s\\n' LIVE_AFTER\n".to_vec())
        .encode(&mut woken)
        .unwrap();
    let live = collect_native_until(&mut woken, b"NATIVE_WAKE_LIVE_AFTER");
    let combined = [restored, live].concat();

    let before_pos = combined
        .windows(b"NATIVE_WAKE_BEFORE_SLEEP".len())
        .position(|w| w == b"NATIVE_WAKE_BEFORE_SLEEP")
        .expect("woken native SSH pane must restore saved history screen");
    let sep = "── New remote shell ──".as_bytes();
    let sep_pos = combined
        .windows(sep.len())
        .position(|w| w == sep)
        .expect("woken native SSH pane must visually separate restored history from live shell");
    let after_pos = combined
        .windows(b"NATIVE_WAKE_LIVE_AFTER".len())
        .position(|w| w == b"NATIVE_WAKE_LIVE_AFTER")
        .expect("new live shell output must appear");
    assert!(
        before_pos < sep_pos && sep_pos < after_pos,
        "expected history < separator < live output"
    );
}

fn collect_native_until(stream: &mut Stream, marker: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    while !contains(&output, marker) {
        match DaemonMsg::read(stream).unwrap() {
            DaemonMsg::Output(bytes)
            | DaemonMsg::Snapshot(bytes)
            | DaemonMsg::OutputSeq { bytes, .. } => output.extend(bytes),
            DaemonMsg::ViewportCheckpoint(cp) => {
                if let Some(prelude) = cp.prelude {
                    output.extend(prelude);
                }
                for seg in cp.segments {
                    output.extend(seg.bytes);
                }
            }
            DaemonMsg::Exited { code } => panic!("native pane exited before the marker: {code:?}"),
            DaemonMsg::SshStatus {
                phase: SshPhase::Failed { reason },
            } => panic!("native SSH failed: {reason}"),
            DaemonMsg::AuthPrompt { .. } => panic!("fixed key/pin fixture must never prompt"),
            _ => {}
        }
    }
    output
}
