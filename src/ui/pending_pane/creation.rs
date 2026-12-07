use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, EntityId, EventEmitter, Task, Window, px};

use super::{PendingPane, PendingSpawn};
use crate::daemon::protocol::NativeSshSpec;
use crate::ui::tab::TabSet;
use crate::legacy_terminal::remote::handshake::{PaneHandshake, attach_refused};
use crate::legacy_terminal::view::{NativeSshParts, ShellParts, TerminalView};
use crate::legacy_terminal::{SpawnCancellation, TermSize};
use crate::legacy_terminal::route::PaneRoute;
use lyrel_ui_base::session::WorkspaceId;

/// The workbench supplies only an immutable slot/workspace lease, never itself.
pub(super) type SlotLease = Rc<dyn Fn(EntityId, Option<WorkspaceId>, &App) -> bool>;

#[derive(Default)]
pub(super) struct Creation {
    native: Option<Box<NativeSshSpec>>,
    recover_native: bool,
    skip_attach: bool,
    route: Option<PaneRoute>,
    lease: Option<SlotLease>,
    generation: u64,
    task: Option<Task<()>>,
    cancellation: Option<SpawnCancellation>,
    ready: Option<OwnedTerminal>,
}

impl Creation {
    pub(super) fn ssh_spec(&self) -> Option<Box<NativeSshSpec>> {
        self.native
            .as_ref()
            .map(|spec| Box::new(spec.without_secrets()))
    }
}

impl Drop for Creation {
    fn drop(&mut self) {
        if let Some(cancellation) = &self.cancellation {
            cancellation.cancel();
        }
    }
}

struct CancelOnDrop(SpawnCancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) struct SpawnFinished;
impl EventEmitter<SpawnFinished> for PendingPane {}

pub(crate) enum PendingLaunch {
    None,
    Command(String, Option<crate::core::cli_agent::CLIAgent>),
    /// Already scoped by a session operation; type it without re-encoding.
    Prepared(String),
    /// A history restoration's prepared line: typed as-is, but only after the
    /// landed pane proves idle; the prepared identity backs the give-up error.
    HistoryPrepared(
        String,
        Box<lyrel_core::host::session_operations::PreparedSession>,
    ),
    Resume {
        agent: Option<crate::core::cli_agent::CLIAgent>,
        session: Option<String>,
        argv: Option<Vec<String>>,
        scope: Option<Box<lyrel_core::host::session_operations::SessionScope>>,
    },
}

pub(crate) struct PaneInstallation {
    view: Entity<TerminalView>,
    focused: bool,
    restored: bool,
    launch: PendingLaunch,
}

impl PaneInstallation {
    pub(crate) fn restored(&self) -> bool {
        self.restored
    }

    pub(crate) fn into_parts(self) -> (Entity<TerminalView>, bool, PendingLaunch) {
        (self.view, self.focused, self.launch)
    }
}

enum CreatedTerminal {
    Shell(ShellParts),
    Native {
        parts: NativeSshParts,
        restored: bool,
    },
}

struct OwnedTerminal {
    parts: Option<CreatedTerminal>,
    executor: gpui_kit::BackgroundExecutor,
}

impl Drop for OwnedTerminal {
    fn drop(&mut self) {
        let Some(parts) = self.parts.take() else {
            return;
        };
        // Claimable local shells are reclaimed by EOF. Existing attachments
        // only detach. Remote and native fresh children require an explicit kill.
        let kill = match &parts {
            CreatedTerminal::Shell(parts) if !parts.restored => {
                let route = PaneRoute::for_workspace(parts.workspace.as_ref());
                (!route.is_local()).then_some((route, parts.pane_id))
            }
            CreatedTerminal::Native {
                parts,
                restored: false,
            } => Some((PaneRoute::Local, parts.pane_id())),
            _ => None,
        };
        self.executor
            .spawn(async move {
                if let Some((route, pane)) = kill {
                    crate::legacy_terminal::RemoteTerminal::kill_pane_on(&route, pane);
                }
                drop(parts);
            })
            .detach();
    }
}

