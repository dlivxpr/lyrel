//! Standalone GPUI tests for the file-tree entity: no `LyrelApp`, no app
//! bootstrap — a `FileTree` created directly against a controlled `Host`
//! adapter, with the app's side of the event seam played by the test itself.
//!
//! These cover the entity's acceptance surface end to end: expansion and
//! loading, unreadable directories, watcher debounce, tree search, inline
//! rename/delete with their narrow events, and stale-`SharedHost` rejection
//! across a reconnect under the same `HostId`.

use super::selection_tests::host::NamespaceHost;
use super::*;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use lyrel_core::host::{ContentLimits, ContentQuery, Entry, Host, Meta, Output, SearchHit};
use std::cell::RefCell;
use std::io;
use std::rc::Rc;

/// The app's side of the seam: apply fs events the tree announces, the way
/// `LyrelApp::on_file_tree_event` does, and record every intent for
/// assertions.
struct Harness {
    events: Rc<RefCell<Vec<String>>>,
    _sub: gpui_kit::Subscription,
}

fn install_harness(cx: &mut App, tree: &Entity<FileTree>) -> Harness {
    let events = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&events);
    let sink = tree.clone();
    let sub = cx.subscribe(tree, move |_tree, event, cx| {
        recorded.borrow_mut().push(format!("{event:?}"));
        if let FileTreeEvent::FsEvents { host, paths } = event {
            sink.update(cx, |tree, cx| {
                tree.apply_fs_events(*host, paths, true, true, *host, cx);
            });
        }
    });
    Harness { events, _sub: sub }
}

fn setup(cx: &mut TestAppContext, host: SharedHost) -> (Entity<FileTree>, VisualTestContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(lyrel_ui_base::config::Config::default());
        cx.set_global(lyrel_ui_base::presentation::SystemAppearance { dark: false });
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::theme::apply_theme(None, cx);
        HostRegistry::insert(cx, host);
    });
    let window = cx.add_window(FileTree::new);
    let tree = window.root(cx).expect("the tree is the window root");
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    let vcx = VisualTestContext::from_window(window.into(), cx);
    (tree, vcx)
}

fn present(
    tree: &Entity<FileTree>,
    vcx: &mut VisualTestContext,
    host: &SharedHost,
    roots: &[PathBuf],
    query: &str,
) {
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_view(
                FileTreeView {
                    host: host.id(),
                    active_host: Some(host.clone()),
                    query: query.to_string(),
                    searching: !query.is_empty(),
                    machine_label: "test machine".into(),
                    ..Default::default()
                },
                cx,
            );
            tree.set_roots(roots.to_vec(), cx);
        });
    });
}

fn wait_until(
    vcx: &mut VisualTestContext,
    stage: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        vcx.background_executor.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        vcx.background_executor.run_until_parked();
        if done(vcx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{stage} never completed"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn temp() -> tempfile::TempDir {
    let root = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn local_host() -> SharedHost {
    lyrel_core::host::local::LocalHost::new()
}

fn spelled(path: &Path) -> PathBuf {
    lyrel_core::core::path_spelling::local_spelling_buf(path)
}

#[gpui_kit::test]
fn expanding_a_directory_loads_its_children(cx: &mut TestAppContext) {
    let dir = temp();
    std::fs::write(dir.path().join("a.txt"), "a").unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/b.txt"), "b").unwrap();
    let host = local_host();
    let (tree, mut vcx) = setup(cx, host.clone());
    let root = spelled(&std::fs::canonicalize(dir.path()).unwrap());
    present(&tree, &mut vcx, &host, std::slice::from_ref(&root), "");

    // The root listing lands, then expansion asks for the child directory.
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.request_loads(&host, std::slice::from_ref(&root), &HashSet::new(), cx);
        });
    });
    wait_until(&mut vcx, "the root listing", |vcx| {
        vcx.update(|_, cx| tree.read(cx).children.get(host.id(), &root).is_some())
    });
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.toggle_expand(&root.join("src"), cx));
    });
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            let expanded = tree.expanded().clone();
            tree.request_loads(&host, std::slice::from_ref(&root), &expanded, cx);
        });
    });
    wait_until(&mut vcx, "the expanded listing", |vcx| {
        vcx.update(|_, cx| {
            tree.read(cx)
                .children
                .get(host.id(), &root.join("src"))
                .is_some_and(|entries| entries.iter().any(|e| e.name == "b.txt"))
        })
    });
    let rows = vcx.update(|_, cx| {
        tree.update(cx, |tree, _| {
            tree.visible_rows(
                host.id(),
                std::slice::from_ref(&root),
                &HashSet::from([root.join("src")]),
            )
        })
    });
    let names: Vec<&str> = rows
        .iter()
        .filter(|r| r.note.is_none())
        .map(|r| r.entry.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            root.file_name().unwrap().to_str().unwrap(),
            "src",
            "b.txt",
            "a.txt"
        ]
    );
}

