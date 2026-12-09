//! Behavioral GPUI whole-window integration tests for the `lyrel` desktop↔runtime
//! closure fixes and `origin/main` parity restoration (Tasks 1–7 & 9).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, TestAppContext};
use lyrel_client::PushClient;
use lyrel_foundation::core::config::RightPanelTab;
use lyrel_foundation::core::shells::ShellInventory;
use lyrel_foundation::host::{
    ContentLimits, ContentQuery, ContentResults, Entry, Host, HostId, Meta, Output, SearchHit,
    WatchSub,
};
use lyrel_host::ssh_verify::{KiPromptRow, SshAuthAnswer, SshAuthPrompt};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::session::{WorkspaceId, WorkspaceStore};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size};
use lyrel_wire::workspace::{
    Axis, Block, ReceiptOutcome, WorkspaceLayout, WorkspaceMutation, WorkspaceOp,
};
use uuid::Uuid;

use crate::terminal_tests::whole_window_runtime::LiveRuntime;
use crate::ui::app::LyrelApp;
use crate::ui::block_diff::DiffBlockViewState;
use crate::ui::block_view::{BlockView, RoamingWorkspace};
use crate::ui::browser::HtmlPreviewService;
use crate::ui::caffeine::CaffeineState;
use crate::ui::palette::PaletteCommand;
use crate::ui::right_panel::ForwardKindUi;
use crate::ui::search::ReplaceScope;
use crate::ui::shell_layout::ShellLayoutRuntime;
use crate::ui::terminal_view::{Route, TerminalView};
use crate::ui::tray::TrayState;
use crate::ui::window_plugins::WindowPluginRuntime;

use super::boot_whole_window;

/// Minimal in-memory mock remote `Host` for Task 3 isolation testing.
struct MockRemoteHost {
    id: HostId,
    files: BTreeMap<String, Vec<u8>>,
}

impl MockRemoteHost {
    fn new(files: BTreeMap<String, Vec<u8>>) -> Arc<Self> {
        Arc::new(Self {
            id: HostId(99_001),
            files,
        })
    }
}

impl Host for MockRemoteHost {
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
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        let key = path.to_string_lossy().replace('\\', "/");
        if let Some(bytes) = self.files.get(&key) {
            Ok(Meta {
                is_dir: false,
                is_symlink: false,
                len: bytes.len() as u64,
                mtime: None,
                readonly: false,
            })
        } else {
            Err(io::Error::new(io::ErrorKind::NotFound, "not found"))
        }
    }
    fn read_file(&self, path: &Path, _max: u64) -> io::Result<Vec<u8>> {
        let key = path.to_string_lossy().replace('\\', "/");
        self.files
            .get(&key)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not found"))
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(path.to_path_buf())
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
        Ok(ContentResults::default())
    }
    fn write_file(&self, _path: &Path, data: &[u8]) -> io::Result<Meta> {
        Ok(Meta {
            is_dir: false,
            is_symlink: false,
            len: data.len() as u64,
            mtime: None,
            readonly: false,
        })
    }
    fn create_file_new(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }
    fn create_dir(&self, _path: &Path, _recursive: bool) -> io::Result<()> {
        Ok(())
    }
    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Ok(())
    }
    fn remove(&self, _path: &Path, _recursive: bool) -> io::Result<()> {
        Ok(())
    }
    fn repo_root(&self, _path: &Path) -> io::Result<Option<PathBuf>> {
        Ok(None)
    }
    fn git(&self, _dir: &Path, _args: &[&str]) -> io::Result<Output> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
    }
    fn shells(&self) -> io::Result<ShellInventory> {
        Ok(ShellInventory::default())
    }
    fn watch(&self, _paths: &[PathBuf]) -> io::Result<WatchSub> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "mock"))
    }
    fn is_connected(&self) -> bool {
        true
    }
}

