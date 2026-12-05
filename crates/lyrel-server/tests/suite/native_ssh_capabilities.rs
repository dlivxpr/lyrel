//! The checked-in terminal producer runs on a Linux PTY reached through the
//! production native SSH router, not a desktop-local protocol simulation.
use lyrel_test_support::native_ssh as fixture;

use std::path::Path;

use fixture::{NativeSshFixture, win_size};
use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg};

#[test]
#[ignore = "requires an explicit isolated Linux SSH endpoint, pinned public host key, identity and compatible candidate server; run alone"]
fn native_ssh_progress_survives_eviction_and_a_fresh_consumer_without_resending() {
    use lyrel_core::daemon::protocol::{PaneProgress, ProgressKind};

    let fixture = NativeSshFixture::start(Path::new(env!("CARGO_BIN_EXE_lyrel-server")));
    let host = fixture.connect_control();
    let sender = fixture.install_script(
        &host,
        "terminal-progress.mjs",
        include_bytes!("../../../../scripts/terminal-progress.mjs"),
        Vec::new(),
    );
    let (mut stream, endpoint) = fixture.connect_pane();
    eprintln!("ACTUAL_PROGRESS_SSH_ENDPOINT {endpoint:?}");
    ClientMsg::Spawn {
        cwd: Some(fixture.remote_home().into()),
        size: win_size(),
        shell: Some(sender),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut stream)
    .unwrap();
    let pane = match DaemonMsg::read(&mut stream).unwrap() {
        DaemonMsg::Spawned { pane_id } => pane_id,
        other => panic!("remote progress producer did not spawn: {other:?}"),
    };
    fixture.track_pane(pane);
    let mut startup = Vec::new();
    while !startup
        .windows(b"q=quit".len())
        .any(|part| part == b"q=quit")
    {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => {
                assert!(startup.len() + bytes.len() < 64 << 10);
                startup.extend_from_slice(&bytes);
            }
            DaemonMsg::Error(error) => panic!("remote startup: {error}"),
            DaemonMsg::Exited { code } => panic!("remote startup exited: {code:?}"),
            _ => {}
        }
    }
    ClientMsg::Input(b"1".to_vec()).encode(&mut stream).unwrap();
    let expected = Some(PaneProgress::new(ProgressKind::Running, Some(42)));
    loop {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Progress(state) if state.is_some() => {
                assert_eq!(state, expected);
                break;
            }
            DaemonMsg::Exited { code } => panic!("progress producer exited: {code:?}"),
            DaemonMsg::Error(error) => panic!("remote progress: {error}"),
            _ => {}
        }
    }
    ClientMsg::Input(b"f".to_vec()).encode(&mut stream).unwrap();
    let marker = b"Progress bytes evicted; detach and reattach this live pane.";
    let mut tail = Vec::new();
    let mut produced = 0usize;
    while !tail.windows(marker.len()).any(|part| part == marker) {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => {
                produced += bytes.len();
                assert!(produced < 12 << 20, "finite producer flood");
                tail.extend_from_slice(&bytes);
                if tail.len() > 64 << 10 {
                    tail.drain(..tail.len() - 1024);
                }
            }
            DaemonMsg::Exited { code } => panic!("flood producer exited: {code:?}"),
            DaemonMsg::Error(error) => panic!("remote flood: {error}"),
            _ => {}
        }
    }
    assert!(
        produced > 8 << 20,
        "original progress bytes leave the real ring"
    );
    ClientMsg::Detach.encode(&mut stream).unwrap();
    drop(stream);
    let (mut stream, restored_endpoint) = fixture.connect_pane();
    assert_eq!(restored_endpoint.instance, endpoint.instance);
    ClientMsg::Attach {
        pane_id: pane,
        size: win_size(),
        allow_remote_clipboard_write: false,
    }
    .encode(&mut stream)
    .unwrap();
    let mut replay = Vec::new();
    loop {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => {
                assert!(
                    replay.len() + bytes.len() <= 9 << 20,
                    "bounded fresh replay"
                );
                replay.extend_from_slice(&bytes);
            }
            DaemonMsg::Progress(state) => {
                assert_eq!(state, expected, "restore current authority, not old OSC");
                break;
            }
            DaemonMsg::Exited { code } => panic!("same pane exited: {code:?}"),
            DaemonMsg::Error(error) => panic!("remote attach: {error}"),
            _ => {}
        }
    }
    assert!(replay.windows(marker.len()).any(|part| part == marker));
    assert!(
        !replay
            .windows(b"\x1b]9;4;1;42\x07".len())
            .any(|part| part == b"\x1b]9;4;1;42\x07")
    );
    ClientMsg::Input(b"q".to_vec()).encode(&mut stream).unwrap();
    let mut cleared = false;
    loop {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Progress(state) => {
                assert_eq!(state, None);
                cleared = true;
            }
            DaemonMsg::Exited { code } => {
                assert_eq!(code, Some(0));
                assert!(cleared, "explicit clear reaches the consumer before exit");
                break;
            }
            DaemonMsg::Error(error) => panic!("remote finish: {error}"),
            _ => {}
        }
    }
}

