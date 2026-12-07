//! Real Host reads land through HostOps into the production workbench. Gates
//! stop a completed backing read before its UI callback, not an executor queue.
use super::host::{NamespaceHost, ReadKind};
use super::*;
use crate::ui::app::LyrelApp;
use crate::ui::app::test_window::harness_with_pane;
use crate::ui::file_tree::read_probe::{InstanceTicket, Landing};
use lyrel_core::core::config::RightPanelTab;
use lyrel_ui_base::file_search::FileList;
use crate::legacy_terminal::route::PaneWorkspace;
use lyrel_ui_base::session::{RemoteRef, RemoteTarget, WindowView, WorkspaceId, WorkspaceStore};
use std::time::{Duration, Instant};

fn backing(name: &str) -> tempfile::TempDir {
    let temp = temp();
    std::fs::create_dir(temp.path().join("repo")).unwrap();
    std::fs::write(
        temp.path().join("repo").join(name),
        "needle in real contents\n",
    )
    .unwrap();
    temp
}

fn window_at_repo(
    cx: &mut TestAppContext,
) -> (
    Entity<LyrelApp>,
    VisualTestContext,
    crate::daemon::transport::Stream,
) {
    let (app, vcx, mut stream) = harness_with_pane(cx);
    // Advancing the poll clock can replace the test-only Git cwd. Keep the
    // pane's actual cwd rooted through the same message a real daemon sends.
    crate::daemon::protocol::DaemonMsg::Cwd(PathBuf::from("/repo"))
        .encode(&mut stream)
        .expect("the consumer pane receives its cwd");
    (app, vcx, stream)
}

struct Replacement {
    old_dir: tempfile::TempDir,
    new_dir: tempfile::TempDir,
    old: Arc<NamespaceHost>,
    new: Arc<NamespaceHost>,
}

impl Replacement {
    fn new(old_name: &str, new_name: &str, new_id: HostId) -> Self {
        let old_dir = backing(old_name);
        let new_dir = backing(new_name);
        let old = NamespaceHost::new(HostId::LOCAL, old_dir.path());
        let new = NamespaceHost::new(new_id, new_dir.path());
        Self {
            old_dir,
            new_dir,
            old,
            new,
        }
    }

    fn window(
        &self,
        cx: &mut TestAppContext,
    ) -> (
        Entity<LyrelApp>,
        VisualTestContext,
        crate::daemon::transport::Stream,
    ) {
        let (app, mut vcx, stream) = window_at_repo(cx);
        activate(&app, &mut vcx, self.old.clone());
        (app, vcx, stream)
    }
}

fn checkpoint(app: &Entity<LyrelApp>, vcx: &VisualTestContext, kind: ReadKind) -> Option<Landing> {
    app.read_with(vcx, |app, cx| {
        app.file_tree.read(cx).read_probe.checkpoint(kind)
    })
}

fn landed_since(
    app: &Entity<LyrelApp>,
    vcx: &VisualTestContext,
    kind: ReadKind,
    host: InstanceTicket,
    before: Option<Landing>,
) -> bool {
    app.read_with(vcx, |app, cx| {
        app.file_tree
            .read(cx)
            .read_probe
            .landed_since(kind, host, before)
    })
}

fn other_target() -> RemoteTarget {
    RemoteTarget::Alias {
        alias: "instance-fence-other-host".into(),
    }
}

fn activate(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext, host: SharedHost) {
    app.update_in(vcx, |app, window, cx| {
        let pane = app.tabs[0]
            .pane
            .first_leaf()
            .unwrap()
            .terminal()
            .unwrap()
            .clone();
        if !host.id().is_local() {
            let target = other_target();
            assert_eq!(target.host_id(), host.id());
            let workspace = WorkspaceId::new();
            let view = WindowView::on_remote(RemoteRef::new(target.clone(), workspace));
            app.workspace = view.id;
            let mut views = WorkspaceStore::all(cx).clone();
            views.views.push(view);
            WorkspaceStore::install_for_test(cx, views);
            pane.update(cx, |pane, _| {
                pane.set_workspace(Some(PaneWorkspace {
                    workspace,
                    target,
                    spec: None,
                    label: None,
                    resize_echo: false,
                }))
            });
        }
        HostRegistry::insert(cx, host.clone());
        pane.update(cx, |pane, _| {
            pane.set_git_status_cwd_for_test(Some(PathBuf::from("/repo")))
        });
        app.set_right_panel_tab(RightPanelTab::Files, window, cx);
        cx.notify();
    });
}

#[track_caller]
fn until(
    vcx: &mut VisualTestContext,
    stage: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        vcx.executor().advance_clock(Duration::from_millis(300));
        vcx.background_executor.run_until_parked();
        vcx.update(|window, cx| window.render_frame(cx));
        if ready(vcx) {
            return;
        }
        assert!(Instant::now() < deadline, "{stage} never completed");
        std::thread::yield_now();
    }
}