/// Task 1: Active `lyrel-runtime` must NOT wipe the initial local terminal when
/// `subscribe_workspace` delivers an initial empty `{ layout_rev: 0, root: None }`;
/// splits synchronize through `MutateWorkspace` to a second roaming window; and
/// multi-tab state persists in `WorkspaceStore` and restores on reopen.
#[gpui_kit::test]
fn whole_window_runtime_roaming_bootstrap_split_and_tab_persistence(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Config::default());
        ShellLayoutRuntime::install(cx, false);
        WindowPluginRuntime::install(cx);
        cx.set_global(HtmlPreviewService::default());
        CaffeineState::init(cx);
        TrayState::init(cx, true);
    });

    let sandbox = tempfile::tempdir().unwrap();
    let state_dir = sandbox.path().join("state");
    let runtime = LiveRuntime::start(&state_dir, "local");

    let workspace_id = Uuid::new_v4();
    let win_a = cx.add_window(|_w, _cx| {
        RoamingWorkspace::new(
            workspace_id,
            "local".into(),
            Some(state_dir.clone()),
            Route::Local,
            14.0,
        )
    });
    let win_b = cx.add_window(|_w, _cx| {
        RoamingWorkspace::new(
            workspace_id,
            "local".into(),
            Some(state_dir.clone()),
            Route::Local,
            14.0,
        )
    });

    // Mount an initial local terminal (still awaiting handshake) and deliver an empty
    // remote snapshot { layout_rev: 0, root: None, blocks: {} } as `subscribe_workspace` does.
    let init_block_id = Uuid::new_v4();
    win_a
        .update(cx, |ws, window, cx| {
            let launch = crate::ui::terminal_view::launch(None, None);
            let term = cx.new(|cx| TerminalView::new(Route::Local, launch, None, 14.0, window, cx));
            ws.mount_initial_terminal(init_block_id, term, cx);
            assert!(ws.has_pending_terminal_ops());
            assert_eq!(ws.views().len(), 1);

            // Empty snapshot from active runtime MUST NOT wipe the bootstrapping terminal!
            ws.apply_remote_layout(
                WorkspaceLayout {
                    workspace_id,
                    owner_host: "local".into(),
                    layout_rev: 0,
                    root: None,
                    blocks: BTreeMap::new(),
                },
                window,
                cx,
            );
            assert_eq!(
                ws.views().len(),
                1,
                "empty layout_rev=0 snapshot must not wipe initial bootstrapping terminal"
            );
            assert!(ws.views().contains_key(&init_block_id));
        })
        .unwrap();

    // Now open a real terminal in lyrel-runtime, commit the root block through
    // the runtime authority, and start the roaming actor so GUI splits submit
    // asynchronously like a production tab.
    let mut client = PushClient::connect(&state_dir).unwrap();
    let opened = match client
        .request(ClientRequest::Open(Launch {
            argv: if cfg!(windows) {
                vec!["cmd.exe".into(), "/c".into(), "echo ok".into()]
            } else {
                vec!["/bin/sh".into(), "-c".into(), "echo ok".into()]
            },
            cwd: None,
            size: Size { cols: 80, rows: 24 },
        }))
        .unwrap()
    {
        ClientResponse::Opened(t) => t,
        other => panic!("expected Opened, got {other:?}"),
    };

    let r1 = client
        .mutate_workspace(WorkspaceMutation {
            workspace_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: 0,
            operation: WorkspaceOp::SplitBlock {
                anchor: None,
                axis: Axis::Horizontal,
                first: false,
                new_block_id: init_block_id,
                block: Block::Terminal { terminal: opened },
            },
        })
        .unwrap();
    assert_eq!(r1.outcome, ReceiptOutcome::Applied);

    let sample = sandbox.path().join("roam.rs");
    lyrel_host::local::shared()
        .write_file(&sample, b"pub fn roamed() {}\n")
        .unwrap();

    win_a
        .update(cx, |ws, window, cx| {
            ws.apply_remote_layout(client.workspace_snapshot(workspace_id).unwrap(), window, cx);
            ws.attach_actor(state_dir.clone(), window, cx);
        })
        .unwrap();

    // GUI split via open_local_path must reach the authoritative runtime via
    // the roaming actor and roam to win_b.
    win_a
        .update(cx, |ws, window, cx| {
            ws.open_local_path(sample.clone(), window, cx);
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let snap = loop {
        cx.run_until_parked();
        let snap = client.workspace_snapshot(workspace_id).unwrap();
        if snap.blocks.len() == 2 {
            break snap;
        }
        assert!(
            Instant::now() < deadline,
            "open_local_path split did not reach the runtime"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(snap.layout_rev >= 2);

    win_a
        .update(cx, |ws, window, cx| {
            ws.apply_remote_layout(snap.clone(), window, cx);
            assert_eq!(ws.layout().layout_rev, snap.layout_rev);
            assert_eq!(ws.views().len(), 2);
        })
        .unwrap();

    win_b
        .update(cx, |ws, window, cx| {
            ws.apply_remote_layout(snap, window, cx);
            assert_eq!(ws.views().len(), 2);
        })
        .unwrap();

    // Task 1.3: Multi-tab persistence in WorkspaceStore survives window recreation.
    let ws_id = cx.update(|cx| {
        WorkspaceStore::init(cx);
        WorkspaceStore::claim(cx, None)
    });
    let dir_a = sandbox.path().join("tab_a");
    let dir_b = sandbox.path().join("tab_b");
    lyrel_host::local::shared()
        .create_dir(&dir_a, true)
        .unwrap();
    lyrel_host::local::shared()
        .create_dir(&dir_b, true)
        .unwrap();

    let (app1, cx_win1) = cx.add_window_view(|window, cx| {
        LyrelApp::for_workspace_at(ws_id, Some(dir_a.clone()), Route::Local, None, window, cx)
    });
    cx_win1.update(|window, cx| {
        app1.update(cx, |app, cx| {
            app.create_tab_with(dir_b.clone(), None, Some("Backend".into()), window, cx);
            assert_eq!(app.tabs_len_for_test(), 2);
            assert_eq!(app.active_tab_index_for_test(), 1);
        });
    });

    // Verify WorkspaceStore recorded both tabs and a newly opened LyrelApp restores them.
    let persisted = cx.update(|cx| WorkspaceStore::tabs_state(cx, ws_id));
    let persisted = persisted.expect("multi-tab state should be persisted in WorkspaceStore");
    assert_eq!(persisted.tabs.len(), 2);
    assert_eq!(persisted.active_tab, 1);
    assert_eq!(persisted.tabs[1].custom_name.as_deref(), Some("Backend"));

    let (app2, cx_win2) = cx.add_window_view(|window, cx| {
        LyrelApp::for_workspace_at(ws_id, Some(dir_a.clone()), Route::Local, None, window, cx)
    });
    cx_win2.update(|_window, cx| {
        app2.read_with(cx, |app, _| {
            assert_eq!(
                app.tabs_len_for_test(),
                2,
                "restarted window must restore all persisted tabs"
            );
            assert_eq!(app.active_tab_index_for_test(), 1);
        });
    });

    drop(client);
    runtime.shutdown(&state_dir);
}

/// Task 2: Explicit `ClientRequest::Close` destroys live holder process on real runtime,
/// and 60s Undo Close recovers live split terminal & tab entities within grace while
/// reaping them after grace expires.
#[gpui_kit::test]
fn whole_window_undo_close_grace_recovery_and_runtime_close_reap(cx: &mut TestAppContext) {
    // Part A: Real runtime `ClientRequest::Close` destroys holder and removes from `List`.
    let sandbox = tempfile::tempdir().unwrap();
    let state_dir = sandbox.path().join("state");
    let runtime = LiveRuntime::start(&state_dir, "local");
    let mut client = PushClient::connect(&state_dir).unwrap();
    let term = match client
        .request(ClientRequest::Open(Launch {
            argv: if cfg!(windows) {
                vec![
                    "powershell.exe".into(),
                    "-NoProfile".into(),
                    "-Command".into(),
                    "Start-Sleep -Seconds 30".into(),
                ]
            } else {
                vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()]
            },
            cwd: None,
            size: Size { cols: 80, rows: 24 },
        }))
        .unwrap()
    {
        ClientResponse::Opened(t) => t,
        other => panic!("expected Opened, got {other:?}"),
    };
    let listed_before = match client.request(ClientRequest::List).unwrap() {
        ClientResponse::Listed(list) => list,
        other => panic!("expected Listed, got {other:?}"),
    };
    assert!(listed_before.contains(&term));

    // Attach, take control, and close via ClientRequest::Close -> holder must be destroyed and removed from List.
    match client
        .request(ClientRequest::Attach {
            terminal: term,
            viewport: Size { cols: 80, rows: 24 },
        })
        .unwrap()
    {
        ClientResponse::Frame(_) => {}
        other => panic!("expected Frame on Attach, got {other:?}"),
    }
    match client.request(ClientRequest::TakeControl).unwrap() {
        ClientResponse::Done => {}
        other => panic!("expected Done on TakeControl, got {other:?}"),
    }
    match client.request(ClientRequest::Close).unwrap() {
        ClientResponse::Done => {}
        other => panic!("expected Done on Close, got {other:?}"),
    }
    // Re-attaching after Close must observe that the holder/shell process is no longer Running!
    let frame_after = match client
        .request(ClientRequest::Attach {
            terminal: term,
            viewport: Size { cols: 80, rows: 24 },
        })
        .unwrap()
    {
        ClientResponse::Frame(frame) => frame,
        other => panic!("expected Frame after Close, got {other:?}"),
    };
    assert!(
        !matches!(
            frame_after.screen.process,
            lyrel_wire::terminal::Process::Running { .. }
        ),
        "closed terminal holder process must be terminated (got {:?})",
        frame_after.screen.process
    );
    drop(client);
    runtime.shutdown(&state_dir);

    // Part B: Whole-window GUI live Undo Close for both split pane & full tab, plus expiry reap.
    let (app, _term, vcx) = boot_whole_window(cx);
    let split_term_id = vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            this.set_undo_close_grace(Duration::from_secs(60));
            // Split active tab -> 2 terminals
            this.execute_palette_command(PaletteCommand::SplitTerminalHorizontal, window, cx);
            assert_eq!(this.roaming().read(cx).views().len(), 2);
            let split_term_id = this
                .roaming()
                .read(cx)
                .focused_terminal()
                .unwrap()
                .entity_id();

            // Close split pane -> 1 terminal left, live entity parked in 60s Undo Close pool
            this.execute_palette_command(PaletteCommand::CloseActiveTab, window, cx);
            assert_eq!(this.roaming().read(cx).views().len(), 1);
            split_term_id
        })
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            // Undo Close within 60s restores the EXACT live TerminalView entity!
            this.execute_palette_command(PaletteCommand::ReopenClosedTab, window, cx);
            assert_eq!(this.roaming().read(cx).views().len(), 2);
            let restored_split_ids: Vec<_> = this
                .roaming()
                .read(cx)
                .all_terminals()
                .into_iter()
                .map(|t| t.entity_id())
                .collect();
            assert!(
                restored_split_ids.contains(&split_term_id),
                "Undo Close must restore the exact live split terminal entity"
            );

            // Now create tab 2, capture its live TerminalView entity_id, close tab 2, undo within 60s!
            this.execute_palette_command(PaletteCommand::NewTerminal, window, cx);
            assert_eq!(this.tabs_len_for_test(), 2);
            let tab2_term_id = this
                .roaming()
                .read(cx)
                .focused_terminal()
                .unwrap()
                .entity_id();

            this.execute_palette_command(PaletteCommand::CloseActiveTab, window, cx);
            assert_eq!(this.tabs_len_for_test(), 1);

            this.execute_palette_command(PaletteCommand::ReopenClosedTab, window, cx);
            assert_eq!(this.tabs_len_for_test(), 2);
            let restored_tab2_id = this
                .roaming()
                .read(cx)
                .focused_terminal()
                .unwrap()
                .entity_id();
            assert_eq!(
                restored_tab2_id, tab2_term_id,
                "Undo Close within grace must restore exact live tab terminal entity"
            );

            // Now set short grace, close tab 2, wait for expiry reap, then reopen -> must be a fresh entity!
            this.set_undo_close_grace(Duration::from_millis(20));
            this.execute_palette_command(PaletteCommand::CloseActiveTab, window, cx);
            assert_eq!(this.tabs_len_for_test(), 1);
        });
    });

    vcx.background_executor
        .advance_clock(Duration::from_millis(60));
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            // Reopening after grace expiry spawns a brand-new terminal (reaped live tab became ExpiredTab).
            assert_eq!(this.live_closed_entries_count_for_test(), 0);
            this.execute_palette_command(PaletteCommand::ReopenClosedTab, window, cx);
            assert_eq!(this.tabs_len_for_test(), 2);
        });
    });
}