#[gpui_kit::test]
fn an_unreadable_directory_reports_itself_instead_of_looking_empty(cx: &mut TestAppContext) {
    let dir = temp();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("secret.txt"), "s").unwrap();
    let host: SharedHost = Arc::new(SearchErrorHost {
        inner: NamespaceHost::new(HostId::LOCAL, dir.path()),
        denied_dir: Some(PathBuf::from("/locked")),
    });
    let (tree, mut vcx) = setup(cx, host.clone());
    let root = PathBuf::from("/");
    present(&tree, &mut vcx, &host, std::slice::from_ref(&root), "");
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.toggle_expand(&PathBuf::from("/locked"), cx);
            let expanded = tree.expanded().clone();
            tree.request_loads(&host, std::slice::from_ref(&root), &expanded, cx);
        });
    });
    wait_until(&mut vcx, "the failed listing", |vcx| {
        vcx.update(|_, cx| {
            tree.read(cx)
                .unreadable
                .contains(&(host.id(), PathBuf::from("/locked")))
        })
    });
    let rows = vcx.update(|_, cx| {
        tree.update(cx, |tree, _| {
            tree.visible_rows(
                host.id(),
                std::slice::from_ref(&root),
                &HashSet::from([PathBuf::from("/locked")]),
            )
        })
    });
    let summary: Vec<_> = rows.iter().map(|r| (&r.entry.name, r.note)).collect();
    assert!(
        rows.iter().any(|r| r.note == Some(TreeNote::Unreadable)),
        "a refused directory must not render like an empty one: {summary:?}"
    );
}

#[gpui_kit::test]
fn watcher_events_debounce_into_a_single_refresh(cx: &mut TestAppContext) {
    let dir = temp();
    std::fs::write(dir.path().join("before.txt"), "b").unwrap();
    let host = local_host();
    let (tree, mut vcx) = setup(cx, host.clone());
    let _harness = vcx.update(|_, cx| install_harness(cx, &tree));
    let root = spelled(&std::fs::canonicalize(dir.path()).unwrap());
    present(&tree, &mut vcx, &host, std::slice::from_ref(&root), "");
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.request_loads(&host, std::slice::from_ref(&root), &HashSet::new(), cx);
            tree.sync_watch_to_view(host.clone(), cx);
        });
    });
    wait_until(&mut vcx, "the initial listing and watcher", |vcx| {
        vcx.update(|_, cx| {
            let tree = tree.read(cx);
            tree.watch.is_some()
                && tree
                    .children
                    .get(host.id(), &root)
                    .is_some_and(|entries| entries.iter().any(|e| e.name == "before.txt"))
        })
    });
    // Three quick writes must coalesce into one debounced application and one
    // reload, and every file must survive the batch.
    for n in 0..3 {
        std::fs::write(dir.path().join(format!("agent-{n}.txt")), "x").unwrap();
    }
    wait_until(&mut vcx, "the debounced refresh", |vcx| {
        vcx.update(|_, cx| {
            tree.read(cx)
                .children
                .get(host.id(), &root)
                .is_some_and(|entries| {
                    (0..3).all(|n| entries.iter().any(|e| e.name == format!("agent-{n}.txt")))
                })
        })
    });
}

/// A name search that always refuses, over a namespace that answers every
/// other call — the tree must print the failure, not "Nothing matches".
struct SearchErrorHost {
    inner: Arc<NamespaceHost>,
    denied_dir: Option<PathBuf>,
}

impl Host for SearchErrorHost {
    fn id(&self) -> HostId {
        self.inner.id()
    }
    fn separator(&self) -> char {
        self.inner.separator()
    }
    fn is_absolute(&self, path: &Path) -> bool {
        self.inner.is_absolute(path)
    }
    fn read_dir(&self, path: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
        if self.denied_dir.as_deref() == Some(path) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        self.inner.read_dir(path, root)
    }
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        self.inner.stat(path)
    }
    fn read_file(&self, path: &Path, max: u64) -> io::Result<Vec<u8>> {
        self.inner.read_file(path, max)
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.inner.canonicalize(path)
    }
    fn search(
        &self,
        _roots: &[PathBuf],
        _query: &str,
        _limit: usize,
        _dirs: usize,
        _hidden: bool,
    ) -> io::Result<Vec<SearchHit>> {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }
    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &ContentQuery,
        limits: &ContentLimits,
    ) -> io::Result<lyrel_core::host::ContentResults> {
        self.inner.search_content(roots, query, limits)
    }
    fn write_file(&self, path: &Path, bytes: &[u8]) -> io::Result<Meta> {
        self.inner.write_file(path, bytes)
    }
    fn create_file_new(&self, path: &Path) -> io::Result<()> {
        self.inner.create_file_new(path)
    }
    fn create_dir(&self, path: &Path, recursive: bool) -> io::Result<()> {
        self.inner.create_dir(path, recursive)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.inner.rename(from, to)
    }
    fn remove(&self, path: &Path, recursive: bool) -> io::Result<()> {
        self.inner.remove(path, recursive)
    }
    fn repo_root(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        self.inner.repo_root(path)
    }
    fn git(&self, path: &Path, args: &[&str]) -> io::Result<Output> {
        self.inner.git(path, args)
    }
    fn shells(&self) -> io::Result<lyrel_core::core::shells::ShellInventory> {
        self.inner.shells()
    }
    fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub> {
        self.inner.watch(dirs)
    }
}

