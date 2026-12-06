//! Window bootstrap: compose existing capability owners and bind window lifetimes.
use super::*;

impl LyrelApp {
    pub fn for_workspace(
        id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::for_workspace_at(id, None, window, cx)
    }

    pub fn for_workspace_at(
        id: Option<WorkspaceId>,
        mut initial_cwd: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let restore = cx.global::<Config>().restore_session;
        let known = id.is_some_and(|id| WorkspaceStore::all(cx).get(id).is_some());
        let workspace = WorkspaceStore::claim(cx, id);
        let is_remote = WorkspaceStore::all(cx)
            .get(workspace)
            .is_some_and(|w| w.is_remote());
        // Tabs that exist on the machine are shown whatever the restore
        // setting says: that setting decides whether a window comes back at
        // launch, not whether an open one shows what is really in it. The
        // `else` arm below saves this window's session, and saving an empty
        // one over a live tree would erase it.
        let on_machine = id.is_some_and(|id| crate::ui::machine_mirror::machine_holds_tabs(cx, id));
        let hydrate = on_machine || (known && (restore || is_remote));
        let session = hydrate.then(Session::default);
        // A window that is about to pull its layout cannot also open the folder
        // the launch asked for as its first terminal — the pull would find a
        // window that already has a tab, decline to adopt into it, and push
        // that one tab back as the whole workspace. So the folder travels with
        // the hydration and becomes a tab once the layout is up.
        let open_after_hydrate = hydrate.then(|| initial_cwd.take()).flatten();
        let app = Self::with_session_at(Some(workspace), session, initial_cwd, window, cx);
        if hydrate {
            match open_after_hydrate {
                Some(cwd) => {
                    crate::ui::tree_sync::hydrate_window_then_open(cx, workspace, cwd);
                }
                None => crate::ui::tree_sync::hydrate_window_from_tree(cx, workspace),
            }
        } else {
            if !is_remote {
                crate::ui::tree_sync::mark_window_informed(cx, workspace);
            }
            app.save_session(cx);
        }
        Self::prompt_daemon_version_mismatch(window, cx);
        crate::ui::remote_connect::register(cx);
        crate::ui::desktop_lookups::sweep_wsl(cx);
        Self::prompt_remote_daemon_mismatch(window, cx);
        app.reopen_remote_at_startup(cx);
        app
    }

    /// Initialize a new window onto `workspace` seeded directly with a live
    /// `tab` transferred from another window (#554). No shell is spawned or
    /// restarted.
    pub(crate) fn for_workspace_with_tab(
        workspace: WorkspaceId,
        tab: crate::ui::tab::Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace = WorkspaceStore::claim(cx, Some(workspace));
        let is_remote = WorkspaceStore::all(cx)
            .get(workspace)
            .is_some_and(|w| w.is_remote());
        let mut app =
            Self::with_session_at(Some(workspace), Some(Session::default()), None, window, cx);
        tab.group.set(None);
        app.tabs.push(tab);
        app.tabs.select(0);
        if !is_remote {
            crate::ui::tree_sync::mark_window_informed(cx, workspace);
        }
        app.focus_active(window, cx);
        app.save_session(cx);
        app
    }

