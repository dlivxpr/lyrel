use crate::address::Context;
use crate::commands::execute;
use crate::commands::test_support::cli;
use crate::commands::test_support::mock;

#[test]
fn worktree_kimi_task_fails_before_creating_a_checkout_or_touching_any_pane() {
    let repo = tempfile::tempdir().unwrap();
    lyrel_protocol::core::config::set_config_dir(repo.path().join("config"));
    let repo_arg = repo.path().to_str().unwrap();
    for task in ["修复问题\n保留交互", "--model other", "fork source", "/new"] {
        let mut backend = mock();
        let error = execute(
            cli(&[
                "lyrel",
                "worktree",
                "new",
                "--repo",
                repo_arg,
                "--agent",
                "kimi",
                &format!("--task={task}"),
            ]),
            &Context::default(),
            &mut backend,
        )
        .expect_err("Kimi's unavailable interactive task delivery must be explicit");
        assert!(error.to_string().contains("native TUI"), "{error:#}");
        assert!(!error.to_string().contains(task));
        assert!(backend.spawned.is_empty(), "no new pane may be started");
        assert!(
            backend.sent.is_empty(),
            "no existing pane may receive input"
        );
        assert!(
            backend.control_calls.is_empty(),
            "the machine tree must stay untouched"
        );
        assert!(std::fs::read_dir(repo.path()).unwrap().next().is_none());
    }
}

#[test]
fn worktree_with_machine_flag_requires_explicit_repo_path() {
    for args in [
        vec!["lyrel", "-m", "devbox", "worktree", "ls"],
        vec!["lyrel", "-m", "devbox", "worktree", "new", "feat"],
        vec!["lyrel", "-m", "devbox", "worktree", "rm", "feat"],
    ] {
        let mut backend = mock();
        let err = execute(cli(&args), &Context::default(), &mut backend)
            .expect_err("-m worktree without --repo must not fall back to local cwd");
        assert!(
            err.to_string().contains("--repo"),
            "{args:?} should ask for --repo: {err}"
        );
        assert!(
            backend.control_calls.is_empty(),
            "{args:?} must fail before touching the server"
        );
    }
}

