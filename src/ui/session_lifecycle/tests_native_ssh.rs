use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui_kit::{App, Entity, TestAppContext, VisualTestContext};

use super::{LyrelApp, Session, SessionPane, SessionRestore, SessionTab};
use crate::daemon::protocol::{ClientMsg, DaemonMsg, DaemonVersion, NativeSshSpec, PaneInfo};
use crate::daemon::transport;
use crate::ui::app::test_window::harness;
use crate::ui::pane::PaneSlot;

const ORIGINAL: u64 = 74;
const SUCCESSOR: u64 = 75;
const RECORDED_DIR: &str = "/recorded/work";
const CASE: &str = "LYREL_TEST_NATIVE_RECOVERY";
const WINDOW_WAIT: Duration = Duration::from_secs(8);

#[test]
fn native_ssh_recovery_handles_attach_verdicts() {
    for case in ["missing", "interrupted"] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "ui::session_lifecycle::tests_native_ssh::native_ssh_recovery_child",
                "--nocapture",
            ])
            .env(CASE, case)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{case}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn restore_tab(
    app: &Entity<LyrelApp>,
    view: &mut VisualTestContext,
    pane_id: u64,
    spec: NativeSshSpec,
    cwd: &str,
) {
    let session = Session {
        active: 0,
        tabs: vec![SessionTab {
            name: Some("Remote shell".into()),
            pane: SessionPane::Leaf {
                cwd: Some(cwd.into()),
                pane_id: Some(pane_id),
                shell: None,
                ssh_spec: Some(Box::new(spec)),
                agent: None,
                agent_session_id: None,
                agent_launch_argv: None,
                agent_session_scope: None,
            },
            presentation: Default::default(),
            group: None,
            last_auto: None,
            tree_id: None,
            hibernated: false,
            asleep_view: None,
        }],
    };
    app.update_in(view, |app, window, cx| {
        let (tabs, _, dropped) =
            SessionRestore::tabs(None, app.workspace, Some(session), 14., window, cx);
        assert_eq!(dropped, 0);
        for tab in tabs {
            app.tabs.push(tab);
        }
        app.tabs.select(0);
        cx.notify();
    });
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Attach(u64),
    NativeSsh(Option<PathBuf>),
    LocalShell,
}

#[gpui_kit::test]
#[ignore = "isolates the write-once daemon endpoint in a dedicated subprocess"]
fn native_ssh_recovery_child(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    let missing = match std::env::var(CASE).as_deref() {
        Ok("missing") => true,
        Ok("interrupted") => false,
        _ => panic!("expected a recovery case"),
    };
    let config = tempfile::tempdir().unwrap();
    lyrel_core::core::config::set_config_dir(config.path().to_path_buf());
    let (app, mut view) = harness(cx);
    let listener = transport::bind().unwrap();
    listener.set_nonblocking(true).unwrap();
    let (requests, observed) = mpsc::channel();
    let (release, verdict) = mpsc::channel();
    let (keep_running, shutdown) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let mut successor = None;
        let mut spawn_count = (0, 0);
        while !matches!(shutdown.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
            let mut socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("accept: {error}"),
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            transport::authenticate(&mut socket).unwrap();
            while let Ok(message) = ClientMsg::read(&mut socket) {
                let reply = match message {
                    ClientMsg::List => {
                        DaemonMsg::PaneList(vec![PaneInfo {
                            pane_id: ORIGINAL,
                            cwd: None,
                            title: "fixture".into(),
                            osc_title: None,
                            alive: true,
                            owner: None,
                        }])
                        .encode(&mut socket)
                        .unwrap();
                        break;
                    }
                    ClientMsg::Negotiate { .. } => DaemonMsg::Version(DaemonVersion::current()),
                    ClientMsg::Attach { pane_id, .. } => {
                        requests.send(Request::Attach(pane_id)).unwrap();
                        verdict.recv_timeout(WINDOW_WAIT).unwrap();
                        if missing {
                            DaemonMsg::Error(format!("no such pane {pane_id}"))
                                .encode(&mut socket)
                                .unwrap();
                        }
                        break;
                    }
                    ClientMsg::SpawnNativeSsh {
                        cwd,
                        size,
                        spec,
                        restore,
                        reopen_retry,
                    } => {
                        assert_eq!((spec.host.as_str(), spec.port), ("recorded.test", 2222));
                        assert!(spec.password.is_none());
                        assert_eq!(
                            restore.as_ref().map(|restore| restore.pane_id),
                            Some(ORIGINAL)
                        );
                        assert!(!reopen_retry);
                        spawn_count.0 += 1;
                        requests.send(Request::NativeSsh(cwd)).unwrap();
                        DaemonMsg::Spawned { pane_id: SUCCESSOR }
                            .encode(&mut socket)
                            .unwrap();
                        DaemonMsg::Size(size).encode(&mut socket).unwrap();
                        successor = Some(socket);
                        break;
                    }
                    ClientMsg::Spawn { .. } => {
                        spawn_count.1 += 1;
                        requests.send(Request::LocalShell).unwrap();
                        DaemonMsg::Error("unexpected local shell".into())
                            .encode(&mut socket)
                            .unwrap();
                        break;
                    }
                    _ => continue,
                };
                reply.encode(&mut socket).unwrap();
            }
        }
        drop(successor);
        spawn_count
    });

    let spec = serde_json::from_value(serde_json::json!({
        "host": "recorded.test", "port": 2222, "user": "fixture", "auth_mode": "agent"
    }))
    .unwrap();
    restore_tab(&app, &mut view, ORIGINAL, spec, RECORDED_DIR);
    view.run_until_parked();
    let opened = observed.recv_timeout(WINDOW_WAIT).unwrap();
    assert_eq!(opened, Request::Attach(ORIGINAL));
    release.send(()).unwrap();

    wait_for_window(&app, &mut view, |app, cx| {
        let settled = app.tabs[0].pane.first_leaf().unwrap();
        match settled {
            PaneSlot::Ready(_) => true,
            PaneSlot::Connecting(pending) => pending.read(cx).is_failed(),
            PaneSlot::Next(_) => panic!("legacy SSH restore must preserve the pane dialect"),
        }
    });
    if missing {
        assert_eq!(
            observed.try_recv().unwrap(),
            Request::NativeSsh(Some(RECORDED_DIR.into()))
        );
        app.read_with(&view, |app, cx| {
            assert_eq!(app.tabs[0].pane.terminals()[0].read(cx).pane_id, SUCCESSOR);
        });
    } else {
        view.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("pending-pane-retry").visible());
        });
    }
    drop(keep_running);
    assert_eq!(server.join().unwrap(), (usize::from(missing), 0));
}

