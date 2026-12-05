use super::*;

use crate::ui::next_terminal::{self, NextTerminal, Route};
use anyhow::Context as _;
use lyrel_core::core::machine::workbench::{WorkbenchBlock, WorkbenchLayout, WorkbenchLayoutOp};
use lyrel_core::daemon::protocol::{NativeSshSpec, SshAuthMode, SshProxy};
use lyrel_wire::terminal::{Launch, SshHost, Terminal};

use crate::ui::session_lifecycle::PendingNextClose;

const KIND: &str = "terminal-next";

impl LyrelApp {
    pub(in crate::ui) fn next_shell_slot(
        workspace: WorkspaceId,
        pane_ws: Option<&lyrel_ui_base::route::PaneWorkspace>,
        cwd: Option<&std::path::Path>,
        requested_shell: Option<&ShellSpec>,
        font_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneSlot> {
        if !next_terminal::enabled() {
            return None;
        }
        let route = match pane_ws {
            None => Route::Local,
            Some(ws) => managed_route(ws.spec.as_deref()?)?,
        };
        let shell = if matches!(route, Route::Local) {
            requested_shell
                .map(|shell| (shell.program.clone(), shell.args.clone()))
                .or_else(|| {
                    cx.global::<Config>()
                        .shell
                        .as_ref()
                        .map(|shell| (shell.program.clone(), shell.args.clone()))
                })
        } else {
            Some(("/bin/sh".into(), vec!["-l".into()]))
        };
        let launch = next_terminal::launch(cwd.map(std::path::Path::to_path_buf), shell);
        Some(Self::next_terminal_slot(
            workspace, route, launch, font_size, window, cx,
        ))
    }

    pub(super) fn open_next_bare_terminal(
        &mut self,
        spec: &NativeSshSpec,
        cwd: Option<&std::path::Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = next_terminal::enabled().then(|| ssh_host(spec)).flatten() else {
            return false;
        };
        let launch = cwd
            .map(|path| {
                path.to_str()
                    .context("The SSH directory cannot be represented as UTF-8")
            })
            .transpose()
            .map(|cwd| Launch {
                argv: vec![],
                cwd: cwd.map(str::to_owned),
                size: next_terminal::INITIAL_SIZE,
            });
        let slot = Self::next_terminal_slot(
            self.workspace,
            Route::Bare(host),
            launch,
            self.font_size,
            window,
            cx,
        );
        self.insert_terminal_tab(slot, None, window, cx);
        true
    }

    pub(in crate::ui) fn next_terminal_slot(
        workspace: WorkspaceId,
        route: Route,
        launch: anyhow::Result<Launch>,
        font_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneSlot {
        let view = cx.new(|cx| NextTerminal::new(route, launch, None, font_size, window, cx));
        cx.subscribe_in(
            &view,
            window,
            move |app, view, opened: &next_terminal::Opened, window, cx| {
                if app.workspace == workspace && app.tabs.contains_slot(view.entity_id()) {
                    app.publish_next_terminal(opened.0, window, cx);
                }
            },
        )
        .detach();
        Self::watch_next_terminal(view, window, cx)
    }

    pub(super) fn insert_terminal_tab(
        &mut self,
        slot: PaneSlot,
        group_cwd: Option<&std::path::Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let group = self.spawn_group(group_cwd, cx);
        let insertion = self.new_tab_insert_at(cx);
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let tab = Tab::new(Pane::leaf(slot));
        group.seat(&tab);
        self.tabs.insert(insertion, tab);
        self.tabs.select(insertion);
        self.startup_error = None;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    fn watch_next_terminal(
        view: Entity<NextTerminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneSlot {
        let handle = view.read(cx).focus().clone();
        Self::watch_pane_focus(&handle, view.entity_id(), window, cx);
        cx.subscribe_in(
            &view,
            window,
            |app, view, _: &next_terminal::Closed, window, cx| {
                let index = app
                    .tabs
                    .iter()
                    .position(|tab| tab.contains_leaf(view.entity_id()));
                if let Some(index) = index {
                    app.close_tab_with_mode(index, CloseConfirm::TerminateNow, window, cx);
                } else if let Some(record) = app.take_closed_next(view.entity_id())
                    && record.workspace == app.workspace
                    && let Some(terminal) = view.read(cx).identity()
                {
                    app.close_next_terminal(terminal, window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &view,
            window,
            |app, view, change: &next_terminal::SleepChanged, window, cx| {
                let Some(index) = app
                    .tabs
                    .iter()
                    .position(|tab| tab.contains_leaf(view.entity_id()))
                else {
                    return;
                };
                app.tabs[index].next_asleep = change.0;
                if change.0
                    && index == app.tabs.active_index()
                    && let Some(next) = app.tabs.awake_besides(index)
                {
                    app.activate(next, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        PaneSlot::Next(view)
    }

    pub(super) fn retain_next_close(
        &mut self,
        tab: Tab,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = tab.next_terminal().expect("Next terminal tab").entity_id();
        let when = std::time::Instant::now();
        self.session.next_closed.push(PendingNextClose {
            workspace: self.workspace,
            position,
            tab,
            when,
        });
        cx.spawn_in(window, async move |app, cx| {
            cx.background_executor()
                .timer(lyrel_core::core::machine::PENDING_CLOSE_TTL)
                .await;
            let _ = app.update_in(cx, |app, window, cx| {
                let Some(record) = app
                    .session
                    .next_closed
                    .iter()
                    .find(|r| r.when == when && r.tab.contains_leaf(view))
                else {
                    return;
                };
                let terminal = record
                    .tab
                    .next_terminal()
                    .cloned()
                    .expect("Next terminal tab");
                if !terminal.update(cx, |terminal, cx| terminal.close_is_pending(cx))
                    && let Some(record) = app.take_closed_next(view)
                    && record.workspace == app.workspace
                    && let Some(terminal) = terminal.read(cx).identity()
                {
                    app.close_next_terminal(terminal, window, cx);
                }
            });
        })
        .detach();
    }

    fn take_closed_next(&mut self, view: gpui_kit::EntityId) -> Option<PendingNextClose> {
        let index = self
            .session
            .next_closed
            .iter()
            .position(|record| record.tab.contains_leaf(view))?;
        Some(self.session.next_closed.remove(index))
    }

    pub(super) fn undo_next_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.session.next_closed.iter().rposition(|record| {
            record.workspace == self.workspace
                && record.when.elapsed() < lyrel_core::core::machine::PENDING_CLOSE_TTL
                && self
                    .session
                    .legacy_close
                    .is_none_or(|legacy| legacy <= record.when)
        }) else {
            return false;
        };
        let PendingNextClose { tab, position, .. } = self.session.next_closed.remove(index);
        let terminal = tab
            .next_terminal()
            .and_then(|view| view.read(cx).identity());
        let position = position.min(self.tabs.len());
        self.remember_active_pane(window, cx);
        self.maximized = None;
        self.tabs.insert(position, tab);
        self.tabs.select(position);
        if let Some(terminal) = terminal {
            self.publish_next_terminal(terminal, window, cx);
        }
        self.wake_active_if_asleep(window, cx);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
        true
    }

    fn publish_next_terminal(
        &mut self,
        terminal: Terminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let block = WorkbenchBlock::new(KIND.into(), serde_json::json!(terminal).to_string());
        if !self.edit_workbench_layout(
            window,
            cx,
            move |layout| {
                (!layout.layout.blocks.contains_key(&terminal.id)).then(|| {
                    WorkbenchLayoutOp::Split {
                        anchor: super::workbench_layout::first_leaf(layout),
                        id: terminal.id,
                        block,
                        axis: lyrel_core::core::machine::Axis::Horizontal,
                        first: false,
                    }
                })
            },
            |_, _, _| {},
        ) {
            window.notify_app(
                crate::ui::notification_history::Notification::warning(
                    "The terminal is running, but the workspace could not save its attachment.",
                ),
                cx,
            );
        }
    }

    pub(super) fn restore_next_terminals(
        &mut self,
        layout: &WorkbenchLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = match self.window_workspace(cx) {
            None => Route::Local,
            Some(ws) => {
                let Some(route) = ws.spec.as_deref().and_then(managed_route) else {
                    return;
                };
                route
            }
        };
        let Some(root) = &layout.root else { return };
        let attached = self
            .tabs
            .iter()
            .chain(
                self.session
                    .next_closed
                    .iter()
                    .filter(|record| record.workspace == self.workspace)
                    .map(|record| &record.tab),
            )
            .flat_map(|tab| tab.pane.leaves())
            .filter_map(|slot| match slot {
                PaneSlot::Next(view) => view.read(cx).identity(),
                _ => None,
            })
            .collect::<std::collections::HashSet<_>>();
        for id in root.pane_ids() {
            let Some(block) = layout.blocks.get(&id).filter(|block| block.kind() == KIND) else {
                continue;
            };
            let Ok(terminal) = serde_json::from_str::<Terminal>(block.raw_payload()) else {
                continue;
            };
            if terminal.id != id || attached.contains(&terminal) {
                continue;
            }
            let shell = match route {
                Route::Managed { .. } => Some(("/bin/sh".into(), vec!["-l".into()])),
                Route::Local => cx
                    .global::<Config>()
                    .shell
                    .as_ref()
                    .map(|shell| (shell.program.clone(), shell.args.clone())),
                Route::Bare(_) => None,
            };
            let view = cx.new(|cx| {
                NextTerminal::new(
                    route.clone(),
                    next_terminal::launch(None, shell),
                    Some(terminal),
                    self.font_size,
                    window,
                    cx,
                )
            });
            let slot = Self::watch_next_terminal(view, window, cx);
            self.tabs.push(Tab::new(Pane::leaf(slot)));
        }
    }

    pub(super) fn close_next_terminal(
        &mut self,
        terminal: Terminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_workbench_layout(
            window,
            cx,
            move |layout| {
                layout
                    .layout
                    .blocks
                    .contains_key(&terminal.id)
                    .then_some(WorkbenchLayoutOp::Close { id: terminal.id })
            },
            |_, _, _| {},
        );
    }
}

fn managed_route(spec: &NativeSshSpec) -> Option<Route> {
    Some(Route::Managed {
        spec: Box::new(spec.clone()),
        host: ssh_host(spec)?,
    })
}

pub(in crate::ui) fn ssh_host(spec: &NativeSshSpec) -> Option<SshHost> {
    if !matches!(spec.auth_mode, SshAuthMode::Auto | SshAuthMode::PublicKey)
        || spec.identity_files.len() != 1
        || spec.jump.is_some()
        || !matches!(spec.proxy, SshProxy::None)
        || !spec.verify_host_keys
        || spec.key_passphrases.is_some()
        || spec.agent_forward
        || !spec.forwards.is_empty()
    {
        return None;
    }
    let identity = lyrel_core::core::ssh_profile::expand_identity_placeholders(
        &spec.identity_files[0],
        &spec.host,
        &spec.user,
    );
    Some(SshHost {
        host: spec.host.clone(),
        port: spec.port,
        user: spec.user.clone(),
        identity: identity.into(),
        known_hosts: lyrel_core::daemon::ssh::known_hosts::default_path()?,
    })
}
