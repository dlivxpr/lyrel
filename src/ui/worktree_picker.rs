//! Interactive modal for listing, switching to, and safely removing Git Worktrees.
//!
//! Uses `lyrel_foundation::core::worktree::{list, inspect_checkout, remove_confirmed_checkout}`
//! on the active `SharedHost` so dirty worktrees always confirm and record a recovery ref
//! under `refs/lyrel/trash/<name>`, and occupied tabs/panes are closed cleanly first.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::AnimationExt as _;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};
use lyrel_foundation::core::worktree::{CheckoutInspection, Listed};

#[derive(Clone, Debug)]
pub(crate) enum WorktreePickerAction {
    OpenWorktree(PathBuf),
    RequestRemove(usize),
    ConfirmRemove,
    CancelRemove,
    NewWorktree,
    Close,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingWorktreeRemoval {
    pub(crate) listed: Listed,
    pub(crate) inspection: CheckoutInspection,
    pub(crate) open_tab_count: usize,
}

/// Interactive state for the Worktree Manager / Picker modal.
pub(crate) struct WorktreePickerModal {
    repo_cwd: PathBuf,
    items: Vec<Listed>,
    open_cwds: Vec<PathBuf>,
    pending_remove: Option<PendingWorktreeRemoval>,
    busy: bool,
    error: Option<String>,
}

impl WorktreePickerModal {
    pub(crate) fn new(repo_cwd: PathBuf, items: Vec<Listed>, open_cwds: Vec<PathBuf>) -> Self {
        Self {
            repo_cwd,
            items,
            open_cwds,
            pending_remove: None,
            busy: false,
            error: None,
        }
    }

    pub(crate) fn repo_cwd(&self) -> &PathBuf {
        &self.repo_cwd
    }

    pub(crate) fn items(&self) -> &[Listed] {
        &self.items
    }

    pub(crate) fn pending_remove(&self) -> Option<&PendingWorktreeRemoval> {
        self.pending_remove.as_ref()
    }

    pub(crate) fn set_items(&mut self, items: Vec<Listed>, open_cwds: Vec<PathBuf>) {
        self.items = items;
        self.open_cwds = open_cwds;
        self.pending_remove = None;
        self.busy = false;
        self.error = None;
    }

    pub(crate) fn set_pending_remove(&mut self, pending: Option<PendingWorktreeRemoval>) {
        self.pending_remove = pending;
        self.busy = false;
        self.error = None;
    }

    pub(crate) fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    pub(crate) fn set_error(&mut self, err: Option<String>) {
        self.error = err;
        self.busy = false;
    }

    fn is_open(&self, path: &std::path::Path) -> bool {
        self.open_cwds.iter().any(|c| c.starts_with(path))
    }

