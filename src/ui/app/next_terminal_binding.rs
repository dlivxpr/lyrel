use super::*;

use crate::ui::next_terminal::{self, NextTerminal, Route};
use anyhow::Context as _;
use lyrel_core::core::machine::workbench::{WorkbenchBlock, WorkbenchLayout, WorkbenchLayoutOp};
use lyrel_core::core::machine::{Axis as LayoutAxis, PaneNode};
use lyrel_core::daemon::protocol::{NativeSshSpec, SshAuthMode, SshProxy};
use lyrel_wire::terminal::{Launch, SshHost, Terminal};

use crate::ui::session_lifecycle::PendingNextClose;

const KIND: &str = "terminal-next";

#[derive(serde::Serialize, serde::Deserialize)]
struct TerminalBlock {
    #[serde(flatten)]
    terminal: Terminal,
    tab: Option<TabId>,
    anchor: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bare: Option<RecordedBareRoute>,
}

/// A fixed destination and a local key reference for restoring Files and splits.
#[derive(serde::Serialize, serde::Deserialize)]
struct RecordedBareRoute {
    host: String,
    port: u16,
    user: String,
    identity_file: String,
}

impl RecordedBareRoute {
    fn from_route(route: &Route) -> Option<Self> {
        let Route::Bare { host, spec } = route else {
            return None;
        };
        Some(Self {
            host: host.host.clone(),
            port: host.port,
            user: host.user.clone(),
            identity_file: spec.identity_files.first()?.clone(),
        })
    }

    fn into_route(self) -> Option<Route> {
        use lyrel_core::core::ssh_profile::{AuthMode, SshProfile};

        let profile = SshProfile {
            host: self.host,
            port: self.port,
            user: self.user,
            identity_files: vec![self.identity_file],
            auth: AuthMode::PublicKey,
            ..SshProfile::default()
        };
        let mut spec = crate::ui::ssh_connect::build_native_ssh_spec(
            &profile,
            &[],
            &crate::core::keychain::OsCredentialStore,
            true,
        );
        spec.profile_id = None;
        let host = ssh_host(&spec.without_secrets())?;
        Some(Route::Bare {
            host,
            spec: Box::new(spec),
        })
    }
}

fn pane_ids(pane: &Pane) -> Option<PaneNode<gpui_kit::EntityId>> {
    match pane {
        Pane::Leaf(slot) => Some(PaneNode::Leaf {
            pane: slot.entity_id(),
        }),
        Pane::Split {
            axis, ratio, a, b, ..
        } => Some(PaneNode::Split {
            axis: match axis {
                Axis::Horizontal => LayoutAxis::Horizontal,
                Axis::Vertical => LayoutAxis::Vertical,
            },
            ratio: ratio.get(),
            a: Box::new(pane_ids(a)?),
            b: Box::new(pane_ids(b)?),
        }),
        Pane::Empty => None,
    }
}

fn restore_panes(
    node: &PaneNode<uuid::Uuid>,
    slots: &mut std::collections::HashMap<uuid::Uuid, PaneSlot>,
) -> Option<Pane> {
    match node {
        PaneNode::Leaf { pane } => slots.remove(pane).map(Pane::leaf),
        PaneNode::Split { axis, ratio, a, b } => {
            match (restore_panes(a, slots), restore_panes(b, slots)) {
                (Some(a), Some(b)) => Some(Pane::split_node(
                    match axis {
                        LayoutAxis::Horizontal => Axis::Horizontal,
                        LayoutAxis::Vertical => Axis::Vertical,
                    },
                    *ratio,
                    a,
                    b,
                )),
                (a, b) => a.or(b),
            }
        }
    }
}

fn bare_launch(cwd: Option<&std::path::Path>) -> anyhow::Result<Launch> {
    let cwd = cwd
        .map(|path| {
            path.to_str()
                .context("The SSH directory cannot be represented as UTF-8")
        })
        .transpose()?;
    Ok(Launch {
        argv: Vec::new(),
        cwd: cwd.map(str::to_owned),
        size: next_terminal::INITIAL_SIZE,
    })
}

