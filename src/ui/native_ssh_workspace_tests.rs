// Real pinned SSH workspace ownership through the rooted workbench supervisor.
use super::*;
use gpui_kit::{TestAppContext, VisualContext as _};

fn wait_for_link(cx: &mut TestAppContext, host: HostId) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        cx.run_until_parked();
        if cx.update(|cx| {
            cx.try_global::<RemoteLinks>()
                .and_then(|links| links.machines.get(&host))
                .is_some_and(|link| !link.attempting && link.state == LinkState::Attached)
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "real native SSH reconnect did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn attachment(host: &RemoteHost, workspace: WorkspaceId) -> lyrel_core::core::machine::Attachment {
    match host
        .client()
        .call(ControlRequest::workspace_tree(workspace))
        .unwrap()
    {
        ReplyOk::WorkspaceTree(tree) => tree.attachment.clone().expect("workspace holder"),
        other => panic!("expected real workspace tree, got {other:?}"),
    }
}

struct OwnedWorkspace(Arc<RemoteHost>, WorkspaceId);
impl Drop for OwnedWorkspace {
    fn drop(&mut self) {
        let _ = self
            .0
            .client()
            .call(ControlRequest::WorkspaceRemove { workspace: self.1 });
    }
}

#[gpui_kit::test]
#[ignore = "requires explicit isolated pinned native SSH/SFTP and same-commit server; run alone"]
fn native_ssh_workspace_reconnect_yields_to_active_client(cx: &mut TestAppContext) {
    let binary = PathBuf::from(
        std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("same-commit local server"),
    );
    let mut fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
    lyrel_core::core::config::set_config_dir(fixture.local_config_dir());
    let observer = fixture.connect_control();
    let remote_id = WorkspaceId::new();
    assert!(matches!(
        observer
            .client()
            .call(ControlRequest::WorkspaceCreate {
                name: Some("isolated reconnect ownership".into()),
                workspace: Some(remote_id),
            })
            .unwrap(),
        ReplyOk::WorkspaceTree(_)
    ));
    let mut owned = OwnedWorkspace(observer.clone(), remote_id);

    let (app, vcx) = crate::ui::app::test_window::harness(cx);
    let (other_window, other_vcx) = crate::ui::app::test_window::harness(cx);
    let spec = fixture.spec();
    let mut profile = crate::core::ssh_profile::SshProfile::new("isolated lifecycle");
    profile.host = spec.host;
    profile.port = spec.port;
    profile.user = spec.user;
    profile.identity_files = spec.identity_files;
    profile.auth = crate::core::ssh_profile::AuthMode::PublicKey;
    profile.verify_host_keys = Some(true);
    profile.shell_integration = false;
    let target = RemoteTarget::Profile { id: profile.id };
    let host = target.host_id();
    let workspace = app.read_with(cx, |app, _| app.workspace);
    let local_workspace = other_window.read_with(cx, |app, _| app.workspace);
    cx.update(|cx| {
        cx.global_mut::<Config>().ssh_profiles.push(profile);
        crate::ui::windows::WindowRegistry::init(cx);
        crate::ui::windows::WindowRegistry::register(
            cx,
            workspace,
            vcx.window_handle(),
            app.downgrade(),
        );
        crate::ui::windows::WindowRegistry::register(
            cx,
            local_workspace,
            other_vcx.window_handle(),
            other_window.downgrade(),
        );
        let mut remote = lyrel_ui_base::session::WindowView::on_remote(RemoteRef::new(
            target.clone(),
            remote_id,
        ));
        remote.id = workspace;
        remote.open = true;
        let local = lyrel_ui_base::session::WindowView {
            id: local_workspace,
            open: true,
            ..Default::default()
        };
        WorkspaceStore::install_for_test(
            cx,
            lyrel_ui_base::session::WindowViews {
                views: vec![remote, local],
                active: Some(workspace),
            },
        );
        launch_attempt(cx, host, target.clone());
    });
    wait_for_link(cx, host);
    let first = attachment(&observer, remote_id);
    assert_eq!(first.hostname, remote_connect::client_hostname());

    // Lose the actual transport while this window is away. A different real
    // control client acquires the workspace before its reconnect can run.
    fixture.restart_router();
    cx.update(|cx| {
        desktop_lookups::HostLinks::remove(cx, host);
        RemoteLinks::mark(cx, host, |link| {
            link.state = LinkState::Reconnecting;
            link.attach_sent.clear();
        });
    });
    let other = fixture.connect_control_as(
        &target.connection_key(),
        "isolated-active-client",
        "isolated-other-desktop",
    );
    owned.0 = other.clone();
    assert!(matches!(
        other
            .client()
            .call(ControlRequest::WorkspaceAttach {
                id: remote_id.to_string()
            })
            .unwrap(),
        ReplyOk::Attached { .. }
    ));
    assert_eq!(
        attachment(&other, remote_id).hostname,
        "isolated-other-desktop"
    );
    cx.update(|cx| launch_attempt(cx, host, target.clone()));
    wait_for_link(cx, host);
    assert_eq!(
        attachment(&other, remote_id).hostname,
        "isolated-other-desktop",
        "automatic reconnect stole the active client's workspace"
    );
    cx.update(|cx| {
        assert_eq!(
            RemoteLinks::status_of(cx, workspace),
            Some(RemoteStatus::Preempted {
                by: "isolated-other-desktop".into()
            })
        );
        pump_attachments(cx, host);
    });
    cx.background_executor.run_until_parked();
    cx.run_until_parked();
    assert_eq!(
        attachment(&other, remote_id).hostname,
        "isolated-other-desktop",
        "the next supervisor pass stole the yielded workspace"
    );
    cx.update(|cx| {
        RemoteLinks::retry_now(cx, workspace);
        pump_attachments(cx, host);
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if attachment(&other, remote_id).hostname != "isolated-other-desktop" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "explicit Take Back failed to acquire the workspace"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        attachment(&other, remote_id).hostname,
        remote_connect::client_hostname()
    );
    assert_eq!(
        other_window.read_with(cx, |app, _| app.workspace),
        local_workspace,
        "unrelated rooted window remains valid"
    );
}

#[gpui_kit::test]
#[ignore = "requires isolated pinned SSH, matching servers and LYREL_TEST_SSH_PI pointing to official Pi 1.4.0 on the fixture host"]
fn native_ssh_history_resumes_in_its_own_directory_and_preserves_the_busy_pane(
    cx: &mut TestAppContext,
) {
    use crate::ui::agent_launch::ResumeSessionRequest;
    use lyrel_core::core::cli_agent::CLIAgent;
    use lyrel_core::host::Host as _;
    use lyrel_core::host::session_operations::SessionScope;
    use rio_vt::crosswords::grid::Dimensions as _;
    use rio_vt::crosswords::pos::{Column, Line};

    let binary = PathBuf::from(
        std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("same-commit local server"),
    );
    let pi = std::env::var("LYREL_TEST_SSH_PI").expect("isolated Linux Pi executable");
    assert!(pi.starts_with('/') && !pi.contains(['\'', '\n', '\r']));
    let fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
    lyrel_core::core::config::set_config_dir(fixture.local_config_dir());
    let (app, mut view) = crate::ui::app::test_window::harness(cx);
    let observer = fixture.connect_control();
    let source = fixture.remote_path("project");
    let elsewhere = fixture.remote_path("elsewhere");
    let store = fixture.remote_path("sessions");
    let agent_home = fixture.remote_path("pi-agent");
    for directory in [&source, &elsewhere, &store, &agent_home] {
        observer.create_dir(directory, true).unwrap();
    }
    let file = observer.join(&store, "resume.jsonl");
    let native_id = "63630000-0000-4000-8000-000000000365";
    let title = "Managed Pi history proof";
    let timestamp = "2026-11-21T00:00:00Z";
    let header = serde_json::json!({"type":"session", "version":3, "id":native_id, "timestamp":timestamp, "cwd":source});
    let message = serde_json::json!({"type":"message", "id":"a1000001", "parentId":null, "timestamp":timestamp, "message":{"role":"user", "content":title, "timestamp":1795219200000_u64}});
    observer
        .write_file(&file, format!("{header}\n{message}\n").as_bytes())
        .unwrap();
    observer.write_file(&observer.join(&agent_home, "settings.json"), br#"{"quietStartup":true,"enableInstallTelemetry":false,"enableAnalytics":false,"cacheWarming":"off","compaction":{"enabled":false}}"#).unwrap();

    let remote = WorkspaceId::new();
    assert!(matches!(
        observer
            .client()
            .call(ControlRequest::WorkspaceCreate {
                name: Some("isolated history resume".into()),
                workspace: Some(remote),
            })
            .unwrap(),
        ReplyOk::WorkspaceTree(_)
    ));
    let _owned = OwnedWorkspace(observer.clone(), remote);
    let spec = fixture.spec();
    let mut profile = crate::core::ssh_profile::SshProfile::new("isolated history resume");
    profile.host = spec.host;
    profile.port = spec.port;
    profile.user = spec.user;
    profile.identity_files = spec.identity_files;
    profile.auth = crate::core::ssh_profile::AuthMode::PublicKey;
    profile.verify_host_keys = Some(true);
    let target = RemoteTarget::Profile { id: profile.id };
    let host = target.host_id();
    let workspace = app.read_with(cx, |app, _| app.workspace);
    let handle = view.window_handle();
    cx.update(|cx| {
        let config = cx.global_mut::<Config>();
        config.ssh_profiles.push(profile);
        config.agent_launch.insert(
            "pi".into(),
            format!("'{pi}' --offline --no-extensions --no-skills --no-mcp --no-context-files"),
        );
        crate::ui::windows::WindowRegistry::register(cx, workspace, handle, app.downgrade());
        let mut view =
            lyrel_ui_base::session::WindowView::on_remote(RemoteRef::new(target.clone(), remote));
        view.id = workspace;
        view.open = true;
        WorkspaceStore::install_for_test(
            cx,
            lyrel_ui_base::session::WindowViews {
                views: vec![view],
                active: Some(workspace),
            },
        );
        launch_attempt(cx, host, target);
    });
    wait_for_link(cx, host);
    assert_eq!(
        attachment(&observer, remote).hostname,
        remote_connect::client_hostname()
    );

    view.simulate_resize(gpui_kit::size(gpui_kit::px(1900.), gpui_kit::px(900.)));
    app.update_in(&mut view, |app, window, cx| {
        app.new_tab_slot(Some(elsewhere.clone()), None, window, cx)
            .expect("remote shell slot");
    });
    let wait = |view: &mut gpui_kit::VisualTestContext,
                label,
                condition: &mut dyn FnMut(&mut gpui_kit::App) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(35);
        loop {
            view.executor().advance_clock(Duration::from_millis(50));
            view.run_until_parked();
            if view.update(|_, cx| condition(cx)) {
                break;
            }
            assert!(Instant::now() < deadline, "{label}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let active_terminals = |cx: &gpui_kit::App| {
        let tabs = &app.read(cx).tabs;
        tabs[tabs.active_index()].pane.terminals()
    };
    let mut panes = Vec::new();
    wait(
        &mut view,
        "managed shell did not report its prompt and cwd",
        &mut |cx| {
            panes = active_terminals(cx);
            panes.first().is_some_and(|pane| {
                let pane = pane.read(cx);
                pane.host_id() == host
                    && pane.host_cwd().as_deref() == Some(elsewhere.as_path())
                    && pane.terminal.at_prompt()
            })
        },
    );
    let original = panes.remove(0);
    fixture.track_pane(original.read_with(cx, |pane, _| pane.pane_id));
    original.update(&mut view, |pane, _| pane.run_command_line("sleep 120"));
    wait(
        &mut view,
        "the original pane did not start sleep",
        &mut |cx| {
            let pane = original.read(cx);
            !pane.terminal.at_prompt() && pane.terminal.running_command().contains("sleep 120")
        },
    );

    let mut scope = SessionScope::default();
    scope.environment.insert(
        "PI_CODING_AGENT_DIR".into(),
        agent_home.to_string_lossy().into_owned(),
    );
    scope.session_dir = Some(store);
    scope.session_file = Some(file);
    app.update_in(&mut view, |app, window, cx| {
        app.resume_session(
            ResumeSessionRequest {
                agent: CLIAgent::Pi,
                session_id: native_id.into(),
                cwd: Some(source.clone()),
                host_id: host,
                scope: Some(scope),
                fork: false,
            },
            window,
            cx,
        );
    });
    let mut restored_id = None;
    wait(
        &mut view,
        "the right split did not display the saved Pi message",
        &mut |cx| {
            let panes = active_terminals(cx);
            let [first, second] = panes.as_slice() else {
                return false;
            };
            assert_eq!(
                first.entity_id(),
                original.entity_id(),
                "the original pane still occupies the left side"
            );
            let pane = second.read(cx);
            if restored_id.is_none() && pane.host_id() == host {
                fixture.track_pane(pane.pane_id);
                restored_id = Some(pane.pane_id);
            }
            if pane.host_id() != host || pane.host_cwd().as_deref() != Some(source.as_path()) {
                return false;
            }
            let terminal = pane.terminal.term.lock();
            let grid = &terminal.grid;
            (0..grid.screen_lines() as i32).any(|line| {
                let line: String = (0..grid.columns())
                    .map(|col| grid[Line(line)][Column(col)].c())
                    .collect();
                line.contains(title)
            })
        },
    );
    assert!(
        original.read_with(cx, |pane, _| {
            !pane.terminal.at_prompt()
                && !pane.terminal.exited
                && pane.terminal.running_command().contains("sleep 120")
        }),
        "the original pane's program remains running"
    );
}

#[gpui_kit::test]
#[ignore = "requires a pinned Linux SSH fixture with a disposable managed Hermes store"]
fn native_ssh_hermes_batch_keeps_the_confirmed_store_scope(_: &mut TestAppContext) {
    use lyrel_core::core::cli_agent::CLIAgent;
    use lyrel_core::host::Host as _;
    use lyrel_core::host::session_operations::{SessionErrorKind, SessionScope, batch::*};

    let binary = PathBuf::from(std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").unwrap());
    let fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
    let host = fixture.connect_control();
    let installation = format!("{}/lyrel-363-hermes-runtime", fixture.remote_home());
    let store = format!("{installation}/home");
    let launcher = format!("{installation}/bin/hermes");
    let root = std::env::var("LYREL_TEST_SSH_HERMES_BATCH_ROOT").unwrap();
    assert!(root.starts_with("lyrel-fixture-"));
    assert!(
        root.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    );
    let child = format!("{root}-delegate");
    let branch = format!("{root}-branch");
    let artifact = |id: &str| PathBuf::from(format!("{store}/sessions/{id}.jsonl"));
    for id in [&root, &child, &branch] {
        assert!(
            host.exists(&artifact(id)),
            "missing disposable Hermes artifact {id}"
        );
    }

    let mut scope = SessionScope::default();
    scope
        .environment
        .insert("HERMES_HOME".into(), store.clone());
    scope.environment.insert(
        "HERMES_RUNTIME_DIR".into(),
        format!("{installation}/runtime"),
    );
    let group = SessionBatchPrepareGroup {
        cwd: PathBuf::from(fixture.remote_home()),
        launch_argv: vec![launcher, "chat".into(), "--cli".into()],
        scope,
        source_ids: vec![root.clone()],
    };
    let prepare = |expected_host| {
        SessionBatchRequest::Prepare(Box::new(SessionBatchPrepare {
            expected_host,
            agent: CLIAgent::Hermes,
            groups: vec![group.clone()],
        }))
    };
    assert_eq!(
        host.session_batch(&prepare(0)).unwrap_err().kind,
        SessionErrorKind::WrongHost
    );
    let planned = host.session_batch(&prepare(host.id().0)).unwrap();
    let plan = &planned.group_results()[0].items[0];
    assert_eq!(plan.status, SessionBatchStatus::Eligible, "{plan:?}");
    assert_eq!(plan.delete_ids, [root.clone(), child.clone()]);

    let execute = |expected_delete_ids| {
        host.session_batch(&SessionBatchRequest::Execute(Box::new(
            SessionBatchExecute {
                expected_host: host.id().0,
                agent: CLIAgent::Hermes,
                groups: vec![SessionBatchExecuteGroup {
                    cwd: group.cwd.clone(),
                    launch_argv: group.launch_argv.clone(),
                    scope: group.scope.clone(),
                    confirmations: vec![SessionBatchConfirmation {
                        source_id: root.clone(),
                        expected_delete_ids,
                    }],
                }],
            },
        )))
        .unwrap()
    };
    let stale = execute(vec![root.clone()]);
    assert_eq!(
        stale.group_results()[0].items[0].status,
        SessionBatchStatus::Skipped
    );
    assert!(host.exists(&artifact(&root)));
    let deleted = execute(plan.delete_ids.clone());
    let item = &deleted.group_results()[0].items[0];
    assert_eq!(item.status, SessionBatchStatus::Deleted, "{item:?}");
    assert!(!host.exists(&artifact(&root)));
    assert!(!host.exists(&artifact(&child)));
    assert!(host.exists(&artifact(&branch)));
}

#[gpui_kit::test]
#[ignore = "requires an isolated pinned Linux SSH fixture and matching servers"]
fn native_ssh_lyrel_usage_identifies_the_remote_daemon(_: &mut TestAppContext) {
    use lyrel_core::host::{
        Host as _,
        lyrel_usage::{LyrelUsageState, ProcessMetricUnavailable},
    };

    let binary = PathBuf::from(std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").unwrap());
    let fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
    let host = fixture.connect_control();
    let ReplyOk::Status(status) = host.client().call(ControlRequest::Status).unwrap() else {
        panic!("the SSH daemon did not return its identity");
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let metrics = host.host_metrics().unwrap();
        let usage = metrics
            .lyrel_usage()
            .expect("remote Lyrel usage capability");
        assert_eq!(usage.instance(), host.peer().instance);
        assert_eq!(usage.hostname(), metrics.hostname());
        match usage.state() {
            LyrelUsageState::Sample(sample) => {
                let server = sample.server();
                assert_eq!(server.pid(), status.pid);
                assert!(server.memory_used_bytes() > 0);
                assert_eq!(
                    server.gpu(),
                    Some(Err(ProcessMetricUnavailable::Unsupported))
                );
                assert_eq!(
                    server.network(),
                    Some(Err(ProcessMetricUnavailable::Unsupported))
                );
                break;
            }
            LyrelUsageState::Waiting => {
                assert!(
                    Instant::now() < deadline,
                    "remote process sampler did not prime"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            LyrelUsageState::Unavailable(reason) => panic!("Lyrel usage unavailable: {reason}"),
        }
    }
}

fn wait(
    view: &mut gpui_kit::VisualTestContext,
    mut ready: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        view.run_until_parked();
        if ready(view) {
            break;
        }
        assert!(Instant::now() < deadline, "native editor did not settle");
        view.executor().advance_clock(Duration::from_millis(250));
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[gpui_kit::test]
#[ignore = "requires isolated pinned SSH and matching Linux and desktop servers"]
fn native_ssh_independent_editors_recover_the_losing_draft(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::host::Host as _;
    use lyrel_ui_base::actions::EditorSaveAs;
    use lyrel_ui_base::i18n::{L10nKey, t};

    let binary = PathBuf::from(
        std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("same-commit local server"),
    );
    let fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
    lyrel_core::core::config::set_config_dir(fixture.local_config_dir());
    let a_host = fixture.connect_control_as("draft-a", "draft-a", "fixture-a");
    let b_host = fixture.connect_control_as("draft-b", "draft-b", "fixture-b");
    assert_eq!(a_host.peer().instance, b_host.peer().instance);
    assert_ne!(a_host.id(), b_host.id());
    let (a, mut a_view, _a_streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    let (b, mut b_view, _b_streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    const A_EDIT: &str = "client A\nfirst line\nlast A\n";
    const B_EDIT: &str = "client B\nfirst line\nlast B\n";
    let root = fixture.remote_path("drafts");
    a_host.create_dir(&root, true).unwrap();
    for (round, order) in [[0, 1], [1, 0]].into_iter().enumerate() {
        let original = a_host.join(&root, &format!("original-{round}.txt"));
        let alternate = a_host.join(&root, &format!("recovered-{round}.txt"));
        a_host.write_file(&original, b"common baseline\n").unwrap();
        let mut editors = [
            (&a, &mut a_view, &a_host, A_EDIT),
            (&b, &mut b_view, &b_host, B_EDIT),
        ];
        for (app, view, host, text) in &mut editors {
            app.update_in(*view, |app, window, cx| {
                app.editor_open_on_host((*host).clone(), &original, window, cx);
            });
            wait(view, |view| {
                app.read_with(view, |app, cx| {
                    app.active_buffer(cx)
                        .is_some_and(|file| file.path == original)
                })
            });
            view.update(|window, cx| {
                window.press("secondary-a", cx);
                window.input(text, cx);
            });
            wait(view, |view| {
                app.read_with(view, |app, cx| app.active_buffer(cx).unwrap().dirty)
            });
        }
        let (winner, view, host, winning) = &mut editors[order[0]];
        view.update(|window, cx| window.press("secondary-s", cx));
        wait(view, |view| {
            winner.read_with(view, |app, cx| {
                app.active_buffer(cx)
                    .is_some_and(|file| !file.dirty && !file.saving)
            })
        });
        assert_eq!(host.read_file(&original, 4096).unwrap(), winning.as_bytes());
        let winning = *winning;
        let (loser, view, host, losing) = &mut editors[order[1]];
        view.update(|window, cx| window.press("secondary-s", cx));
        wait(view, |view| view.has_pending_prompt());
        loser.read_with(*view, |app, cx| {
            let file = app.active_buffer(cx).unwrap();
            assert!(file.dirty && file.conflict.is_some());
            assert_eq!(
                file.input.code().unwrap().read(cx).text().to_string(),
                *losing
            );
        });
        assert_eq!(host.read_file(&original, 4096).unwrap(), winning.as_bytes());
        view.simulate_prompt_answer(t(L10nKey::Cancel));
        view.run_until_parked();
        view.dispatch_action(EditorSaveAs);
        view.run_until_parked();
        view.update(|window, cx| {
            window.press("secondary-a", cx);
            window.input(alternate.to_str().unwrap(), cx);
            window.press("enter", cx);
        });
        wait(view, |view| {
            loser.read_with(view, |app, cx| {
                app.active_buffer(cx)
                    .is_some_and(|file| file.path == alternate && !file.saving && !file.dirty)
            })
        });
        assert_eq!(host.read_file(&alternate, 4096).unwrap(), losing.as_bytes());
        assert_eq!(host.read_file(&original, 4096).unwrap(), winning.as_bytes());
    }
}

#[gpui_kit::test]
#[ignore = "requires isolated pinned SSH, Git, and matching Linux and desktop servers"]
fn native_ssh_staged_diff_reads_remote_index(cx: &mut TestAppContext) {
    use crate::ui::diff_overlay::DiffLoad;
    use crate::ui::scm::diff::{DiffSource, LineKind};
    use lyrel_core::host::Host as _;
    use lyrel_ui_base::host_registry::HostRegistry;

    let binary = PathBuf::from(
        std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("same-commit local server"),
    );
    let fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
    lyrel_core::core::config::set_config_dir(fixture.local_config_dir());
    let a_host = fixture.connect_control();
    let (a, mut a_view, _a_streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    let root = fixture.remote_path("review");
    a_host.create_dir(&root, true).unwrap();
    let git = |args: &[&str]| {
        let output = a_host.git(&root, args).unwrap();
        assert_eq!(output.status, Some(0), "git {args:?}: {:?}", output.stderr);
        output.stdout
    };
    git(&["init", "--quiet"]);
    let review = a_host.join(&root, "review.txt");
    a_host.write_file(&review, b"committed\n").unwrap();
    git(&["add", "--", "review.txt"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "fixture",
    ]);
    a_host.write_file(&review, b"staged only\n").unwrap();
    git(&["add", "--", "review.txt"]);
    a_host.write_file(&review, b"worktree only\n").unwrap();
    a.update_in(&mut a_view, |app, window, cx| {
        HostRegistry::insert(cx, a_host.clone());
        app.open_diff_overlay(
            a_host.id(),
            root.clone(),
            DiffSource::Staged,
            Some("review.txt".into()),
            window,
            cx,
        );
    });
    wait(&mut a_view, |view| {
        a.read_with(view, |app, _| {
            let Some(diff) = &app.tabs[0].diff_overlay else {
                return false;
            };
            let DiffLoad::Ready(snapshot) = &diff.load else {
                return false;
            };
            assert_eq!(diff.host_id, a_host.id());
            let inserted: Vec<_> = snapshot
                .files
                .iter()
                .flat_map(|file| &file.hunks)
                .flat_map(|hunk| &hunk.lines)
                .filter(|line| line.kind == LineKind::Added)
                .map(|line| line.text.as_str())
                .collect();
            assert_eq!(inserted, ["staged only"]);
            true
        })
    });
    a.update_in(&mut a_view, |app, window, cx| {
        app.close_diff_overlay(window, cx)
    });
    assert_eq!(a_host.read_file(&review, 4096).unwrap(), b"worktree only\n");
    assert_eq!(git(&["show", ":review.txt"]), b"staged only\n");
}