fn listed(app: &Entity<LyrelApp>, vcx: &VisualTestContext, id: HostId, name: &str) -> bool {
    app.read_with(vcx, |app, cx| {
        let tree = app.file_tree.read(cx);
        tree.children
            .get(id, Path::new("/repo"))
            .is_some_and(|entries| entries.iter().any(|entry| entry.name == name))
            && !tree.loads.is_pending(&(id, PathBuf::from("/repo")))
    })
}

fn assert_rows(vcx: &mut VisualTestContext, present: &str, absent: &str) {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .find(id(Path::new(&format!("/repo/{present}"))))
                .visible()
        );
        assert!(
            window
                .try_find(id(Path::new(&format!("/repo/{absent}"))))
                .is_none()
        );
    });
}

#[gpui_kit::test]
fn host_instance_quick_open_without_cwd_shows_no_roots(cx: &mut TestAppContext) {
    let _serial = serial();
    let root = backing("must-not-walk.txt");
    let host = NamespaceHost::new(HostId::LOCAL, root.path());
    let (app, mut vcx, _stream) = harness_with_pane(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        HostRegistry::insert(cx, host.clone());
        assert!(app.file_project_cwds(cx).is_empty());
        assert!(
            !app.file_tree
                .read(cx)
                .host_matches(&(host.clone() as SharedHost))
        );
        app.quick_open_file(window, cx);
    });
    vcx.run_until_parked();
    app.read_with(&vcx, |app, cx| {
        app.search.view().unwrap().read(cx).assert_no_file_roots(cx);
    });
    assert_eq!(
        host.read_count(ReadKind::Index),
        0,
        "no roots must not dispatch a walk"
    );
}

fn search_file_rows(app: &Entity<LyrelApp>, vcx: &VisualTestContext) -> Vec<PathBuf> {
    app.read_with(vcx, |app, cx| {
        app.search.view().unwrap().read(cx).file_rows(cx)
    })
}

#[gpui_kit::test]
fn host_instance_go_to_file_after_hidden_reconnect_uses_current_adapter(cx: &mut TestAppContext) {
    let _serial = serial();
    let fixture = Replacement::new("needle-old.txt", "needle-new.txt", HostId::LOCAL);
    // Both namespaces own the exact same wire path, with different contents.
    std::fs::write(
        fixture.old_dir.path().join("repo/needle-shared.txt"),
        "retired adapter\n",
    )
    .unwrap();
    std::fs::write(
        fixture.new_dir.path().join("repo/needle-shared.txt"),
        "current adapter\n",
    )
    .unwrap();
    let (app, mut vcx, _stream) = fixture.window(cx);
    until(&mut vcx, "initial listing", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "needle-old.txt")
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_search(crate::ui::search::SearchTab::Files, "needle", window, cx)
    });
    until(&mut vcx, "landed old Files source", |vcx| {
        search_file_rows(&app, vcx).contains(&PathBuf::from("/repo/needle-old.txt"))
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.close_search(window, cx);
        app.open_search(crate::ui::search::SearchTab::Actions, "needle", window, cx);
    });
    let mut gate = fixture.new.pause(ReadKind::Index);
    activate(&app, &mut vcx, fixture.new.clone());
    app.update_in(&mut vcx, |app, window, cx| {
        app.file_tree_host_rebound(window, cx)
    });
    assert_eq!(fixture.new.read_count(ReadKind::Index), 0);
    app.update_in(&mut vcx, |app, window, cx| app.quick_open_file(window, cx));
    // Check the open consumer immediately, before the replacement can land.
    assert!(
        search_file_rows(&app, &vcx).is_empty(),
        "Go to File retained retired file rows"
    );
    until(&mut vcx, "replacement Files walk", |_| gate.entered());
    gate.release();
    until(&mut vcx, "current Files source", |vcx| {
        let rows = search_file_rows(&app, vcx);
        rows.contains(&PathBuf::from("/repo/needle-new.txt"))
            && !rows.contains(&PathBuf::from("/repo/needle-old.txt"))
    });
    // Narrow the same consumer with real input, then confirm its file row.
    vcx.update(|window, cx| {
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            cx,
        );
        window.input("needle-shared.txt", cx);
    });
    until(&mut vcx, "shared path row", |vcx| {
        search_file_rows(&app, vcx) == [PathBuf::from("/repo/needle-shared.txt")]
    });
    vcx.update(|window, cx| window.press("enter", cx));
    until(&mut vcx, "current adapter file opens", |vcx| {
        app.read_with(vcx, |app, cx| {
            app.editor_active_local_file(cx).is_some_and(|file| {
                file.path() == Path::new("/repo/needle-shared.txt")
                    && file.input().read(cx).text() == "current adapter\n"
            })
        })
    });
    assert_eq!(fixture.new.read_count(ReadKind::Index), 1);
}