/// Task 4: `BlockView::Code` shares drafts across splits, retains unsaved drafts after
/// closing the last code block, and `BlockView::Diff` computes AST structural hunks & revert.
#[gpui_kit::test]
fn whole_window_block_view_shared_code_drafts_and_ast_diff_interaction(cx: &mut TestAppContext) {
    let (app, _term, vcx) = boot_whole_window(cx);
    let dir = tempfile::tempdir().unwrap();
    let sample = dir.path().join("shared.rs");
    let sample_str = sample.to_string_lossy().into_owned();
    let edited = "fn greet() -> &'static str {\n    \"hello-shared-draft\"\n}\n";
    lyrel_host::local::shared()
        .write_file(&sample, b"fn greet() -> &'static str {\n    \"hello\"\n}\n")
        .unwrap();

    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            let roaming = this.roaming();
            roaming.update(cx, |ws, cx| {
                // Open two BlockView::Code blocks for the same file path.
                ws.open_local_path(sample.clone(), window, cx);
                let b1 = ws.local().focused_block.expect("first code block focused");
                ws.open_path_on_host(None, sample.clone(), window, cx);
                let b2 = ws.local().focused_block.expect("second code block focused");
                assert_ne!(b1, b2);

                // Edit split A and update shared draft -> split B must mirror the draft!
                ws.sync_open_draft(None, &sample_str, edited, true, window, cx);
                assert_eq!(
                    ws.lookup_open_draft(None, &sample_str),
                    Some((edited.to_string(), true))
                );

                // Close both Code blocks -> draft MUST be retained in client-local drafts!
                assert!(ws.close_block(b2, cx));
                assert!(ws.close_block(b1, cx));
                assert_eq!(
                    ws.lookup_open_draft(None, &sample_str),
                    Some((edited.to_string(), true)),
                    "closing last Code block must retain unsaved draft for recovery"
                );

                // Re-opening restores the unsaved draft automatically!
                ws.open_local_path(sample.clone(), window, cx);
            });
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            let roaming = this.roaming();
            roaming.update(cx, |ws, cx| {
                let b3 = ws
                    .local()
                    .focused_block
                    .expect("reopened code block focused");
                let restored = match ws.views().get(&b3) {
                    Some(view @ BlockView::Code { .. }) => {
                        view.code_text(cx).expect("code block text loaded")
                    }
                    _ => panic!("expected BlockView::Code"),
                };
                assert_eq!(restored, edited);

                // Open BlockView::Diff with AST/structured diff hunks and verify hunk patch & revert.
                let diff_state = DiffBlockViewState::from_texts(
                    dir.path().to_path_buf(),
                    "shared.rs".into(),
                    false,
                    'M',
                    "fn greet() -> &'static str {\n    \"hello\"\n}\n".into(),
                    edited.into(),
                );
                assert!(
                    !diff_state.hunks.is_empty(),
                    "DiffBlockViewState must produce structured hunks"
                );
                let patch = diff_state.hunks[0].to_unified_patch("shared.rs");
                assert!(patch.contains("-\"hello\"") || patch.contains("-    \"hello\""));
                assert!(patch.contains("hello-shared-draft"));
                let reverted = diff_state.hunks[0].revert_in_modified(edited);
                assert_eq!(
                    reverted.as_deref(),
                    Some("fn greet() -> &'static str {\n    \"hello\"\n}\n")
                );

                let diff_id = ws.open_diff_state_block(diff_state, window, cx);
                assert!(matches!(
                    ws.views().get(&diff_id),
                    Some(BlockView::Diff { .. })
                ));
            });
        });
    });
}

