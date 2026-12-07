//! GPUI binding for pane creation and terminal events. PendingPane owns creation,
//! cancellation, and installation admission; this adapter owns cross-capability effects.
use super::*;

/// Everything a pending terminal spawn needs: the slot's workspace and owner,
/// its font, and what it opens. Attach requests carry the attach-only fields
/// too, so both constructors feed one private `pending_terminal`.
pub(crate) struct PendingTerminalRequest {
    workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
    owner: Option<WorkspaceId>,
    font_size: f32,
    working_directory: Option<std::path::PathBuf>,
    restore_pane: Option<u64>,
    shell: Option<ShellSpec>,
    attach_only: bool,
    skip_attach: bool,
    attach_spec: Option<Box<crate::daemon::protocol::NativeSshSpec>>,
}

impl PendingTerminalRequest {
    /// A fresh shell, or a restore of `restore_pane`, in `workspace`.
    pub(crate) fn shell(
        workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        owner: Option<WorkspaceId>,
        font_size: f32,
        working_directory: Option<std::path::PathBuf>,
        restore_pane: Option<u64>,
        shell: Option<ShellSpec>,
    ) -> Self {
        Self {
            workspace,
            owner,
            font_size,
            working_directory,
            restore_pane,
            shell,
            attach_only: false,
            skip_attach: false,
            attach_spec: None,
        }
    }

    pub(crate) fn skip_attach(mut self, skip: bool) -> Self {
        self.skip_attach = skip;
        self
    }

    /// An existing attachment, never replaced by a fresh shell.
    fn attach(
        workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        owner: WorkspaceId,
        font_size: f32,
        restore_pane: Option<u64>,
        spec: Option<Box<crate::daemon::protocol::NativeSshSpec>>,
    ) -> Self {
        Self {
            workspace,
            owner: Some(owner),
            font_size,
            working_directory: None,
            restore_pane,
            shell: None,
            attach_only: true,
            skip_attach: false,
            attach_spec: spec,
        }
    }
}

