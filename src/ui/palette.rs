//! Fuzzy Command Palette & Quick Block Switcher (`lyrel_ui_base::fuzzy`).

use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteCommand {
    NewTerminal,
    SplitTerminalHorizontal,
    SplitTerminalVertical,
    ToggleFileTree,
    ToggleScm,
    ToggleSearch,
    ToggleBrowser,
    ToggleSftp,
    ToggleInsights,
    OpenSettings,
    OpenSshConnect,
    ToggleCaffeine,
    TriggerSafeMode,
    FocusBlock(lyrel_wire::workspace::BlockId),
}

#[derive(Clone, Debug)]
pub(crate) struct PaletteEntry {
    pub(crate) label: String,
    pub(crate) category: &'static str,
    pub(crate) command: PaletteCommand,
}

pub(crate) type PaletteActionHandler =
    Arc<dyn Fn(PaletteCommand, &mut Window, &mut App) + Send + Sync>;

/// Fuzzy Command Palette & Block Switcher overlay.
pub(crate) struct CommandPalette {
    query_input: Entity<InputState>,
    _query_sub: Subscription,
    entries: Vec<PaletteEntry>,
    filtered: Vec<usize>,
    selected: usize,
    on_select: Option<PaletteActionHandler>,
}

impl CommandPalette {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type a command or block name (Enter to run)...")
        });
        let query_sub =
            cx.subscribe_in(
                &query_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        let q = input.read(cx).value().to_string();
                        this.filter(&q, cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        this.execute_selected(window, cx);
                    }
                    _ => {}
                },
            );
        let mut palette = Self {
            query_input,
            _query_sub: query_sub,
            entries: Self::default_commands(),
            filtered: Vec::new(),
            selected: 0,
            on_select: None,
        };
        palette.refilter("");
        palette
    }

    pub(crate) fn default_commands() -> Vec<PaletteEntry> {
        vec![
            PaletteEntry {
                label: "New Terminal Block".into(),
                category: "Terminal",
                command: PaletteCommand::NewTerminal,
            },
            PaletteEntry {
                label: "Split Terminal Right".into(),
                category: "Terminal",
                command: PaletteCommand::SplitTerminalHorizontal,
            },
            PaletteEntry {
                label: "Split Terminal Down".into(),
                category: "Terminal",
                command: PaletteCommand::SplitTerminalVertical,
            },
            PaletteEntry {
                label: "Toggle File Tree".into(),
                category: "Workbench",
                command: PaletteCommand::ToggleFileTree,
            },
            PaletteEntry {
                label: "Toggle Git / Source Control".into(),
                category: "Workbench",
                command: PaletteCommand::ToggleScm,
            },
            PaletteEntry {
                label: "Toggle Global Search".into(),
                category: "Workbench",
                command: PaletteCommand::ToggleSearch,
            },
            PaletteEntry {
                label: "Open Side Panel Browser".into(),
                category: "Workbench",
                command: PaletteCommand::ToggleBrowser,
            },
            PaletteEntry {
                label: "Toggle SFTP Transfers".into(),
                category: "Workbench",
                command: PaletteCommand::ToggleSftp,
            },
            PaletteEntry {
                label: "Toggle Insights (GitHub / Skills / Usage)".into(),
                category: "Workbench",
                command: PaletteCommand::ToggleInsights,
            },
            PaletteEntry {
                label: "Open Settings Center".into(),
                category: "Preferences",
                command: PaletteCommand::OpenSettings,
            },
            PaletteEntry {
                label: "Open SSH Connection Manager".into(),
                category: "Remote",
                command: PaletteCommand::OpenSshConnect,
            },
            PaletteEntry {
                label: "Cycle Caffeine Keep-Awake Mode".into(),
                category: "System",
                command: PaletteCommand::ToggleCaffeine,
            },
            PaletteEntry {
                label: "Reset Shell Layout (Safe Mode Escape Hatch)".into(),
                category: "System",
                command: PaletteCommand::TriggerSafeMode,
            },
        ]
    }

    pub(crate) fn set_action_handler(&mut self, handler: PaletteActionHandler) {
        self.on_select = Some(handler);
    }

    pub(crate) fn set_open_blocks(
        &mut self,
        blocks: Vec<(lyrel_wire::workspace::BlockId, String, bool)>,
        cx: &mut Context<Self>,
    ) {
        self.entries = Self::default_commands();
        for (id, label, _) in blocks {
            self.entries.push(PaletteEntry {
                label: format!("Switch to: {label}"),
                category: "Block",
                command: PaletteCommand::FocusBlock(id),
            });
        }
        let q = self.query_input.read(cx).value().to_string();
        self.filter(&q, cx);
    }

    pub(crate) fn filter(&mut self, query: &str, cx: &mut Context<Self>) {
        self.refilter(query);
        cx.notify();
    }

    pub(crate) fn filtered_entries(&self) -> Vec<&PaletteEntry> {
        self.filtered
            .iter()
            .filter_map(|&idx| self.entries.get(idx))
            .collect()
    }

    pub(crate) fn execute_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(&idx) = self.filtered.get(self.selected) else {
            return false;
        };
        let Some(entry) = self.entries.get(idx) else {
            return false;
        };
        let cmd = entry.command.clone();
        if let Some(handler) = self.on_select.clone() {
            handler(cmd, window, cx);
            return true;
        }
        false
    }

    fn refilter(&mut self, query: &str) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            self.filtered = (0..self.entries.len()).collect();
            self.selected = 0;
            return;
        }
        let needle_lower = trimmed.to_ascii_lowercase();
        let mut scored: Vec<(i32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let label_score = lyrel_ui_base::fuzzy::fuzzy_score(trimmed, &entry.label);
                let hay = format!("{} {}", entry.category, entry.label);
                let base =
                    label_score.or_else(|| lyrel_ui_base::fuzzy::fuzzy_score(trimmed, &hay))?;
                let bonus = if entry.label.to_ascii_lowercase().contains(&needle_lower) {
                    200
                } else {
                    0
                };
                Some((base + bonus, idx))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        self.filtered = scored.into_iter().map(|(_, idx)| idx).collect();
        self.selected = 0;
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut rows = div().flex().flex_col().gap_0p5().p_1();
        for (pos, &idx) in self.filtered.iter().take(12).enumerate() {
            let entry = &self.entries[idx];
            let cmd = entry.command.clone();
            let active = pos == self.selected;
            rows = rows.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "palette-row-{pos}"
                    ))))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .bg(if active {
                        theme.primary
                    } else {
                        theme.secondary
                    })
                    .text_color(if active {
                        theme.primary_foreground
                    } else {
                        theme.foreground
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(handler) = this.on_select.clone() {
                                handler(cmd.clone(), window, cx);
                            }
                        }),
                    )
                    .child(entry.label.clone())
                    .child(
                        div()
                            .text_color(if active {
                                theme.primary_foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(entry.category),
                    ),
            );
        }

        div()
            .id("command-palette")
            .w(gpui_kit::px(480.0))
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(theme.ring)
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .p_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Input::new(&self.query_input)),
            )
            .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::sync::Mutex;

    #[gpui_kit::test]
    fn command_palette_fuzzy_matches_and_dispatches_commands(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let ran = Arc::new(Mutex::new(Vec::<PaletteCommand>::new()));
        let ran_ref = ran.clone();

        let (palette, cx) = cx.add_window_view(|window, cx| {
            let mut p = CommandPalette::new(window, cx);
            p.set_action_handler(Arc::new(move |cmd, _, _| {
                ran_ref.lock().unwrap().push(cmd);
            }));
            p
        });

        palette.update_in(cx, |this, window, cx| {
            this.filter("ssh", cx);
            let entries = this.filtered_entries();
            assert!(!entries.is_empty());
            assert_eq!(entries[0].command, PaletteCommand::OpenSshConnect);
            assert!(this.execute_selected(window, cx));
        });
        assert_eq!(*ran.lock().unwrap(), vec![PaletteCommand::OpenSshConnect]);
    }
}