/// Task 3: Remote `Block::Code` resolves strictly via `HostRegistry` (never falls back
/// to local `state_dir` or local disk).
#[gpui_kit::test]
fn whole_window_remote_block_host_registry_isolation(cx: &mut TestAppContext) {
    let (app, _term, vcx) = boot_whole_window(cx);
    let dir = tempfile::tempdir().unwrap();
    let local_secret = dir.path().join("secret.txt");
    lyrel_host::local::shared()
        .write_file(&local_secret, b"LOCAL_DISK_SECRET_DO_NOT_LEAK\n")
        .unwrap();

    let mut mock_files = BTreeMap::new();
    mock_files.insert(
        "/srv/app/main.rs".to_string(),
        b"pub fn from_mock_remote_host() {}\n".to_vec(),
    );
    let mock_host = MockRemoteHost::new(mock_files);
    let remote_key = "managed-ssh:alice@prod.internal:22";

    vcx.update(|window, cx| {
        HostRegistry::insert_with_key(cx, remote_key.to_string(), mock_host.clone());

        app.update(cx, |this, cx| {
            let roaming = this.roaming();
            roaming.update(cx, |ws, cx| {
                // Registered remote HostId reads from MockRemoteHost, NOT local disk.
                ws.open_path_on_host(
                    Some(remote_key.to_string()),
                    PathBuf::from("/srv/app/main.rs"),
                    window,
                    cx,
                );
            });
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            let roaming = this.roaming();
            roaming.update(cx, |ws, cx| {
                let b_remote = ws.local().focused_block.expect("remote block focused");
                match ws.views().get(&b_remote) {
                    Some(
                        view @ BlockView::Code {
                            disconnected_host, ..
                        },
                    ) => {
                        assert!(disconnected_host.is_none());
                        assert_eq!(
                            view.code_text(cx).as_deref(),
                            Some("pub fn from_mock_remote_host() {}\n")
                        );
                    }
                    _ => panic!("expected BlockView::Code"),
                }

                // Unregistered remote HostId pointing at an existing local file path MUST show
                // disconnected error and NEVER read LOCAL_DISK_SECRET_DO_NOT_LEAK!
                ws.open_path_on_host(
                    Some("managed-ssh:ghost@offline.invalid:22".to_string()),
                    local_secret.clone(),
                    window,
                    cx,
                );
                let b_offline = ws.local().focused_block.expect("offline block focused");
                match ws.views().get(&b_offline) {
                    Some(
                        view @ BlockView::Code {
                            disconnected_host, ..
                        },
                    ) => {
                        assert!(
                            disconnected_host.is_some(),
                            "unregistered remote host must report disconnected error"
                        );
                        assert!(
                            !view
                                .code_text(cx)
                                .unwrap_or_default()
                                .contains("LOCAL_DISK_SECRET"),
                            "unregistered remote host must NEVER fall back to reading local disk"
                        );
                    }
                    _ => panic!("expected BlockView::Code"),
                }
            });
        });
    });
}