#[test]
fn worktree_with_machine_flag_operates_via_remote_control_host() {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;

    use lyrel_protocol::client::ControlClient;
    use lyrel_protocol::core::machine::{PaneNode, Tab, TabId};
    use lyrel_protocol::daemon::control::{
        CONTROL_VERSION, ControlClientMsg, ControlHello, ControlHelloOk, ControlReply,
        ControlRequest, ControlServerMsg, ReplyOk, WireError, feature,
    };
    use lyrel_protocol::daemon::protocol::{PROTOCOL_VERSION, PaneInfo};
    use lyrel_protocol::host::control::ControlHost;
    use lyrel_protocol::host::local::LocalHost;
    use lyrel_protocol::host::{HostId, MTime, Meta};

    let repo_dir = tempfile::tempdir().expect("temp repo");
    let repo = repo_dir.path();
    lyrel_protocol::core::config::set_config_dir(repo.join("config"));
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(repo)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-q", "-m", "init"]);

    let (client_end, server_end) = crate::testbed::stream_pair();
    let server_home = repo.to_string_lossy().into_owned();
    let server = std::thread::spawn(move || {
        let mut r = server_end.try_clone().expect("clone");
        let mut w = server_end;
        let local = LocalHost::new();
        assert!(matches!(
            ControlClientMsg::read(&mut r).expect("read hello"),
            ControlClientMsg::Hello(_)
        ));
        ControlServerMsg::HelloOk(ControlHelloOk {
            control_version: CONTROL_VERSION,
            protocol_version: PROTOCOL_VERSION,
            build: "test-remote".into(),
            separator: local.separator(),
            home: server_home,
            os: local.os().map(str::to_string),
            agent_environment: Some(lyrel_protocol::host::local_agent_environment()),
            features: vec![feature::CONTROL.into()],
            instance: "remote-test".into(),
            started_at: None,
        })
        .encode(&mut w)
        .unwrap();

        let err_reply = |e: std::io::Error| ControlReply::Err(WireError::from_io(&e));

        while let Ok(msg) = ControlClientMsg::read(&mut r) {
            match msg {
                ControlClientMsg::Request { req_id, req } => match req {
                    ControlRequest::ReadDir { dir, root } => {
                        let reply =
                            match local.read_dir(Path::new(&dir), root.as_deref().map(Path::new)) {
                                Ok(entries) => ControlReply::Ok(ReplyOk::Entries(entries)),
                                Err(e) => err_reply(e),
                            };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::Stat { path } => {
                        let reply = match local.stat(Path::new(&path)) {
                            Ok(meta) => ControlReply::Ok(ReplyOk::Meta(meta)),
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::Exists { path } => {
                        ControlServerMsg::Response {
                            req_id,
                            reply: ControlReply::Ok(ReplyOk::Bool(local.exists(Path::new(&path)))),
                        }
                        .encode(&mut w)
                        .unwrap();
                    }
                    ControlRequest::ReadFile { path, max_bytes } => {
                        match local.read_file(Path::new(&path), max_bytes) {
                            Ok(blob) => {
                                let meta = local.stat(Path::new(&path)).unwrap_or(Meta {
                                    is_dir: false,
                                    is_symlink: false,
                                    len: blob.len() as u64,
                                    mtime: Some(MTime { secs: 0, nanos: 0 }),
                                    readonly: false,
                                });
                                ControlServerMsg::ResponseBlob {
                                    req_id,
                                    reply: ControlReply::Ok(ReplyOk::FileMeta { meta }),
                                    blob,
                                }
                                .encode(&mut w)
                                .unwrap();
                            }
                            Err(e) => {
                                ControlServerMsg::Response {
                                    req_id,
                                    reply: err_reply(e),
                                }
                                .encode(&mut w)
                                .unwrap();
                            }
                        }
                    }
                    ControlRequest::CreateDir { path, recursive } => {
                        let reply = match local.create_dir(Path::new(&path), recursive) {
                            Ok(()) => ControlReply::Ok(ReplyOk::Unit),
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::Remove { path, recursive } => {
                        let reply = match local.remove(Path::new(&path), recursive) {
                            Ok(()) => ControlReply::Ok(ReplyOk::Unit),
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::Canonicalize { path } => {
                        let reply = match local.canonicalize(Path::new(&path)) {
                            Ok(p) => {
                                ControlReply::Ok(ReplyOk::Path(p.to_string_lossy().into_owned()))
                            }
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::RepoRoot { path } => {
                        let reply = match local.repo_root(Path::new(&path)) {
                            Ok(p) => ControlReply::Ok(ReplyOk::OptPath(
                                p.map(|p| p.to_string_lossy().into_owned()),
                            )),
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::Git { cwd, args } => {
                        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        let reply = match local.git(Path::new(&cwd), &refs) {
                            Ok(out) => ControlReply::Ok(ReplyOk::Output(out)),
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    ControlRequest::Shells => {
                        let reply = match local.shells() {
                            Ok(inv) => ControlReply::Ok(ReplyOk::Shells(inv)),
                            Err(e) => err_reply(e),
                        };
                        ControlServerMsg::Response { req_id, reply }
                            .encode(&mut w)
                            .unwrap();
                    }
                    other => panic!("unexpected remote worktree request: {other:?}"),
                },
                ControlClientMsg::RequestBlob {
                    req_id,
                    req:
                        ControlRequest::WriteFile(
                            lyrel_protocol::daemon::control::FileWriteTarget::Unconditional {
                                path,
                            },
                        ),
                    blob,
                } => {
                    let reply = match local.write_file(Path::new(&path), &blob) {
                        Ok(meta) => ControlReply::Ok(ReplyOk::Meta(meta)),
                        Err(e) => err_reply(e),
                    };
                    ControlServerMsg::Response { req_id, reply }
                        .encode(&mut w)
                        .unwrap();
                }
                other => panic!("unexpected client message: {other:?}"),
            }
        }
    });

    let client = Arc::new(
        ControlClient::over_stream(
            client_end,
            &ControlHello::host_rpc("unit-token", "unit-host"),
        )
        .expect("handshake"),
    );
    let remote_host = ControlHost::new(
        HostId::from_connection_key("ssh-direct:dev@devbox:22"),
        Arc::clone(&client),
    )
    .into_shared();

    let mut backend = mock();
    backend.host = Some(remote_host);
    let ws_id = backend.machine.workspaces[0].id.to_string();
    let repo_arg = repo.to_str().unwrap();

    // TabCreate reply for `worktree new`.
    backend.replies.push_back(ReplyOk::TabTree(Box::new(Tab {
        id: TabId::new(),
        name: Some("remote-wt".into()),
        group: None,
        last_auto: None,
        root: PaneNode::Leaf { pane: 6 },
        presentation: Default::default(),
        hibernated: false,
    })));
    // TabRename reply.
    backend.replies.push_back(ReplyOk::Unit);

    let created = execute(
        cli(&[
            "lyrel",
            "-m",
            "devbox",
            "worktree",
            "new",
            "remote-wt",
            "--ws",
            &ws_id,
            "--repo",
            repo_arg,
            "--no-setup",
        ]),
        &Context::default(),
        &mut backend,
    )
    .expect("remote worktree new should succeed over ControlHost");
    let created_json = crate::commands::test_support::json_of(created);
    let wt_path = PathBuf::from(created_json["path"].as_str().expect("created path"));
    let wt_pane = created_json["pane"].as_u64().expect("created pane");
    assert_eq!(created_json["branch"], "remote-wt");
    assert!(wt_path.exists());

    // Simulate the spawned remote pane living in the new worktree.
    backend.registry.push(PaneInfo {
        pane_id: wt_pane,
        alive: true,
        cwd: Some(wt_path.clone()),
        title: "sh".into(),
        osc_title: None,
        owner: Some(ws_id.clone()),
    });

    let listed = execute(
        cli(&[
            "lyrel", "-m", "devbox", "worktree", "ls", "--repo", repo_arg,
        ]),
        &Context::default(),
        &mut backend,
    )
    .expect("remote worktree ls should succeed over ControlHost");
    let listed_json = crate::commands::test_support::json_of(listed);
    let rows = listed_json["worktrees"]
        .as_array()
        .expect("worktrees array");
    assert_eq!(rows.len(), 2, "{listed_json}");
    assert_eq!(rows[1]["managed"], true);
    assert_eq!(rows[1]["panes"][0].as_u64(), Some(wt_pane));

    // Refuses removal while pane occupies it unless --close-panes is passed.
    let err = execute(
        cli(&[
            "lyrel",
            "-m",
            "devbox",
            "worktree",
            "rm",
            "remote-wt",
            "--repo",
            repo_arg,
        ]),
        &Context::default(),
        &mut backend,
    )
    .expect_err("rm should refuse while remote pane occupies worktree");
    assert!(err.to_string().contains("--close-panes"), "{err}");

    let removed = execute(
        cli(&[
            "lyrel",
            "-m",
            "devbox",
            "worktree",
            "rm",
            "remote-wt",
            "--repo",
            repo_arg,
            "--close-panes",
        ]),
        &Context::default(),
        &mut backend,
    )
    .expect("remote worktree rm --close-panes should succeed");
    let removed_json = crate::commands::test_support::json_of(removed);
    assert_eq!(removed_json["snapshot"], "refs/lyrel/trash/remote-wt");
    assert_eq!(backend.killed, vec![wt_pane]);
    assert!(!wt_path.exists());

    client.close();
    server.join().expect("server thread");
}