impl LyrelApp {
    pub(in crate::ui) fn next_shell_slot(
        workspace: WorkspaceId,
        pane_ws: Option<&lyrel_terminal::route::PaneWorkspace>,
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
        let launch = bare_launch(cwd);
        let slot = Self::next_terminal_slot(
            self.workspace,
            Route::Bare {
                spec: Box::new(spec.without_secrets()),
                host,
            },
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
        next_terminal::register_document_route(
            WorkspaceStore::host_of(cx, workspace),
            &view,
            window,
            cx,
        );
        cx.subscribe_in(
            &view,
            window,
            move |app, view, opened: &next_terminal::Opened, window, cx| {
                if app.workspace == workspace {
                    app.publish_next_terminal(view.entity_id(), opened.0, window, cx);
                }
            },
        )
        .detach();
        Self::watch_next_terminal(view, window, cx)
    }

    pub(super) fn split_next_slot(
        &mut self,
        tab: TabId,
        source: Entity<NextTerminal>,
        axis: Axis,
        spawn: Option<SpawnAs>,
        cwd: Option<&std::path::Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneSlot> {
        let target = source.entity_id();
        let slot = match spawn {
            None => {
                let (route, recipe) = source.read(cx).launch_source();
                let route = route.clone();
                let launch = recipe
                    .cloned()
                    .context("No launch recipe for this terminal");
                let launch = launch.and_then(|mut launch| {
                    if let Some(cwd) = cwd {
                        launch.cwd = Some(
                            cwd.to_str()
                                .context("The terminal directory cannot be represented as UTF-8")?
                                .to_owned(),
                        );
                    }
                    Ok(launch)
                });
                Self::next_terminal_slot(self.workspace, route, launch, self.font_size, window, cx)
            }
            Some(SpawnAs::Shell(shell)) => Self::next_shell_slot(
                self.workspace,
                self.window_workspace(cx).as_ref(),
                cwd,
                shell.as_ref(),
                self.font_size,
                window,
                cx,
            )?,
            Some(SpawnAs::Ssh(spec)) => {
                let route = Route::Bare {
                    host: ssh_host(&spec)?,
                    spec: Box::new(spec.without_secrets()),
                };
                let launch = bare_launch(cwd);
                Self::next_terminal_slot(self.workspace, route, launch, self.font_size, window, cx)
            }
        };
        let tab = self
            .tabs
            .iter_mut()
            .find(|candidate| candidate.id() == tab)?;
        if !tab.split_pane(target, axis, false, slot.clone()) {
            return None;
        }
        self.maximized = None;
        self.focus_leaf(&slot, window, cx);
        self.save_session(cx);
        cx.notify();
        Some(slot)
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
                    app.close_next_leaf(
                        index,
                        view.clone(),
                        CloseConfirm::TerminateNow,
                        window,
                        cx,
                    );
                } else {
                    app.finish_pending_next_leaf(view, window, cx);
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

    pub(super) fn close_next_leaf(
        &mut self,
        index: usize,
        view: Entity<NextTerminal>,
        mode: CloseConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.tabs[index];
        if tab.pane.leaves().len() == 1 {
            self.close_tab_with_mode(index, mode, window, cx);
            return;
        }
        if mode.terminate_now() && view.update(cx, |view, cx| view.close_is_pending(cx)) {
            return;
        }
        let entity = view.entity_id();
        let relationship = pane_ids(&tab.pane).map(|layout| layout.pip_relationship(entity));
        let id = tab.id();
        if !matches!(
            self.tabs[index].pane.close_leaf(entity),
            CloseOutcome::Collapsed
        ) {
            return;
        }
        if mode.terminate_now() {
            if let Some(identity) = view.read(cx).identity() {
                self.close_next_terminal(identity, window, cx);
            }
        } else {
            let held = Tab::from_foreign(id, None, Pane::leaf(PaneSlot::Next(view)));
            self.retain_next_close(held, index, relationship, window, cx);
        }
        self.maximized = None;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(super) fn retain_next_close(
        &mut self,
        tab: Tab,
        position: usize,
        split: Option<lyrel_core::core::machine::PipPane<gpui_kit::EntityId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = tab
            .pane
            .first_leaf()
            .expect("closed tab has a terminal")
            .entity_id();
        let when = std::time::Instant::now();
        self.session.next_closed.push(PendingNextClose {
            workspace: self.workspace,
            position,
            tab,
            split,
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
                    .find(|r| r.when == when && r.tab.contains_leaf(first))
                else {
                    return;
                };
                let views = record
                    .tab
                    .pane
                    .leaves()
                    .into_iter()
                    .filter_map(|slot| match slot {
                        PaneSlot::Next(view) => Some(view),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                for view in views {
                    if !view.update(cx, |terminal, cx| terminal.close_is_pending(cx)) {
                        app.finish_pending_next_leaf(&view, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn finish_pending_next_leaf(
        &mut self,
        view: &Entity<NextTerminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = view.entity_id();
        let Some(index) = self
            .session
            .next_closed
            .iter()
            .position(|record| record.tab.contains_leaf(entity))
        else {
            return;
        };
        let record = &mut self.session.next_closed[index];
        let workspace = record.workspace;
        if matches!(record.tab.pane.close_leaf(entity), CloseOutcome::RemoveSelf) {
            self.session.next_closed.remove(index);
        }
        if workspace == self.workspace
            && let Some(identity) = view.read(cx).identity()
        {
            self.close_next_terminal(identity, window, cx);
        }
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
        let PendingNextClose {
            tab,
            position,
            split,
            ..
        } = self.session.next_closed.remove(index);
        self.remember_active_pane(window, cx);
        self.maximized = None;
        if let Some(placement) = split
            && let Some(index) = self.tabs.iter().position(|active| active.id() == tab.id())
            && let Some(slot) = tab.pane.first_leaf()
        {
            let active = &mut self.tabs[index];
            let anchor = placement
                .siblings()
                .iter()
                .copied()
                .find(|id| active.contains_leaf(*id))
                .or_else(|| active.pane.first_leaf().map(|slot| slot.entity_id()));
            if let Some(anchor) = anchor {
                let axis = match placement.axis() {
                    LayoutAxis::Horizontal => Axis::Horizontal,
                    LayoutAxis::Vertical => Axis::Vertical,
                };
                active.split_pane(anchor, axis, placement.first(), slot.clone());
                self.tabs.select(index);
                self.focus_leaf(&slot, window, cx);
                self.save_session(cx);
                cx.notify();
                return true;
            }
        }
        let position = position.min(self.tabs.len());
        let opened = tab
            .pane
            .leaves()
            .into_iter()
            .filter_map(|slot| match slot {
                PaneSlot::Next(view) => view.read(cx).identity().map(|id| (view.entity_id(), id)),
                _ => None,
            })
            .collect::<Vec<_>>();
        self.tabs.insert(position, tab);
        self.tabs.select(position);
        for (entity, terminal) in opened {
            self.publish_next_terminal(entity, terminal, window, cx);
        }
        self.wake_active_if_asleep(window, cx);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
        true
    }

    fn publish_next_terminal(
        &mut self,
        entity: gpui_kit::EntityId,
        terminal: Terminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.contains_leaf(entity)) else {
            return;
        };
        let relationship = pane_ids(&tab.pane).map(|layout| layout.pip_relationship(entity));
        let mut anchor = None;
        let mut bare = None;
        for slot in tab.pane.leaves() {
            if let PaneSlot::Next(view) = slot {
                let id = view.entity_id();
                let view = view.read(cx);
                if id == entity {
                    bare = RecordedBareRoute::from_route(view.launch_source().0);
                } else if anchor.is_none()
                    && relationship
                        .as_ref()
                        .is_some_and(|placement| placement.siblings().contains(&id))
                {
                    anchor = view.identity().map(|terminal| terminal.id);
                }
            }
        }
        let block = WorkbenchBlock::new(
            KIND.into(),
            serde_json::json!(TerminalBlock {
                terminal,
                tab: Some(tab.id()),
                anchor,
                bare,
            })
            .to_string(),
        );
        let axis = relationship
            .as_ref()
            .map_or(LayoutAxis::Horizontal, |placement| placement.axis());
        let first = relationship.is_some_and(|placement| placement.first());
        if !self.edit_workbench_layout(
            window,
            cx,
            move |layout| {
                (!layout.layout.blocks.contains_key(&terminal.id)).then(|| {
                    WorkbenchLayoutOp::Split {
                        anchor: anchor
                            .filter(|id| layout.layout.blocks.contains_key(id))
                            .or_else(|| super::workbench_layout::first_leaf(layout)),
                        id: terminal.id,
                        block,
                        axis,
                        first,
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
            .flat_map(|tab| {
                tab.pane
                    .leaves()
                    .into_iter()
                    .filter_map(move |slot| match slot {
                        PaneSlot::Next(view) => Some((tab.id(), view)),
                        _ => None,
                    })
            })
            .filter_map(|(tab, view)| view.read(cx).identity().map(|id| (id, (tab, view))))
            .collect::<std::collections::HashMap<_, _>>();
        let hidden = self
            .session
            .next_closed
            .iter()
            .filter(|record| record.workspace == self.workspace)
            .flat_map(|record| record.tab.pane.leaves())
            .filter_map(|slot| match slot {
                PaneSlot::Next(view) => view.read(cx).identity(),
                _ => None,
            })
            .collect::<std::collections::HashSet<_>>();
        let blocks = root
            .pane_ids()
            .into_iter()
            .filter_map(|id| {
                let block = layout
                    .blocks
                    .get(&id)
                    .filter(|block| block.kind() == KIND)?;
                let block = serde_json::from_str::<TerminalBlock>(block.raw_payload()).ok()?;
                (block.terminal.id == id).then_some(block)
            })
            .collect::<Vec<_>>();
        let anchored = blocks
            .iter()
            .filter_map(|block| block.anchor.zip(block.tab))
            .collect::<std::collections::HashMap<_, _>>();
        let mut tabs = Vec::<(TabId, Vec<TerminalBlock>)>::new();
        for block in blocks {
            let terminal = block.terminal;
            if hidden.contains(&terminal) {
                continue;
            }
            let tab = block
                .tab
                .or_else(|| anchored.get(&terminal.id).copied())
                .or_else(|| attached.get(&terminal).map(|(tab, _)| *tab))
                .unwrap_or_default();
            if let Some((_, terminals)) = tabs.iter_mut().find(|(id, _)| *id == tab) {
                terminals.push(block);
            } else {
                tabs.push((tab, vec![block]));
            }
        }
        for (tab_id, terminals) in tabs {
            if terminals
                .iter()
                .all(|block| attached.contains_key(&block.terminal))
            {
                continue;
            }
            let existing = self.tabs.iter().position(|tab| tab.id() == tab_id);
            if let Some(index) = existing
                && self.tabs[index]
                    .pane
                    .leaves()
                    .iter()
                    .any(|slot| match slot {
                        PaneSlot::Next(view) => view
                            .read(cx)
                            .identity()
                            .is_none_or(|id| !terminals.iter().any(|block| block.terminal == id)),
                        _ => true,
                    })
            {
                continue;
            }
            let mut slots = std::collections::HashMap::with_capacity(terminals.len());
            for block in terminals {
                let terminal = block.terminal;
                let slot = if let Some((_, view)) = attached.get(&terminal) {
                    PaneSlot::Next(view.clone())
                } else {
                    let bare = block.bare.and_then(RecordedBareRoute::into_route);
                    let route = bare.as_ref().unwrap_or(&route);
                    let launch = match route {
                        Route::Managed { .. } => {
                            next_terminal::launch(None, Some(("/bin/sh".into(), vec!["-l".into()])))
                        }
                        Route::Local => next_terminal::launch(
                            None,
                            cx.global::<Config>()
                                .shell
                                .as_ref()
                                .map(|shell| (shell.program.clone(), shell.args.clone())),
                        ),
                        Route::Bare { .. } => bare_launch(None),
                        #[cfg(feature = "test-support")]
                        Route::Fixture { .. } => next_terminal::launch(None, None),
                    };
                    let view = cx.new(|cx| {
                        NextTerminal::new(
                            route.clone(),
                            launch,
                            Some(terminal),
                            self.font_size,
                            window,
                            cx,
                        )
                    });
                    next_terminal::register_document_route(self.spawn_host(cx), &view, window, cx);
                    Self::watch_next_terminal(view, window, cx)
                };
                slots.insert(terminal.id, slot);
            }
            if let Some(pane) = restore_panes(root, &mut slots) {
                if let Some(index) = existing {
                    self.tabs[index].pane = pane;
                } else {
                    self.tabs.push(Tab::from_foreign(tab_id, None, pane));
                }
            }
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

#[cfg(test)]
mod tests {
    use super::TerminalBlock;

    #[test]
    fn legacy_terminal_payload_restores_without_bare_route() {
        let block: TerminalBlock = serde_json::from_str(
            r#"{
            "id":"54c3ce95-db53-49ac-9c61-3c7882774b38",
            "generation":"e457596a-29c2-496a-add8-f753cdca7ef7"
        }"#,
        )
        .unwrap();
        assert_eq!(
            block.terminal.id.to_string(),
            "54c3ce95-db53-49ac-9c61-3c7882774b38"
        );
        assert!(block.bare.is_none());
    }
}