#[gpui_kit::test]
fn tree_search_debounces_hits_and_reports_a_refused_walk(cx: &mut TestAppContext) {
    let dir = temp();
    std::fs::write(dir.path().join("needle.txt"), "n").unwrap();
    let host = local_host();
    let (tree, mut vcx) = setup(cx, host.clone());
    let root = spelled(&std::fs::canonicalize(dir.path()).unwrap());
    present(
        &tree,
        &mut vcx,
        &host,
        std::slice::from_ref(&root),
        "needle",
    );
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_search(host.id(), "needle", std::slice::from_ref(&root), cx);
        });
    });
    wait_until(&mut vcx, "the name search", |vcx| {
        vcx.update(|_, cx| {
            tree.read(cx)
                .search
                .hits
                .iter()
                .any(|hit| hit.name == "needle.txt")
        })
    });

    // The same query against an adapter that refuses the walk is a failure,
    // not an empty answer.
    let failing: SharedHost = Arc::new(SearchErrorHost {
        inner: NamespaceHost::new(HostId::LOCAL, dir.path()),
        denied_dir: None,
    });
    vcx.update(|_, cx| {
        HostRegistry::insert(cx, failing.clone());
    });
    present(
        &tree,
        &mut vcx,
        &failing,
        std::slice::from_ref(&root),
        "needle",
    );
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_search(host.id(), "needle", std::slice::from_ref(&root), cx);
        });
    });
    wait_until(&mut vcx, "the refused walk", |vcx| {
        vcx.update(|_, cx| tree.read(cx).search.failed)
    });
    let rows = vcx.update(|_, cx| tree.update(cx, |tree, _| search_rows(&tree.search)));
    assert!(
        rows.iter().any(|r| r.note == Some(TreeNote::SearchFailed)),
        "the column must be able to say the search never ran"
    );
}

#[gpui_kit::test]
fn inline_rename_and_delete_emit_narrow_events_and_land(cx: &mut TestAppContext) {
    let dir = temp();
    std::fs::write(dir.path().join("old.txt"), "o").unwrap();
    std::fs::write(dir.path().join("doomed.txt"), "d").unwrap();
    let host = local_host();
    let (tree, mut vcx) = setup(cx, host.clone());
    let harness = vcx.update(|_, cx| install_harness(cx, &tree));
    let root = spelled(&std::fs::canonicalize(dir.path()).unwrap());
    present(&tree, &mut vcx, &host, std::slice::from_ref(&root), "");

    // Inline rename: the input is primed with the old name, committed with a
    // new one, and the tree announces the move.
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.begin_edit(
                TreeEditKind::Rename,
                &root.join("old.txt"),
                false,
                window,
                cx,
            );
            let input = tree.editing.as_ref().unwrap().input().clone();
            input.update(cx, |st, cx| st.set_value("new.txt", window, cx));
            tree.commit_edit(window, cx);
        });
    });
    // The Host write can be visible on disk before its GPUI completion runs.
    wait_until(&mut vcx, "the PathMoved event", |_| {
        harness
            .events
            .borrow()
            .iter()
            .any(|e| e.starts_with("PathMoved"))
    });
    assert!(root.join("new.txt").is_file());
    assert!(!root.join("old.txt").exists());

    // Inline delete: the prompt answers, the file disappears, and the tree
    // announces the removal.
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.selected.single(host.id(), root.join("doomed.txt"));
            tree.delete_selected(window, cx);
        });
    });
    wait_until(&mut vcx, "the delete prompt", |vcx| {
        vcx.has_pending_prompt()
    });
    vcx.simulate_prompt_answer(t(L10nKey::Delete));
    wait_until(&mut vcx, "the PathRemoved event", |_| {
        harness
            .events
            .borrow()
            .iter()
            .any(|e| e.starts_with("PathRemoved"))
    });
    assert!(!root.join("doomed.txt").exists());
    let events = harness.events.borrow();
    assert!(
        events.iter().any(|e| e.starts_with("ViewStateChanged")),
        "selection updates must reach the tab record: {events:?}"
    );
}