#[gpui_kit::test]
fn host_instance_directory_late_read_cannot_release_reconnected_request(cx: &mut TestAppContext) {
    let _serial = serial();
    let fixture = Replacement::new("old.txt", "new.txt", HostId::LOCAL);
    let old_instance = InstanceTicket::of(&fixture.old);
    let mut old_gate = fixture.old.pause(ReadKind::Directory);
    let (app, mut vcx, _stream) = fixture.window(cx);
    until(&mut vcx, "old directory read", |_| old_gate.entered());
    let mut new_gate = fixture.new.pause(ReadKind::Directory);
    activate(&app, &mut vcx, fixture.new.clone());
    // The replacement must start despite the identical HostId and path.
    until(&mut vcx, "replacement directory read", |_| {
        new_gate.entered()
    });
    let before = checkpoint(&app, &vcx, ReadKind::Directory);
    old_gate.release();
    until(&mut vcx, "retired directory callback", |vcx| {
        landed_since(&app, vcx, ReadKind::Directory, old_instance, before)
    });
    app.read_with(&vcx, |app, cx| {
        let tree = app.file_tree.read(cx);
        assert!(
            tree.loads
                .is_pending(&(HostId::LOCAL, PathBuf::from("/repo"))),
            "old callback released the new same-key request (ABA)"
        );
        assert!(
            !tree
                .children
                .get(HostId::LOCAL, Path::new("/repo"))
                .is_some_and(|entries| entries.iter().any(|entry| entry.name == "old.txt"))
        );
    });
    new_gate.release();
    until(&mut vcx, "replacement directory result", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "new.txt")
    });
    assert_rows(&mut vcx, "new.txt", "old.txt");
}

#[gpui_kit::test]
fn host_instance_directory_late_read_stays_out_of_another_host(cx: &mut TestAppContext) {
    let _serial = serial();
    let new_id = other_target().host_id();
    let fixture = Replacement::new("old.txt", "new.txt", new_id);
    let old_instance = InstanceTicket::of(&fixture.old);
    let mut old_gate = fixture.old.pause(ReadKind::Directory);
    let (app, mut vcx, _stream) = fixture.window(cx);
    until(&mut vcx, "old directory read", |_| old_gate.entered());
    let mut new_gate = fixture.new.pause(ReadKind::Directory);
    activate(&app, &mut vcx, fixture.new.clone());
    until(&mut vcx, "new Host directory read", |_| new_gate.entered());
    // Keep the new Host's listing (including watch-triggered refreshes) in
    // flight until the retired callback is observed. Otherwise a new callback
    // can overwrite the probe's latest Directory landing in the same UI turn.
    let before = checkpoint(&app, &vcx, ReadKind::Directory);
    old_gate.release();
    until(&mut vcx, "old Host callback", |vcx| {
        landed_since(&app, vcx, ReadKind::Directory, old_instance, before)
    });
    vcx.update(|window, _| {
        assert!(window.try_find(id(Path::new("/repo/old.txt"))).is_none());
    });
    new_gate.release();
    until(&mut vcx, "new Host listing", |vcx| {
        listed(&app, vcx, new_id, "new.txt")
    });
    assert_rows(&mut vcx, "new.txt", "old.txt");
}

fn late_searches(cx: &mut TestAppContext, replacement_id: HostId) {
    let _serial = serial();
    let fixture = Replacement::new("needle-old.txt", "needle-new.txt", replacement_id);
    let old_instance = InstanceTicket::of(&fixture.old);
    let mut names = fixture.old.pause(ReadKind::Names);
    let mut contents = fixture.old.pause(ReadKind::Contents);
    let (app, mut vcx, _stream) = fixture.window(cx);
    until(&mut vcx, "initial listing", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "needle-old.txt")
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.file_search
            .update(cx, |input, cx| input.focus(window, cx));
    });
    vcx.update(|window, cx| window.input("needle", cx));
    until(&mut vcx, "both old search reads", |_| {
        names.entered() && contents.entered()
    });
    activate(&app, &mut vcx, fixture.new.clone());
    until(&mut vcx, "replacement name and content searches", |vcx| {
        app.read_with(vcx, |app, cx| {
            let tree = app.file_tree.read(cx);
            tree.search
                .hits
                .iter()
                .any(|hit| hit.name == "needle-new.txt")
                && !app.panel_search.run.running()
                && app.panel_search.run.landed().is_some_and(|landed| {
                    landed
                        .groups
                        .iter()
                        .any(|group| group.name == "needle-new.txt")
                })
        })
    });
    let before_names = checkpoint(&app, &vcx, ReadKind::Names);
    let before_contents = checkpoint(&app, &vcx, ReadKind::Contents);
    names.release();
    contents.release();
    until(&mut vcx, "both retired search callbacks", |vcx| {
        landed_since(&app, vcx, ReadKind::Names, old_instance, before_names)
            && landed_since(&app, vcx, ReadKind::Contents, old_instance, before_contents)
    });
    app.read_with(&vcx, |app, cx| {
        assert_eq!(
            app.file_tree
                .read(cx)
                .search
                .hits
                .iter()
                .map(|hit| hit.name.as_str())
                .collect::<Vec<_>>(),
            ["needle-new.txt"]
        );
        let landed = app.panel_search.run.landed().unwrap();
        assert_eq!(landed.key.host, replacement_id);
        assert_eq!(
            landed
                .groups
                .iter()
                .map(|group| group.name.as_str())
                .collect::<Vec<_>>(),
            ["needle-new.txt"]
        );
    });
    assert_rows(&mut vcx, "needle-new.txt", "needle-old.txt");
    vcx.update(|window, _| {
        assert!(
            window
                .find(SharedString::from("panel-search-file-/repo/needle-new.txt"))
                .visible()
        );
        assert!(
            window
                .try_find(SharedString::from("panel-search-file-/repo/needle-old.txt"))
                .is_none()
        );
    });
}