#[test]
#[ignore = "requires an isolated pinned Linux SSH fixture with an empty Next release directory and a checksummed fixture bundle"]
fn managed_ssh_requires_consent_to_deploy_and_reuses_the_running_runtime() {
    use lyrel_core::daemon::protocol::AuthResponse;
    use lyrel_core::daemon::router::{
        RouteAction, RouteHeader, RoutePrompt, RouteReply, negotiate_with,
    };
    use lyrel_core::daemon::transport;
    use std::process::Command;

    fn required(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("real managed SSH requires {name}"))
    }

    let fixture = NativeSshFixture::start(Path::new(env!("CARGO_BIN_EXE_lyrel-server")));
    let spec = fixture.spec();
    let route = RouteHeader::ssh(fixture.spec()).ensure_runtime();
    let terminal_runtime = required("LYREL_TEST_SSH_LOCAL_RUNTIME");
    let client = required("LYREL_TEST_SSH_LOCAL_CLIENT");
    let mut prompts = 0;
    let mut negotiate = |approve| {
        let endpoint = fixture.local_config_dir().join(if cfg!(windows) {
            "daemon.port"
        } else {
            "daemon.sock"
        });
        let mut stream = transport::connect_endpoint_at(&endpoint).unwrap();
        stream
            .set_read_timeout(Some(fixture::STREAM_WITHIN))
            .unwrap();
        negotiate_with(&mut stream, &route, |_, prompt| match prompt {
            RoutePrompt::Auth { request_id, .. } => Some(RouteReply::Auth {
                request_id,
                response: AuthResponse::Cancelled,
            }),
            RoutePrompt::Install {
                request_id,
                request,
            } => {
                assert_eq!(request.asset, "lyrel-next-linux-x86_64-musl.zip");
                assert!(request.remote_path.starts_with(fixture.remote_home()));
                assert_eq!(request.sha256.len(), 64);
                prompts += 1;
                Some(RouteReply::Install {
                    request_id,
                    approve,
                })
            }
            _ => None,
        })
    };

    let denied = negotiate(false).unwrap_err();
    assert!(denied.to_string().contains("not confirmed"), "{denied}");
    let deployed = negotiate(true).expect("approved managed deployment");
    assert!(
        deployed.performed(RouteAction::EnsureRuntime),
        "{deployed:?}"
    );
    let reused = negotiate(false).expect("reuse without new approval");
    assert_eq!(
        prompts, 2,
        "the already deployed Runtime needs no new consent"
    );
    assert!(reused.performed(RouteAction::EnsureRuntime));
    assert_eq!(deployed.runtime_paths, reused.runtime_paths);
    let (binary, state) = deployed.runtime_paths.unwrap();
    let remote = |args: &[&str]| {
        let output = Command::new(&client)
            .args([
                "managed",
                &terminal_runtime,
                &spec.host,
                &spec.port.to_string(),
                &spec.user,
                &spec.identity_files[0],
                &required("LYREL_TEST_SSH_KNOWN_HOSTS"),
                &binary,
                &state,
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let opened = remote(&["open", "/bin/sh", "-c", "exec sleep 30"]);
    assert!(!opened.trim().is_empty());
    assert!(remote(&["list"]).lines().any(|id| id == opened.trim()));
    remote(&["shutdown"]);
}

#[test]
#[ignore = "requires the isolated pinned Linux SSH fixture and a matching lyrel-server; run alone"]
fn managed_ssh_ends_only_the_confirmed_pane_process_scope() {
    use lyrel_core::daemon::protocol::{EndProcessState, ProcIdentity, ShellSpec};
    use lyrel_core::host::Host as _;
    use std::time::{Duration, Instant};

    let fixture = NativeSshFixture::start(Path::new(env!("CARGO_BIN_EXE_lyrel-server")));
    let host = fixture.connect_control();
    let spawn = || {
        let (mut stream, _) = fixture.connect_pane();
        ClientMsg::Spawn {
            cwd: Some(fixture.remote_home().into()),
            size: win_size(),
            shell: Some(ShellSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "sh -c 'sleep 35 & wait' & wait; sleep 35".into(),
                ],
                args_are_lyrel_defaults: false,
            }),
            owner: None,
            workspace: None,
            restore: None,
            allow_remote_clipboard_write: false,
            await_claim: false,
        }
        .encode(&mut stream)
        .unwrap();
        let DaemonMsg::Spawned { pane_id } = DaemonMsg::read(&mut stream).unwrap() else {
            panic!("expected the managed SSH pane to start");
        };
        fixture.track_pane(pane_id);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(snapshot) = host.pane_procs(pane_id)
                && let Some(parent) = snapshot.procs.iter().find(|p| p.depth == 1)
                && let Some(child) = snapshot.procs.iter().find(|p| p.depth == 2)
            {
                assert!(snapshot.context.unwrap().local_pty);
                return (
                    stream,
                    pane_id,
                    ProcIdentity {
                        pid: parent.pid,
                        started: parent.started,
                    },
                    ProcIdentity {
                        pid: child.pid,
                        started: child.started,
                    },
                );
            }
            assert!(
                Instant::now() < deadline,
                "fixture process tree did not appear"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let (_single_stream, single_pane, single, untouched_child) = spawn();
    let (_tree_stream, tree_pane, tree, tree_child) = spawn();
    assert!(
        host.pane_end_process_plan(tree_pane, single.pid, single.started)
            .unwrap()
            .is_err()
    );
    let single_plan = host
        .pane_end_process_plan(single_pane, single.pid, single.started)
        .unwrap()
        .unwrap();
    assert_eq!(
        single_plan
            .targets
            .iter()
            .map(|p| p.pid)
            .collect::<Vec<_>>(),
        [untouched_child.pid, single.pid]
    );
    let outcome = host.pane_end_process(single_pane, &[single]).unwrap();
    assert_eq!(outcome.len(), 1);
    assert_eq!(
        (outcome[0].pid, outcome[0].state),
        (single.pid, EndProcessState::Ended)
    );
    assert!(host.exists(Path::new(&format!("/proc/{}", untouched_child.pid))));

    let plan = host
        .pane_end_process_plan(tree_pane, tree.pid, tree.started)
        .unwrap()
        .unwrap();
    assert!(plan.complete);
    let scope: Vec<_> = plan
        .targets
        .iter()
        .map(|p| ProcIdentity {
            pid: p.pid,
            started: p.started,
        })
        .collect();
    assert_eq!(scope, [tree_child, tree]);
    let outcomes = host.pane_end_process(tree_pane, &scope).unwrap();
    assert_eq!(
        outcomes
            .iter()
            .map(|o| (o.pid, o.state))
            .collect::<Vec<_>>(),
        [
            (tree_child.pid, EndProcessState::Ended),
            (tree.pid, EndProcessState::Ended)
        ]
    );
}