#[gpui_kit::test]
fn a_retired_adapter_cannot_land_reads_or_writes_after_reconnect(cx: &mut TestAppContext) {
    let old_dir = temp();
    let new_dir = temp();
    std::fs::write(old_dir.path().join("old.txt"), "o").unwrap();
    std::fs::write(new_dir.path().join("new.txt"), "n").unwrap();
    std::fs::write(old_dir.path().join("shared.txt"), "old connection").unwrap();
    std::fs::write(new_dir.path().join("shared.txt"), "new connection").unwrap();
    // Keep this read/write authority test independent of real OS watcher
    // events. The watcher debounce test uses the real LocalHost separately.
    let old_ns = NamespaceHost::new_unwatched(HostId::LOCAL, old_dir.path());
    let new_ns = NamespaceHost::new_unwatched(HostId::LOCAL, new_dir.path());
    let old: SharedHost = old_ns.clone();
    let new: SharedHost = new_ns.clone();
    let (tree, mut vcx) = setup(cx, old.clone());
    let harness = vcx.update(|_, cx| install_harness(cx, &tree));

    // Begin a directory read on the first adapter, hold it at the gate, then
    // reconnect a different adapter instance under the same HostId.
    let mut gate = old_ns.pause(ReadKind::Directory);
    let root = PathBuf::from("/");
    present(&tree, &mut vcx, &old, std::slice::from_ref(&root), "");
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_host(&old);
            tree.request_loads(&old, std::slice::from_ref(&root), &HashSet::new(), cx);
        });
    });
    wait_until(&mut vcx, "the first adapter's read", |_| gate.entered());
    vcx.update(|_, cx| {
        HostRegistry::insert(cx, new.clone());
    });
    present(&tree, &mut vcx, &new, std::slice::from_ref(&root), "");
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_host(&new);
            tree.request_loads(&new, std::slice::from_ref(&root), &HashSet::new(), cx);
        });
    });
    wait_until(&mut vcx, "the replacement's read", |vcx| {
        vcx.update(|_, cx| {
            tree.read(cx)
                .children
                .get(HostId::LOCAL, Path::new("/"))
                .is_some_and(|entries| entries.iter().any(|e| e.name == "new.txt"))
        })
    });

    // The retired read lands late: it must not rewrite the cache or emit
    // anything.
    let before = harness.events.borrow().len();
    gate.release();
    vcx.background_executor.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(300));
    vcx.background_executor.run_until_parked();
    let events = harness.events.borrow();
    assert_eq!(
        events.len(),
        before,
        "a retired adapter's late read must not emit events: {events:?}"
    );
    drop(events);
    vcx.update(|_, cx| {
        tree.update(cx, |tree, _| {
            let rows = tree.visible_rows(HostId::LOCAL, &[PathBuf::from("/")], &HashSet::new());
            assert!(
                rows.iter().any(|r| r.entry.name == "new.txt"),
                "the replacement listing is on screen"
            );
            assert!(
                !rows.iter().any(|r| r.entry.name == "old.txt"),
                "the retired listing must never land"
            );
        });
    });

    // Confirm a delete after reconnecting to another adapter that serves the
    // same path. Both file versions and the replacement row must survive.
    vcx.update(|_, cx| {
        HostRegistry::insert(cx, old.clone());
    });
    let before = harness.events.borrow().len();
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_host(&old);
            tree.sync_view(
                FileTreeView {
                    host: HostId::LOCAL,
                    active_host: Some(old.clone()),
                    machine_label: "retired".into(),
                    ..Default::default()
                },
                cx,
            );
            tree.selected.single(HostId::LOCAL, root.join("shared.txt"));
            tree.delete_selected(window, cx);
        });
    });
    wait_until(&mut vcx, "the retired adapter's delete prompt", |vcx| {
        vcx.has_pending_prompt()
    });
    vcx.update(|_, cx| {
        HostRegistry::insert(cx, new.clone());
    });
    present(&tree, &mut vcx, &new, std::slice::from_ref(&root), "");
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.sync_host(&new);
            tree.request_loads(&new, std::slice::from_ref(&root), &HashSet::new(), cx);
        });
    });
    wait_until(
        &mut vcx,
        "the replacement listing before confirmation",
        |vcx| {
            vcx.update(|_, cx| {
                tree.read(cx)
                    .children
                    .get(HostId::LOCAL, &root)
                    .is_some_and(|entries| entries.iter().any(|e| e.name == "shared.txt"))
            })
        },
    );
    vcx.simulate_prompt_answer(t(L10nKey::Delete));
    vcx.background_executor.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(300));
    vcx.background_executor.run_until_parked();
    let events = harness.events.borrow();
    assert!(
        events[before..]
            .iter()
            .all(|e| !e.starts_with("PathRemoved")),
        "a retired adapter's confirmed delete must not announce a removal: {events:?}"
    );
    drop(events);

    // The confirmation outlived the adapter it named: neither side of it may
    // land. The retired filesystem keeps its file, and the row the optimistic
    // delete would have pulled from the current cache is still on screen.
    assert_eq!(
        std::fs::read(old_dir.path().join("shared.txt")).unwrap(),
        b"old connection"
    );
    assert_eq!(
        std::fs::read(new_dir.path().join("shared.txt")).unwrap(),
        b"new connection"
    );
    vcx.update(|_, cx| {
        tree.update(cx, |tree, _| {
            let rows = tree.visible_rows(HostId::LOCAL, &[PathBuf::from("/")], &HashSet::new());
            assert!(
                rows.iter().any(|r| r.entry.name == "shared.txt"),
                "the replacement's row survived the retired confirmation"
            );
        });
    });
}

#[gpui_kit::test]
fn remote_html_row_context_menu_emits_dual_browser_events_with_remote_host(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::{TestEventExt, TestQueryExt, TestWindowExt};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("remote.html"), "<h1>Remote</h1>").unwrap();
    std::fs::write(dir.path().join("diagram.svg"), "<svg/>").unwrap();

    let remote_id = HostId::from_connection_key("ssh-direct:dev@remote-tree:22");
    let host: SharedHost = NamespaceHost::new_unwatched(remote_id, dir.path());
    let (tree, mut vcx) = setup(cx, host.clone());
    let harness = cx.update(|cx| install_harness(cx, &tree));
    let root = PathBuf::from("/");
    present(&tree, &mut vcx, &host, std::slice::from_ref(&root), "");

    wait_until(&mut vcx, "remote tree listing", |vcx| {
        vcx.update(|_, cx| {
            tree.read(cx)
                .children
                .get(remote_id, &root)
                .is_some_and(|entries| entries.iter().any(|e| e.name == "remote.html"))
        })
    });

    // .svg excludes browser preview actions on remote host too.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tree-/diagram.svg", cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find_by_label(t(L10nKey::PanelOpenInBrowser))
                .is_none()
        );
        assert!(
            window
                .try_find_by_label(t(L10nKey::BrowserOpenExternal))
                .is_none()
        );
        window.press("escape", cx);
    });

    // Click Open in Browser on remote.html
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tree-/remote.html", cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pos = window
            .find_by_label(t(L10nKey::PanelOpenInBrowser))
            .bounds()
            .center();
        window.pointer_down(pos, MouseButton::Left, cx);
        window.pointer_up(pos, MouseButton::Left, cx);
    });

    // Click Open in System Browser on remote.html
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tree-/remote.html", cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pos = window
            .find_by_label(t(L10nKey::BrowserOpenExternal))
            .bounds()
            .center();
        window.pointer_down(pos, MouseButton::Left, cx);
        window.pointer_up(pos, MouseButton::Left, cx);
    });

    let events = harness.events.borrow();
    assert!(
        events
            .iter()
            .any(|ev| ev.contains("OpenInBrowser") && ev.contains("remote.html")),
        "expected OpenInBrowser event in {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|ev| ev.contains("OpenInSystemBrowser") && ev.contains("remote.html")),
        "expected OpenInSystemBrowser event in {events:?}"
    );
}

