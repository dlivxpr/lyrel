use super::completion_consumer_fixture::*;
use super::*;

#[gpui_kit::test]
fn generator_results_merge_filter_select_and_accept_the_live_word(cx: &mut TestAppContext) {
    let cwd = tempfile::tempdir().unwrap();
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, window, cx| {
            view.input.editor_mut().set("git checkout ma");
            let (generation, count) = generator_request(view, cwd.path());
            let context = view.completion_context();
            view.completion.merge(
                generation,
                context,
                view.input.editor(),
                parsed(&["main", "mainline", "feature"]),
            );
            for _ in 1..count {
                let context = view.completion_context();
                view.completion
                    .merge(generation, context, view.input.editor(), Vec::new());
            }
            assert_eq!(shown(view), ["main", "mainline"]);
            assert!(view.render_completion_menu(cx).is_some());
            view.handle_editor_key(&key("down"), false, cx);
            view.handle_editor_key(&key("enter"), false, cx);
            assert_eq!(view.input.editor().text(), "git checkout mainline ");
            type_char(view, "x", window, cx);
            assert_eq!(view.input.editor().text(), "git checkout mainline x");
            let context = view.completion_context();
            view.completion.merge(
                generation,
                context,
                view.input.editor(),
                parsed(&["malicious-late"]),
            );
            assert_eq!(view.input.editor().text(), "git checkout mainline x");
            assert!(view.render_completion_menu(cx).is_none());
        })
        .unwrap();
    assert_eq!(next_input_until_timeout(&mut daemon), None);
}

#[gpui_kit::test]
fn unmatched_generators_close_the_menu_only_after_all_answers(cx: &mut TestAppContext) {
    let cwd = tempfile::tempdir().unwrap();
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, _, cx| {
            for answers in [Vec::new(), parsed(&["main", "release"])] {
                view.input.editor_mut().set("git checkout zzqqx-no-match");
                let (generation, count) = generator_request(view, cwd.path());
                for answer in 0..count {
                    let context = view.completion_context();
                    view.completion.merge(
                        generation,
                        context,
                        view.input.editor(),
                        answers.clone(),
                    );
                    if answer + 1 < count {
                        assert!(shown(view).is_empty());
                    }
                }
                assert!(view.render_completion_menu(cx).is_none());
                assert_eq!(view.input.editor().text(), "git checkout zzqqx-no-match");
            }
        })
        .unwrap();
}

#[gpui_kit::test]
fn canceled_generators_never_reopen_or_replace_a_new_menu(cx: &mut TestAppContext) {
    let cwd = tempfile::tempdir().unwrap();
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, _, cx| {
            view.input.editor_mut().set("git checkout ");
            let (stale, _) = generator_request(view, cwd.path());
            view.handle_editor_key(&key("escape"), false, cx);
            let context = view.completion_context();
            view.completion
                .merge(stale, context, view.input.editor(), parsed(&["old"]));
            assert!(view.render_completion_menu(cx).is_none());
            view.input.editor_mut().set("zzqqx /work/");
            let current = remote_request(view);
            view.remote_path_results(current, Ok(entries(&["one", "two"], false)), cx);
            let context = view.completion_context();
            view.completion
                .merge(stale, context, view.input.editor(), parsed(&["old"]));
            assert_eq!(shown(view), ["/work/one", "/work/two"]);
            view.handle_editor_key(&key("enter"), false, cx);
            assert_eq!(view.input.editor().text(), "zzqqx /work/one ");
        })
        .unwrap();
}

#[gpui_kit::test]
fn remote_listing_failure_is_not_successful_empty_and_dismisses_on_a_key(cx: &mut TestAppContext) {
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, window, cx| {
            view.input.editor_mut().set("zzqqx /work/");
            let request = remote_request(view);
            assert_eq!(
                view.remote_completion_notice_text().as_deref(),
                Some("listing remote…")
            );
            view.remote_path_results(request, Err("boom".into()), cx);
            assert!(
                view.remote_completion_notice_text()
                    .unwrap()
                    .contains("boom")
            );
            let event = KeyDownEvent {
                keystroke: key("left"),
                is_held: false,
                prefer_character_input: false,
            };
            view.on_key_down(&event, window, cx);
            assert!(view.remote_completion_notice_text().is_none());
        })
        .unwrap();
    assert_eq!(
        next_input_until_timeout(&mut daemon),
        Some(b"zzqqx /work/".to_vec())
    );
    assert_eq!(next_input_until_timeout(&mut daemon), Some(b"\t".to_vec()));
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, _, cx| {
            view.input.editor_mut().set("zzqqx /empty/");
            let request = remote_request(view);
            view.remote_path_results(request, Ok(Vec::new()), cx);
            assert!(view.remote_completion_notice_text().is_none());
            assert_eq!(view.input.editor().text(), "");
        })
        .unwrap();
    assert_eq!(
        next_input_until_timeout(&mut daemon),
        Some(b"zzqqx /empty/".to_vec())
    );
    assert_eq!(next_input_until_timeout(&mut daemon), Some(b"\t".to_vec()));
}

