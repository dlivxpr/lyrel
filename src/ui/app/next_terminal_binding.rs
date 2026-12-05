use super::*;

use crate::ui::next_terminal::{self, NextTerminal, Route};
use anyhow::Context as _;
use lyrel_core::core::machine::workbench::{WorkbenchBlock, WorkbenchLayout, WorkbenchLayoutOp};
use lyrel_core::daemon::protocol::{NativeSshSpec, SshAuthMode, SshProxy};
use lyrel_wire::terminal::{Launch, ManagedSsh, SshHost, Terminal};

const KIND: &str = "terminal-next";

impl LyrelApp {
    pub(super) fn open_next_terminal(
        &mut self,
        cwd: Option<&std::path::Path>,
        requested_shell: Option<&ShellSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !next_terminal::enabled() {
            return false;
        }
        if !self.guard_local_spawn(window, cx) {
            return true;
        }
        let route = match self.window_workspace(cx) {
            None => Route::Local,
            Some(ws) => {
                let Some(route) = ws.spec.as_deref().and_then(managed_route) else {
                    return false;
                };
                route
            }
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
        self.insert_next_terminal(route, launch, cwd, window, cx);
        true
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
        self.insert_next_terminal(Route::Bare(host), launch, None, window, cx);
        true
    }

    fn insert_next_terminal(
        &mut self,
        route: Route,
        launch: anyhow::Result<Launch>,
        group_cwd: Option<&std::path::Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let group = self.spawn_group(group_cwd, cx);
        let view = cx.new(|cx| NextTerminal::new(route, launch, None, self.font_size, cx));
        let workspace = self.workspace;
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
        let insertion = self.new_tab_insert_at(cx);
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let tab = Tab::new(Pane::leaf(self.watch_next_terminal(view, window, cx)));
        group.seat(&tab);
        self.tabs.insert(insertion, tab);
        self.tabs.select(insertion);
        self.startup_error = None;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    fn watch_next_terminal(
        &self,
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
                    app.close_tab_with_mode(index, CloseConfirm::Retain, window, cx);
                }
            },
        )
        .detach();
        PaneSlot::Next(view)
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
            let view = cx.new(|cx| {
                NextTerminal::new(
                    route.clone(),
                    next_terminal::launch(None, None),
                    Some(terminal),
                    self.font_size,
                    cx,
                )
            });
            let slot = self.watch_next_terminal(view, window, cx);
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
    let host = ssh_host(spec)?;
    let runtime = std::env::var("LYREL_NEXT_MANAGED_RUNTIME")
        .unwrap_or_else(|_| "./.local/share/lyrel-next/lyrel-runtime".into());
    let state = std::env::var("LYREL_NEXT_MANAGED_STATE")
        .unwrap_or_else(|_| "./.local/share/lyrel-next/terminal".into());
    Some(Route::Managed(ManagedSsh {
        host,
        runtime,
        state,
    }))
}

fn ssh_host(spec: &NativeSshSpec) -> Option<SshHost> {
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