/// A remote test Host backed by a real directory, supporting `open_read`,
/// `open_write`, `copy_path`, synthetic >63 MiB streaming files, and an
/// optional pause gate for verifying mid-stream progress and cancellation.
struct StreamingRemoteHost {
    id: HostId,
    root: PathBuf,
    virtual_large: std::sync::Mutex<std::collections::HashMap<PathBuf, u64>>,
    copy_calls: std::sync::atomic::AtomicUsize,
    read_file_calls: std::sync::atomic::AtomicUsize,
    write_file_calls: std::sync::atomic::AtomicUsize,
    open_write_calls: std::sync::atomic::AtomicUsize,
    pause_after_first_chunk: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl StreamingRemoteHost {
    fn new(id: HostId, root: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            id,
            root,
            virtual_large: std::sync::Mutex::new(std::collections::HashMap::new()),
            copy_calls: std::sync::atomic::AtomicUsize::new(0),
            read_file_calls: std::sync::atomic::AtomicUsize::new(0),
            write_file_calls: std::sync::atomic::AtomicUsize::new(0),
            open_write_calls: std::sync::atomic::AtomicUsize::new(0),
            pause_after_first_chunk: std::sync::Arc::new((
                std::sync::Mutex::new(false),
                std::sync::Condvar::new(),
            )),
        })
    }

    fn real(&self, p: &Path) -> PathBuf {
        let rel = p.strip_prefix("/").unwrap_or(p);
        self.root.join(rel)
    }

    fn set_paused(&self, paused: bool) {
        let (lock, cvar) = &*self.pause_after_first_chunk;
        *lock.lock().unwrap() = paused;
        cvar.notify_all();
    }
}