#[gpui_kit::test]
fn host_instance_same_query_searches_reread_reconnected_adapter(cx: &mut TestAppContext) {
    late_searches(cx, HostId::LOCAL);
}

#[gpui_kit::test]
fn host_instance_searches_keep_different_hosts_isolated(cx: &mut TestAppContext) {
    late_searches(cx, other_target().host_id());
}

fn index_names(app: &Entity<LyrelApp>, vcx: &VisualTestContext) -> Vec<String> {
    app.read_with(vcx, |app, cx| match app.file_list_now(cx) {
        FileList::Ready(index) => index
            .files
            .iter()
            .map(|file| file.name().to_owned())
            .collect(),
        _ => Vec::new(),
    })
}

#[gpui_kit::test]
fn host_instance_quick_open_reconnect_rewalks_unchanged_roots(cx: &mut TestAppContext) {
    let _serial = serial();
    let fixture = Replacement::new("old.txt", "new.txt", HostId::LOCAL);
    let old_instance = InstanceTicket::of(&fixture.old);
    let mut gate = fixture.old.pause(ReadKind::Index);
    let (app, mut vcx, _stream) = fixture.window(cx);
    until(&mut vcx, "initial directory", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "old.txt")
    });
    app.update_in(&mut vcx, |app, window, cx| app.quick_open_file(window, cx));
    until(&mut vcx, "old quick-open walk", |_| gate.entered());
    activate(&app, &mut vcx, fixture.new.clone());
    // The production successful-reconnect notification must refresh the
    // already-open consumer even though neither query nor cwd changed.
    app.update_in(&mut vcx, |app, window, cx| {
        app.file_tree_host_rebound(window, cx)
    });
    until(&mut vcx, "new quick-open walk", |vcx| {
        index_names(&app, vcx) == ["new.txt"]
    });
    let before = checkpoint(&app, &vcx, ReadKind::Index);
    gate.release();
    until(&mut vcx, "retired quick-open callback", |vcx| {
        landed_since(&app, vcx, ReadKind::Index, old_instance, before)
    });
    assert_eq!(index_names(&app, &vcx), ["new.txt"]);
    vcx.update(|window, cx| window.press("enter", cx));
    until(
        &mut vcx,
        "quick-open selected current adapter file",
        |vcx| {
            app.read_with(vcx, |app, cx| {
                app.editor_active_location(cx).is_some_and(|(host, path)| {
                    host == HostId::LOCAL && path == Path::new("/repo").join("new.txt")
                })
            })
        },
    );
    app.update_in(&mut vcx, |app, window, cx| {
        if app.search.view().is_none() {
            app.quick_open_file(window, cx);
        }
    });
    // Also retire a freshly landed walk, not just an in-flight one. Its age
    // must not suppress reading another adapter with the same cwd key.
    activate(
        &app,
        &mut vcx,
        NamespaceHost::new(HostId::LOCAL, fixture.old_dir.path()),
    );
    app.update_in(&mut vcx, |app, window, cx| {
        app.file_tree_host_rebound(window, cx)
    });
    until(&mut vcx, "replacement of fresh cached index", |vcx| {
        index_names(&app, vcx) == ["old.txt"]
    });
}