/// Tasks 5, 6, 7: Regression coverage for Command Palette, Global Search & Replace
/// with open-draft protection, real Worktree Prompt & Picker modals, interactive
/// SSH Host Key / Passphrase / 2FA prompt modals, and non-fake Port Forward errors.
#[gpui_kit::test]
fn whole_window_search_replace_palette_worktree_and_ssh_prompt_modals(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Config::default());
        ShellLayoutRuntime::install(cx, false);
        WindowPluginRuntime::install(cx);
        cx.set_global(HtmlPreviewService::default());
        CaffeineState::init(cx);
        TrayState::init(cx, true);
    });

    // Initialize a real temporary Git repository via Host::git.
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().to_path_buf();
    let host = lyrel_host::local::shared();
    assert!(host.git(&repo, &["init"]).unwrap().success());
    assert!(
        host.git(&repo, &["config", "user.email", "test@lyrel.dev"])
            .unwrap()
            .success()
    );
    assert!(
        host.git(&repo, &["config", "user.name", "Lyrel Test"])
            .unwrap()
            .success()
    );
    let target_file = repo.join("lib.rs");
    host.write_file(&target_file, b"pub fn alpha_token() {}\n")
        .unwrap();
    assert!(host.git(&repo, &["add", "."]).unwrap().success());
    assert!(
        host.git(&repo, &["commit", "-m", "initial commit"])
            .unwrap()
            .success()
    );

    let (app, vcx) = cx.add_window_view(|window, cx| {
        LyrelApp::for_workspace_at(
            WorkspaceId::new(),
            Some(repo.clone()),
            Route::Local,
            None,
            window,
            cx,
        )
    });

    let search_panel = vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            // 1. Command Palette switches right-panel tools cleanly.
            this.execute_palette_command(PaletteCommand::ToggleSearch, window, cx);
            assert!(this.right_panel_open_for_test());
            assert_eq!(this.right_active_tab_for_test(), RightPanelTab::Files);
            this.search_panel_for_test()
        })
    });

    // 2. Global Search & Replace across workspace via Host::write_document
    // (invoked on GlobalSearchPanel entity outside LyrelApp::update, matching real UI clicks).
    vcx.update(|window, cx| {
        search_panel.update(cx, |search, cx| {
            search.set_query_and_replace_for_test("alpha_token", "beta_token", window, cx);
            let summary = search
                .execute_replace(ReplaceScope::AllMatchedFiles, false, window, cx)
                .expect("replace all should succeed on clean file");
            assert_eq!(summary.files_changed, 1);
            assert_eq!(summary.replacements, 1);
        });
    });
    assert_eq!(
        String::from_utf8(host.read_file(&target_file, 4096).unwrap()).unwrap(),
        "pub fn beta_token() {}\n"
    );

    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            // 3. Worktree Prompt & Picker modals validate and list real git worktrees.
            this.open_worktree_prompt(0, window, cx);
            assert!(this.worktree_prompt().is_some());
            {
                let modal = this.worktree_prompt_mut().unwrap();
                modal
                    .name_input()
                    .update(cx, |inp, cx| inp.set_value("feat-demo", window, cx));
                modal
                    .branch_input()
                    .update(cx, |inp, cx| inp.set_value("wt/feat-demo", window, cx));
                let (req, agent) = modal.validate(cx).expect("valid worktree request");
                assert_eq!(req.name, "feat-demo");
                assert_eq!(req.branch, "wt/feat-demo");
                assert!(agent.is_none());
            }
            this.open_worktree_picker(window, cx);
            assert!(this.worktree_prompt().is_none());
            let picker = this.worktree_picker().expect("worktree picker opened");
            assert!(
                !picker.items().is_empty(),
                "worktree picker must list main checkout"
            );
            assert!(picker.items()[0].main);

            // 4. Interactive SSH Prompt modal: Unknown host key -> Changed host key "yes" guard -> 2FA Cancel.
            let (tx1, rx1) = smol::channel::bounded(1);
            this.set_ssh_prompt_for_test(
                SshAuthPrompt::HostKeyUnknown {
                    host: "prod.example".into(),
                    port: 22,
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:abc123".into(),
                    previously_known_as: None,
                },
                tx1,
                window,
                cx,
            );
            assert!(this.ssh_prompt_mut().unwrap().submit(cx));
            assert_eq!(
                rx1.try_recv().unwrap(),
                SshAuthAnswer::AcceptHostKey { remember: true }
            );

            let (tx2, rx2) = smol::channel::bounded(1);
            this.set_ssh_prompt_for_test(
                SshAuthPrompt::HostKeyChanged {
                    host: "prod.example".into(),
                    port: 22,
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:newkey".into(),
                    old_fingerprint: "SHA256:oldkey".into(),
                },
                tx2,
                window,
                cx,
            );
            // Must refuse submission until user explicitly types "yes".
            assert!(!this.ssh_prompt().unwrap().can_submit(cx));
            assert!(!this.ssh_prompt_mut().unwrap().submit(cx));
            this.ssh_prompt()
                .unwrap()
                .first_input()
                .unwrap()
                .update(cx, |inp, cx| inp.set_value("YES", window, cx));
            assert!(this.ssh_prompt().unwrap().can_submit(cx));
            assert!(this.ssh_prompt_mut().unwrap().submit(cx));
            assert_eq!(
                rx2.try_recv().unwrap(),
                SshAuthAnswer::AcceptHostKey { remember: true }
            );

            let (tx3, rx3) = smol::channel::bounded(1);
            this.set_ssh_prompt_for_test(
                SshAuthPrompt::KeyboardInteractive {
                    name: "Duo 2FA".into(),
                    instructions: "Enter 6-digit code".into(),
                    prompts: vec![KiPromptRow {
                        prompt: "OTP:".into(),
                        echo: false,
                    }],
                },
                tx3,
                window,
                cx,
            );
            this.ssh_prompt_mut().unwrap().cancel();
            assert_eq!(rx3.try_recv().unwrap(), SshAuthAnswer::Cancel);

            // 5. Port forward on local route must NEVER fake active=true.
            this.submit_forward_for_test(ForwardKindUi::Local, 19090, "127.0.0.1".into(), 9090, cx);
            let fwds = this.forwards_ui_items();
            assert_eq!(fwds.len(), 1);
            assert!(!fwds[0].active);
            assert!(fwds[0].error.is_some());
        });
    });
}