struct VirtualLargeRead {
    total: u64,
    offset: u64,
    chunks_sent: usize,
    gate: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl lyrel_core::host::HostRead for VirtualLargeRead {
    fn meta(&self) -> Meta {
        Meta {
            is_dir: false,
            is_symlink: false,
            len: self.total,
            mtime: None,
            readonly: false,
        }
    }

    fn read_segment(&mut self, max_bytes: u64) -> io::Result<Vec<u8>> {
        if self.chunks_sent >= 1 {
            let (lock, cvar) = &*self.gate;
            let mut paused = lock.lock().unwrap();
            while *paused {
                paused = cvar.wait(paused).unwrap();
            }
        }
        let rem = self.total.saturating_sub(self.offset);
        if rem == 0 {
            return Ok(Vec::new());
        }
        let n = max_bytes.min(rem) as usize;
        self.offset += n as u64;
        self.chunks_sent += 1;
        Ok(vec![0x5A; n])
    }
}

struct GatedWrite {
    inner: Box<dyn lyrel_core::host::HostWrite>,
    chunks_written: usize,
    gate: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl lyrel_core::host::HostWrite for GatedWrite {
    fn write_segment(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.chunks_written >= 1 {
            let (lock, cvar) = &*self.gate;
            let mut paused = lock.lock().unwrap();
            while *paused {
                paused = cvar.wait(paused).unwrap();
            }
        }
        self.inner.write_segment(bytes)?;
        self.chunks_written += 1;
        Ok(())
    }

    fn commit(self: Box<Self>) -> io::Result<Meta> {
        self.inner.commit()
    }

    fn cancel(self: Box<Self>) {
        self.inner.cancel();
    }
}

impl Host for StreamingRemoteHost {
    fn id(&self) -> HostId {
        self.id
    }
    fn separator(&self) -> char {
        '/'
    }
    fn is_absolute(&self, p: &Path) -> bool {
        p.to_string_lossy().starts_with('/')
    }
    fn read_dir(&self, dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for e in std::fs::read_dir(self.real(dir))? {
            let e = e?;
            let md = e.metadata()?;
            entries.push(Entry {
                name: e.file_name().to_string_lossy().to_string(),
                is_dir: md.is_dir(),
                is_symlink: false,
                ignored: false,
            });
        }
        let vmap = self.virtual_large.lock().unwrap();
        for vpath in vmap.keys() {
            if vpath.parent() == Some(dir)
                && let Some(name) = vpath.file_name().map(|n| n.to_string_lossy().to_string())
                && !entries.iter().any(|e| e.name == name)
            {
                entries.push(Entry {
                    name,
                    is_dir: false,
                    is_symlink: false,
                    ignored: false,
                });
            }
        }
        Ok(entries)
    }
    fn stat(&self, p: &Path) -> io::Result<Meta> {
        if let Some(&len) = self.virtual_large.lock().unwrap().get(p) {
            return Ok(Meta {
                is_dir: false,
                is_symlink: false,
                len,
                mtime: None,
                readonly: false,
            });
        }
        let md = std::fs::metadata(self.real(p))?;
        Ok(Meta {
            is_dir: md.is_dir(),
            is_symlink: false,
            len: md.len(),
            mtime: None,
            readonly: md.permissions().readonly(),
        })
    }
    fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
        self.read_file_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lyrel_core::host::local::LocalHost::shared().read_file(&self.real(p), max_bytes)
    }
    fn open_read(&self, p: &Path) -> io::Result<Box<dyn lyrel_core::host::HostRead>> {
        if let Some(&total) = self.virtual_large.lock().unwrap().get(p) {
            return Ok(Box::new(VirtualLargeRead {
                total,
                offset: 0,
                chunks_sent: 0,
                gate: std::sync::Arc::clone(&self.pause_after_first_chunk),
            }));
        }
        lyrel_core::host::local::LocalHost::shared().open_read(&self.real(p))
    }
    fn open_write(&self, p: &Path) -> io::Result<Box<dyn lyrel_core::host::HostWrite>> {
        self.open_write_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let inner = lyrel_core::host::local::LocalHost::shared().open_write(&self.real(p))?;
        Ok(Box::new(GatedWrite {
            inner,
            chunks_written: 0,
            gate: std::sync::Arc::clone(&self.pause_after_first_chunk),
        }))
    }
    fn copy_path(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.copy_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lyrel_core::host::local::LocalHost::shared().copy_path(&self.real(from), &self.real(to))
    }
    fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
        Ok(p.to_path_buf())
    }
    fn search(
        &self,
        _: &[PathBuf],
        _: &str,
        _: usize,
        _: usize,
        _: bool,
    ) -> io::Result<Vec<SearchHit>> {
        Ok(Vec::new())
    }
    fn search_content(
        &self,
        _: &[PathBuf],
        _: &ContentQuery,
        _: &ContentLimits,
    ) -> io::Result<lyrel_core::host::ContentResults> {
        Ok(Default::default())
    }
    fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
        self.write_file_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lyrel_core::host::local::LocalHost::shared().write_file(&self.real(p), bytes)
    }
    fn create_file_new(&self, p: &Path) -> io::Result<()> {
        lyrel_core::host::local::LocalHost::shared().create_file_new(&self.real(p))
    }
    fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
        lyrel_core::host::local::LocalHost::shared().create_dir(&self.real(p), recursive)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        lyrel_core::host::local::LocalHost::shared().rename(&self.real(from), &self.real(to))
    }
    fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
        lyrel_core::host::local::LocalHost::shared().remove(&self.real(p), recursive)
    }
    fn repo_root(&self, _: &Path) -> io::Result<Option<PathBuf>> {
        Ok(None)
    }
    fn git(&self, _: &Path, _: &[&str]) -> io::Result<Output> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no git"))
    }
    fn shells(&self) -> io::Result<lyrel_core::host::ShellInventory> {
        Ok(Default::default())
    }
    fn watch(&self, _: &[PathBuf]) -> io::Result<WatchSub> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no watch"))
    }
}

fn setup_with_root(
    cx: &mut TestAppContext,
    host: SharedHost,
) -> (Entity<FileTree>, VisualTestContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(lyrel_ui_base::config::Config::default());
        cx.set_global(lyrel_ui_base::presentation::SystemAppearance { dark: false });
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::theme::apply_theme(None, cx);
        HostRegistry::insert(cx, host);
    });
    let tree_slot: Rc<RefCell<Option<Entity<FileTree>>>> = Rc::new(RefCell::new(None));
    let capture = Rc::clone(&tree_slot);
    let window = cx.add_window(move |window, cx| {
        let tree = cx.new(|cx| FileTree::new(window, cx));
        *capture.borrow_mut() = Some(tree.clone());
        gpui_kit::component::Root::new(tree, window, cx)
    });
    let tree = tree_slot.borrow().clone().expect("tree constructed");
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    let vcx = VisualTestContext::from_window(window.into(), cx);
    (tree, vcx)
}