impl PendingSpawn {
    fn create(
        self,
        route: &PaneRoute,
        attach_only: bool,
        skip_attach: bool,
        native: Option<Box<NativeSshSpec>>,
        recover_native: bool,
        cancellation: &SpawnCancellation,
    ) -> anyhow::Result<CreatedTerminal> {
        if cancellation.cancelled() {
            anyhow::bail!("pane creation cancelled");
        }
        // Launch preparation and replay remain daemon-owned for both kinds of
        // pane. A successor request carries the same predecessor on retry.
        let restore = self
            .restore_pane
            .map(|pane_id| crate::daemon::protocol::RestoreFrom {
                pane_id,
                banner: Some(
                    lyrel_ui_base::i18n::t(lyrel_ui_base::i18n::L10nKey::PaneRestoredScreenBanner)
                        .to_string(),
                ),
            });
        if let Some(mut spec) = native {
            let persist = Box::new(spec.without_secrets());
            if !skip_attach && let Some(pane_id) = self.restore_pane {
                match PaneHandshake::attach_native_ssh(
                    TermSize::new(80, 24),
                    8,
                    17,
                    pane_id,
                    &persist,
                ) {
                    Ok(terminal) => {
                        // Replay may already have supplied a newer directory.
                        terminal.seed_cwd(self.working_directory);
                        return Ok(CreatedTerminal::Native {
                            parts: NativeSshParts::new(
                                terminal,
                                pane_id,
                                persist,
                                self.owner.filter(|_| attach_only),
                            ),
                            restored: true,
                        });
                    }
                    Err(error) if !attach_only && attach_refused(&error) => {}
                    Err(error) => return Err(attach_error(pane_id, error)),
                }
            }
            if attach_only {
                anyhow::bail!("an attach-only sidecar has no owning pane");
            }
            if cancellation.cancelled() {
                anyhow::bail!("pane creation cancelled");
            }
            if recover_native {
                crate::ui::ssh_connect::resolve_native_ssh_credentials(&mut spec);
            }
            let (terminal, pane_id) = PaneHandshake::spawn_native_ssh(
                TermSize::new(80, 24),
                8,
                17,
                self.working_directory,
                spec,
                restore,
            )?;
            return Ok(CreatedTerminal::Native {
                parts: NativeSshParts::new(terminal, pane_id, persist, None),
                restored: false,
            });
        }
        let attached = if skip_attach && !attach_only {
            None
        } else {
            match self.restore_pane {
                Some(pane) => {
                    match PaneHandshake::attach_on(route, TermSize::new(80, 24), 8, 17, pane) {
                        Ok(terminal) => Some((terminal, pane, None)),
                        Err(error) if !attach_only && attach_refused(&error) => None,
                        Err(error) => return Err(attach_error(pane, error)),
                    }
                }
                None if attach_only => anyhow::bail!("an attach-only sidecar has no owning pane"),
                None => None,
            }
        };
        let restored = attached.is_some();
        let (terminal, pane_id, shell_spec) = match attached {
            Some(parts) => parts,
            None => {
                if cancellation.cancelled() {
                    anyhow::bail!("pane creation cancelled");
                }
                let (terminal, pane) =
                    PaneHandshake::spawn_on(&crate::legacy_terminal::remote::handshake::SpawnRequest {
                        route,
                        size: TermSize::new(80, 24),
                        cell_w: 8,
                        cell_h: 17,
                        cwd: self.working_directory,
                        shell: self.shell.clone(),
                        owner: self.owner.map(|owner| owner.to_string()),
                        restore,
                        cancellation: Some(cancellation),
                    })?;
                (terminal, pane, self.shell)
            }
        };
        Ok(CreatedTerminal::Shell(ShellParts::new(
            terminal,
            pane_id,
            shell_spec,
            self.workspace,
            restored,
            self.owner,
        )))
    }
}

fn attach_error(pane_id: u64, error: anyhow::Error) -> anyhow::Error {
    error.context(lyrel_ui_base::i18n::t_fmt(
        lyrel_ui_base::i18n::L10nKey::PendingAttachFailed,
        &[("pane", &pane_id.to_string())],
    ))
}

impl PendingPane {
    pub(super) fn native(mut self, spec: Box<NativeSshSpec>) -> Self {
        self.creation.native = Some(spec);
        self
    }

    pub(crate) fn recover_native(mut self, predecessor: Option<u64>) -> Self {
        self.spawn.restore_pane = predecessor;
        self.creation.recover_native = true;
        self
    }

    pub(crate) fn skip_attach(mut self, skip: bool) -> Self {
        self.creation.skip_attach = skip;
        self
    }

