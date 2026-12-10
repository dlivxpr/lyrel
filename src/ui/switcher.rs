//! 工作区切换器双栏居中弹窗（搜索框 + 左栏工作区列表/右键菜单/1-9快捷键 + 右栏标签页预览[含分支/增删行数]
//! + Tab 跨栏切换 + 底栏行内 `+ 新工作区` 创建表单），与 main 1:1 对齐。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::AnimationExt as _;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton, Render,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use lyrel_ui_base::session::WorkspaceId;

#[derive(Clone, Debug)]
pub(crate) struct SwitcherWorkspaceEntry {
    pub(crate) id: WorkspaceId,
    pub(crate) name: String,
    pub(crate) host_label: String,
    pub(crate) path_label: String,
    pub(crate) age_label: String,
    pub(crate) is_current_window: bool,
    pub(crate) tabs: Vec<(String, bool)>,
    pub(crate) tab_subtitles: Vec<Option<String>>,
}

#[derive(Clone, Debug)]
pub(crate) enum SwitcherAction {
    Activate {
        workspace: WorkspaceId,
        tab_index: Option<usize>,
        new_window: bool,
    },
    NewWorkspace,
    CreateWorkspace {
        name: Option<String>,
        cwd: Option<PathBuf>,
    },
    RenameWorkspace {
        workspace: WorkspaceId,
        name: String,
    },
    CloseWorkspace(WorkspaceId),
    DeleteWorkspace(WorkspaceId),
    Close,
}

pub(crate) type SwitcherHandler = Arc<dyn Fn(SwitcherAction, &mut Window, &mut App) + Send + Sync>;

pub(crate) struct WorkspaceSwitcher {
    focus: FocusHandle,
    query_input: Entity<InputState>,
    _query_sub: Subscription,
    create_name_input: Entity<InputState>,
    create_cwd_input: Entity<InputState>,
    _create_name_sub: Subscription,
    _create_cwd_sub: Subscription,
    rename_input: Entity<InputState>,
    _rename_sub: Subscription,
    entries: Vec<SwitcherWorkspaceEntry>,
    filtered: Vec<usize>,
    selected: usize,
    focus_tabs_col: bool,
    selected_tab: usize,
    creating: bool,
    renaming_ws: Option<WorkspaceId>,
    on_action: Option<SwitcherHandler>,
}

