//! Interactive modal for creating a new Git Worktree (`lyrel_foundation::core::worktree`).
//!
//! Replaces the single-click random `wt/<codename>` shortcut with a full prompt:
//! - Choose base branch (prefilled from `worktree::defaults` + quick-select chips)
//! - Customize worktree folder name & new branch name (with live path preview)
//! - Select optional auto-launch CLI Agent (`CLIAgent`) or plain shell

use gpui_kit::AnimationExt as _;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, MouseButton, SharedString,
    Window, div, prelude::*, px,
};
use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_foundation::core::worktree::{WorktreeDefaults, WorktreeRequest};

const AGENT_CHOICES: [CLIAgent; 6] = [
    CLIAgent::OhMyPi,
    CLIAgent::Kimi,
    CLIAgent::Pi,
    CLIAgent::OpenCode,
    CLIAgent::Hermes,
    CLIAgent::Antigravity,
];

#[derive(Clone, Debug)]
pub(crate) enum WorktreePromptAction {
    SelectBase(String),
    SelectAgent(Option<CLIAgent>),
    Submit,
    Cancel,
}

/// Interactive state for the Create Worktree modal.
pub(crate) struct WorktreePromptModal {
    repo_cwd: PathBuf,
    worktrees_dir: PathBuf,
    base_branches: Vec<String>,
    name_input: Entity<InputState>,
    branch_input: Entity<InputState>,
    base_input: Entity<InputState>,
    selected_agent: Option<CLIAgent>,
    has_setup: bool,
    setup_hint: Option<&'static str>,
    busy: bool,
    error: Option<String>,
}