#[gpui_kit::test]
fn host_instance_repo_root_late_read_cannot_release_reconnected_resolution(
    cx: &mut TestAppContext,
) {
    let _serial = serial();
    let fixture = Replacement::new("old.txt", "new.txt", HostId::LOCAL);
    // Only the retired namespace has a repository at its namespace root.
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(fixture.old_dir.path())
            .status()
            .unwrap()
            .success()
    );
    let old_instance = InstanceTicket::of(&fixture.old);
    let mut old_gate = fixture.old.pause(ReadKind::Root);
    let (app, mut vcx, _stream) = fixture.window(cx);
    until(&mut vcx, "old root read", |_| old_gate.entered());
    let mut new_gate = fixture.new.pause(ReadKind::Root);
    activate(&app, &mut vcx, fixture.new.clone());
    until(&mut vcx, "new root read", |_| new_gate.entered());
    let before = checkpoint(&app, &vcx, ReadKind::Root);
    old_gate.release();
    until(&mut vcx, "retired root callback", |vcx| {
        landed_since(&app, vcx, ReadKind::Root, old_instance, before)
    });
    app.read_with(&vcx, |app, cx| {
        let tree = app.file_tree.read(cx);
        assert!(
            tree.repo_root_loads
                .is_pending(&(HostId::LOCAL, PathBuf::from("/repo")))
        );
        assert!(
            tree.repo_roots
                .get(HostId::LOCAL, Path::new("/repo"))
                .is_none()
        );
        assert!(tree.root_aliases.is_empty());
    });
    new_gate.release();
    until(&mut vcx, "new resolved root", |vcx| {
        app.update_in(vcx, |app, window, cx| {
            app.project_roots(window, cx).map(|(_, roots)| roots)
                == Some(vec![PathBuf::from("/repo")])
        })
    });
    until(&mut vcx, "new root listing", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "new.txt")
    });
    assert_rows(&mut vcx, "new.txt", "old.txt");
}

#[gpui_kit::test]
fn host_instance_reconnect_watch_keeps_real_external_changes_fresh(cx: &mut TestAppContext) {
    let _serial = serial();
    let root = temp();
    std::fs::write(root.path().join("before.txt"), "before").unwrap();
    let (app, mut vcx, _stream) = files_panel_on(cx, root.path());
    // An identity namespace delegates absolute desktop paths unchanged. This
    // tests the real watcher, without synthetic events or manual invalidation.
    let replacement: SharedHost = NamespaceHost::new(HostId::LOCAL, Path::new("/"));
    app.update_in(&mut vcx, |_, _, cx| {
        HostRegistry::insert(cx, replacement.clone());
    });
    until(&mut vcx, "replacement watcher", |vcx| {
        app.read_with(vcx, |app, cx| {
            let tree = app.file_tree.read(cx);
            tree.watch.is_some()
                && tree
                    .watch_host
                    .as_ref()
                    .is_some_and(|host| Arc::ptr_eq(host, &replacement))
        })
    });
    let created = root.path().join("external.txt");
    std::fs::write(&created, "external process writes after reconnect").unwrap();
    until(&mut vcx, "external change on replacement watcher", |vcx| {
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window
                .try_find(id(&created))
                .is_some_and(|row| row.visible())
        })
    });
}

#[gpui_kit::test]
fn quick_open_disconnected_remote_shows_offline_state_and_recovers_on_reconnect(
    cx: &mut TestAppContext,
) {
    let _serial = serial();
    let remote_dir = backing("remote-file.txt");
    let target = other_target();
    let remote_id = target.host_id();
    let (app, mut vcx, _stream) = window_at_repo(cx);

    // Bind the window to a remote workspace whose host is NOT in HostRegistry
    // (simulating a disconnected remote workspace).
    app.update_in(&mut vcx, |app, window, cx| {
        let pane = app.tabs[0]
            .pane
            .first_leaf()
            .unwrap()
            .terminal()
            .unwrap()
            .clone();
        let workspace = WorkspaceId::new();
        let view = WindowView::on_remote(RemoteRef::new(target.clone(), workspace));
        app.workspace = view.id;
        let mut views = WorkspaceStore::all(cx).clone();
        views.views.push(view);
        WorkspaceStore::install_for_test(cx, views);
        pane.update(cx, |pane, _| {
            pane.set_workspace(Some(PaneWorkspace {
                workspace,
                target: target.clone(),
                spec: None,
                label: None,
                resize_echo: false,
            }));
            pane.set_git_status_cwd_for_test(Some(PathBuf::from("/repo")));
        });
        HostRegistry::remove(cx, remote_id);
        app.quick_open_file(window, cx);
    });
    vcx.run_until_parked();

    app.read_with(&vcx, |app, cx| {
        assert!(
            matches!(app.file_list_now(cx), FileList::Disconnected),
            "disconnected remote workspace must report FileList::Disconnected, not Indexing"
        );
        app.search
            .view()
            .expect("quick open visible")
            .read(cx)
            .assert_files_disconnected(cx);
    });

    // Reconnect: register the remote host and notify the app via file_tree_host_rebound.
    let remote_host = NamespaceHost::new(remote_id, remote_dir.path());
    app.update_in(&mut vcx, |app, window, cx| {
        HostRegistry::insert(cx, remote_host.clone());
        app.file_tree_host_rebound(window, cx);
    });

    until(&mut vcx, "quick-open recovers after reconnect", |vcx| {
        index_names(&app, vcx) == ["remote-file.txt"]
    });
}