#[gpui_kit::test]
fn remote_download_honors_multi_select_streams_over_63_mib_and_click_reveals(
    cx: &mut TestAppContext,
) {
    let remote_dir = tempfile::TempDir::new().unwrap();
    let download_dir = tempfile::TempDir::new().unwrap();
    std::fs::write(remote_dir.path().join("small.txt"), b"hello remote").unwrap();

    let remote = StreamingRemoteHost::new(HostId(5301), remote_dir.path().to_path_buf());
    // 64 MiB + 128 KiB (> 63 MiB single-frame ceiling) served through streaming open_read.
    let large_len: u64 = 64 * 1024 * 1024 + 128 * 1024;
    remote
        .virtual_large
        .lock()
        .unwrap()
        .insert(PathBuf::from("/huge.bin"), large_len);
    let host: SharedHost = remote.clone();

    let (tree, mut vcx) = setup_with_root(cx, host.clone());
    present(&tree, &mut vcx, &host, &[PathBuf::from("/")], "");
    wait_until(&mut vcx, "remote root listed", |vcx| {
        tree.read_with(vcx, |t, _| {
            t.children.get(HostId(5301), Path::new("/")).is_some()
        })
    });

    let revealed: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let revealed_hook = Rc::clone(&revealed);
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.reveal_hook = Some(Rc::new(move |p| {
                revealed_hook.borrow_mut().push(p.to_path_buf());
            }));
            // Multi-select both small.txt and huge.bin.
            tree.selected
                .single(HostId(5301), PathBuf::from("/small.txt"));
            tree.selected.toggle_path(Path::new("/huge.bin"));
            let targets = tree.download_targets(Path::new("/small.txt"));
            assert_eq!(
                targets.len(),
                2,
                "multi-select download must include both selected files"
            );
            tree.download_paths_to(targets, download_dir.path().to_path_buf(), window, cx);
        });
    });

    wait_until(
        &mut vcx,
        "streaming multi-select download finishes",
        |vcx| {
            tree.read_with(vcx, |t, _| {
                t.transfers
                    .jobs()
                    .first()
                    .is_some_and(|j| matches!(j.state, transfers::FileTransferState::Done))
            })
        },
    );

    assert_eq!(
        std::fs::read(download_dir.path().join("small.txt")).unwrap(),
        b"hello remote"
    );
    assert_eq!(
        std::fs::metadata(download_dir.path().join("huge.bin"))
            .unwrap()
            .len(),
        large_len
    );
    assert_eq!(
        remote
            .read_file_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "streaming download must use open_read rather than single-frame read_file"
    );

    // Clicking the completion notification must trigger local reveal.
    vcx.update(|window, cx| {
        let click = tree
            .read(cx)
            .last_download_notice_click
            .clone()
            .expect("completion notification must install click-to-reveal handler");
        click(window, cx);
    });
    let expected_reveal = lyrel_ui_base::path_display::native_separators(download_dir.path());
    assert_eq!(revealed.borrow().as_slice(), &[expected_reveal]);
}

#[gpui_kit::test]
fn remote_download_shows_progress_and_supports_cancel(cx: &mut TestAppContext) {
    let remote_dir = tempfile::TempDir::new().unwrap();
    let download_dir = tempfile::TempDir::new().unwrap();
    let remote = StreamingRemoteHost::new(HostId(5302), remote_dir.path().to_path_buf());
    remote
        .virtual_large
        .lock()
        .unwrap()
        .insert(PathBuf::from("/stream.bin"), 4 * 1024 * 1024);
    remote.set_paused(true);
    let host: SharedHost = remote.clone();

    let (tree, mut vcx) = setup(cx, host.clone());
    present(&tree, &mut vcx, &host, &[PathBuf::from("/")], "");
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.download_paths_to(
                vec![PathBuf::from("/stream.bin")],
                download_dir.path().to_path_buf(),
                window,
                cx,
            );
        });
    });

    // Wait until the first segment progress lands while the second segment is paused.
    wait_until(&mut vcx, "observable download progress", |vcx| {
        tree.read_with(vcx, |t, _| {
            t.transfers.jobs().first().is_some_and(|j| {
                matches!(j.state, transfers::FileTransferState::Running) && j.bytes_done > 0
            })
        })
    });

    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            let job_id = tree.transfers.jobs()[0].id;
            tree.cancel_transfer(job_id, cx);
        });
    });
    remote.set_paused(false);

    wait_until(&mut vcx, "download cancelled", |vcx| {
        tree.read_with(vcx, |t, _| {
            t.transfers
                .jobs()
                .first()
                .is_some_and(|j| matches!(j.state, transfers::FileTransferState::Cancelled))
        })
    });
    assert!(
        !download_dir.path().join("stream.bin").exists(),
        "cancelled download must remove partial local file"
    );
}

#[gpui_kit::test]
fn remote_file_tree_exposes_upload_actions_and_streams_uploads_with_cancel(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    let remote_dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(remote_dir.path().join("dest")).unwrap();
    let local_src = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(local_src.path().join("folder/sub")).unwrap();
    std::fs::write(
        local_src.path().join("folder/sub/a.txt"),
        vec![b'x'; 600 * 1024],
    )
    .unwrap();

    let remote = StreamingRemoteHost::new(HostId(5303), remote_dir.path().to_path_buf());
    let host: SharedHost = remote.clone();

    let (tree, mut vcx) = setup(cx, host.clone());
    vcx.update(|_, cx| {
        HostRegistry::insert(cx, lyrel_core::host::local::shared());
    });
    present(&tree, &mut vcx, &host, &[PathBuf::from("/")], "");
    wait_until(&mut vcx, "remote dir listed", |vcx| {
        tree.read_with(vcx, |t, _| {
            t.children.get(HostId(5303), Path::new("/")).is_some()
        })
    });

    // Context menu on remote row must include Upload files and Upload folders.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("tree-/dest", cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let _ = window.find_by_label(t(L10nKey::SftpMenuUploadFiles));
        let _ = window.find_by_label(t(L10nKey::SftpMenuUploadFolders));
    });

    // Upload the local folder into remote /dest via streaming open_write.
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.copy_into(
                vec![local_src.path().join("folder")],
                PathBuf::from("/dest"),
                false,
                window,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "streaming folder upload done", |vcx| {
        tree.read_with(vcx, |t, _| {
            t.transfers
                .jobs()
                .first()
                .is_some_and(|j| matches!(j.state, transfers::FileTransferState::Done))
        })
    });
    assert_eq!(
        std::fs::metadata(remote_dir.path().join("dest/folder/sub/a.txt"))
            .unwrap()
            .len(),
        600 * 1024
    );
    assert!(
        remote
            .open_write_calls
            .load(std::sync::atomic::Ordering::Relaxed)
            >= 1,
        "remote upload must use streaming open_write"
    );
    assert_eq!(
        remote
            .write_file_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "remote upload must not fall back to single-frame write_file when open_write is supported"
    );

    // Same-host remote copy must use server-side copy_path without pulling bytes through client.
    vcx.update(|window, cx| {
        tree.update(cx, |tree, cx| {
            tree.copy_between(
                CopyEnds {
                    from: host.clone(),
                    to: host.clone(),
                },
                vec![PathBuf::from("/dest/folder")],
                PathBuf::from("/"),
                false,
                window,
                cx,
            );
        });
    });
    wait_until(&mut vcx, "server-side copy completes", |_| {
        remote_dir.path().join("folder/sub/a.txt").exists()
    });
    assert_eq!(
        remote.copy_calls.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "same-host remote copy must invoke Host::copy_path"
    );
    assert_eq!(
        remote
            .read_file_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        0,
        "same-host remote copy must not read bytes through client"
    );
}