impl WorkspaceSwitcher {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let is_zh = current_language_code() == "zh-CN";
        let query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::SearchWorkspacesAndMachines))
        });
        let query_sub =
            cx.subscribe_in(
                &query_input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Change => {
                        let q = input.read(cx).value().to_string();
                        this.refilter(&q);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. }
                        if !this.creating && this.renaming_ws.is_none() =>
                    {
                        this.activate_selected(false, window, cx);
                    }
                    _ => {}
                },
            );

        let create_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if is_zh {
                "工作区名称（留空自动生成）"
            } else {
                "Workspace name (optional)"
            })
        });
        let create_cwd_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if is_zh {
                "起始目录路径（留空继承当前目录）"
            } else {
                "Working directory (optional)"
            })
        });
        let create_name_sub =
            cx.subscribe_in(&create_name_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_create(window, cx);
                }
            });
        let create_cwd_sub =
            cx.subscribe_in(&create_cwd_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_create(window, cx);
                }
            });

        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let rename_sub =
            cx.subscribe_in(
                &rename_input,
                window,
                |this, inp, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        if let Some(ws_id) = this.renaming_ws.take() {
                            let val = inp.read(cx).value().trim().to_string();
                            if !val.is_empty() {
                                this.emit(
                                    SwitcherAction::RenameWorkspace {
                                        workspace: ws_id,
                                        name: val,
                                    },
                                    window,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        this.renaming_ws = None;
                        cx.notify();
                    }
                    _ => {}
                },
            );

        Self {
            focus: cx.focus_handle(),
            query_input,
            _query_sub: query_sub,
            create_name_input,
            create_cwd_input,
            _create_name_sub: create_name_sub,
            _create_cwd_sub: create_cwd_sub,
            rename_input,
            _rename_sub: rename_sub,
            entries: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            focus_tabs_col: false,
            selected_tab: 0,
            creating: false,
            renaming_ws: None,
            on_action: None,
        }
    }

    pub(crate) fn set_handler(&mut self, handler: SwitcherHandler) {
        self.on_action = Some(handler);
    }

    pub(crate) fn open_with(
        &mut self,
        entries: Vec<SwitcherWorkspaceEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.entries = entries;
        self.creating = false;
        self.renaming_ws = None;
        self.focus_tabs_col = false;
        self.selected_tab = 0;
        self.query_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.refilter("");
        cx.notify();
    }

    fn refilter(&mut self, query: &str) {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            self.filtered = (0..self.entries.len()).collect();
        } else {
            self.filtered = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.name.to_ascii_lowercase().contains(&q)
                        || e.host_label.to_ascii_lowercase().contains(&q)
                        || e.path_label.to_ascii_lowercase().contains(&q)
                        || e.tabs
                            .iter()
                            .any(|(label, _)| label.to_ascii_lowercase().contains(&q))
                })
                .map(|(i, _)| i)
                .collect();
        }
        self.selected = 0;
        self.selected_tab = 0;
        self.focus_tabs_col = false;
    }

    fn emit(&self, action: SwitcherAction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handler) = self.on_action.clone() {
            handler(action, window, cx);
        }
    }

    fn submit_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name_raw = self.create_name_input.read(cx).value().trim().to_string();
        let cwd_raw = self.create_cwd_input.read(cx).value().trim().to_string();
        self.creating = false;
        self.emit(
            SwitcherAction::CreateWorkspace {
                name: (!name_raw.is_empty()).then_some(name_raw),
                cwd: (!cwd_raw.is_empty()).then(|| PathBuf::from(cwd_raw)),
            },
            window,
            cx,
        );
    }

    fn start_rename_ws(
        &mut self,
        ws_id: WorkspaceId,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming_ws = Some(ws_id);
        self.rename_input.update(cx, |inp, cx| {
            inp.set_value(current_name, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    fn activate_selected(&mut self, new_window: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&idx) = self.filtered.get(self.selected)
            && let Some(entry) = self.entries.get(idx)
        {
            let ws = entry.id;
            let tab_index = if self.focus_tabs_col && !entry.tabs.is_empty() {
                Some(self.selected_tab.min(entry.tabs.len() - 1))
            } else {
                None
            };
            self.emit(
                SwitcherAction::Activate {
                    workspace: ws,
                    tab_index,
                    new_window,
                },
                window,
                cx,
            );
        }
    }
}

impl Focusable for WorkspaceSwitcher {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkspaceSwitcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let is_zh = current_language_code() == "zh-CN";
        let nav_hint = if is_zh { "导航" } else { "Navigate" };
        let hover_bg: gpui_kit::Hsla = cx
            .try_global::<lyrel_ui_base::presets::Surfaces>()
            .map(|s| gpui_kit::rgb(s.window.hover).into())
            .unwrap_or_else(|| theme.muted.opacity(0.6));
        let selected_bg = theme.sidebar_accent;

        let mut left_list = v_flex()
            .id("switcher-ws-list")
            .flex_1()
            .min_h_0()
            .gap_1()
            .p_2()
            .overflow_y_scroll();

        if self.filtered.is_empty() {
            left_list = left_list.child(
                div()
                    .flex_none()
                    .p_4()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t(L10nKey::SwitcherNoMatch)),
            );
        } else {
            for (pos, &idx) in self.filtered.iter().enumerate() {
                let entry = &self.entries[idx];
                let ws_id = entry.id;
                let ws_name_for_menu = entry.name.clone();
                let is_current = entry.is_current_window;
                let active = pos == self.selected;
                let active_alpha = gpui_kit::base::transition(
                    format!("switcher-ws-active:{pos}"),
                    if active { 1.0_f32 } else { 0.0_f32 },
                    crate::ui::motion::transition(crate::ui::motion::GLIDE_MS, cx),
                    window,
                    cx,
                )
                .clamp(0.0, 1.0);
                let is_renaming = self.renaming_ws == Some(ws_id);
                let initial = entry
                    .name
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map(|c| c.to_ascii_uppercase().to_string())
                    .unwrap_or_else(|| "L".into());
                let tab_count_str = entry.tabs.len().to_string();
                let tab_count_label = lyrel_ui_base::i18n::t_plural(
                    L10nKey::SwitcherTabCount,
                    entry.tabs.len(),
                    &[("n", tab_count_str.as_str())],
                );
                let weak = cx.entity().downgrade();

                left_list = left_list.child(
                    h_flex()
                        .id(SharedString::from(format!("switcher-ws-{pos}")))
                        .flex_none()
                        .w_full()
                        .px_2p5()
                        .py_2()
                        .rounded_lg()
                        .gap_2p5()
                        .items_center()
                        .cursor_pointer()
                        .bg(if active_alpha > 0.005 {
                            selected_bg.opacity(selected_bg.a * active_alpha)
                        } else {
                            theme.transparent
                        })
                        .hover(move |s| s.bg(if active { selected_bg } else { hover_bg }))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.selected != pos {
                                this.selected = pos;
                                this.selected_tab = 0;
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(
                                move |this, event: &gpui_kit::MouseDownEvent, window, cx| {
                                    if this.renaming_ws == Some(ws_id) {
                                        return;
                                    }
                                    this.emit(
                                        SwitcherAction::Activate {
                                            workspace: ws_id,
                                            tab_index: None,
                                            new_window: event.modifiers.control
                                                || event.modifiers.platform,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                        .context_menu(move |mut menu, _w, _cx| {
                            let w1 = weak.clone();
                            let w2 = weak.clone();
                            let w3 = weak.clone();
                            let w4 = weak.clone();
                            let cur_name = ws_name_for_menu.clone();
                            menu = menu
                                .item(
                                    PopupMenuItem::new(t(L10nKey::SwitcherHintNewWindow)).on_click(
                                        move |_, window, cx| {
                                            let _ = w1.update(cx, |this, cx| {
                                                this.emit(
                                                    SwitcherAction::Activate {
                                                        workspace: ws_id,
                                                        tab_index: None,
                                                        new_window: true,
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .item(
                                    PopupMenuItem::new(if is_zh {
                                        "重命名工作区…"
                                    } else {
                                        "Rename Workspace…"
                                    })
                                    .on_click(
                                        move |_, window, cx| {
                                            let _ = w2.update(cx, |this, cx| {
                                                this.start_rename_ws(
                                                    ws_id,
                                                    cur_name.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                );
                            if !is_current {
                                menu =
                                    menu.separator()
                                        .item(
                                            PopupMenuItem::new(if is_zh {
                                                "关闭工作区窗口"
                                            } else {
                                                "Close Workspace Window"
                                            })
                                            .on_click(move |_, window, cx| {
                                                let _ = w3.update(cx, |this, cx| {
                                                    this.emit(
                                                        SwitcherAction::CloseWorkspace(ws_id),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        )
                                        .item(
                                            PopupMenuItem::new(if is_zh {
                                                "删除工作区记录"
                                            } else {
                                                "Delete Workspace"
                                            })
                                            .on_click(move |_, window, cx| {
                                                let _ = w4.update(cx, |this, cx| {
                                                    this.emit(
                                                        SwitcherAction::DeleteWorkspace(ws_id),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        );
                            }
                            menu
                        })
                        .occlude(true)
                        .child(
                            div()
                                .flex_none()
                                .size(px(28.))
                                .rounded_full()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border.opacity(0.6))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(initial),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_1p5()
                                                .items_center()
                                                .child(if is_renaming {
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .child(
                                                            Input::new(&self.rename_input).xsmall(),
                                                        )
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.foreground)
                                                        .child(entry.name.clone())
                                                        .into_any_element()
                                                })
                                                .when(pos < 9 && !is_renaming, |h| {
                                                    h.child(
                                                        div()
                                                            .flex_none()
                                                            .px_1()
                                                            .rounded_sm()
                                                            .bg(theme.muted.opacity(0.6))
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child((pos + 1).to_string()),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(tab_count_label),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .gap_2()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(div().flex_1().min_w_0().truncate().child(format!(
                                            "{} · {} · {}",
                                            entry.host_label, entry.path_label, entry.age_label
                                        )))
                                        .when(entry.is_current_window, |r| {
                                            r.child(
                                                div()
                                                    .flex_none()
                                                    .child(t(L10nKey::SwitcherThisWindow)),
                                            )
                                        }),
                                ),
                        ),
                );
            }
        }

        let mut right_pane = v_flex()
            .id("switcher-tabs-pane")
            .flex_1()
            .min_w_0()
            .h_full()
            .p_3()
            .gap_1p5()
            .overflow_y_scroll();
        if let Some(&idx) = self.filtered.get(self.selected)
            && let Some(entry) = self.entries.get(idx)
        {
            let ws_id = entry.id;
            right_pane = right_pane.child(
                h_flex()
                    .flex_none()
                    .w_full()
                    .pb_1()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(entry.name.clone()),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child({
                        let n = entry.tabs.len().to_string();
                        lyrel_ui_base::i18n::t_plural(
                            L10nKey::SwitcherTabCount,
                            entry.tabs.len(),
                            &[("n", n.as_str())],
                        )
                    })),
            );
            for (t_idx, (label, is_active_tab)) in entry.tabs.iter().enumerate() {
                let tab_focused = self.focus_tabs_col && self.selected_tab == t_idx;
                let sub = entry
                    .tab_subtitles
                    .get(t_idx)
                    .and_then(|s| s.clone())
                    .filter(|s| !s.is_empty());
                right_pane = right_pane.child(
                    h_flex()
                        .id(SharedString::from(format!("switcher-tab-{t_idx}")))
                        .flex_none()
                        .w_full()
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .bg(if tab_focused {
                            selected_bg
                        } else {
                            theme.transparent
                        })
                        .hover(move |s| s.bg(if tab_focused { selected_bg } else { hover_bg }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.emit(
                                    SwitcherAction::Activate {
                                        workspace: ws_id,
                                        tab_index: Some(t_idx),
                                        new_window: false,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(22.))
                                        .rounded_full()
                                        .bg(theme.muted.opacity(0.75))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::empty()
                                                .path("icons/terminal.svg")
                                                .size(px(12.))
                                                .text_color(theme.muted_foreground),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .w_full()
                                                .truncate()
                                                .text_sm()
                                                .text_color(theme.foreground)
                                                .child(label.clone()),
                                        )
                                        .when_some(sub, |col, subtitle| {
                                            col.child(
                                                div()
                                                    .w_full()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(subtitle),
                                            )
                                        }),
                                ),
                        )
                        .when(*is_active_tab, |r| {
                            r.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(t(L10nKey::SwitcherActiveTab)),
                            )
                        }),
                );
            }
        }

        let kbd = |label: &'static str| {
            div()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(theme.muted.opacity(0.65))
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
        };

        let footer: gpui_kit::AnyElement = if self.creating {
            h_flex()
                .id("switcher-create-bar")
                .w_full()
                .px_3()
                .py_2()
                .gap_2()
                .items_center()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .w(px(190.))
                        .child(Input::new(&self.create_name_input).xsmall()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.create_cwd_input).xsmall()),
                )
                .child(
                    Button::new("switcher-create-cancel")
                        .ghost()
                        .xsmall()
                        .label(t(L10nKey::Cancel))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.creating = false;
                            this.query_input.update(cx, |inp, cx| inp.focus(window, cx));
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("switcher-create-submit")
                        .primary()
                        .xsmall()
                        .label(t(L10nKey::AppMenuNewWorkspace))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_create(window, cx);
                        })),
                )
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .px_3()
                .py_2()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    h_flex()
                        .id("switcher-new-workspace")
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .items_center()
                        .cursor_pointer()
                        .hover({
                            let hover_fg = theme.foreground;
                            move |s| s.bg(hover_bg).text_color(hover_fg)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                                if ev.modifiers.shift {
                                    this.emit(SwitcherAction::NewWorkspace, window, cx);
                                } else {
                                    this.creating = true;
                                    this.create_name_input.update(cx, |inp, cx| {
                                        inp.set_value("", window, cx);
                                        inp.focus(window, cx);
                                    });
                                    this.create_cwd_input.update(cx, |inp, cx| {
                                        inp.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }
                            }),
                        )
                        .child("+")
                        .child(t(L10nKey::AppMenuNewWorkspace)),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(h_flex().gap_1().child(kbd("1-9")).child(if is_zh {
                            "直达"
                        } else {
                            "Jump"
                        }))
                        .child(h_flex().gap_1().child(kbd("⇥")).child(if is_zh {
                            "标签栏"
                        } else {
                            "Tabs"
                        }))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(kbd("↑"))
                                .child(kbd("↓"))
                                .child(nav_hint),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(kbd("↵"))
                                .child(t(L10nKey::SwitcherHintOpen)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(kbd("Ctrl"))
                                .child(kbd("↵"))
                                .child(t(L10nKey::SwitcherHintNewWindow)),
                        ),
                )
                .into_any_element()
        };

        div()
            .id("workspace-switcher-backdrop")
            .test_support()
            .key_context("Switcher")
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .bg(gpui_kit::black().opacity(0.16))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(96.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.emit(SwitcherAction::Close, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &lyrel_ui_base::actions::SwitcherAcross, _, cx| {
                    this.focus_tabs_col = !this.focus_tabs_col;
                    this.selected_tab = 0;
                    cx.notify();
                }),
            )
            .on_action(cx.listener(
                |this, _: &lyrel_ui_base::actions::SwitcherAcrossBack, _, cx| {
                    this.focus_tabs_col = !this.focus_tabs_col;
                    this.selected_tab = 0;
                    cx.notify();
                },
            ))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let ctrl_jk = cx
                    .try_global::<lyrel_ui_base::config::Config>()
                    .is_some_and(|c| c.picker_ctrl_jk_navigation);
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    if this.creating {
                        this.creating = false;
                        this.query_input.update(cx, |inp, cx| inp.focus(window, cx));
                        cx.notify();
                    } else if this.renaming_ws.is_some() {
                        this.renaming_ws = None;
                        this.query_input.update(cx, |inp, cx| inp.focus(window, cx));
                        cx.notify();
                    } else {
                        this.emit(SwitcherAction::Close, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                if this.creating || this.renaming_ws.is_some() {
                    return;
                }

                // 1..9 quick workspace jump when search query is empty or Ctrl/Cmd is held.
                if key.len() == 1
                    && let Some(digit) = key.chars().next().and_then(|c| c.to_digit(10))
                    && (1..=9).contains(&digit)
                {
                    let q_empty = this.query_input.read(cx).value().trim().is_empty();
                    let has_mod =
                        event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
                    if q_empty || has_mod {
                        let target_pos = (digit as usize) - 1;
                        if let Some(&idx) = this.filtered.get(target_pos)
                            && let Some(entry) = this.entries.get(idx)
                        {
                            let ws = entry.id;
                            this.emit(
                                SwitcherAction::Activate {
                                    workspace: ws,
                                    tab_index: None,
                                    new_window: false,
                                },
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                        return;
                    }
                }

                let step_selection = |this: &mut Self, down: bool| {
                    if this.focus_tabs_col {
                        if let Some(&idx) = this.filtered.get(this.selected)
                            && let Some(entry) = this.entries.get(idx)
                            && !entry.tabs.is_empty()
                        {
                            let n = entry.tabs.len();
                            this.selected_tab = if down {
                                (this.selected_tab + 1) % n
                            } else {
                                (this.selected_tab + n - 1) % n
                            };
                        }
                    } else if !this.filtered.is_empty() {
                        let n = this.filtered.len();
                        this.selected = if down {
                            (this.selected + 1) % n
                        } else {
                            (this.selected + n - 1) % n
                        };
                        this.selected_tab = 0;
                    }
                };

                match key {
                    "tab" => {
                        this.focus_tabs_col = !this.focus_tabs_col;
                        this.selected_tab = 0;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "down" => {
                        step_selection(this, true);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" => {
                        step_selection(this, false);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "j" if ctrl_jk && event.keystroke.modifiers.control => {
                        step_selection(this, true);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "k" if ctrl_jk && event.keystroke.modifiers.control => {
                        step_selection(this, false);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        let new_win =
                            event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
                        this.activate_selected(new_win, window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child({
                let card = div()
                    .id("workspace-switcher-modal")
                    .occlude()
                    .w(px(760.))
                    .h(px(460.))
                    .rounded_xl()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .gap_2()
                            .items_center()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                Icon::empty()
                                    .path("icons/search.svg")
                                    .size(px(15.))
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.query_input).appearance(false)),
                            )
                            .child(kbd("esc")),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                div()
                                    .w(px(340.))
                                    .h_full()
                                    .border_r_1()
                                    .border_color(theme.border)
                                    .flex()
                                    .flex_col()
                                    .child(left_list),
                            )
                            .child(right_pane),
                    )
                    .child(footer);
                if crate::ui::motion::is_reduced(cx) {
                    card.into_any_element()
                } else {
                    let offset = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window);
                    card.with_animation(
                        "workspace-switcher-enter",
                        crate::ui::motion::entrance(cx),
                        move |el, delta| el.opacity(delta).mt(-offset * (1.0 - delta)),
                    )
                    .into_any_element()
                }
            })
    }
}