#[gpui_kit::test]
fn mixed_host_terminal_link_opens_on_ev_host_and_never_opens_local_os_for_remote_dir(
    cx: &mut TestAppContext,
) {
    let _serial = serial();
    let local_dir = backing("local-only.txt");
    let remote_dir = backing("remote-only.txt");
    std::fs::create_dir(remote_dir.path().join("repo").join("remote-sub")).unwrap();
    let target = other_target();
    let remote_id = target.host_id();
    let local_host = NamespaceHost::new(HostId::LOCAL, local_dir.path());
    let remote_host = NamespaceHost::new(remote_id, remote_dir.path());

    let (app, mut vcx, _stream) = window_at_repo(cx);
    activate(&app, &mut vcx, local_host.clone());
    until(&mut vcx, "local tree ready", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "local-only.txt")
    });

    app.update_in(&mut vcx, |app, window, cx| {
        HostRegistry::insert(cx, remote_host.clone());
        // Emit a file link owned by the foreign remote host while the workspace is local.
        app.open_linked_file(
            remote_id,
            Path::new("/repo/remote-only.txt"),
            Some(1),
            Some(1),
            false,
            window,
            cx,
        );
    });

    until(
        &mut vcx,
        "remote file opened in editor on its owning host",
        |vcx| {
            app.read_with(vcx, |app, cx| {
                app.editor_active_location(cx).is_some_and(|(host, path)| {
                    host == remote_id && path == Path::new("/repo/remote-only.txt")
                })
            })
        },
    );

    // Clicking a remote directory link from a foreign-host pane must not reveal
    // in the local File Tree and must not invoke the local OS file manager.
    app.update_in(&mut vcx, |app, window, cx| {
        if app.right_panel_open(cx) {
            app.toggle_right_panel(cx);
        }
        app.open_linked_file(
            remote_id,
            Path::new("/repo/remote-sub"),
            None,
            None,
            true,
            window,
            cx,
        );
    });
    vcx.run_until_parked();
    app.read_with(&vcx, |app, cx| {
        assert!(
            !app.right_panel_open(cx),
            "foreign-host directory link must not open the local workspace File Tree"
        );
    });
}

#[gpui_kit::test]
fn cross_host_open_location_at_and_breadcrumb_click_stay_on_owning_host(cx: &mut TestAppContext) {
    let _serial = serial();
    let local_dir = backing("local.rs");
    let foreign_dir = backing("foreign_def.rs");
    let foreign_id = HostId(99_525);
    let local_host = NamespaceHost::new(HostId::LOCAL, local_dir.path());
    // Intentionally NOT inserted into HostRegistry (matching SftpHost's contract).
    let foreign_host: SharedHost = NamespaceHost::new(foreign_id, foreign_dir.path());

    let (app, mut vcx, _stream) = window_at_repo(cx);
    activate(&app, &mut vcx, local_host.clone());
    until(&mut vcx, "local tree ready", |vcx| {
        listed(&app, vcx, HostId::LOCAL, "local.rs")
    });

    // Trigger OpenLocationAt from the foreign host; the shell must open the
    // target on foreign_host rather than falling back to active_host (local).
    let editor = app.read_with(&vcx, |app, _| app.editor.clone());
    vcx.update(|_window, cx| {
        editor.update(cx, |editor, cx| {
            editor.open_location_at(
                foreign_host.clone(),
                PathBuf::from("/repo/foreign_def.rs"),
                1,
                1,
                cx,
            );
        });
    });

    until(
        &mut vcx,
        "OpenLocationAt opened target on foreign owning host",
        |vcx| {
            app.read_with(vcx, |app, cx| {
                app.editor_active_location(cx).is_some_and(|(host, path)| {
                    host == foreign_id && path == Path::new("/repo/foreign_def.rs")
                })
            })
        },
    );

    // Render breadcrumbs and click the breadcrumb path for the foreign-host
    // buffer: it must NOT attempt to reveal the foreign path in the local tree.
    vcx.update(|window, cx| {
        window.render_frame(cx);
    });
    vcx.update(|window, cx| {
        if window
            .try_find(("editor-breadcrumb-path", 0usize))
            .is_some()
        {
            window.click(("editor-breadcrumb-path", 0usize), cx);
        }
    });
    vcx.run_until_parked();
    app.read_with(&vcx, |app, cx| {
        assert!(
            !app.file_tree
                .read(cx)
                .selected()
                .contains(HostId::LOCAL, Path::new("/repo/foreign_def.rs")),
            "clicking breadcrumb of a foreign-host buffer must not reveal in local File Tree"
        );
    });
}

