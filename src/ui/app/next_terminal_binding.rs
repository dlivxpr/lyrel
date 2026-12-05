use super::*;

use crate::ui::next_terminal::{self, NextTerminal};
use lyrel_core::core::machine::workbench::{WorkbenchBlock, WorkbenchLayout, WorkbenchLayoutOp};
use lyrel_wire::terminal::Terminal;

const KIND: &str = "terminal-next";

impl LyrelApp {
    pub(super) fn open_next_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !next_terminal::enabled() || self.window_workspace(cx).is_some() {
            return false;
        }
        if !self.guard_local_spawn(window, cx) {
            return true;
        }
        let cwd = self.tabs.get(self.tabs.active_index()).and_then(|tab| {
            tab.pane
                .focused_or_first(window, cx)?
                .read(cx)
                .spawnable_cwd()
        });
        let group = self.spawn_group(cwd.as_deref(), cx);
        let launch = next_terminal::launch(
            cwd,
            cx.global::<Config>()
                .shell
                .as_ref()
                .map(|shell| (shell.program.clone(), shell.args.clone())),
        );
        let view = cx.new(|cx| {
            NextTerminal::new(
                next_terminal::local_route(),
                launch,
                None,
                self.font_size,
                cx,
            )
        });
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
        true
    }

    fn watch_next_terminal(
        &self,
        view: Entity<NextTerminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneSlot {
        let handle = view.read(cx).focus().clone();
        Self::watch_pane_focus(&handle, view.entity_id(), window, cx);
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
        if self.window_workspace(cx).is_some() {
            return;
        }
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
                    next_terminal::local_route(),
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