#[gpui_kit::test]
#[ignore = "requires an isolated pinned Linux SSH fixture and matching local server; run alone"]
fn native_ssh_recovery_reattaches_and_wakes_on_real_host(cx: &mut TestAppContext) {
    use crate::daemon::control::{ControlHello, ControlRequest, ReplyOk};
    use crate::native_ssh_graphics_fixture::NativeSshFixture;
    use lyrel_core::client::ControlClient;
    use lyrel_core::core::machine::PaneSeed;
    use crate::legacy_terminal::remote::handshake::PaneHandshake;
    use crate::legacy_terminal::{RemoteTerminal, TermSize};
    use crate::legacy_terminal::route::PaneRoute;

    let binary = PathBuf::from(
        std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("matching local server"),
    );
    let fixture = NativeSshFixture::start(&binary);
    lyrel_core::core::config::set_config_dir(fixture.local_config_dir());
    let (app, mut view) = harness(cx);

    let mut spec = fixture.spec();
    spec.shell_integration = true;
    // A shell-local variable proves the exact original shell is reused. Test
    // the real cwd independently of the client's stored fallback.
    let (original, pane_id) = PaneHandshake::spawn_native_ssh(
        TermSize::new(100, 25),
        8,
        17,
        None,
        Box::new(spec.clone()),
        None,
    )
    .unwrap();
    wait_for_window(&app, &mut view, |_, _| original.at_prompt());
    original.write(b"LYREL_RECOVERY_PROBE=original; cd /\n".as_slice());

    restore_tab(
        &app,
        &mut view,
        pane_id,
        spec.clone(),
        fixture.remote_home(),
    );
    wait_for_window(&app, &mut view, |app, cx| {
        app.tabs[0].pane.terminals().first().is_some_and(|pane| {
            let pane = pane.read(cx);
            pane.cwd().as_deref() == Some(std::path::Path::new("/"))
        })
    });
    drop(original);
    let attached = app.read_with(&view, |app, cx| {
        let attached = app.tabs[0].pane.terminals()[0].clone();
        let pane = attached.read(cx);
        assert_eq!(pane.pane_id, pane_id);
        assert_eq!(pane.ssh_spec().as_deref(), Some(&spec));
        attached
    });
    attached.update(&mut view, |pane, _| {
        pane.run_command_line("printf 'RECOVERY_%s=%s@%s:%s\\n' BEFORE \"$LYREL_RECOVERY_PROBE\" \"$(uname -s)\" \"$PWD\"");
    });
    wait_for_window(&app, &mut view, |_, cx| {
        attached
            .read(cx)
            .scrollback_text()
            .contains("RECOVERY_BEFORE=original@Linux:/")
    });
    let panes = || RemoteTerminal::try_list_panes_on(&PaneRoute::Local).unwrap();
    assert_eq!(
        panes()
            .into_iter()
            .map(|pane| pane.pane_id)
            .collect::<Vec<_>>(),
        [pane_id]
    );

    // Use the real daemon hibernate transaction after the workbench captures
    // its sleeping layout. The reply acknowledges that the old pane retired.
    let endpoint = fixture.local_config_dir().join(if cfg!(windows) {
        "control.port"
    } else {
        "control.sock"
    });
    let control = ControlClient::connect_at(
        &endpoint,
        &ControlHello::host_rpc("native-ssh-recovery", "local fixture"),
    )
    .unwrap();
    let workspace = app.read_with(&view, |app, _| app.workspace);
    control
        .request(ControlRequest::WorkspaceCreate {
            name: None,
            workspace: Some(workspace),
        })
        .unwrap();
    let ReplyOk::TabTree(tab) = control
        .request(ControlRequest::TabCreate {
            workspace,
            at: None,
            pane: PaneSeed {
                pane: pane_id,
                cwd: Some("/".into()),
                ssh_spec: Some(Box::new(spec.clone())),
                agent: None,
                shell: None,
            },
            tab: None,
            focus: false,
        })
        .unwrap()
    else {
        panic!("expected a new tab")
    };
    let tab = tab.id;
    drop(attached);
    app.update_in(&mut view, |app, window, cx| {
        assert!(super::SessionLifecycle::sleep(&mut app.tabs, 0, window, cx));
    });
    assert!(matches!(
        control.request(ControlRequest::TabSetHibernated { workspace, tab, hibernated: true }).unwrap(),
        ReplyOk::Panes(retired) if retired == [pane_id]
    ));
    assert!(panes().is_empty());

    app.update_in(&mut view, |app, window, cx| {
        assert!(app.wake_tab(0, window, cx))
    });
    wait_for_window(&app, &mut view, |app, cx| {
        app.tabs[0].pane.terminals().first().is_some_and(|pane| {
            let pane = pane.read(cx);
            pane.cwd().as_deref() == Some(std::path::Path::new("/"))
        })
    });
    let awake = app.read_with(&view, |app, cx| {
        let awake = app.tabs[0].pane.terminals()[0].clone();
        assert_ne!(awake.read(cx).pane_id, pane_id);
        assert_eq!(awake.read(cx).ssh_spec().as_deref(), Some(&spec));
        awake
    });
    awake.update(&mut view, |pane, _| {
        pane.run_command_line("printf 'RECOVERY_%s=%s@%s:%s\\n' AFTER \"${LYREL_RECOVERY_PROBE:-new}\" \"$(uname -s)\" \"$PWD\"");
    });
    wait_for_window(&app, &mut view, |_, cx| {
        awake
            .read(cx)
            .scrollback_text()
            .contains("RECOVERY_AFTER=new@Linux:/")
    });
    let text = awake.read_with(&view, |pane, _| pane.scrollback_text());
    let before_pos = text
        .find("RECOVERY_BEFORE=original@Linux:/")
        .expect("woken native SSH pane must restore pre-hibernation history screen");
    let sep_pos = text
        .find("── ")
        .expect("restored history must be visually separated from the new shell");
    let after_pos = text
        .find("RECOVERY_AFTER=new@Linux:/")
        .expect("new live shell output must appear");
    assert!(
        before_pos < sep_pos && sep_pos < after_pos,
        "history, separator, and new shell output must appear in order: {text:?}"
    );
    assert_eq!(panes().len(), 1);
}