#[gpui_kit::test]
fn mixed_host_editor_tabs_surface_owning_host_label(cx: &mut TestAppContext) {
    let _serial = serial();
    let local_dir = backing("hosts");
    let remote_dir = backing("hosts");
    let target = other_target();
    let remote_id = target.host_id();
    let local_host: SharedHost = NamespaceHost::new(HostId::LOCAL, local_dir.path());
    let remote_host: SharedHost = NamespaceHost::new(remote_id, remote_dir.path());

    let (app, mut vcx, _stream) = window_at_repo(cx);
    activate(&app, &mut vcx, local_host.clone());
    app.update_in(&mut vcx, |app, window, cx| {
        crate::ui::desktop_lookups::HostLinks::note_target(cx, remote_id, target.clone());
        app.editor_open_on_host(local_host.clone(), Path::new("/repo/hosts"), window, cx);
        app.editor_open_on_host(remote_host.clone(), Path::new("/repo/hosts"), window, cx);
    });

    until(&mut vcx, "both identically named buffers open", |vcx| {
        app.read_with(vcx, |app, _| {
            app.tab_code().is_some_and(|code| code.files.len() == 2)
        })
    });

    vcx.update(|window, cx| {
        window.render_frame(cx);
    });

    app.read_with(&vcx, |app, cx| {
        let code = app.tab_code().expect("tab code");
        assert_eq!(code.files.len(), 2);
        let editor = app.editor.read(cx);
        let labels: Vec<String> = code
            .files
            .iter()
            .map(|id| {
                let buf = editor.buffers().get(*id).expect("buffer");
                app.editor_buffer_host_label(&buf.host, cx)
            })
            .collect();
        assert_ne!(
            labels[0], labels[1],
            "identically named buffers from different hosts must have distinct host labels: {labels:?}"
        );
        assert!(
            labels
                .iter()
                .any(|l| l == "instance-fence-other-host"),
            "expected remote host alias label in {labels:?}"
        );
    });

    // Both rendered editor tab cells must expose their host label element.
    let ids: Vec<u64> = app.read_with(&vcx, |app, _| {
        app.tab_code()
            .expect("tab code")
            .files
            .iter()
            .map(|id| id.as_u64())
            .collect()
    });
    vcx.update(|window, _| {
        for id in ids {
            assert!(
                window.try_find(("editor-file-tab-host", id)).is_some(),
                "expected host label element on mixed-host editor tab {id}"
            );
        }
    });
}

#[gpui_kit::test]
fn remote_path_drag_copies_into_folder_row_and_empty_folder_note(cx: &mut TestAppContext) {
    let _serial = serial();
    let remote_dir = temp();
    std::fs::create_dir_all(remote_dir.path().join("repo/dest")).unwrap();
    std::fs::create_dir_all(remote_dir.path().join("repo/empty_dest")).unwrap();
    std::fs::write(remote_dir.path().join("repo/source.txt"), "remote payload").unwrap();
    std::fs::write(remote_dir.path().join("repo/dest/existing.txt"), "keep").unwrap();

    let host_id = other_target().host_id();
    let host = NamespaceHost::new(host_id, remote_dir.path());
    let (app, mut vcx, _stream) = window_at_repo(cx);
    activate(&app, &mut vcx, host);

    let source_path = PathBuf::from("/repo/source.txt");
    let dest_path = PathBuf::from("/repo/dest");
    let empty_path = PathBuf::from("/repo/empty_dest");
    until(&mut vcx, "remote tree rows rendered", |vcx| {
        listed(&app, vcx, host_id, "source.txt")
            && listed(&app, vcx, host_id, "dest")
            && listed(&app, vcx, host_id, "empty_dest")
            && vcx.update(|window, _| {
                window.try_find(id(&source_path)).is_some()
                    && window.try_find(id(&dest_path)).is_some()
                    && window.try_find(id(&empty_path)).is_some()
            })
    });

    // 1. Drag remote file onto a remote folder row.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let from = window.find(id(&source_path)).bounds().center();
        let to = window.find(id(&dest_path)).bounds().center();
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + gpui_kit::point(px(6.), px(0.)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(to, Some(MouseButton::Left), cx);
        window.pointer_up(to, MouseButton::Left, cx);
    });
    until(&mut vcx, "remote file copied into folder row", |_| {
        std::fs::read_to_string(remote_dir.path().join("repo/dest/source.txt"))
            .is_ok_and(|text| text == "remote payload")
    });
    assert!(remote_dir.path().join("repo/source.txt").exists());

    // 2. Expand empty_dest so its empty-folder note row is rendered, then drag onto it.
    vcx.update(|window, cx| {
        window.click_with_modifiers(id(&empty_path), Modifiers::none(), cx);
    });
    until(&mut vcx, "empty_dest expanded", |vcx| {
        app.read_with(vcx, |app, cx| {
            app.file_tree
                .read(cx)
                .children
                .get(host_id, &empty_path)
                .is_some()
        })
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let from = window.find(id(&source_path)).bounds().center();
        let empty_row = window.find(id(&empty_path)).bounds();
        let note_pos = gpui_kit::point(
            empty_row.center().x,
            empty_row.bottom() + px(TREE_ROW_H / 2.),
        );
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + gpui_kit::point(px(6.), px(0.)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(note_pos, Some(MouseButton::Left), cx);
        window.pointer_up(note_pos, MouseButton::Left, cx);
    });
    until(
        &mut vcx,
        "remote file copied into empty folder note",
        |_| {
            std::fs::read_to_string(remote_dir.path().join("repo/empty_dest/source.txt"))
                .is_ok_and(|text| text == "remote payload")
        },
    );
}