#[gpui_kit::test]
fn earlier_input_cancellation_and_host_results_cannot_replace_current_suggestions(
    cx: &mut TestAppContext,
) {
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, window, cx| {
            for change in 0..3 {
                view.input.editor_mut().set("zzqqx /work/");
                let stale = remote_request(view);
                match change {
                    0 => {
                        type_char(view, "x", window, cx);
                        view.handle_editor_key(&key("backspace"), false, cx);
                    }
                    1 => view.handle_editor_key(&key("escape"), false, cx),
                    _ => {
                        view.host_id = lyrel_ui_base::host_ops::HostId::from_connection_key(
                            "ssh-direct:other-completion-box:22",
                        )
                    }
                }
                let current = remote_request(view);
                view.remote_path_results(stale, Err("stale failure".into()), cx);
                assert_eq!(
                    view.remote_completion_notice_text().as_deref(),
                    Some("listing remote…")
                );
                view.remote_path_results(current, Ok(entries(&["one", "two"], false)), cx);
                assert_eq!(shown(view), ["/work/one", "/work/two"]);
                view.handle_editor_key(&key("enter"), false, cx);
                assert_eq!(view.input.editor().text(), "zzqqx /work/one ");
            }
        })
        .unwrap();
    // Cancelling an in-flight listing still delivers Escape to the shell;
    // accepting the later menu only edits the prompt and submits no command.
    assert_eq!(next_input_until_timeout(&mut daemon), Some(vec![0x1b]));
    assert_eq!(next_input_until_timeout(&mut daemon), None);
}

#[gpui_kit::test]
fn a_late_remote_listing_leaves_a_line_the_editor_no_longer_owns_alone(cx: &mut TestAppContext) {
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, _, cx| {
            view.input.editor_mut().set("zzqqx /work/");
            let stale = remote_request(view);
            view.handle_editor_key(&key("ctrl-t"), false, cx);
            view.remote_path_results(stale, Ok(Vec::new()), cx);
            assert_eq!(view.input.editor().text(), "");
            assert!(view.render_completion_menu(cx).is_none());
        })
        .unwrap();
    assert_eq!(
        next_input_until_timeout(&mut daemon),
        Some(b"zzqqx /work/".to_vec())
    );
    assert_eq!(next_input_until_timeout(&mut daemon), Some(vec![0x14]));
    assert_eq!(next_input_until_timeout(&mut daemon), None);
}