impl LyrelApp {
    pub(super) fn restore_agent_in_pane(
        agent: Option<crate::core::cli_agent::CLIAgent>,
        session_id: Option<String>,
        launch_argv: Option<Vec<String>>,
        scope: Option<lyrel_core::host::session_operations::SessionScope>,
        terminal: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        use lyrel_core::host::session_operations::{SessionOperation, SessionOperationKind};
        if !cx.global::<Config>().restore_agent_sessions {
            return;
        }
        let (Some(agent), Some(source_id)) = (agent, session_id) else {
            return;
        };
        let view = terminal.read(cx);
        let (Some(host), Some(cwd)) = (view.host(cx), view.host_cwd()) else {
            window.notify_app(t(L10nKey::AppPaneNoKnownDirectory), cx);
            return;
        };
        let mut scope = scope.unwrap_or_default();
        scope.shell_program = view.pane_shell_program(cx);
        let request = SessionOperation {
            expected_host: view.host_id().0,
            agent,
            kind: SessionOperationKind::Resume,
            source_id,
            cwd,
            launch_argv: launch_argv.unwrap_or_else(|| vec![agent.binary().into()]),
            scope,
        };
        lyrel_ui_base::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |host| host.session_operation(&request),
            move |app, result, window, cx| match result {
                Ok(prepared) => {
                    let still_present = app.tabs.iter().any(|tab| {
                        tab.pane
                            .terminals()
                            .iter()
                            .any(|leaf| leaf.entity_id() == terminal.entity_id())
                    });
                    if still_present && let Some(command) = prepared.command {
                        if let Some(title) = prepared.title.as_deref() {
                            terminal
                                .update(cx, |terminal, cx| terminal.seed_session_title(title, cx));
                        }
                        crate::ui::agent_launch::run_prepared_when_ready(
                            &PaneSlot::Ready(terminal),
                            command,
                            cx,
                        );
                    }
                }
                Err(error) => app.notify_session_operation_error(error, window, cx),
            },
        );
    }

    /// Bind a retained connecting slot. Creation errors are asynchronous and
    /// remain on PendingPane; callers place this identity before it can land.
    pub(crate) fn new_terminal(
        request: PendingTerminalRequest,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) -> PaneSlot {
        Self::pending_terminal(request, window, cx)
    }

    /// Bind an existing attachment without permitting a fresh replacement shell.
    /// A missing or unreachable pane remains an attach-only pending failure.
    pub(crate) fn attach_existing_terminal(
        workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        pane: u64,
        owner: WorkspaceId,
        font_size: f32,
        spec: Option<Box<crate::daemon::protocol::NativeSshSpec>>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) -> PaneSlot {
        Self::pending_terminal(
            PendingTerminalRequest::attach(workspace, owner, font_size, Some(pane), spec),
            window,
            cx,
        )
    }

    fn pending_terminal(
        request: PendingTerminalRequest,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) -> PaneSlot {
        let PendingTerminalRequest {
            workspace,
            owner,
            font_size,
            working_directory,
            restore_pane,
            shell,
            attach_only,
            skip_attach,
            attach_spec,
        } = request;
        let pending = cx.new(|cx| {
            let pending = crate::ui::pending_pane::PendingPane::shell(
                workspace,
                owner,
                font_size,
                working_directory,
                restore_pane,
                shell,
                cx,
            );
            if attach_only {
                pending.with_attach_only(attach_spec)
            } else {
                pending.skip_attach(skip_attach)
            }
        });
        Self::watch_pending(&pending, window, cx);
        PaneSlot::Connecting(pending)
    }

    fn watch_pending(
        pending: &Entity<crate::ui::pending_pane::PendingPane>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        cx.subscribe_in(
            pending,
            window,
            |app, pending, _: &crate::ui::pending_pane::SpawnFinished, window, cx| {
                app.land_pane(pending, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            pending,
            window,
            |_app, pending, _: &crate::ui::pending_pane::RetryRequested, window, cx| {
                Self::start_pane_spawn(pending, window, cx);
            },
        )
        .detach();
        let handle = pending.read(cx).focus_handle(cx);
        Self::watch_pane_focus(&handle, pending.entity_id(), window, cx);
        Self::start_pane_spawn(pending, window, cx);
    }

    fn start_pane_spawn(
        pending: &Entity<crate::ui::pending_pane::PendingPane>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        let app = cx.weak_entity();
        let lease = std::rc::Rc::new(move |slot, owner: Option<WorkspaceId>, cx: &App| {
            app.upgrade().is_some_and(|app| {
                let app = app.read(cx);
                owner.is_none_or(|owner| owner == app.workspace) && app.tabs.contains_slot(slot)
            })
        });
        pending.update(cx, |pending, cx| pending.start(lease, window, cx));
    }

    pub(crate) fn watch_terminal(
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        cx.subscribe_in(view, window, |app, view, _: &ChildExited, window, cx| {
            app.forget_exact_resume(view.entity_id());
            app.on_child_exited(view.clone(), window, cx);
        })
        .detach();
        cx.subscribe_in(
            view,
            window,
            |_app, _view, _: &crate::legacy_terminal::view::ProgressChanged, _window, cx| {
                cx.notify();
            },
        )
        .detach();
        cx.subscribe_in(
            view,
            window,
            |app, view, ev: &crate::legacy_terminal::view::ProgramStatusChanged, window, cx| {
                app.on_program_status_changed(view, &ev.0, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            view,
            window,
            |_app, view, _: &crate::legacy_terminal::view::AgentSessionChanged, window, cx| {
                // The pane emits this from inside its own update. Saving
                // session state reads every pane — this one included — and
                // the exact-resume check reads it too, so hand both to the
                // next effect cycle instead of re-entering the view.
                let view = view.clone();
                cx.defer_in(window, move |app, window, cx| {
                    app.save_session(cx);
                    app.note_agent_session_changed(&view, window, cx);
                    cx.notify();
                });
            },
        )
        .detach();
        // Status transitions (Working/Waiting/Done) are Caffeine's signal:
        // automatic mode holds or releases the idle-sleep request with them.
        cx.subscribe_in(
            view,
            window,
            |_app, _view, _: &crate::legacy_terminal::view::AgentStatusChanged, _window, cx| {
                crate::ui::caffeine::CaffeineState::agents_changed(cx);
                // The same transition reshapes the inbox's live Pending rows.
                crate::ui::notification_history::note_pending_changed(cx);
                // And the process-wide system badge.
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
            },
        )
        .detach();
        cx.subscribe_in(
            view,
            window,
            |app, _view, ev: &crate::legacy_terminal::view::AgentDetected, _window, cx| {
                app.note_agent_detected(ev.0, cx);
                // The identity change is the sidebar's avatar and label, and
                // nothing else repaints for it: a detection-only agent has no
                // session edge, and a program-status note can land before the
                // probe that names the agent. Repaint so the row follows the
                // pane the moment the agent does.
                cx.notify();
            },
        )
        .detach();
        cx.subscribe_in(
            view,
            window,
            |app, view, _: &crate::legacy_terminal::view::AuthPromptReady, window, cx| {
                app.on_auth_prompt_ready(view.clone(), window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            view,
            window,
            |_app, view, _: &crate::legacy_terminal::view::GlyphUnsupported, window, cx| {
                let (workspace, pane, route) = {
                    let view = view.read(cx);
                    (view.owner_workspace(), view.pane_id, view.pane_route())
                };
                window.notify_app(
                    crate::ui::notification_history::Notification::warning(t(
                        L10nKey::TerminalGlyphNeedsDaemonUpdate,
                    ))
                    .pane(workspace, pane, route.is_local()),
                    cx,
                );
            },
        )
        .detach();
        cx.subscribe_in(
            view,
            window,
            |_app, view, _: &crate::legacy_terminal::view::TitleContractUnsupported, window, cx| {
                let (workspace, pane, route) = {
                    let view = view.read(cx);
                    (view.owner_workspace(), view.pane_id, view.pane_route())
                };
                window.notify_app(
                    crate::ui::notification_history::Notification::warning(t(
                        L10nKey::TerminalTitleNeedsDaemonUpdate,
                    ))
                    .pane(workspace, pane, route.is_local()),
                    cx,
                );
            },
        )
        .detach();
        Self::watch_terminal_scm(view, cx);
        Self::watch_open_file_requests(view, window, cx);
        Self::watch_open_web_requests(view, window, cx);
        Self::watch_open_html_preview_requests(view, window, cx);
        let handle = view.read(cx).focus_handle.clone();
        Self::watch_pane_focus(&handle, view.entity_id(), window, cx);
    }

    pub(crate) fn watch_terminal_scm(view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        cx.subscribe(
            view,
            |_app, _view, ev: &crate::legacy_terminal::view::ScmRepoChanged, cx| {
                cx.default_global::<crate::ui::scm::data::ScmData>()
                    .bump(ev.host_id, &ev.root);
            },
        )
        .detach();
        cx.subscribe(
            view,
            |app, view, ev: &crate::legacy_terminal::view::ScmStatusRefreshRequested, cx| {
                app.scm_badge_probe(ev.host_id, ev.cwd.clone(), ev.trigger, view.downgrade(), cx);
            },
        )
        .detach();
        cx.subscribe(
            view,
            |app, view, ev: &crate::legacy_terminal::view::ScmRootRecheckRequested, cx| {
                app.scm_recheck_root(ev.host_id, ev.cwd.clone(), view.downgrade(), cx);
            },
        )
        .detach();
    }

    /// Authoritative program frames reach every window independently. The
    /// affected tab's summary is refreshed before deciding to repaint: a
    /// record another pane already outranks changes nothing on screen, and
    /// neither does one the status bar is not showing. The next ticket's
    /// window-local attention reads the same frames through
    /// `observe_program_attention`; it never becomes summary state here.
    pub(super) fn on_program_status_changed(
        &mut self,
        view: &Entity<TerminalView>,
        frames: &[lyrel_core::core::program_status::ProgramStatusFrame],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reminder_changed = self.observe_program_attention(view, frames, window, cx);
        // A blocked report arriving or resolving reshapes the inbox's live
        // Pending rows even when no unread cursor moved (blocked → done keeps
        // the count), so schedule the re-projection like an agent edge does.
        crate::ui::notification_history::note_pending_changed(cx);
        let active = self.tabs.active_index();
        #[cfg(test)]
        let mut summary_changed = false;
        let mut in_active_tab = false;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if !tab.contains_leaf(view.entity_id()) {
                continue;
            }
            #[cfg(test)]
            {
                summary_changed |= tab.refresh_program_summary(cx);
            }
            in_active_tab |= index == active;
        }
        if in_active_tab && self.tabs[active].is_parked_slot(&PaneSlot::Ready(view.clone()), cx) {
            self.sync_parked_deck(window, cx);
        }
        // The bar presents the Context Pane's representative, which can sit
        // behind a tab-wide state another pane owns. Compare what it would
        // paint rather than whether any record moved.
        let current_changed = in_active_tab
            && self.status_document_context(window, cx).is_none()
            && self.tabs[active].refresh_current_program_status(window, cx);
        #[cfg(test)]
        let notify = reminder_changed || summary_changed || current_changed;
        #[cfg(not(test))]
        let notify = reminder_changed || current_changed;
        if notify {
            cx.notify();
        }
    }

    pub(super) fn kill_pane_off_thread(
        route: crate::legacy_terminal::route::PaneRoute,
        pane_id: u64,
        cx: &mut App,
    ) {
        cx.background_executor()
            .spawn(async move { crate::legacy_terminal::RemoteTerminal::kill_pane_on(&route, pane_id) })
            .detach();
    }

    /// Routes the file links clicked in a pane to whatever the app opens files
    /// with. Every pane needs this, however it was spawned — a link in an SSH pane
    /// is the same click as a link in a local one.
    fn watch_open_file_requests(
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        cx.subscribe_in(
            view,
            window,
            |app, view, ev: &lyrel_ui_base::desktop_file::OpenFileRequested, window, cx| {
                // The popup can outlive focus changes. Resolve its retained pane,
                // never the workspace that happened to receive the later action.
                if view.read(cx).owns_link_host(ev.host_id)
                    && app.focus_pane_command_target(view.entity_id(), window, cx)
                {
                    app.open_linked_file(
                        ev.host_id, &ev.path, ev.line, ev.column, ev.is_dir, window, cx,
                    );
                }
            },
        )
        .detach();
    }

    /// A URL or loopback link clicked in a pane opens in the Side Panel
    /// Browser by default, or in the System Browser when requested via
    /// `Shift` (#419). A managed remote Workspace binds the page to its Host
    /// so loopback addresses verify and forward before anything loads (#392).
    fn watch_open_web_requests(
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        cx.subscribe_in(
            view,
            window,
            |app, view, ev: &lyrel_ui_base::web_preview::OpenWebPageRequested, _window, cx| {
                let host = view.read(cx).workspace().and_then(|ws| {
                    lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, ws.workspace)
                });
                match ev.destination {
                    lyrel_ui_base::web_preview::WebOpenDestination::Browser => {
                        app.open_web_page(&ev.address, host, cx);
                    }
                    lyrel_ui_base::web_preview::WebOpenDestination::SystemBrowser => {
                        app.open_url_in_system_browser(&ev.address, host, cx);
                    }
                }
            },
        )
        .detach();
    }

    /// An HTML file link clicked or chosen from the context menu in a pane
    /// opens in the Side Panel Browser by default, or in the System Browser
    /// when requested via `Shift` or the context menu (#422).
    fn watch_open_html_preview_requests(
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        cx.subscribe_in(
            view,
            window,
            |app, view, ev: &lyrel_ui_base::web_preview::OpenHtmlPreviewRequested, _window, cx| {
                if !view.read(cx).owns_link_host(ev.host_id) {
                    return;
                }
                match ev.destination {
                    lyrel_ui_base::web_preview::WebOpenDestination::Browser => {
                        app.open_html_preview(ev.host_id, &ev.path, cx);
                    }
                    lyrel_ui_base::web_preview::WebOpenDestination::SystemBrowser => {
                        app.open_html_in_system_browser(ev.host_id, &ev.path, cx);
                    }
                }
            },
        )
        .detach();
    }

    /// Repaint the chrome that marks the focused pane, and record the leaf as the
    /// one its tab returns to (#843).
    ///
    /// Every leaf is watched, connecting slots included: a pane can be focused
    /// while it is still coming up, and if the tab is left in that moment the
    /// answer has to already be written down.
    pub(crate) fn watch_pane_focus(
        handle: &gpui_kit::FocusHandle,
        leaf: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) {
        let app = cx.weak_entity();
        window
            .on_focus_in(handle, cx, move |_window, cx| {
                if let Some(app) = app.upgrade() {
                    app.update(cx, |app, cx| {
                        app.remember_focused_leaf(leaf, cx);
                        cx.notify();
                    });
                }
            })
            .detach();
    }

    /// A pane dialling `spec`. `remote_start_dir` is a directory on the far host
    /// for its shell to start in — never a local path; see
    /// [`inherited_start_dir`] for which openings carry one.
    pub(crate) fn new_terminal_native(
        font_size: f32,
        owner: WorkspaceId,
        remote_start_dir: Option<std::path::PathBuf>,
        spec: Box<crate::daemon::protocol::NativeSshSpec>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) -> PaneSlot {
        let pending = cx.new(|cx| {
            crate::ui::pending_pane::PendingPane::native_ssh(
                owner,
                font_size,
                remote_start_dir,
                spec,
                cx,
            )
        });
        Self::watch_pending(&pending, window, cx);
        PaneSlot::Connecting(pending)
    }

    pub(crate) fn recover_terminal_native(
        font_size: f32,
        owner: WorkspaceId,
        remote_start_dir: Option<std::path::PathBuf>,
        predecessor: Option<u64>,
        skip_attach: bool,
        spec: Box<crate::daemon::protocol::NativeSshSpec>,
        window: &mut Window,
        cx: &mut Context<LyrelApp>,
    ) -> PaneSlot {
        let pending = cx.new(|cx| {
            crate::ui::pending_pane::PendingPane::native_ssh(
                owner,
                font_size,
                remote_start_dir,
                spec,
                cx,
            )
            .recover_native(predecessor)
            .skip_attach(skip_attach)
        });
        Self::watch_pending(&pending, window, cx);
        PaneSlot::Connecting(pending)
    }
}