/// W2-1 (#641): Creating untitled code and Markdown files routes directly into
/// `BlockView` on the active roaming workspace with `path: None`, isolates unsaved
/// drafts in the client-local `DraftStore` keyed by `(WorkspaceId, BlockId)`, and
/// commits `path: Some(saved_path)` via `MutateWorkspace` + migrates the draft key on Save As.
#[gpui_kit::test]
fn whole_window_untitled_blocks_draft_store_isolation_and_save_as_commit(cx: &mut TestAppContext) {
    let (app, _term, vcx) = boot_whole_window(cx);
    let dir = tempfile::tempdir().unwrap();
    let saved_path = dir.path().join("saved_untitled.rs");
    let saved_str = saved_path.to_string_lossy().into_owned();

    let (workspace_id, code_block_id, md_block_id) = vcx.update(|window, cx| {
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::theme::apply_theme(Some(window), cx);
        app.update(cx, |this, cx| {
            let roaming = this.roaming();
            roaming.update(cx, |ws, cx| {
                let ws_id = ws.layout().workspace_id;
                let code_id = ws.open_untitled_code_block(
                    Some("local".into()),
                    Some("fn untitled_draft() -> u32 { 42 }\n".into()),
                    window,
                    cx,
                );
                let md_id = ws.open_untitled_markdown_block(Some("local".into()), window, cx);
                // Verify both blocks use the Workbench surface in full desktop sessions
                // (single-track BlockView, no duplicate Standalone EditorState).
                assert!(matches!(
                    ws.views().get(&code_id),
                    Some(BlockView::Code {
                        block,
                        surface: crate::ui::block_view::CodeSurface::Workbench(_),
                        ..
                    }) if block.path.is_none()
                ));
                assert!(matches!(
                    ws.views().get(&md_id),
                    Some(BlockView::Markdown {
                        block,
                        workbench: Some(_),
                        ..
                    }) if block.path.is_none() && block.content.is_none()
                ));
                // Client-local DraftStore holds the untitled draft; WorkspaceLayout never leaks it.
                assert_eq!(
                    ws.local()
                        .untitled_draft(ws_id, code_id)
                        .map(|d| (d.content.as_str(), d.dirty)),
                    Some(("fn untitled_draft() -> u32 { 42 }\n", true))
                );
                let layout_json = serde_json::to_string(ws.layout()).unwrap();
                assert!(
                    !layout_json.contains("untitled_draft"),
                    "WorkspaceLayout broadcast must not contain client-local draft text"
                );
                (ws_id, code_id, md_id)
            })
        })
    });
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        app.update(cx, |this, cx| {
            let roaming = this.roaming();
            roaming.update(cx, |ws, cx| {
                ws.focus_block(code_block_id, cx);
                ws.save_block_as(code_block_id, saved_path.clone(), window, cx)
                    .unwrap();
                assert_eq!(ws.local().focused_block, Some(code_block_id));
                assert!(
                    ws.local()
                        .untitled_draft(workspace_id, code_block_id)
                        .is_none(),
                    "untitled draft key must be removed after Save As"
                );
                let migrated = ws
                    .local()
                    .draft(Some("local"), &saved_str)
                    .expect("migrated file-backed draft entry must exist");
                assert!(!migrated.dirty);
                assert!(ws.views().contains_key(&md_block_id));
                match ws.layout().blocks.get(&code_block_id) {
                    Some(lyrel_wire::workspace::Block::Code(c)) => {
                        assert_eq!(c.path.as_deref(), Some(saved_str.as_str()));
                    }
                    other => panic!("expected updated Block::Code in layout, got {other:?}"),
                }
            });
        });
    });
    assert_eq!(
        std::fs::read_to_string(&saved_path).unwrap(),
        "fn untitled_draft() -> u32 { 42 }\n"
    );
}