impl WorktreePromptModal {
    pub(crate) fn new<T: 'static>(
        repo_cwd: PathBuf,
        defaults: WorktreeDefaults,
        mut base_branches: Vec<String>,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> Self {
        if !defaults.base.is_empty() && !base_branches.iter().any(|b| b == &defaults.base) {
            base_branches.insert(0, defaults.base.clone());
        }
        base_branches.truncate(8);

        let default_name = defaults.name.clone();
        let default_branch = format!("wt/{}", defaults.name);
        let default_base = defaults.base.clone();

        let name_input = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder("worktree-name");
            inp.set_value(default_name, window, cx);
            inp
        });
        let branch_input = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder("wt/feature-branch");
            inp.set_value(default_branch, window, cx);
            inp
        });
        let base_input = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder("origin/main");
            inp.set_value(default_base, window, cx);
            inp
        });
        name_input.update(cx, |inp, cx| inp.focus(window, cx));

        Self {
            repo_cwd,
            worktrees_dir: defaults.dir,
            base_branches,
            name_input,
            branch_input,
            base_input,
            selected_agent: None,
            has_setup: defaults.has_setup,
            setup_hint: defaults.setup_hint,
            busy: false,
            error: None,
        }
    }

    pub(crate) fn repo_cwd(&self) -> &PathBuf {
        &self.repo_cwd
    }

    pub(crate) fn set_selected_agent(&mut self, agent: Option<CLIAgent>) {
        self.selected_agent = agent;
    }

    pub(crate) fn set_base(&mut self, base: String, window: &mut Window, cx: &mut App) {
        self.base_input
            .update(cx, |inp, cx| inp.set_value(base, window, cx));
    }

    pub(crate) fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    pub(crate) fn set_error(&mut self, err: Option<String>) {
        self.error = err;
        self.busy = false;
    }

    #[cfg(test)]
    pub(crate) fn name_input(&self) -> &Entity<InputState> {
        &self.name_input
    }

    #[cfg(test)]
    pub(crate) fn branch_input(&self) -> &Entity<InputState> {
        &self.branch_input
    }

    /// Validates user input and returns `(WorktreeRequest, Option<CLIAgent>)`.
    pub(crate) fn validate(&mut self, cx: &App) -> Option<(WorktreeRequest, Option<CLIAgent>)> {
        if self.busy {
            return None;
        }
        let name = self.name_input.read(cx).value().trim().to_string();
        let branch = self.branch_input.read(cx).value().trim().to_string();
        let base = self.base_input.read(cx).value().trim().to_string();

        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
            self.error = Some("Worktree name must be a single valid folder name.".into());
            return None;
        }
        if branch.is_empty() {
            self.error = Some("Branch name cannot be empty.".into());
            return None;
        }
        if base.is_empty() {
            self.error = Some("Base branch or commit cannot be empty.".into());
            return None;
        }
        self.error = None;
        Some((WorktreeRequest { name, branch, base }, self.selected_agent))
    }

    pub(crate) fn render(
        &self,
        window: &Window,
        cx: &App,
        on_action: impl Fn(WorktreePromptAction, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let theme = cx.theme();
        let on_action = Rc::new(on_action);
        let cur_name = self.name_input.read(cx).value().trim().to_string();
        let cur_base = self.base_input.read(cx).value().trim().to_string();
        let preview_path = if cur_name.is_empty() {
            self.worktrees_dir.display().to_string()
        } else {
            self.worktrees_dir.join(&cur_name).display().to_string()
        };

        let cb_backdrop = on_action.clone();
        let cb_cancel = on_action.clone();
        let cb_submit = on_action.clone();

        let mut base_chips = h_flex().flex_wrap().gap_1();
        for (ix, br) in self.base_branches.iter().enumerate() {
            let active = br == &cur_base;
            let br_val = br.clone();
            let cb = on_action.clone();
            base_chips = base_chips.child(
                div()
                    .id(("wt-base-chip", ix))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active { theme.accent } else { theme.border })
                    .bg(if active {
                        theme.accent.opacity(0.18)
                    } else {
                        theme.secondary.opacity(0.5)
                    })
                    .text_color(if active {
                        theme.accent
                    } else {
                        theme.muted_foreground
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(WorktreePromptAction::SelectBase(br_val.clone()), window, cx);
                    })
                    .child(br.clone()),
            );
        }

        let mut agent_chips = h_flex().flex_wrap().gap_1();
        {
            let active = self.selected_agent.is_none();
            let cb = on_action.clone();
            agent_chips = agent_chips.child(
                div()
                    .id("wt-agent-shell")
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active { theme.accent } else { theme.border })
                    .bg(if active {
                        theme.accent.opacity(0.18)
                    } else {
                        theme.secondary.opacity(0.5)
                    })
                    .text_color(if active {
                        theme.accent
                    } else {
                        theme.foreground
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(WorktreePromptAction::SelectAgent(None), window, cx);
                    })
                    .child("Shell"),
            );
        }
        for (ix, agent) in AGENT_CHOICES.iter().enumerate() {
            let active = self.selected_agent == Some(*agent);
            let ag = *agent;
            let cb = on_action.clone();
            agent_chips = agent_chips.child(
                div()
                    .id(("wt-agent-chip", ix))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active { theme.accent } else { theme.border })
                    .bg(if active {
                        theme.accent.opacity(0.18)
                    } else {
                        theme.secondary.opacity(0.5)
                    })
                    .text_color(if active {
                        theme.accent
                    } else {
                        theme.foreground
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(WorktreePromptAction::SelectAgent(Some(ag)), window, cx);
                    })
                    .child(agent.display_name()),
            );
        }

        let setup_note = if self.has_setup {
            Some("Repository .lyrel/setup hook detected.".to_string())
        } else {
            self.setup_hint.map(|hint| {
                format!("Tip: add .lyrel/setup (e.g. `{hint}`) to auto-bootstrap dependencies.")
            })
        };

        div()
            .id("worktree-prompt-backdrop")
            .absolute()
            .inset_0()
            .bg(theme.background.opacity(0.58))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                cb_backdrop(WorktreePromptAction::Cancel, window, cx);
            })
            .child({
                let card = v_flex()
                    .id("worktree-prompt-modal")
                    .w(px(480.))
                    .max_w(px(540.))
                    .p_4()
                    .gap_3()
                    .rounded_lg()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::empty()
                                    .path("icons/git-branch.svg")
                                    .size_4()
                                    .text_color(theme.accent),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(SharedString::from("New Git Worktree")),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Worktree Name"),
                            )
                            .child(Input::new(&self.name_input).small())
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Path: {preview_path}")),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("New Branch Name"),
                            )
                            .child(Input::new(&self.branch_input).small()),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Base Branch / Ref"),
                            )
                            .child(Input::new(&self.base_input).small())
                            .when(!self.base_branches.is_empty(), |col| col.child(base_chips)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Auto-launch in Worktree"),
                            )
                            .child(agent_chips),
                    )
                    .when_some(setup_note, |col, note| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                    })
                    .when_some(self.error.as_ref(), |col, err| {
                        col.child(div().text_xs().text_color(theme.danger).child(err.clone()))
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .pt_1()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("wt-prompt-cancel")
                                    .ghost()
                                    .small()
                                    .disabled(self.busy)
                                    .label("Cancel")
                                    .on_click(move |_, window, cx| {
                                        cb_cancel(WorktreePromptAction::Cancel, window, cx);
                                    }),
                            )
                            .child(
                                Button::new("wt-prompt-create")
                                    .primary()
                                    .small()
                                    .disabled(self.busy)
                                    .label(if self.busy {
                                        "Creating…"
                                    } else {
                                        "Create Worktree"
                                    })
                                    .on_click(move |_, window, cx| {
                                        cb_submit(WorktreePromptAction::Submit, window, cx);
                                    }),
                            ),
                    );
                if crate::ui::motion::is_reduced(cx) {
                    card.into_any_element()
                } else {
                    let offset = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window);
                    card.with_animation(
                        "worktree-prompt-enter",
                        crate::ui::motion::entrance(cx),
                        move |el, delta| el.opacity(delta).mt(offset * (1.0 - delta)),
                    )
                    .into_any_element()
                }
            })
            .into_any_element()
    }
}