    pub(crate) fn render(
        &self,
        window: &Window,
        cx: &App,
        on_action: impl Fn(WorktreePickerAction, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let theme = cx.theme();
        let on_action = Rc::new(on_action);
        let cb_backdrop = on_action.clone();
        let cb_close = on_action.clone();
        let cb_new = on_action.clone();

        let body: AnyElement = if let Some(pending) = &self.pending_remove {
            let cb_back = on_action.clone();
            let cb_confirm = on_action.clone();
            let branch_label = pending
                .listed
                .branch
                .as_deref()
                .unwrap_or("(detached HEAD)");
            let dirty = pending.inspection.dirty();
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .w_full()
                        .p_3()
                        .gap_1p5()
                        .rounded_md()
                        .bg(if dirty {
                            theme.danger.opacity(0.1)
                        } else {
                            theme.muted.opacity(0.45)
                        })
                        .border_1()
                        .border_color(if dirty {
                            theme.danger.opacity(0.5)
                        } else {
                            theme.border
                        })
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if dirty {
                                    theme.danger
                                } else {
                                    theme.foreground
                                })
                                .child(if dirty {
                                    format!("Discard uncommitted changes & remove {branch_label}?")
                                } else {
                                    format!("Remove worktree {branch_label}?")
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(pending.listed.path.display().to_string()),
                        )
                        .when(dirty, |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child("Uncommitted changes detected. A recovery snapshot will be saved under refs/lyrel/trash/ before removal."),
                            )
                        })
                        .when(pending.open_tab_count > 0, |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.warning)
                                    .child(format!(
                                        "{} open tab(s) inside this worktree will be closed before removal.",
                                        pending.open_tab_count
                                    )),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("wt-remove-back")
                                .ghost()
                                .small()
                                .disabled(self.busy)
                                .label("Back")
                                .on_click(move |_, window, cx| {
                                    cb_back(WorktreePickerAction::CancelRemove, window, cx);
                                }),
                        )
                        .child(
                            Button::new("wt-remove-confirm")
                                .danger()
                                .small()
                                .disabled(self.busy)
                                .label(if self.busy {
                                    "Removing…"
                                } else if dirty {
                                    "Snapshot & Remove"
                                } else {
                                    "Remove Worktree"
                                })
                                .on_click(move |_, window, cx| {
                                    cb_confirm(WorktreePickerAction::ConfirmRemove, window, cx);
                                }),
                        ),
                )
                .into_any_element()
        } else {
            let mut list = v_flex()
                .id("wt-picker-list")
                .w_full()
                .max_h(px(320.))
                .overflow_y_scroll()
                .gap_1();
            if self.items.is_empty() {
                list = list.child(
                    div()
                        .py_4()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No Git worktrees found for this repository."),
                );
            } else {
                for (ix, wt) in self.items.iter().enumerate() {
                    let open_path = wt.path.clone();
                    let cb_open = on_action.clone();
                    let cb_rm = on_action.clone();
                    let branch = wt
                        .branch
                        .as_deref()
                        .unwrap_or("(detached HEAD)")
                        .to_string();
                    let is_open = self.is_open(&wt.path);
                    let badge = if wt.main {
                        Some("main")
                    } else if wt.managed {
                        Some("lyrel")
                    } else {
                        None
                    };
                    list = list.child(
                        h_flex()
                            .id(("wt-picker-row", ix))
                            .w_full()
                            .px_2p5()
                            .py_2()
                            .gap_2()
                            .rounded_md()
                            .items_center()
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme.border.opacity(0.6))
                            .hover(|s| s.bg(theme.secondary))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                cb_open(
                                    WorktreePickerAction::OpenWorktree(open_path.clone()),
                                    window,
                                    cx,
                                );
                            })
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.foreground)
                                                    .truncate()
                                                    .child(branch),
                                            )
                                            .when_some(badge, |row, tag| {
                                                row.child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .text_xs()
                                                        .bg(theme.muted)
                                                        .text_color(theme.muted_foreground)
                                                        .child(tag),
                                                )
                                            })
                                            .when(is_open, |row| {
                                                row.child(
                                                    div()
                                                        .px_1()
                                                        .rounded_sm()
                                                        .text_xs()
                                                        .bg(theme.accent.opacity(0.18))
                                                        .text_color(theme.accent)
                                                        .child("open"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(wt.path.display().to_string()),
                                    ),
                            )
                            .when(!wt.main, |row| {
                                row.child(
                                    Button::new(("wt-picker-remove", ix))
                                        .ghost()
                                        .xsmall()
                                        .disabled(self.busy)
                                        .label("Remove")
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            cb_rm(
                                                WorktreePickerAction::RequestRemove(ix),
                                                window,
                                                cx,
                                            );
                                        }),
                                )
                            }),
                    );
                }
            }
            list.into_any_element()
        };

        div()
            .id("worktree-picker-backdrop")
            .absolute()
            .inset_0()
            .bg(theme.background.opacity(0.58))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                cb_backdrop(WorktreePickerAction::Close, window, cx);
            })
            .child({
                let card = v_flex()
                    .id("worktree-picker-modal")
                    .w(px(520.))
                    .max_w(px(580.))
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
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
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
                                            .child(SharedString::from("Manage Git Worktrees")),
                                    ),
                            )
                            .child(
                                Button::new("wt-picker-new")
                                    .primary()
                                    .xsmall()
                                    .disabled(self.busy)
                                    .label("+ New Worktree")
                                    .on_click(move |_, window, cx| {
                                        cb_new(WorktreePickerAction::NewWorktree, window, cx);
                                    }),
                            ),
                    )
                    .child(body)
                    .when_some(self.error.as_ref(), |col, err| {
                        col.child(div().text_xs().text_color(theme.danger).child(err.clone()))
                    })
                    .when(self.pending_remove.is_none(), |col| {
                        col.child(
                            h_flex().w_full().justify_end().child(
                                Button::new("wt-picker-close")
                                    .ghost()
                                    .small()
                                    .label("Close")
                                    .on_click(move |_, window, cx| {
                                        cb_close(WorktreePickerAction::Close, window, cx);
                                    }),
                            ),
                        )
                    });
                if crate::ui::motion::is_reduced(cx) {
                    card.into_any_element()
                } else {
                    let offset = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window);
                    card.with_animation(
                        "worktree-picker-enter",
                        crate::ui::motion::entrance(cx),
                        move |el, delta| el.opacity(delta).mt(offset * (1.0 - delta)),
                    )
                    .into_any_element()
                }
            })
            .into_any_element()
    }
}