    pub(crate) fn start(&mut self, lease: SlotLease, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cancellation) = self.creation.cancellation.take() {
            cancellation.cancel();
        }
        self.creation.task.take();
        self.creation.ready.take();
        self.creation.generation += 1;
        self.creation.lease = Some(lease.clone());
        self.retrying(cx);
        let generation = self.creation.generation;
        let slot = cx.entity_id();
        let spawn = self.spawn.clone();
        let owner = spawn.owner;
        let route = self
            .creation
            .route
            .get_or_insert_with(|| PaneRoute::for_workspace(spawn.workspace.as_ref()))
            .clone();
        let native = self.creation.native.clone();
        let recover_native = self.creation.recover_native;
        let skip_attach = self.creation.skip_attach;
        let attach_only = self.attach_only;
        let cancellation = SpawnCancellation::default();
        self.creation.cancellation = Some(cancellation.clone());
        let cancel_on_exit = CancelOnDrop(cancellation.clone());
        let executor = cx.background_executor().clone();
        let (sender, receiver) = smol::channel::bounded(1);
        cx.background_executor()
            .spawn(async move {
                // GPUI's test scheduler may execute background futures on the
                // UI thread. Socket/Host handshakes require the real I/O pool
                // in both native execution and isolated nextest processes.
                let Some(result) = lyrel_ui_base::host_ops::off_thread(move || {
                    spawn
                        .create(
                            &route,
                            attach_only,
                            skip_attach,
                            native,
                            recover_native,
                            &cancellation,
                        )
                        .map(|parts| OwnedTerminal {
                            parts: Some(parts),
                            executor,
                        })
                        .map_err(|error| format!("{error:#}"))
                })
                .await
                else {
                    return;
                };
                let _ = sender.send(result).await;
            })
            .detach();
        self.creation.task = Some(cx.spawn_in(window, async move |this, cx| {
            let _cancel_on_exit = cancel_on_exit;
            loop {
                let live = this.update_in(cx, |_, _, cx| lease(slot, owner, cx));
                if !matches!(live, Ok(true)) {
                    return;
                }
                match receiver.try_recv() {
                    Ok(result) => {
                        let _ = this.update_in(cx, |pending, window, cx| {
                            pending.receive(generation, result, window, cx)
                        });
                        return;
                    }
                    Err(smol::channel::TryRecvError::Closed) => return,
                    Err(smol::channel::TryRecvError::Empty) => {}
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
        }));
    }

    #[cfg(test)]
    pub(crate) fn deliver_test_shell(
        &mut self,
        parts: ShellParts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.creation.generation;
        let executor = cx.background_executor().clone();
        self.receive(
            generation,
            Ok(OwnedTerminal {
                parts: Some(CreatedTerminal::Shell(parts)),
                executor,
            }),
            window,
            cx,
        );
    }

    fn receive(
        &mut self,
        generation: u64,
        result: Result<OwnedTerminal, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.creation.generation {
            return;
        }
        match result {
            Ok(parts) => {
                self.creation.ready = Some(parts);
                cx.emit(SpawnFinished);
            }
            Err(reason) => {
                self.fail(reason, cx);
                if let Some(delay) = self.next_auto_retry() {
                    let lease = self
                        .creation
                        .lease
                        .clone()
                        .expect("a running request has a slot lease");
                    let slot = cx.entity_id();
                    let owner = self.spawn.owner;
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update_in(cx, |pending, window, cx| {
                            if pending.creation.generation == generation
                                && pending.is_failed()
                                && lease(slot, owner, cx)
                            {
                                pending.start(lease.clone(), window, cx);
                            }
                        });
                    })
                    .detach();
                }
            }
        }
    }

    /// Validate the retained slot and original workspace before claiming a child.
    /// No current-focus fallback is permitted, including on a failed attempt.
    pub(crate) fn take_installation(
        &mut self,
        tabs: &TabSet,
        workspace: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneInstallation> {
        let mut ready = self.creation.ready.take()?;
        if self.spawn.owner.is_some_and(|owner| owner != workspace)
            || !tabs.contains_slot(cx.entity_id())
        {
            return None;
        }
        let focused = self.focus_handle.contains_focused(window, cx);
        let previous_focus = if focused { None } else { window.focused(cx) };
        let parts = ready.parts.take()?;
        let restored = match &parts {
            CreatedTerminal::Shell(parts) => parts.restored,
            CreatedTerminal::Native { restored, .. } => *restored,
        };
        let font_size = self.spawn.font_size;
        let view = cx.new(|cx| {
            let mut view = match parts {
                CreatedTerminal::Shell(parts) => TerminalView::from_shell_parts(parts, window, cx),
                CreatedTerminal::Native { parts, .. } => {
                    TerminalView::from_native_ssh_parts(parts, window, cx)
                }
            };
            view.font_size = px(font_size);
            view
        });
        if let Some(title) = self.spawn.agent_title.as_deref() {
            view.update(cx, |view, cx| view.seed_session_title(title, cx));
        }
        // Terminal construction focuses its new handle. Only the pending slot
        // that already held focus may hand it over to this terminal.
        if !focused {
            match previous_focus {
                Some(handle) => window.focus(&handle, cx),
                None => window.blur(cx),
            }
        }
        let launch = if restored {
            PendingLaunch::None
        } else if let Some(command) = self.spawn.run_on_land.clone() {
            if let Some(prepared) = self.history_prepared.take() {
                PendingLaunch::HistoryPrepared(command, prepared)
            } else if self.prepared_launch {
                PendingLaunch::Prepared(command)
            } else {
                PendingLaunch::Command(command, self.launch_agent)
            }
        } else {
            PendingLaunch::Resume {
                agent: self.spawn.agent,
                session: self.spawn.agent_session_id.clone(),
                argv: self.spawn.agent_launch_argv.clone(),
                scope: self.spawn.agent_session_scope.clone().map(Box::new),
            }
        };
        Some(PaneInstallation {
            view,
            focused,
            restored,
            launch,
        })
    }
}

#[cfg(test)]
mod consumer_tests;