    /// Put a version-mismatched local server to the user, with no third way out.
    ///
    /// Both handshakes compare their version for equality and hang up on
    /// anything else — the pane protocol in `daemon::spawn::ensure_running`, the
    /// control dialect in `host::server`'s hello. So a server whose number
    /// disagrees cannot be talked round, and carrying on beside it is not a
    /// degraded mode but a broken one: panes still spawn while every
    /// machine-tree call is refused, which is how a window comes to open with no
    /// tabs and save none of the ones you make. This used to be offered as "Keep
    /// Shells", and taking it was indistinguishable from the bug.
    ///
    /// Restart or quit, then. Quitting is the half that destroys nothing: the
    /// server and every shell under it keep running, which is what makes it a
    /// real answer for someone who would rather go install the matching build
    /// than lose a session mid-flight.
    fn prompt_daemon_version_mismatch(window: &mut Window, cx: &mut Context<Self>) {
        let Some(mismatch) = crate::daemon::spawn::take_mismatched_daemon() else {
            return;
        };
        let ours = crate::daemon::protocol::PROTOCOL_VERSION;
        let detail = match &mismatch {
            DaemonMismatch::Protocol(Some(v)) => t_fmt(
                L10nKey::AppRestartServerMismatchDetail,
                &[
                    ("build", &v.build.to_string()),
                    ("protocol", &v.protocol.to_string()),
                    ("ours", &ours.to_string()),
                ],
            ),
            DaemonMismatch::Protocol(None) => t(L10nKey::AppRestartServerOldDetail).to_string(),
            // The handshake only reports disagreement, not direction, and a
            // daemon left behind by a newer build is as much a mismatch as one
            // left behind by an older. Calling that one "older" would be the
            // same wrong guess the remote path stopped making.
            DaemonMismatch::Dialect(refusal) => t_fmt(
                if refusal.peer < refusal.ours {
                    L10nKey::AppRestartServerDialectDetail
                } else {
                    L10nKey::AppRestartServerDialectNewerDetail
                },
                &[
                    ("build", &refusal.peer_build),
                    ("dialect", &refusal.peer.to_string()),
                    ("ours", &refusal.ours.to_string()),
                ],
            ),
        };
        // The one prompt here that does not use `confirm_answers`, because
        // neither answer is "leave it alone" — the app cannot carry on beside a
        // server it cannot speak to. With nothing safe to give Escape, this
        // keeps Quit at index 0 where Return lands: it arrives unasked at
        // launch, the moment a stray Return is most likely, and quitting loses
        // no sessions while restarting the server ends every one of them.
        let answer = window.prompt(
            PromptLevel::Warning,
            t(L10nKey::AppRestartServerTitle),
            Some(&detail),
            &[t(L10nKey::CmdQuitLyrel), t(L10nKey::RestartServer)],
            cx,
        );
        cx.spawn(async move |this, cx| match answer.await {
            Ok(1) => {
                let _ = this.update_in(cx, |this, _window, cx| this.restart_daemon_confirmed(cx));
            }
            Ok(_) => {
                cx.update(|cx| cx.quit());
            }
            // Dismissed without an answer: the window went away before the
            // question was settled. Arm it again so the next window asks, rather
            // than letting the state this prompt exists to prevent slip through
            // the gap.
            Err(_) => crate::daemon::spawn::note_daemon_mismatch(mismatch),
        })
        .detach();
    }

    #[cfg(any(test, feature = "native-markdown-tests"))]
    pub(crate) fn with_session(
        workspace: Option<WorkspaceId>,
        session: Option<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_session_at(workspace, session, None, window, cx)
    }