#[gpui_kit::test]
fn remote_sidebar_pins_remote_folder_drag_and_suppresses_external_paths_highlight(
    cx: &mut TestAppContext,
) {
    let _serial = serial();
    let remote_dir = temp();
    std::fs::create_dir_all(remote_dir.path().join("repo/pinned_sub")).unwrap();
    std::fs::write(remote_dir.path().join("repo/note.txt"), "hello").unwrap();

    let host_id = other_target().host_id();
    let host = NamespaceHost::new(host_id, remote_dir.path());
    let (app, mut vcx, _stream) = window_at_repo(cx);
    activate(&app, &mut vcx, host);

    let folder_path = PathBuf::from("/repo/pinned_sub");
    let file_path = PathBuf::from("/repo/note.txt");
    until(&mut vcx, "remote tree rows and sidebar rendered", |vcx| {
        listed(&app, vcx, host_id, "pinned_sub")
            && listed(&app, vcx, host_id, "note.txt")
            && vcx.update(|window, _| {
                window.try_find(id(&folder_path)).is_some()
                    && window.try_find(id(&file_path)).is_some()
                    && window.try_find("tab-sidebar-list").is_some()
            })
    });

    // 1. ExternalPaths hovered over a remote sidebar must NOT paint a drop highlight.
    let local_dir = temp();
    let sidebar_bounds = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("tab-sidebar-list").bounds()
    });
    let sidebar_center = sidebar_bounds.center();
    vcx.simulate_event(gpui_kit::FileDropEvent::Entered {
        position: sidebar_center,
        paths: ExternalPaths(vec![local_dir.path().to_path_buf()].into()),
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let scale = window.scale_factor();
        let sample = gpui_kit::point(
            gpui_kit::ScaledPixels(sidebar_center.x.as_f32() * scale),
            gpui_kit::ScaledPixels(sidebar_center.y.as_f32() * scale),
        );
        let highlight = cx.theme().drag_border.opacity(0.06);
        let has_highlight = window.painted_quads().iter().any(|quad| {
            quad.bounds.contains(&sample) && quad.background.as_solid() == Some(highlight)
        });
        assert!(
            !has_highlight,
            "remote sidebar must not paint an ExternalPaths drop highlight"
        );
    });
    vcx.simulate_event(gpui_kit::FileDropEvent::Exited);

    // 2. Dragging a remote FILE onto the remote sidebar must NOT pin it.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let from = window.find(id(&file_path)).bounds().center();
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + gpui_kit::point(px(6.), px(0.)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(sidebar_center, Some(MouseButton::Left), cx);
        window.pointer_up(sidebar_center, MouseButton::Left, cx);
    });
    vcx.background_executor.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert!(
            app.sidebar_groups.pinned.is_empty(),
            "dropping a remote file must not pin a folder group"
        );
    });

    // 3. Dragging a remote FOLDER onto the remote sidebar pins it as a folder group.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let from = window.find(id(&folder_path)).bounds().center();
        window.pointer_move(from, None, cx);
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            from + gpui_kit::point(px(6.), px(0.)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(sidebar_center, Some(MouseButton::Left), cx);
        window.pointer_up(sidebar_center, MouseButton::Left, cx);
    });
    vcx.background_executor.run_until_parked();
    app.read_with(&vcx, |app, _| {
        let folders: Vec<_> = app
            .sidebar_groups
            .pinned
            .iter()
            .map(|g| g.folder.as_deref())
            .collect();
        assert_eq!(
            folders,
            vec![Some("/repo/pinned_sub")],
            "dropping a remote folder must pin it as a folder group"
        );
    });
}