#[gpui_kit::test]
fn a_directory_change_rejects_the_previous_listing(cx: &mut TestAppContext) {
    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    let request = window
        .update(cx, |view, _, _| {
            view.input.editor_mut().set("zzqqx /work/");
            remote_request(view)
        })
        .unwrap();
    DaemonMsg::Cwd(std::path::PathBuf::from("/different-completion-directory"))
        .encode(&mut daemon)
        .unwrap();
    for _ in 0..200 {
        cx.run_until_parked();
        if window
            .update(cx, |view, _, _| {
                view.cwd() == Some(std::path::PathBuf::from("/different-completion-directory"))
            })
            .unwrap()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    window
        .update(cx, |view, _, cx| {
            assert_eq!(
                view.cwd(),
                Some(std::path::PathBuf::from("/different-completion-directory"))
            );
            view.remote_path_results(request, Ok(entries(&["obsolete"], false)), cx);
            assert_eq!(view.input.editor().text(), "zzqqx /work/");
            assert!(view.render_completion_menu(cx).is_none());
        })
        .unwrap();
    assert_eq!(next_input_until_timeout(&mut daemon), None);
}

#[gpui_kit::test]
fn managed_remote_pane_completes_paths_windows_cwds_and_git_branches_via_remote_host(
    cx: &mut TestAppContext,
) {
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
    use std::time::{Duration, Instant};

    struct RemoteCompletionTestHost {
        id: HostId,
        sep: char,
    }

    impl Host for RemoteCompletionTestHost {
        fn id(&self) -> HostId {
            self.id
        }
        fn separator(&self) -> char {
            self.sep
        }
        fn is_absolute(&self, p: &Path) -> bool {
            let s = p.to_string_lossy();
            s.starts_with('/') || s.starts_with("C:\\") || s.starts_with("C:/")
        }
        fn read_dir(&self, dir: &Path, _root: Option<&Path>) -> io::Result<Vec<Entry>> {
            let s = dir.to_string_lossy();
            match s.as_ref() {
                "/remote/proj" => Ok(vec![
                    Entry {
                        name: "alpha.rs".into(),
                        is_dir: false,
                        is_symlink: false,
                        ignored: false,
                    },
                    Entry {
                        name: "app.rs".into(),
                        is_dir: false,
                        is_symlink: false,
                        ignored: false,
                    },
                    Entry {
                        name: "docs".into(),
                        is_dir: true,
                        is_symlink: false,
                        ignored: false,
                    },
                ]),
                r"C:\remote\proj\src\" | r"C:\remote\proj\src" => Ok(vec![
                    Entry {
                        name: "lib.rs".into(),
                        is_dir: false,
                        is_symlink: false,
                        ignored: false,
                    },
                    Entry {
                        name: "main.rs".into(),
                        is_dir: false,
                        is_symlink: false,
                        ignored: false,
                    },
                ]),
                other => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("unexpected dir: {other}"),
                )),
            }
        }
        fn stat(&self, _p: &Path) -> io::Result<Meta> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn read_file(&self, _p: &Path, _max_bytes: u64) -> io::Result<Vec<u8>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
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
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            Ok(Some(p.to_path_buf()))
        }
        fn git(&self, _cwd: &Path, args: &[&str]) -> io::Result<Output> {
            if args.contains(&"branch") {
                Ok(Output {
                    status: Some(0),
                    stdout: b"* main\n  mainline\n  feature\n".to_vec(),
                    stderr: Vec::new(),
                })
            } else {
                Ok(Output {
                    status: Some(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                })
            }
        }
        fn shells(&self) -> io::Result<ShellInventory> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
        fn watch(&self, _roots: &[PathBuf]) -> io::Result<WatchSub> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "unused"))
        }
    }

    let wait_cwd = |window: &gpui_kit::WindowHandle<TerminalView>,
                    cx: &mut TestAppContext,
                    expected: &str| {
        let target = PathBuf::from(expected);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            cx.run_until_parked();
            if window.update(cx, |view, _, _| view.cwd() == Some(target.clone())).unwrap() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for cwd {expected}");
    };

    let wait_items = |window: &gpui_kit::WindowHandle<TerminalView>,
                      cx: &mut TestAppContext,
                      expected: &[&str]| {
        let want: Vec<String> = expected.iter().map(|s| (*s).to_string()).collect();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            cx.run_until_parked();
            let got = window.update(cx, |view, _, _| shown(view)).unwrap();
            if got == want {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let got = window.update(cx, |view, _, _| shown(view)).unwrap();
        assert_eq!(got, want, "timed out waiting for completion items");
    };

    let target = RemoteTarget::Alias {
        alias: "remote-completion-529".into(),
    };
    let host_id = target.host_id();
    let pane_workspace = PaneWorkspace {
        workspace: WorkspaceId::new(),
        target,
        spec: None, // No SFTP client!
        label: None,
        resize_echo: false,
    };

    let (window, mut daemon) = harness(cx);
    prompt_ready(&window, cx, &mut daemon);
    window
        .update(cx, |view, _, cx| {
            HostRegistry::insert(
                cx,
                Arc::new(RemoteCompletionTestHost {
                    id: host_id,
                    sep: '/',
                }),
            );
            view.set_workspace(Some(pane_workspace));
        })
        .unwrap();

    // 1. POSIX remote path completion via RemoteHost::read_dir without SFTP.
    DaemonMsg::Cwd(PathBuf::from("/remote/proj"))
        .encode(&mut daemon)
        .unwrap();
    wait_cwd(&window, cx, "/remote/proj");
    window
        .update(cx, |view, _, cx| {
            view.input.editor_mut().set("zzqqx a");
            view.complete_tab(true, cx);
        })
        .unwrap();
    wait_items(&window, cx, &["app.rs", "alpha.rs"]);

    // 2. Dynamic git branch completion via RemoteHost::git.
    window
        .update(cx, |view, _, cx| {
            view.close_completion();
            view.input.editor_mut().set("git checkout ma");
            view.complete_tab(true, cx);
        })
        .unwrap();
    wait_items(&window, cx, &["main", "mainline"]);

    // 3. Windows remote CWD path completion via RemoteHost::read_dir.
    DaemonMsg::Cwd(PathBuf::from(r"C:\remote\proj"))
        .encode(&mut daemon)
        .unwrap();
    wait_cwd(&window, cx, r"C:\remote\proj");
    window
        .update(cx, |view, _, cx| {
            view.close_completion();
            view.input.editor_mut().set(r"zzqqx src\");
            view.complete_tab(true, cx);
        })
        .unwrap();
    wait_items(&window, cx, &[r"src\lib.rs", r"src\main.rs"]);
}