#[test]
fn native_ssh_wake_preserves_local_snapshot_identity_and_skips_attach() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "ui::session_lifecycle::tests_native_ssh::native_ssh_wake_child",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[gpui_kit::test]
#[ignore = "isolates the write-once daemon endpoint in a dedicated subprocess"]
fn native_ssh_wake_child(cx: &mut TestAppContext) {
    let config = tempfile::tempdir().unwrap();
    lyrel_core::core::config::set_config_dir(config.path().to_path_buf());
    lyrel_ui_base::i18n::set_locale("en");
    let (app, mut view) = harness(cx);
    let listener = transport::bind().unwrap();
    listener.set_nonblocking(true).unwrap();
    let (keep_running, shutdown) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let mut successor = None;
        let mut attach_count = 0usize;
        let mut spawn_restores: Vec<Option<crate::daemon::protocol::RestoreFrom>> = Vec::new();
        while !matches!(shutdown.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
            let mut socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("accept: {error}"),
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            transport::authenticate(&mut socket).unwrap();
            while let Ok(message) = ClientMsg::read(&mut socket) {
                let reply = match message {
                    ClientMsg::Negotiate { .. } => DaemonMsg::Version(DaemonVersion::current()),
                    ClientMsg::Attach { .. } => {
                        attach_count += 1;
                        DaemonMsg::Error("wake must not attach".into())
                            .encode(&mut socket)
                            .unwrap();
                        break;
                    }
                    ClientMsg::SpawnNativeSsh {
                        cwd,
                        size,
                        spec,
                        restore,
                        ..
                    } => {
                        assert_eq!((spec.host.as_str(), spec.port), ("recorded.test", 2222));
                        assert_eq!(cwd.as_deref(), Some(std::path::Path::new(RECORDED_DIR)));
                        spawn_restores.push(restore.clone());
                        if spawn_restores.len() == 1 {
                            DaemonMsg::Error("transient ssh connect error".into())
                                .encode(&mut socket)
                                .unwrap();
                            break;
                        }
                        DaemonMsg::Spawned { pane_id: SUCCESSOR }
                            .encode(&mut socket)
                            .unwrap();
                        DaemonMsg::Size(size).encode(&mut socket).unwrap();
                        let banner = restore.as_ref().and_then(|r| r.banner.as_deref());
                        let mut restored = b"OLD_NATIVE_HISTORY\r\n".to_vec();
                        restored.extend_from_slice(
                            &lyrel_core::daemon::pane::restore_preamble_for(banner, false),
                        );
                        restored.extend_from_slice(b"NEW_LIVE_PROMPT\r\n");
                        DaemonMsg::Snapshot(restored).encode(&mut socket).unwrap();
                        successor = Some(socket);
                        break;
                    }
                    _ => continue,
                };
                reply.encode(&mut socket).unwrap();
            }
        }
        drop(successor);
        (attach_count, spawn_restores)
    });

    let spec: NativeSshSpec = serde_json::from_value(serde_json::json!({
        "host": "recorded.test", "port": 2222, "user": "fixture", "auth_mode": "agent"
    }))
    .unwrap();
    let asleep_tab = SessionTab {
        name: Some("Remote shell".into()),
        pane: SessionPane::Leaf {
            cwd: Some(RECORDED_DIR.into()),
            pane_id: Some(ORIGINAL),
            shell: None,
            ssh_spec: Some(Box::new(spec)),
            agent: None,
            agent_session_id: None,
            agent_launch_argv: None,
            agent_session_scope: None,
        },
        presentation: Default::default(),
        group: None,
        last_auto: None,
        tree_id: None,
        hibernated: true,
        asleep_view: None,
    };
    app.update_in(&mut view, |app, window, cx| {
        app.tabs
            .push(crate::ui::tab::Tab::from_asleep(&asleep_tab, None));
        assert!(app.wake_tab(0, window, cx));
    });

    // Wait for the first attempt to fail transiently and then auto-retry and land.
    wait_for_window(&app, &mut view, |app, _| {
        matches!(app.tabs[0].pane.first_leaf(), Some(PaneSlot::Ready(_)))
    });
    let text = app.read_with(&view, |app, cx| {
        let pane = app.tabs[0].pane.terminals()[0].read(cx);
        assert_eq!(pane.pane_id, SUCCESSOR);
        pane.scrollback_text()
    });
    let old_pos = text
        .find("OLD_NATIVE_HISTORY")
        .expect("restored history must appear in woken native SSH pane");
    let sep_pos = text
        .find("── ")
        .expect("visual separator banner must appear between restored history and live shell");
    let new_pos = text
        .find("NEW_LIVE_PROMPT")
        .expect("new live shell output must appear");
    assert!(
        old_pos < sep_pos && sep_pos < new_pos,
        "expected history < separator < live output, got: {text:?}"
    );

    drop(keep_running);
    let (attach_count, spawn_restores) = server.join().unwrap();
    assert_eq!(
        attach_count, 0,
        "waking a hibernated native SSH tab must not send Attach"
    );
    assert_eq!(
        spawn_restores.len(),
        2,
        "expected initial wake attempt plus auto-retry"
    );
    for (attempt, restore) in spawn_restores.iter().enumerate() {
        let restore = restore
            .as_ref()
            .unwrap_or_else(|| panic!("attempt {attempt} dropped restore identity"));
        assert_eq!(
            restore.pane_id, ORIGINAL,
            "verified local snapshot identity must be preserved across reconnect"
        );
        assert!(
            restore
                .banner
                .as_deref()
                .is_some_and(|b| !b.trim().is_empty()),
            "wake restore must supply a non-empty separator banner"
        );
    }
}

fn wait_for_window(
    app: &Entity<LyrelApp>,
    view: &mut VisualTestContext,
    ready: impl Fn(&LyrelApp, &App) -> bool,
) {
    let deadline = Instant::now() + WINDOW_WAIT;
    while !app.read_with(view, &ready) {
        assert!(Instant::now() < deadline, "SSH lifecycle did not settle");
        view.executor().advance_clock(Duration::from_millis(50));
        view.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
}