    fn with_session_at(
        workspace: Option<WorkspaceId>,
        session: Option<Session>,
        initial_cwd: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace = workspace.unwrap_or_default();
        let pane_ws = crate::ui::remote_workspace::pane_workspace_for(cx, workspace);
        let (
            font_size,
            line_height,
            font_family,
            font_family_bold,
            font_family_italic,
            font_fallbacks,
            font_features,
            terminal_cursor_style,
            terminal_scrollback_limit,
        ) = {
            let cfg = cx.global::<Config>();
            (
                cfg.font_size,
                cfg.line_height,
                cfg.font_family.clone(),
                cfg.font_family_bold.clone(),
                cfg.font_family_italic.clone(),
                cfg.font_fallbacks.clone(),
                cfg.font_features
                    .as_ref()
                    .map(lyrel_ui_base::config::gpui_font_features),
                cfg.cursor_style,
                cfg.scrollback_limit,
            )
        };
        let sftp_panel = crate::ui::sftp::SftpPanelState::new(window, cx);
        let editor = cx.new(|cx| {
            let mut editor = lyrel_workbench_editor::code_editor::EditorPanelState::new(window, cx);
            editor.set_document_write_route(crate::ui::next_terminal::document_writer);
            editor
        });
        let editor_events = Self::watch_editor_panel(&editor, window, cx);
        let editor_observer = cx.observe(&editor, |_, _, cx| cx.notify());
        // The file tree is a standalone entity: it owns its caches, watcher,
        // searches, inline operations and rendering, and reaches the rest of
        // the app only through the FileTreeEvent subscription installed here.
        let file_tree = cx.new(|cx| crate::ui::file_tree::FileTree::new(window, cx));
        file_tree.update(cx, |tree, _| tree.set_editor(editor.downgrade()));
        let file_tree_events = Self::watch_file_tree(&file_tree, window, cx);
        let file_tree_observer = cx.observe(&file_tree, |_, _, cx| cx.notify());
        let loopback_panel = Forwarding::new(window, cx);
        let sidebar_width = cx.global::<Config>().sidebar_width;
        let right_panel_width = cx.global::<Config>().right_panel_width;
        let document_ratio = cx.global::<Config>().document_ratio;
        // The tool layout is per workspace: the Workspace Store's versioned
        // record is the one a restart restores (#348), and a workspace
        // without one — every workspace that predates the field — starts
        // with only Info prepared behind a collapsed panel. The old global
        // config selection is deliberately not projected onto it (#345).
        let tool_layout = Self::persisted_tool_layout(workspace, cx);
        let right_panel_visible = tool_layout.open;
        // The mirror is the layout's tool selection: Browser is a tool
        // identity since #382, so a restored page selection comes back as
        // the Browser tool showing its list; which page was raised is
        // live-only state and is not revived.
        let right_panel_tab = tool_layout.active;
        let scm_graph_expanded = cx.global::<Config>().scm_graph_expanded;
        let sidebar_collapsed = cx.global::<Config>().sidebar_collapsed;
        let config_watch = cx.observe_global_in::<Config>(window, |this, window, cx| {
            this.reload_from_config(window, cx)
        });
        cx.default_global::<crate::ui::scm::status_cache::GitStatusCache>();
        crate::ui::scm_snapshot::install_scm_snapshot_source(cx);
        // Window-level native surfaces (the browser's WebView) give way to
        // menus and dialogs; both signals are installed once per App and
        // shared by every window (#403).
        crate::ui::surface_coordinator::install_popup_menu_presence(cx);
        crate::ui::surface_coordinator::install_native_surface_cover_hooks(cx);
        let git_status_watch =
            cx.observe_global::<crate::ui::scm::status_cache::GitStatusCache>(|this, cx| {
                this.maybe_refresh_diff_overlay(cx);
                this.right_panel_refresh_changes(cx);
                cx.notify();
            });
        let diff_scm_watch = cx.observe_global::<crate::ui::scm::data::ScmData>(|this, cx| {
            this.maybe_refresh_diff_overlay(cx);
        });
        cx.default_global::<crate::ui::pane_liveness::PaneLivenessCache>();
        let pane_liveness_watch =
            cx.observe_global::<crate::ui::pane_liveness::PaneLivenessCache>(|_this, cx| {
                cx.notify();
            });
        // Caffeine is process-wide; every window repaints its cup when the
        // shared mode or the live hold changes.
        cx.default_global::<crate::ui::caffeine::CaffeineState>();
        let caffeine_watch =
            cx.observe_global::<crate::ui::caffeine::CaffeineState>(|_this, cx| {
                cx.notify();
            });
        // The rules the terminal asks below the workbench through: what a
        // workspace's panes attach over, and whether another client is
        // driving it. Installed once per process; the terminal side only ever
        // forwards the call, so it never imports the supervisors themselves.
        crate::ui::desktop_lookups::install_pane_route_for(
            crate::ui::remote_workspace::pane_route_for,
        );
        crate::ui::desktop_lookups::install_accepts_input(
            crate::ui::remote_workspace::workspace_accepts_input,
        );
        crate::ui::desktop_lookups::install_pane_muted(Self::pane_tab_is_muted);
        let this = cx.weak_entity();
        let keystroke_watch = cx.intercept_keystrokes(move |_ev, _window, cx| {
            let _ = this.update(cx, |this, cx| this.dismiss_mod_hint(cx));
        });
        let activation_watch = cx.observe_window_activation(window, |this, window, cx| {
            // DWM can drop the window's native material state while focus is
            // elsewhere (composition restart, sleep/resume). The resolved
            // value did not change, so the change-gated paths would skip —
            // replay it unconditionally on both activation and deactivation.
            crate::ui::theme::replay_window_backdrop(window, cx);
            this.dismiss_mod_hint(cx);
            this.set_link_modifier(false, cx);
            if !window.is_window_active() {
                this.workspace_input = None;
            }
            // A modifier released over another window never reports here, so a
            // Ctrl+Tab panel would hang waiting for a commit that cannot come.
            this.switcher_release_hold(cx);
            if !window.is_window_active()
                && (crate::ui::pane_drag::lifted(&this.pane_drag).is_some()
                    || this
                        .tabs
                        .get(this.tabs.active_index())
                        .is_some_and(|tab| tab.pip_interaction.has_gesture()))
            {
                this.cancel_pane_drag(window, cx);
            }
            if window.is_window_active() {
                crate::ui::motion::refresh_system(cx);
                WorkspaceStore::focus(cx, this.workspace);
                crate::ui::tree_sync::fire_workspace_op(cx, this.workspace, |ws| {
                    lyrel_core::daemon::control::ControlRequest::WorkspaceTouch { workspace: ws }
                });
                this.refresh_git_status_all(cx);
                if let Some(tab) = this.tabs.get_mut(this.tabs.active_index())
                    && tab.clear_manual_unread()
                {
                    cx.notify();
                }
            }
        });
        // A DPI change — including a move onto a display with a different one,
        // which arrives as WM_DPICHANGED — recreates the window's frame and
        // can drop the native material. This observer also fires for plain
        // moves, resizes and activation changes; the scale gate inside keeps
        // those from re-running the DWM writes.
        let bounds_watch = cx.observe_window_bounds(window, |_, window, cx| {
            crate::ui::theme::replay_window_backdrop_on_scale_change(window, cx);
        });
        let this = cx.weak_entity();
        let appearance_watch = window.observe_window_appearance(move |window, cx| {
            crate::ui::theme::note_system_appearance(window, cx);
            if !cx.global::<Config>().theme_follow_system {
                return;
            }
            apply_theme(Some(window), cx);
            let _ = this.update(cx, |this, cx| {
                this.refresh_settings_theme(cx);
                cx.notify();
            });
        });
        apply_theme(Some(window), cx);
        set_menus(cx);
        let mut startup_error: Option<gpui_kit::SharedString> = None;
        let (tabs, active) = match session {
            None => {
                let first = Self::next_shell_slot(
                    workspace,
                    pane_ws.as_ref(),
                    initial_cwd.as_deref(),
                    None,
                    font_size,
                    window,
                    cx,
                )
                .unwrap_or_else(|| {
                    Self::new_terminal(
                        super::PendingTerminalRequest::shell(
                            pane_ws.clone(),
                            Some(workspace),
                            font_size,
                            initial_cwd,
                            None,
                            None,
                        ),
                        window,
                        cx,
                    )
                });
                (vec![Tab::new(Pane::leaf(first))], 0)
            }
            some => {
                let (tabs, active, dropped) =
                    SessionRestore::tabs(pane_ws.clone(), workspace, some, font_size, window, cx);
                if dropped > 0 {
                    startup_error = Some(gpui_kit::SharedString::from(t_plural(
                        L10nKey::AppTabsNotRestored,
                        dropped,
                        &[],
                    )));
                }
                (tabs, active)
            }
        };
        let parked_deck = cx.new(crate::ui::parked_deck::ParkedDeck::new);
        let parked_deck_sub = cx.subscribe_in(
            &parked_deck,
            window,
            |this, _, event, window, cx| match event {
                crate::ui::parked_deck::ParkedDeckEvent::Restore(token) => {
                    let slot = this.tabs.get(this.tabs.active_index()).and_then(|tab| {
                        tab.pane
                            .leaves()
                            .into_iter()
                            .find(|slot| slot.entity_id().as_u64() == *token)
                    });
                    if let Some(slot) = slot {
                        this.restore_parked(slot.entity_id(), window, cx);
                    }
                }
                crate::ui::parked_deck::ParkedDeckEvent::Dismiss => {
                    this.refocus_parked_pane(window, cx);
                    if window.focused(cx).is_none() {
                        this.focus_active(window, cx);
                    }
                }
                crate::ui::parked_deck::ParkedDeckEvent::CoverageChanged { fan, drop_target } => {
                    this.set_surface_cover(
                        crate::ui::surface_coordinator::CoverSource::ParkFan,
                        *fan,
                        cx,
                    );
                    this.set_surface_cover(
                        crate::ui::surface_coordinator::CoverSource::ParkDropTarget,
                        *drop_target,
                        cx,
                    );
                }
            },
        );
        let file_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lyrel_ui_base::i18n::L10nKey::SearchFiles))
        });
        let file_search_sub = cx.subscribe_in(&file_search, window, |_this, _i, ev, _w, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        // The Files tab's one field drives both of its searches: names here,
        // and what the files say through the content search.
        let panel_search =
            crate::ui::panel_search::PanelSearchState::new(file_search.clone(), window, cx);
        let monitor = crate::ui::panel_monitor::MonitorState::new(window, cx);
        let notification_bell = cx.new(crate::ui::notification_history::NotificationBell::new);
        let notification_bell_sub = cx.subscribe(
            &notification_bell,
            |this, _, event: &crate::ui::notification_history::NotificationBellEvent, cx| {
                let crate::ui::notification_history::NotificationBellEvent::OpenChanged(open) =
                    event;
                this.set_surface_cover(
                    crate::ui::surface_coordinator::CoverSource::InboxPopover,
                    *open,
                    cx,
                );
            },
        );
        let mut app = Self {
            tabs: TabSet::new(tabs, active),
            pending_notification_source: None,
            font_size,
            line_height,
            font_family,
            font_family_bold,
            font_family_italic,
            font_fallbacks,
            font_features,
            terminal_cursor_style,
            terminal_scrollback_limit,
            _config_watch: config_watch,
            _keystroke_watch: keystroke_watch,
            _activation_watch: activation_watch,
            _bounds_watch: bounds_watch,
            _git_status_watch: git_status_watch,
            _diff_scm_watch: diff_scm_watch,
            _pane_liveness_watch: pane_liveness_watch,
            _caffeine_watch: caffeine_watch,
            _appearance_watch: appearance_watch,
            search: SearchState::default(),
            theme_preview_restore: None,
            session: SessionLifecycle::default(),
            renaming: None,
            worktree_prompt: None,
            remote_dir_browser: None,
            remote_dir_browser_seq: 0,
            worktree_removal: None,
            status_checkout_focus: cx.focus_handle().tab_stop(true),
            maximized: None,
            hibernating_tabs: std::collections::HashSet::new(),
            mod_hint_badges: false,
            mod_hint_fade_generation: None,
            mod_hint_gen: 0,
            home_focus: cx.focus_handle(),
            workspace_input: None,
            home_cursor_on: true,
            working_dot_on: true,
            shells: ShellInventory::default(),
            shells_host: HostId::LOCAL,
            loopback_panel,
            sftp_panel,
            right_panel: crate::ui::right_panel::RightPanelState::with_layout(
                workspace,
                tool_layout,
            ),
            scm: crate::ui::scm::ScmPanelState::new(scm_graph_expanded),
            github: crate::ui::github::GitHubPanelState::new(cx),
            diff_probes: Default::default(),
            content_fetches: Default::default(),
            file_tree,
            _file_tree_events: file_tree_events,
            _file_tree_observer: file_tree_observer,
            panel_search,
            monitor,
            editor,
            code_blocks: Default::default(),
            workbench_layout: None,
            _editor_events: editor_events,
            _editor_observer: editor_observer,
            sidebar_width: Rc::new(Cell::new(sidebar_width)),
            sidebar_dragging: Rc::new(Cell::new(false)),
            last_settings_location: (SettingsSection::General, gpui_kit::point(px(0.), px(0.))),
            right_panel_width: Rc::new(Cell::new(right_panel_width)),
            right_panel_dragging: Rc::new(Cell::new(false)),
            document_ratio: Rc::new(Cell::new(document_ratio)),
            document_dragging: Rc::new(Cell::new(false)),
            right_panel_visible,
            right_panel_tab,
            browser_chrome: None,
            surface_coordinator: crate::ui::surface_coordinator::SurfaceCoordinator::new(),
            right_panel_nav_focus: cx.focus_handle(),
            right_panel_nav_return: None,
            right_panel_nav_wait: Cell::new(0),
            right_panel_nav_renders: Cell::new(0),
            session_history: crate::ui::session_history::SessionHistoryPanel::default(),
            session_history_focus: cx.focus_handle().tab_stop(true),
            sidebar_collapsed,
            panel_slides: Default::default(),
            document_motion: Default::default(),
            sidebar_scroll: gpui_kit::ScrollHandle::new(),
            sidebar_reveal: Rc::new(RefCell::new(None)),
            sidebar_nav_focus: cx.focus_handle().tab_stop(true),
            sidebar_nav_target: None,
            reorder: Rc::new(RefCell::new(None)),
            pane_drag: Rc::new(RefCell::new(None)),
            revealed_pane_header: None,
            pending_focus_pane_header: None,
            parked_deck,
            _parked_deck_sub: parked_deck_sub,
            tab_merge: Cell::new(None),
            sidebar_slots: Rc::new(RefCell::new(Vec::new())),
            sidebar_group_slots: Rc::new(RefCell::new(Vec::new())),
            sidebar_divider: Rc::new(Cell::new(None)),
            sidebar_groups: Default::default(),
            sidebar_motion: RefCell::new(Default::default()),
            pane_area: Rc::new(Cell::new(None)),
            pane_ghost: Default::default(),
            remote_input_notice: Default::default(),
            ssh_status_notice: Default::default(),
            pending_handoffs: Default::default(),
            title_bridge: Default::default(),
            file_search,
            _file_search_sub: file_search_sub,
            settings: None,
            settings_events: None,
            settings_window: None,
            ssh_prompt: crate::ui::ssh_prompt::SshPromptState::new(cx),
            close_prompt_open: false,
            window_bounds: window_bounds_to_remember(window),
            workspace,
            workspace_rename: None,
            group_rename: None,
            window_title: std::cell::RefCell::new(String::new()),
            status_clock: cx.new(crate::ui::status_bar::Clock::new),
            metric_view: None,
            lyrel_usage_view: None,
            disk_view: None,
            notification_bell,
            _notification_bell_sub: notification_bell_sub,
            program_attention: Default::default(),
            status_document_focus: None,
            connect: Default::default(),
            switcher: None,
            host_snapshots: std::collections::HashMap::new(),
            remote_host_errors: std::collections::HashMap::new(),
            parked_dismissed: std::collections::HashSet::new(),
            exact_resumes: Vec::new(),
            remote_agents_host: lyrel_ui_base::host_ops::HostId::LOCAL,
            remote_agents: Vec::new(),
            remote_agents_seq: 0,
            startup_error,
        };
        if !cfg!(test) && crate::ui::windows::WindowRegistry::count(cx) == 0 {
            crate::ui::tray::init(cx);
        }
        if !cfg!(test) {
            crate::ui::system_badge::SystemBadgeState::init(cx);
        }
        app.refresh_shells(cx);
        // Backstop for every other way a window goes away (a workspace
        // closed from elsewhere): its language-server documents go with it.
        let app_id = cx.entity_id();
        cx.on_release(move |_, cx| {
            lyrel_workbench_editor::lsp::LspStore::sync_window(app_id, Vec::new(), cx)
        })
        .detach();
        cx.on_release(move |_, cx| {
            if cx.has_global::<crate::ui::scm::data::ScmData>() {
                cx.global_mut::<crate::ui::scm::data::ScmData>()
                    .release_window(app_id.as_u64());
            }
            // A closed window takes its panes' agents with it. Deferred so
            // the aggregation reads the registry after this window is gone:
            // with none Working, automatic mode releases the request even
            // when the app itself stays alive behind the tray icon.
            crate::ui::caffeine::CaffeineState::agents_changed(cx);
            // The system badge is the same kind of process-wide aggregate.
            crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
        })
        .detach();
        cx.on_app_quit(|app, cx| {
            app.save_session(cx);
            crate::core::window_state::WindowState::from_bounds(app.window_bounds).save();
            // The power request's lifetime ends with the desktop.
            crate::ui::caffeine::CaffeineState::release_for_quit(cx);
            async move {}
        })
        .detach();

        cx.observe_window_bounds(window, |this, window, _cx| {
            this.window_bounds = window_bounds_to_remember(window);
        })
        .detach();

        // With focus on nothing, or on a handle whose element is gone (a panel
        // closed under it, a context menu that dismissed), gpui dispatches keys
        // on the window root alone, one level above every listener on
        // `lyrel-root`, and ⌘P, ⌘T, ⌘W and the rest go dead.
        cx.on_focus_lost(window, |this, window, cx| this.focus_active(window, cx))
            .detach();

        // The home page's cursor, on the terminal's own schedule. It ticks
        // whether or not the page is up — a timer that wakes twice a second to
        // compare a `Vec`'s length against zero costs nothing — but only asks
        // for a frame when the page is the thing on screen.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(HOME_CURSOR_BLINK_MS))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        if this.tabs.is_empty() {
                            this.home_cursor_on = !this.home_cursor_on;
                            cx.notify();
                        }
                        let allow_motion = !cx.reduce_motion();
                        let working = allow_motion
                            && this.tabs.iter().any(|tab| {
                                tab.agent_status(cx)
                                    == Some(crate::core::cli_agent::AgentStatus::Working)
                            });
                        let animate_blocked =
                            cx.global::<Config>().animate_blocked_tabs && allow_motion;
                        let blocked = animate_blocked
                            && this.tabs.iter().any(|tab| {
                                tab.agent_indicator_status(cx)
                                    == Some(crate::core::cli_agent::AgentStatus::Waiting)
                            });
                        let pulsing = working || blocked;
                        // Keep blinking while an agent works or a blocked tab
                        // is allowed to animate; once none does, settle on "on"
                        // with one last frame and go quiet.
                        if pulsing || !this.working_dot_on {
                            this.working_dot_on = !this.working_dot_on || !pulsing;
                            cx.notify();
                        }
                        // Caffeine's automatic mode uses this tick as its
                        // backstop: a route dropping under a pane emits no
                        // session event, and the hold must follow the truth
                        // within one blink while the app keeps running.
                        if cx.global::<crate::ui::caffeine::CaffeineState>().mode()
                            == crate::ui::caffeine::CaffeineMode::WhileAgentsWork
                        {
                            crate::ui::caffeine::CaffeineState::agents_changed(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let weak_app = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(app) = weak_app.upgrade() else {
                return true;
            };
            // Unsaved editor buffers hold the window open until the question
            // about them is answered; the answer closes it.
            let asked = app.update(cx, |app, cx| {
                let unsaved = app.editor_unsaved(cx);
                app.editor_guard_unsaved(
                    unsaved,
                    lyrel_workbench_editor::code_editor::saving::AfterUnsaved::CloseWindow,
                    window,
                    cx,
                )
            });
            if asked {
                return false;
            }
            app.update(cx, |app, cx| {
                app.prepare_window_close(cx);
                app.editor
                    .update(cx, |editor, cx| editor.lsp_window_closed(cx));
            });
            true
        });

        app.focus_active(window, cx);
        app
    }
}