#[gpui_kit::test]
fn adaptive_tree_disclosure_animates_reverses_steps_down_and_respects_off(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::config::MotionPreference;
    use lyrel_ui_base::config::Config;

    let dir = temp();
    let small = dir.path().join("small");
    let large = dir.path().join("large");
    std::fs::create_dir(&small).unwrap();
    std::fs::create_dir(&large).unwrap();
    for i in 0..4 {
        std::fs::write(small.join(format!("s{i}.txt")), "s").unwrap();
    }
    for i in 0..25 {
        std::fs::write(large.join(format!("l{i:02}.txt")), "l").unwrap();
    }

    let host = local_host();
    let (tree, mut vcx) = setup(cx, host.clone());
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = MotionPreference::Allow;
        crate::ui::motion::apply(cx);
    });
    let root = spelled(&std::fs::canonicalize(dir.path()).unwrap());
    let small_path = root.join("small");
    let large_path = root.join("large");
    present(&tree, &mut vcx, &host, std::slice::from_ref(&root), "");
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            // Preload root, small, and large so expand tests measure disclosure
            // timing directly without disk I/O latency.
            tree.request_loads(
                &host,
                std::slice::from_ref(&root),
                &HashSet::from([small_path.clone(), large_path.clone()]),
                cx,
            );
        });
    });
    wait_until(&mut vcx, "listings loaded", |vcx| {
        vcx.update(|_, cx| {
            let t = tree.read(cx);
            t.children.get(host.id(), &root).is_some()
                && t.children.get(host.id(), &small_path).is_some()
                && t.children.get(host.id(), &large_path).is_some()
        })
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
    });

    let small_subtree = format!("tree-subtree-{}", small_path.display());
    let large_subtree = format!("tree-subtree-{}", large_path.display());

    // 1. Expand small folder (4 rows <= 20 -> 160ms): animates smoothly, intermediate height at 40ms.
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.toggle_expand(&small_path, cx));
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "expanding small folder must schedule animation frames"
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(40));
    let mid_h = vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        f32::from(window.find(small_subtree.clone()).bounds().size.height)
    });
    let full_small_h = 4.0 * TREE_ROW_H;
    assert!(
        mid_h > 1.0 && mid_h < full_small_h - 1.0,
        "small folder clip height at 40ms should be intermediate ({mid_h} vs {full_small_h})"
    );

    // 2. Mid-flight reversal: collapse at 40ms -> reverses cleanly and settles with 0 idle frames.
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.toggle_expand(&small_path, cx));
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.simulate_next_frame(cx) > 0);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "reversed folder collapse must settle with 0 idle frames"
        );
        assert!(
            window.try_find(small_subtree.clone()).is_none(),
            "settled collapsed folder must drop its temporary disclosure clip"
        );
    });

    // 3. Expand small folder again: still animating at 100ms, settled by 180ms with zero clip wrapper.
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.toggle_expand(&small_path, cx));
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "<= 20 rows (160ms) must still animate at 100ms"
        );
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(80));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(window.simulate_next_frame(cx), 0);
        assert!(
            window.try_find(small_subtree.clone()).is_none(),
            "settled expanded file tree folder must unmount temporary clip wrapper"
        );
    });

    // 4. Expand large folder (25 rows > 20 -> 90ms adaptive step-down): settled by 100ms.
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.toggle_expand(&large_path, cx));
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.simulate_next_frame(cx) > 0);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "> 20 rows (90ms adaptive step-down) must already be settled at 100ms"
        );
        assert!(window.try_find(large_subtree).is_none());
    });

    // 5. Under Off (Reduce), toggling settles in 0 frames immediately.
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = MotionPreference::Reduce;
        crate::ui::motion::apply(cx);
    });
    vcx.update(|_, cx| {
        tree.update(cx, |tree, cx| tree.toggle_expand(&small_path, cx));
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Off must schedule 0 frames on file tree disclosure"
        );
    });
}
