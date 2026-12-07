// Whole-window GPUI consumer tests for Go to Directory… and Insert Path / File / Photo… (#574).
//
// Exercises real `LyrelApp` windows, Host-backed `RemoteDirectoryBrowser`,
// `TerminalView` idle/draft/unknown/cross-host checks, shell quoting for
// spaces/quotes/Chinese paths, and `#571`'s upload-then-deliver pipeline.

struct GoToDirFakeHost {
    id: lyrel_ui_base::host_ops::HostId,
    dirs: std::collections::HashMap<std::path::PathBuf, Vec<lyrel_core::host::Entry>>,
}

impl GoToDirFakeHost {
    fn new(id: lyrel_ui_base::host_ops::HostId) -> std::sync::Arc<Self> {
        let dir = |name: &str| lyrel_core::host::Entry {
            name: name.into(),
            is_dir: true,
            is_symlink: false,
            ignored: false,
        };
        let mut dirs = std::collections::HashMap::new();
        dirs.insert(std::path::PathBuf::from("/"), vec![dir("home")]);
        dirs.insert(std::path::PathBuf::from("/home"), vec![dir("dev")]);
        dirs.insert(
            std::path::PathBuf::from("/home/dev"),
            vec![dir("my projects")],
        );
        dirs.insert(
            std::path::PathBuf::from("/home/dev/my projects"),
            vec![dir("O'Brien")],
        );
        dirs.insert(
            std::path::PathBuf::from("/home/dev/my projects/O'Brien"),
            vec![dir(r#"项目 "资料""#)],
        );
        dirs.insert(
            std::path::PathBuf::from(r#"/home/dev/my projects/O'Brien/项目 "资料""#),
            vec![],
        );
        std::sync::Arc::new(Self { id, dirs })
    }
}

impl lyrel_core::host::Host for GoToDirFakeHost {
    fn id(&self) -> lyrel_ui_base::host_ops::HostId {
        self.id
    }
    fn os(&self) -> Option<&str> {
        Some("linux")
    }
    fn separator(&self) -> char {
        '/'
    }
    fn is_absolute(&self, p: &std::path::Path) -> bool {
        lyrel_core::host::path::is_absolute(p, '/')
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn is_machine_host(&self) -> bool {
        true
    }
    fn read_dir(
        &self,
        path: &std::path::Path,
        _root: Option<&std::path::Path>,
    ) -> std::io::Result<Vec<lyrel_core::host::Entry>> {
        self.dirs
            .get(path)
            .cloned()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn stat(&self, _: &std::path::Path) -> std::io::Result<lyrel_core::host::Meta> {
        unimplemented!()
    }
    fn read_file(&self, _: &std::path::Path, _: u64) -> std::io::Result<Vec<u8>> {
        unimplemented!()
    }
    fn canonicalize(&self, p: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        Ok(p.to_path_buf())
    }
    fn search(
        &self,
        _: &[std::path::PathBuf],
        _: &str,
        _: usize,
        _: usize,
        _: bool,
    ) -> std::io::Result<Vec<lyrel_core::host::SearchHit>> {
        unimplemented!()
    }
    fn search_content(
        &self,
        _: &[std::path::PathBuf],
        _: &lyrel_core::host::ContentQuery,
        _: &lyrel_core::host::ContentLimits,
    ) -> std::io::Result<lyrel_core::host::ContentResults> {
        unimplemented!()
    }
    fn write_file(&self, _: &std::path::Path, _: &[u8]) -> std::io::Result<lyrel_core::host::Meta> {
        unimplemented!()
    }
    fn create_file_new(&self, _: &std::path::Path) -> std::io::Result<()> {
        unimplemented!()
    }
    fn create_dir(&self, _: &std::path::Path, _: bool) -> std::io::Result<()> {
        unimplemented!()
    }
    fn remove(&self, _: &std::path::Path, _: bool) -> std::io::Result<()> {
        unimplemented!()
    }
    fn rename(&self, _: &std::path::Path, _: &std::path::Path) -> std::io::Result<()> {
        unimplemented!()
    }
    fn repo_root(&self, _: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
        unimplemented!()
    }
    fn git(&self, _: &std::path::Path, _: &[&str]) -> std::io::Result<lyrel_core::host::Output> {
        unimplemented!()
    }
    fn shells(&self) -> std::io::Result<lyrel_core::host::ShellInventory> {
        unimplemented!()
    }
    fn watch(&self, _: &[std::path::PathBuf]) -> std::io::Result<lyrel_core::host::WatchSub> {
        unimplemented!()
    }
}

fn settle_go_to_dir_browser(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut gpui_kit::VisualTestContext,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        vcx.run_until_parked();
        let done = app.read_with(vcx, |app, _| {
            app.remote_dir_browser
                .as_ref()
                .is_none_or(|state| !state.browser.loading)
        });
        if done {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for Go to Directory remote browser"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn command_palette_exposes_go_to_directory_and_insert_path_or_file(cx: &mut TestAppContext) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        let kinds: Vec<_> = app
            .search_input(window, cx)
            .build(cx)
            .actions
            .into_iter()
            .map(|c| c.kind)
            .collect();
        assert!(
            kinds.contains(&crate::ui::search::CommandKind::GoToDirectory),
            "command palette must expose Go to Directory…"
        );
        assert!(
            kinds.contains(&crate::ui::search::CommandKind::InsertPathOrFile),
            "command palette must expose Insert Path / File / Photo…"
        );
    });
}

#[gpui_kit::test]
fn go_to_directory_on_remote_host_browses_via_host_and_cds_in_place_when_idle_and_empty(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let target = lyrel_ui_base::session::RemoteTarget::Direct {
        user: "dev".into(),
        host: "remote-574".into(),
        port: 22,
    };
    let host_id = target.host_id();
    let host: lyrel_ui_base::host_ops::SharedHost = GoToDirFakeHost::new(host_id);
    let pane_ws = crate::legacy_terminal::route::PaneWorkspace {
        workspace: lyrel_ui_base::session::WorkspaceId::new(),
        target: target.clone(),
        spec: None,
        label: Some("remote-574".into()),
        resize_echo: false,
    };

    app.update_in(&mut vcx, |app, window, cx| {
        lyrel_ui_base::session::WorkspaceStore::install_for_test(
            cx,
            lyrel_ui_base::session::WindowViews::default(),
        );
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, host.clone());
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            host_id,
            Some(std::path::PathBuf::from("/home/dev")),
        );
        let remote = lyrel_ui_base::session::RemoteRef::new(
            target,
            lyrel_ui_base::session::WorkspaceId::new(),
        );
        let ws = lyrel_ui_base::session::WorkspaceStore::claim_remote(cx, remote);
        app.switch_workspace(Some(ws), window, cx);
    });
    vcx.run_until_parked();

    let (view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5741, Some(pane_ws));
    remote_drag_drop_prime_prompt(&view, &mut daemon, &mut vcx);

    // Open Go to Directory… — must browse through the remote Host, not local FS.
    app.update_in(&mut vcx, |app, window, cx| {
        app.go_to_directory(window, cx);
    });
    settle_go_to_dir_browser(&app, &mut vcx);

    let target_dir = std::path::PathBuf::from(r#"/home/dev/my projects/O'Brien/项目 "资料""#);
    app.update_in(&mut vcx, |app, window, cx| {
        let state = app.remote_dir_browser.as_ref().expect("browser open");
        assert_eq!(state.browser.host, host_id);
        assert_eq!(state.browser.current, std::path::PathBuf::from("/home/dev"));
        app.browse_remote_dir(target_dir.clone(), window, cx);
    });
    settle_go_to_dir_browser(&app, &mut vcx);

    app.update_in(&mut vcx, |app, window, cx| {
        app.confirm_remote_dir_browser(window, cx);
    });
    vcx.run_until_parked();

    // Must cd in place without creating a second pane, with POSIX quoting for
    // spaces, quotes, and Chinese characters.
    let pane_count = app.read_with(&vcx, |app, _| {
        app.tabs.get(app.tabs.active_index()).unwrap().pane.leaves().len()
    });
    assert_eq!(pane_count, 1, "idle empty shell on same host must cd in place");

    let sent = String::from_utf8(next_input(&mut daemon)).expect("utf8 cd command");
    assert_eq!(
        sent,
        "cd '/home/dev/my projects/O'\\''Brien/项目 \"资料\"'\r",
        "must quote spaces, single/double quotes, and Chinese characters for POSIX remote host"
    );
}

#[gpui_kit::test]
fn go_to_directory_splits_right_and_focuses_when_foreground_program_running(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (orig_view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5742, None);

    // Report a running foreground command (at_prompt = false).
    DaemonMsg::Prompt {
        active: true,
        at_prompt: false,
        last_exit: None,
    }
    .encode(&mut daemon)
    .unwrap();
    vcx.run_until_parked();

    let dir = tempfile::tempdir().unwrap();
    let target_dir = dir.path().join("my folder 资料");
    std::fs::create_dir_all(&target_dir).unwrap();

    app.update_in(&mut vcx, |app, window, cx| {
        app.apply_go_to_directory(lyrel_ui_base::host_ops::HostId::LOCAL, target_dir.clone(), window, cx);
    });
    vcx.run_until_parked();

    assert_eq!(
        next_input_until_timeout(&mut daemon),
        None,
        "running foreground program must NOT receive cd"
    );
    app.update_in(&mut vcx, |app, window, cx| {
        let tab = app.tabs.get(app.tabs.active_index()).unwrap();
        let leaves = tab.pane.leaves();
        assert_eq!(leaves.len(), 2, "must open a new pane to the right");
        assert_eq!(leaves[0].entity_id(), orig_view.entity_id());
        assert_ne!(leaves[1].entity_id(), orig_view.entity_id());
        let focused = tab.pane.focused_leaf(window, cx).map(|s| s.entity_id());
        assert_eq!(
            focused,
            Some(leaves[1].entity_id()),
            "new pane to the right must be focused"
        );
    });
}

#[gpui_kit::test]
fn go_to_directory_splits_right_and_preserves_draft_when_input_nonempty(cx: &mut TestAppContext) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (orig_view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5743, None);
    remote_drag_drop_prime_prompt(&orig_view, &mut daemon, &mut vcx);

    orig_view.update(&mut vcx, |v, cx| {
        v.paste("git commit -m 'wip'".into(), cx);
    });
    vcx.run_until_parked();

    let dir = tempfile::tempdir().unwrap();
    app.update_in(&mut vcx, |app, window, cx| {
        app.apply_go_to_directory(
            lyrel_ui_base::host_ops::HostId::LOCAL,
            dir.path().to_path_buf(),
            window,
            cx,
        );
    });
    vcx.run_until_parked();

    assert_eq!(
        next_input_until_timeout(&mut daemon),
        None,
        "pane with draft must NOT receive cd"
    );
    let draft = orig_view.read_with(&vcx, |v, _| v.input.editor().text().to_string());
    assert_eq!(
        draft, "git commit -m 'wip'",
        "original pane draft must be preserved"
    );
    let pane_count = app.read_with(&vcx, |app, _| {
        app.tabs.get(app.tabs.active_index()).unwrap().pane.leaves().len()
    });
    assert_eq!(pane_count, 2, "must open a new pane to the right");
}

#[gpui_kit::test]
fn go_to_directory_splits_right_when_input_state_is_unknown(cx: &mut TestAppContext) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (orig_view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5744, None);
    remote_drag_drop_prime_prompt(&orig_view, &mut daemon, &mut vcx);

    // Turning off the inline prompt editor makes the shell's line state unknown.
    orig_view.update(&mut vcx, |v, cx| {
        v.set_prompt_editor(false, cx);
    });
    vcx.run_until_parked();

    let dir = tempfile::tempdir().unwrap();
    app.update_in(&mut vcx, |app, window, cx| {
        app.apply_go_to_directory(
            lyrel_ui_base::host_ops::HostId::LOCAL,
            dir.path().to_path_buf(),
            window,
            cx,
        );
    });
    vcx.run_until_parked();

    assert_eq!(
        next_input_until_timeout(&mut daemon),
        None,
        "pane with unknown input state must NOT receive cd"
    );
    let pane_count = app.read_with(&vcx, |app, _| {
        app.tabs.get(app.tabs.active_index()).unwrap().pane.leaves().len()
    });
    assert_eq!(pane_count, 2, "must open a new pane to the right");
}

#[gpui_kit::test]
fn go_to_directory_splits_right_on_target_host_when_context_pane_is_on_another_host(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (ssh_view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5745, None);
    remote_drag_drop_prime_prompt(&ssh_view, &mut daemon, &mut vcx);

    // Mark the context pane as a Native SSH pane on another host.
    let spec: lyrel_core::daemon::protocol::NativeSshSpec = serde_json::from_str(
        r#"{"host":"other-box","port":22,"user":"dev","auth_mode":"auto"}"#,
    )
    .unwrap();
    ssh_view.update(&mut vcx, |v, _| {
        v.set_restored_ssh_spec(Some(Box::new(spec)));
    });

    let dir = tempfile::tempdir().unwrap();
    app.update_in(&mut vcx, |app, window, cx| {
        // Target host is LOCAL while context pane is on SSH host.
        app.apply_go_to_directory(
            lyrel_ui_base::host_ops::HostId::LOCAL,
            dir.path().to_path_buf(),
            window,
            cx,
        );
    });
    vcx.run_until_parked();

    assert_eq!(
        next_input_until_timeout(&mut daemon),
        None,
        "SSH pane on another host must NOT receive local cd"
    );
    let pane_count = app.read_with(&vcx, |app, _| {
        app.tabs.get(app.tabs.active_index()).unwrap().pane.leaves().len()
    });
    assert_eq!(pane_count, 2, "must open a new local pane to the right");
}

#[gpui_kit::test]
fn insert_path_or_file_uses_upload_then_deliver_pipeline_on_remote_pane(cx: &mut TestAppContext) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (remote_host, workspace, started_rx, release_tx) = SharedGatedHost::new("remote-574-ins");
    let host_id = remote_host.id;
    vcx.update(|_, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, remote_host.clone());
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            host_id,
            Some(std::path::PathBuf::from("/home/dev")),
        );
    });

    let (view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5746, Some(workspace));
    remote_drag_drop_prime_prompt(&view, &mut daemon, &mut vcx);

    let tmp = tempfile::tempdir().unwrap();
    let photo = tmp.path().join("photo 1.png");
    let doc = tmp.path().join("notes 资料.txt");
    std::fs::write(&photo, b"png-bytes").unwrap();
    std::fs::write(&doc, b"note-bytes").unwrap();

    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.insert_local_paths_into_context_pane(
            vec![photo.clone(), doc.clone()],
            window,
            cx
        ));
    });

    wait_upload_started(&mut vcx, &started_rx);

    // While uploading: progress is visible and terminal input is untouched.
    view.read_with(&vcx, |v, _| {
        assert_eq!(v.remote_upload_progress().len(), 1);
        assert!(
            v.input.editor().text().is_empty(),
            "remote paths must not be pasted before upload finishes"
        );
    });

    let _ = release_tx.send(());
    for _ in 0..400 {
        vcx.run_until_parked();
        if view.read_with(&vcx, |v, _| {
            v.remote_upload_progress().is_empty() && !v.input.editor().text().is_empty()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let text = view.read_with(&vcx, |v, _| v.input.editor().text().to_string());
    let photo_pos = text.find("photo 1.png").expect("photo remote path inserted");
    let doc_pos = text
        .find("notes 资料.txt")
        .expect("doc remote path inserted");
    assert!(photo_pos < doc_pos, "order must be preserved: {text:?}");
    assert!(
        text.contains("/home/dev/.cache/lyrel/clipboard/"),
        "must deliver remote staged paths, not local paths: {text:?}"
    );
}

#[gpui_kit::test]
fn insert_path_or_file_falls_back_to_copy_remote_path_when_draft_changes_during_upload(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    let (remote_host, workspace, started_rx, release_tx) = SharedGatedHost::new("remote-574-fb");
    let host_id = remote_host.id;
    vcx.update(|_, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, remote_host.clone());
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            host_id,
            Some(std::path::PathBuf::from("/home/dev")),
        );
    });

    let (view, mut daemon) = remote_drag_drop_attach_pane(&app, &mut vcx, 5747, Some(workspace));
    remote_drag_drop_prime_prompt(&view, &mut daemon, &mut vcx);

    let tmp = tempfile::tempdir().unwrap();
    let photo = tmp.path().join("shot.png");
    std::fs::write(&photo, b"png").unwrap();

    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.insert_local_paths_into_context_pane(vec![photo.clone()], window, cx));
    });

    wait_upload_started(&mut vcx, &started_rx);

    // User modifies the draft while upload is in flight.
    view.update(&mut vcx, |v, cx| {
        v.paste("different draft".into(), cx);
    });

    let _ = release_tx.send(());
    for _ in 0..400 {
        vcx.run_until_parked();
        if view.read_with(&vcx, |v, _| {
            v.remote_upload_progress().is_empty() && v.remote_upload_fallback_text().is_some()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let (draft, fallback) = view.read_with(&vcx, |v, _| {
        (
            v.input.editor().text().to_string(),
            v.remote_upload_fallback_text().map(str::to_string),
        )
    });
    assert_eq!(draft, "different draft", "draft must stay untouched");
    let fallback = fallback.expect("must offer Copy remote path fallback");
    assert!(
        fallback.contains("shot.png") && fallback.contains("/home/dev/.cache/lyrel/clipboard/"),
        "fallback must hold remote path, got {fallback:?}"
    );
}
