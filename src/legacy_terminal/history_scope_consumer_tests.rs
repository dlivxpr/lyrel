use super::*;

/// Coming back from an `ssh` session left the pane with no history at all:
/// the scope switch cleared the list, and the reload that refills it is a
/// background task, so ↑ recalled nothing until that landed (#817).
#[gpui_kit::test]
fn a_pane_back_from_ssh_still_recalls_its_local_history(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (window, mut daemon) = harness(cx);
    window
        .update(cx, |view, _, _| {
            seed_history(view, vec!["cargo build".to_string(), "ssh box".to_string()]);
        })
        .unwrap();

    let away = lyrel_core::daemon::protocol::RemoteContext {
        kind: lyrel_core::daemon::protocol::RemoteKind::Ssh,
        argv: vec!["ssh".into(), "box".into()],
        target: "box".into(),
    };
    DaemonMsg::RemoteContext(Some(away))
        .encode(&mut daemon)
        .unwrap();
    for _ in 0..200 {
        if window
            .update(cx, |view, _, _| view.remote_context().is_some())
            .unwrap()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    window
        .update(cx, |view, _, cx| view.follow_history_scope(cx))
        .unwrap();

    DaemonMsg::RemoteContext(None).encode(&mut daemon).unwrap();
    for _ in 0..200 {
        if window
            .update(cx, |view, _, _| view.remote_context().is_none())
            .unwrap()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    window
        .update(cx, |view, _, cx| {
            view.follow_history_scope(cx);
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "ssh box",
                "↑ right after the ssh session ended recalled nothing"
            );
        })
        .unwrap();
}

/// The cache above must not hand a scope someone else's list: stepping into
/// an `ssh` session still starts from nothing until the far end's own
/// history is read.
#[gpui_kit::test]
fn a_pane_going_out_to_ssh_does_not_inherit_the_local_history(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (window, mut daemon) = harness(cx);
    window
        .update(cx, |view, _, _| {
            seed_history(view, vec!["rm -rf ./build".to_string()]);
        })
        .unwrap();

    DaemonMsg::RemoteContext(Some(lyrel_core::daemon::protocol::RemoteContext {
        kind: lyrel_core::daemon::protocol::RemoteKind::Ssh,
        argv: vec!["ssh".into(), "box".into()],
        target: "box".into(),
    }))
    .encode(&mut daemon)
    .unwrap();
    for _ in 0..200 {
        if window
            .update(cx, |view, _, _| view.remote_context().is_some())
            .unwrap()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    window
        .update(cx, |view, _, cx| {
            view.follow_history_scope(cx);
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "",
                "a local command was recalled onto a remote prompt"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn submitted_command_backfills_its_exit_code(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let dir = lyrel_core::core::config::config_dir_path().expect("a config dir resolves");

    let (window, mut daemon) = harness(cx);
    let wait = |cx: &mut TestAppContext, pred: &dyn Fn(&TerminalView) -> bool, what: &str| {
        for _ in 0..200 {
            if window.update(cx, |view, _, _| pred(view)).unwrap() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    };

    DaemonMsg::Prompt {
        active: true,
        at_prompt: true,
        last_exit: None,
    }
    .encode(&mut daemon)
    .unwrap();
    wait(cx, &|v| v.terminal.at_prompt(), "the initial prompt report");

    let marker = format!("lyrel_gpui_exit_marker_{}", std::process::id());
    window
        .update(cx, |view, _, cx| {
            view.input.editor_mut().set(&marker);
            view.submit_command(cx);
            assert!(view.history.has_pending(), "record defers for the exit");
        })
        .unwrap();

    DaemonMsg::Prompt {
        active: true,
        at_prompt: false,
        last_exit: None,
    }
    .encode(&mut daemon)
    .unwrap();
    DaemonMsg::Prompt {
        active: true,
        at_prompt: true,
        last_exit: Some(3),
    }
    .encode(&mut daemon)
    .unwrap();
    wait(
        cx,
        &|v| v.terminal.at_prompt() && v.terminal.last_exit_code() == Some(3),
        "the post-command prompt report",
    );

    window
        .update(cx, |view, window, cx| {
            view.poll_foreground(window, cx);
            assert!(!view.history.has_pending(), "poll flushed the record");
            assert_eq!(
                view.history.metadata(&marker).and_then(|m| m.exit),
                Some(3),
                "in-memory metadata learned the exit code"
            );
        })
        .unwrap();

    let content = std::fs::read_to_string(dir.join("history")).expect("history file written");
    let line = content
        .lines()
        .find(|l| l.contains(&marker))
        .expect("the submitted command was recorded");
    let mut fields = line.splitn(4, '\t');
    let ts = fields.next().unwrap();
    assert!(!ts.is_empty() && ts.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(fields.next(), Some("3"), "exit code field");
}

#[gpui_kit::test]
fn a_late_history_load_cannot_replace_a_restored_scope(cx: &mut TestAppContext) {
    use crate::legacy_terminal::history::Scope;
    let (window, _daemon) = harness(cx);
    window
        .update(cx, |view, _, cx| {
            seed_history(view, vec!["echo local".into()]);
            let prompt = view.history_prompt();
            let remote = view
                .history
                .change_scope(Scope::remote("late-history-box"), view.host_id, prompt)
                .unwrap();
            view.history
                .change_scope(Scope::Local, view.host_id, prompt)
                .unwrap();
            assert!(!view.history.accept_load(
                remote,
                view.host_id,
                history_fixture(vec!["echo wrong-host".into()])
            ));
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(view.input.editor().text(), "echo local");
        })
        .unwrap();
}

#[gpui_kit::test]
fn a_scope_round_trip_rejects_the_previous_load_and_never_caches_a_placeholder(cx: &mut TestAppContext) {
    use crate::legacy_terminal::history::Scope;
    let (window, _daemon) = harness(cx);
    window
        .update(cx, |view, _, cx| {
            seed_history(view, vec!["echo local".into()]);
            let prompt = view.history_prompt();
            let scope = Scope::remote("round-trip-history-box");
            let retired = view
                .history
                .change_scope(scope.clone(), view.host_id, prompt)
                .unwrap();
            view.history
                .change_scope(Scope::Local, view.host_id, prompt)
                .unwrap();
            let current = view
                .history
                .change_scope(scope, view.host_id, prompt)
                .unwrap();
            assert!(!view.history.accept_load(
                retired,
                view.host_id,
                history_fixture(vec!["echo retired".into()])
            ));
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "",
                "the incomplete remote list did not inherit local commands"
            );
            assert!(view.history.accept_load(
                current,
                view.host_id,
                history_fixture(vec!["echo current".into()])
            ));
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(view.input.editor().text(), "echo current");
            view.history
                .change_scope(Scope::Local, view.host_id, prompt)
                .unwrap();
            view.history
                .change_scope(
                    Scope::remote("round-trip-history-box"),
                    view.host_id,
                    prompt,
                )
                .unwrap();
            view.input.editor_mut().clear();
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "echo current",
                "a complete scope is recalled immediately"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn a_history_load_is_fenced_when_the_host_changes_before_the_next_poll(cx: &mut TestAppContext) {
    use crate::legacy_terminal::history::Scope;
    use lyrel_ui_base::host_ops::HostId;
    let (window, _daemon) = harness(cx);
    window
        .update(cx, |view, _, cx| {
            let prompt = view.history_prompt();
            let scope = Scope::remote("shared-label-history-box");
            let retired = view
                .history
                .change_scope(scope.clone(), view.host_id, prompt)
                .unwrap();
            view.host_id = HostId::from_connection_key("ssh-direct:other-history-box:22");
            assert!(!view.history.accept_load(
                retired,
                view.host_id,
                history_fixture(vec!["echo old-host".into()])
            ));
            let current = view
                .history
                .change_scope(scope, view.host_id, prompt)
                .unwrap();
            assert!(view.history.accept_load(
                current,
                view.host_id,
                history_fixture(vec!["echo new-host".into()])
            ));
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(view.input.editor().text(), "echo new-host");
        })
        .unwrap();
}

#[gpui_kit::test]
fn equally_named_history_scopes_never_restore_another_hosts_commands(cx: &mut TestAppContext) {
    use crate::legacy_terminal::history::Scope;
    use lyrel_ui_base::host_ops::HostId;
    let (window, _daemon) = harness(cx);
    window
        .update(cx, |view, _, cx| {
            let prompt = view.history_prompt();
            let scope = Scope::remote("equal-label-history-box");
            let first_host = view.host_id;
            let first = view
                .history
                .change_scope(scope.clone(), first_host, prompt)
                .unwrap();
            assert!(view.history.accept_load(
                first,
                first_host,
                history_fixture(vec!["echo first-host".into()])
            ));
            view.host_id = HostId::from_connection_key("ssh-direct:second-history-box:22");
            let second = view
                .history
                .change_scope(scope.clone(), view.host_id, prompt)
                .unwrap();
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "",
                "scope labels alone cannot authorize a cached Host"
            );
            assert!(view.history.accept_load(
                second,
                view.host_id,
                history_fixture(vec!["echo second-host".into()])
            ));
            view.host_id = first_host;
            view.history
                .change_scope(scope, first_host, prompt)
                .unwrap();
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "echo first-host",
                "the original Host still has its own cached list"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn a_command_recorded_while_history_loads_remains_searchable(cx: &mut TestAppContext) {
    use crate::legacy_terminal::history::Scope;
    let (_window, view, _daemon) = rooted_harness(cx);
    view.update(cx, |view, cx| {
        let scope = Scope::remote("history-loading-fixture");
        let load = view
            .history
            .change_scope(scope.clone(), view.host_id, view.history_prompt())
            .unwrap();
        view.input
            .editor_mut()
            .set("echo recorded_during_history_load");
        view.submit_command(cx);
        let loaded = crate::legacy_terminal::history::load_with_shell_files(
            &scope,
            vec![(
                ".bash_history".into(),
                b"echo seeded_before_load\n".to_vec(),
            )],
        );
        assert!(view.history.accept_load(load, view.host_id, loaded));
        view.handle_editor_key(&key("ctrl-r"), false, cx);
        view.commit_text("recorded_during_history_load", cx);
        assert_eq!(
            view.history
                .search()
                .and_then(|search| search.selected_line(view.history.entries())),
            Some("echo recorded_during_history_load"),
            "a completed load must not erase commands submitted while it was reading",
        );
    });
}

mod native_ssh_history_consumer_tests {
    include!("native_ssh_history_consumer_tests.rs");
}

#[gpui_kit::test]
fn local_wsl_pane_seeds_history_from_distro_shell_history_files(cx: &mut TestAppContext) {
    use lyrel_core::host::local::LocalHost;
    use lyrel_core::host::{Entry, Host, HostId, Meta, Output, SearchHit, SharedHost, WatchSub};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    struct WslShareTestHost {
        inner: SharedHost,
        distro_root: PathBuf,
        distro: String,
    }

    impl WslShareTestHost {
        fn map_wsl_path(&self, p: &Path) -> Option<PathBuf> {
            let raw = p.to_string_lossy();
            let prefix = format!(r"\\wsl$\{}\", self.distro);
            let rest = raw.strip_prefix(&prefix)?;
            let mut mapped = self.distro_root.clone();
            for part in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
                mapped.push(part);
            }
            Some(mapped)
        }
    }

    impl Host for WslShareTestHost {
        fn id(&self) -> HostId {
            HostId::LOCAL
        }
        fn separator(&self) -> char {
            self.inner.separator()
        }
        fn is_absolute(&self, p: &Path) -> bool {
            self.inner.is_absolute(p)
        }
        fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
            if let Some(mapped) = self.map_wsl_path(dir) {
                return self.inner.read_dir(&mapped, root);
            }
            self.inner.read_dir(dir, root)
        }
        fn stat(&self, p: &Path) -> io::Result<Meta> {
            if let Some(mapped) = self.map_wsl_path(p) {
                return self.inner.stat(&mapped);
            }
            self.inner.stat(p)
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            if let Some(mapped) = self.map_wsl_path(p) {
                return self.inner.read_file(&mapped, max_bytes);
            }
            self.inner.read_file(p, max_bytes)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(p)
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            show_hidden: bool,
        ) -> io::Result<Vec<SearchHit>> {
            self.inner.search(roots, query, limit, max_dirs, show_hidden)
        }
        fn search_content(
            &self,
            roots: &[PathBuf],
            query: &lyrel_core::host::ContentQuery,
            limits: &lyrel_core::host::ContentLimits,
        ) -> io::Result<lyrel_core::host::ContentResults> {
            self.inner.search_content(roots, query, limits)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
            self.inner.write_file(p, bytes)
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.inner.create_file_new(p)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.remove(p, recursive)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.inner.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
            self.inner.git(cwd, args)
        }
        fn shells(&self) -> io::Result<lyrel_core::host::ShellInventory> {
            self.inner.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> io::Result<WatchSub> {
            self.inner.watch(dirs)
        }
    }

    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();

    let distro = format!("Ubuntu-Test-{}", std::process::id());
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home").join("alice");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".bash_history"),
        b"echo wsl_seeded_from_distro_527\n",
    )
    .unwrap();

    let (window, mut daemon) = harness(cx);
    cx.update(|cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(
            cx,
            Arc::new(WslShareTestHost {
                inner: LocalHost::shared(),
                distro_root: temp.path().to_path_buf(),
                distro: distro.clone(),
            }),
        );
    });

    DaemonMsg::RemoteContext(Some(lyrel_core::daemon::protocol::RemoteContext {
        kind: lyrel_core::daemon::protocol::RemoteKind::Wsl,
        argv: vec!["wsl.exe".into(), "-d".into(), distro.clone()],
        target: distro,
    }))
    .encode(&mut daemon)
    .unwrap();
    for _ in 0..200 {
        if window
            .update(cx, |view, _, _| view.remote_context().is_some())
            .unwrap()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    window
        .update(cx, |view, _, cx| view.follow_history_scope(cx))
        .unwrap();

    for _ in 0..200 {
        cx.run_until_parked();
        let loaded = window
            .update(cx, |view, _, _| {
                view.history
                    .entries()
                    .iter()
                    .any(|e| e == "echo wsl_seeded_from_distro_527")
            })
            .unwrap();
        if loaded {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    window
        .update(cx, |view, _, cx| {
            view.handle_editor_key(&key("up"), false, cx);
            assert_eq!(
                view.input.editor().text(),
                "echo wsl_seeded_from_distro_527",
                "local wsl.exe pane must seed shell history from the distro's history files"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn managed_remote_pane_with_per_pane_history_seeds_pane_and_shell_history(cx: &mut TestAppContext) {
    use lyrel_core::host::{
        ContentLimits, ContentQuery, ContentResults, Entry, Host, Meta, Output, SearchHit,
        ShellInventory, WatchSub,
    };
    use lyrel_ui_base::host_ops::HostId;
    use lyrel_ui_base::host_registry::HostRegistry;
    use crate::legacy_terminal::route::PaneWorkspace;
    use lyrel_ui_base::session::{RemoteTarget, WorkspaceId};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    struct RemoteHistoryTestHost {
        id: HostId,
        pane_id: u64,
    }

    impl Host for RemoteHistoryTestHost {
        fn id(&self) -> HostId {
            self.id
        }
        fn separator(&self) -> char {
            '/'
        }
        fn is_absolute(&self, p: &Path) -> bool {
            p.to_string_lossy().starts_with('/')
        }
        fn read_dir(&self, _dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
            Ok(Vec::new())
        }
        fn stat(&self, _p: &Path) -> io::Result<Meta> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn read_file(&self, p: &Path, _max_bytes: u64) -> io::Result<Vec<u8>> {
            let s = p.to_string_lossy().replace('\\', "/");
            let pane_file = format!("/home/dev/.config/lyrel/history/pane-{}", self.pane_id);
            if s == "/home/dev/.bash_history" {
                Ok(b"echo from_remote_shell_history_529\n".to_vec())
            } else if s == pane_file {
                Ok(b"echo from_remote_per_pane_history_529\n".to_vec())
            } else {
                Err(io::Error::new(io::ErrorKind::NotFound, s))
            }
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            Ok(p.to_path_buf())
        }
        fn search(
            &self,
            _roots: &[PathBuf],
            _query: &str,
            _limit: usize,
            _max_dirs: usize,
            _show_hidden: bool,
        ) -> io::Result<Vec<SearchHit>> {
            Ok(Vec::new())
        }
        fn search_content(
            &self,
            _roots: &[PathBuf],
            _query: &ContentQuery,
            _limits: &ContentLimits,
        ) -> io::Result<ContentResults> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn write_file(&self, _p: &Path, _bytes: &[u8]) -> io::Result<Meta> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn create_file_new(&self, _p: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn create_dir(&self, _p: &Path, _recursive: bool) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn remove(&self, _p: &Path, _recursive: bool) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn repo_root(&self, _p: &Path) -> io::Result<Option<PathBuf>> {
            Ok(None)
        }
        fn git(&self, _cwd: &Path, _args: &[&str]) -> io::Result<Output> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn shells(&self) -> io::Result<ShellInventory> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn watch(&self, _dirs: &[PathBuf]) -> io::Result<WatchSub> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
    }

    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();

    let target = RemoteTarget::Alias {
        alias: "remote-pane-history-529".into(),
    };
    let host_id = target.host_id();
    let pane_workspace = PaneWorkspace {
        workspace: WorkspaceId::new(),
        target,
        spec: None,
        label: None,
        resize_echo: false,
    };

    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, _, cx| {
            cx.global_mut::<Config>().per_pane_history = true;
            let pane_id = view.pane_id;
            HostRegistry::insert(
                cx,
                Arc::new(RemoteHistoryTestHost {
                    id: host_id,
                    pane_id,
                }),
            );
            lyrel_ui_base::desktop_lookups::publish_remote_home(
                cx,
                host_id,
                Some(PathBuf::from("/home/dev")),
            );
            view.set_workspace(Some(pane_workspace));
            view.follow_history_scope(cx);
        })
        .unwrap();

    for _ in 0..200 {
        cx.run_until_parked();
        let (has_shell, has_pane) = window
            .update(cx, |view, _, _| {
                let entries = view.history.entries();
                (
                    entries.iter().any(|e| e == "echo from_remote_shell_history_529"),
                    entries.iter().any(|e| e == "echo from_remote_per_pane_history_529"),
                )
            })
            .unwrap();
        if has_shell && has_pane {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let entries: Vec<String> = window
        .update(cx, |view, _, _| view.history.entries().to_vec())
        .unwrap();
    panic!("expected both remote shell history and remote per-pane history, got: {entries:?}");
}
