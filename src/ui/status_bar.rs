//! 全局底部状态栏（设置入口、上下文胶囊、咖啡因、等宽时钟、通知中心浮层），与 main 1:1 对齐。

use chrono::Timelike as _;
use gpui_kit::AnimationExt as _;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, Context, FontWeight, MouseButton, Render, SharedString, Window, div,
    prelude::*, px, rems,
};
use lyrel_foundation::core::config::NotificationPosition;
use lyrel_ui_base::actions::ToggleSwitcher;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use lyrel_ui_base::notification_history::{self, Severity};

use crate::ui::caffeine::{CaffeineMode, CaffeineState};

pub(crate) struct Clock {
    text: SharedString,
}

impl Clock {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                let now = chrono::Local::now();
                let delay = 60_000
                    - u64::from(now.second()) * 1_000
                    - u64::from(now.nanosecond()) / 1_000_000;
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay.max(500)))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        let next: SharedString =
                            chrono::Local::now().format("%H:%M").to_string().into();
                        if this.text != next {
                            this.text = next;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            text: chrono::Local::now().format("%H:%M").to_string().into(),
        }
    }
}

impl Render for Clock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("status-clock")
            .test_support()
            .flex_none()
            .px_2()
            .text_xs()
            .font_features(crate::ui::theme::tabular_figures())
            .text_color(cx.theme().muted_foreground)
            .child(self.text.clone())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NotificationFilter {
    #[default]
    All,
    Unread,
}

pub(crate) struct StatusBarContext {
    pub(crate) host_label: String,
    pub(crate) is_remote: bool,
    pub(crate) cwd_display: Option<String>,
    pub(crate) active_doc_path: Option<String>,
    pub(crate) program_status_label: Option<String>,
    pub(crate) agents_working: bool,
    pub(crate) git_repo_name: Option<String>,
    pub(crate) git_repo_root: Option<std::path::PathBuf>,
    pub(crate) git_head_sha: Option<String>,
    pub(crate) git_branch: Option<String>,
    pub(crate) git_branches: Vec<String>,
    pub(crate) git_worktrees: Vec<(String, std::path::PathBuf)>,
    pub(crate) git_added: u32,
    pub(crate) git_removed: u32,
    pub(crate) notifications_open: bool,
    pub(crate) unread_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum StatusGitAction {
    OpenChanges,
    OpenFiles,
    CheckoutBranch(String),
    OpenWorktree(std::path::PathBuf),
    NewWorktree,
    ManageWorktrees,
    Fetch,
    CopyPath,
    CopyBranch(String),
    CopyRepo(String),
    CopyCommitSha(String),
    RevealRepoInExplorer(std::path::PathBuf),
}

fn context_pill(
    id: &'static str,
    cx: &App,
) -> impl gpui_kit::ParentElement + gpui_kit::IntoElement + gpui_kit::Styled + use<> {
    div()
        .id(id)
        .test_support()
        .flex_shrink_1()
        .min_w_0()
        .h(rems(1.5))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(rems(0.5))
        .rounded(rems(0.375))
        .bg(cx.theme().muted)
}

fn group_line_count(count: u32, sign: char) -> String {
    let mut label = format!("{sign}{count}");
    let start = sign.len_utf8();
    let mut end = label.len();
    while end > start + 3 {
        end -= 3;
        label.insert(end, ',');
    }
    label
}

pub(crate) fn render_status_bar<F1, F2, F3, F4>(
    ctx: StatusBarContext,
    clock: AnyElement,
    cx: &App,
    on_copy_path: F1,
    on_git_action: F2,
    on_cycle_caffeine: F3,
    on_toggle_notifications: F4,
) -> AnyElement
where
    F1: Fn(String, &mut Window, &mut App) + 'static,
    F2: Fn(StatusGitAction, &mut Window, &mut App) + 'static,
    F3: Fn(&mut Window, &mut App) + 'static,
    F4: Fn(&mut Window, &mut App) + 'static,
{
    let toolbar = cx.global::<Config>().toolbar;
    let theme = cx.theme();
    let foreground = theme.foreground;
    let muted = theme.muted_foreground;
    let added_ink = theme.success;
    let removed_ink = theme.danger;

    let has_git = toolbar.git && ctx.git_repo_name.is_some() && ctx.git_branch.is_some();
    let path = ctx.cwd_display.filter(|_| toolbar.path && !has_git);
    let on_copy_rc = std::rc::Rc::new(on_copy_path);

    let mut context = h_flex().flex_1().min_w_0().items_center().gap_1();

    if toolbar.host {
        let host_label = ctx.host_label;
        let is_remote = ctx.is_remote;
        let is_zh = current_language_code() == "zh-CN";
        let host_btn = if is_remote {
            Button::new("status-host")
                .ghost()
                .xsmall()
                .flex_shrink_1()
                .min_w(rems(1.5))
                .label(host_label.clone())
                .tooltip(host_label)
                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _w, _cx| {
                    menu.min_w(px(190.))
                        .item(
                            PopupMenuItem::new(t(L10nKey::HomeSwitchWorkspace)).on_click(
                                |_, window, cx| {
                                    window.dispatch_action(Box::new(ToggleSwitcher), cx);
                                },
                            ),
                        )
                        .item(
                            PopupMenuItem::new(if is_zh {
                                "配置 SSH 主机…"
                            } else {
                                "Configure SSH Hosts…"
                            })
                            .on_click(|_, _, cx| {
                                crate::ui::settings_window::open_or_focus(
                                    crate::ui::settings::SettingsSection::Ssh,
                                    cx,
                                );
                            }),
                        )
                })
                .into_any_element()
        } else {
            Button::new("status-host")
                .ghost()
                .xsmall()
                .flex_shrink_1()
                .min_w(rems(1.5))
                .label(host_label.clone())
                .tooltip(host_label)
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(ToggleSwitcher), cx);
                })
                .into_any_element()
        };
        let pill = context_pill("status-host-pill", cx)
            .max_w(rems(10.))
            .when(is_remote, |p| {
                p.child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.success),
                )
            })
            .child(host_btn);
        context = context.child(pill);
    }

    if toolbar.running
        && let Some(prog_label) = ctx.program_status_label.filter(|s| !s.trim().is_empty())
    {
        context = context.child(
            context_pill("status-program-pill", cx)
                .max_w(rems(14.))
                .child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.primary),
                )
                .child(
                    div()
                        .truncate()
                        .text_color(foreground)
                        .child(SharedString::from(prog_label)),
                ),
        );
    }

    if let Some(doc_path) = ctx.active_doc_path {
        let copied = doc_path.clone();
        let on_copy_doc = on_copy_rc.clone();
        context = context.child(
            context_pill("status-doc-path-pill", cx)
                .max_w(rems(24.))
                .child(
                    Button::new("status-doc-path")
                        .ghost()
                        .xsmall()
                        .flex_shrink_1()
                        .min_w(rems(1.5))
                        .label(doc_path.clone())
                        .tooltip(doc_path)
                        .accessibility_label(t(L10nKey::StatusCheckoutCopyPath))
                        .on_click(move |_, window, cx| {
                            on_copy_doc(copied.clone(), window, cx);
                        }),
                ),
        );
    } else if let Some(path_str) = path {
        let copied = path_str.clone();
        let on_copy_cwd = on_copy_rc.clone();
        context = context.child(
            context_pill("status-path-pill", cx).max_w(rems(26.)).child(
                Button::new("status-path")
                    .ghost()
                    .xsmall()
                    .flex_shrink_1()
                    .min_w(rems(1.5))
                    .label(path_str.clone())
                    .tooltip(path_str)
                    .accessibility_label(t(L10nKey::CmdCopyWorkingDirectory))
                    .on_click(move |_, window, cx| {
                        on_copy_cwd(copied.clone(), window, cx);
                    }),
            ),
        );
    } else if has_git && let (Some(repo_name), Some(branch)) = (ctx.git_repo_name, ctx.git_branch) {
        let label = format!("{repo_name} / {branch}");
        let on_git = std::rc::Rc::new(on_git_action);
        let on_git_menu = on_git.clone();
        let on_git_counts = on_git.clone();
        let repo_for_menu = repo_name.clone();
        let current_branch = branch.clone();
        let branches = ctx.git_branches;
        let worktrees = ctx.git_worktrees;
        context = context.child(
            context_pill("status-git-pill", cx).max_w(rems(22.)).child(
                Button::new("status-git-branch")
                    .ghost()
                    .xsmall()
                    .flex_shrink_1()
                    .min_w_0()
                    .icon(Icon::empty().path("icons/folder.svg").text_color(muted))
                    .accessibility_label(label.clone())
                    .tooltip(label)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .text_color(foreground)
                            .child(div().min_w_0().truncate().child(repo_name))
                            .child(div().flex_none().text_color(muted).child("/"))
                            .child(div().min_w_0().truncate().child(branch)),
                    )
                    .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, window, cx| {
                        menu = menu.min_w(px(210.)).label(repo_for_menu.clone());

                        // Submenu: current branch -> switch branch / fetch
                        let br_list = branches.clone();
                        let cur_br = current_branch.clone();
                        let cb_br = on_git_menu.clone();
                        menu = menu.submenu(
                            current_branch.clone(),
                            window,
                            cx,
                            move |mut sub, _w, _cx| {
                                sub = sub.label(t(L10nKey::StatusCheckoutBranchInPlace));
                                for br in &br_list {
                                    let is_cur = br == &cur_br;
                                    let br_name = br.clone();
                                    let cb = cb_br.clone();
                                    sub = sub.item(
                                        PopupMenuItem::new(br.clone()).checked(is_cur).on_click(
                                            move |_, w, cx| {
                                                if !is_cur {
                                                    cb(
                                                        StatusGitAction::CheckoutBranch(
                                                            br_name.clone(),
                                                        ),
                                                        w,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                    );
                                }
                                let cb_fetch = cb_br.clone();
                                sub.separator().item(
                                    PopupMenuItem::new(t(L10nKey::ScmFetch)).on_click(
                                        move |_, w, cx| cb_fetch(StatusGitAction::Fetch, w, cx),
                                    ),
                                )
                            },
                        );

                        let wt_list = worktrees.clone();
                        let cb_wt = on_git_menu.clone();
                        let is_zh_wt = current_language_code() == "zh-CN";
                        menu =
                            menu.separator().submenu(
                                t(L10nKey::ScmWorktrees),
                                window,
                                cx,
                                move |mut sub, _w, _cx| {
                                    let cb_new = cb_wt.clone();
                                    let cb_mgr = cb_wt.clone();
                                    sub = sub
                                        .item(
                                            PopupMenuItem::new(if is_zh_wt {
                                                "+ 新建工作树标签…"
                                            } else {
                                                "+ New Worktree Tab…"
                                            })
                                            .on_click(move |_, w, cx| {
                                                cb_new(StatusGitAction::NewWorktree, w, cx)
                                            }),
                                        )
                                        .item(
                                            PopupMenuItem::new(if is_zh_wt {
                                                "管理工作树…"
                                            } else {
                                                "Manage Worktrees…"
                                            })
                                            .on_click(move |_, w, cx| {
                                                cb_mgr(StatusGitAction::ManageWorktrees, w, cx)
                                            }),
                                        );
                                    if !wt_list.is_empty() {
                                        sub = sub.separator();
                                        for (wt_label, wt_path) in &wt_list {
                                            let p = wt_path.clone();
                                            let cb = cb_wt.clone();
                                            sub = sub.item(
                                                PopupMenuItem::new(wt_label.clone()).on_click(
                                                    move |_, w, cx| {
                                                        cb(
                                                            StatusGitAction::OpenWorktree(
                                                                p.clone(),
                                                            ),
                                                            w,
                                                            cx,
                                                        )
                                                    },
                                                ),
                                            );
                                        }
                                    }
                                    sub
                                },
                            );

                        // `查看文件` + `复制 >` submenu (exact main structure!)
                        let cb_files = on_git_menu.clone();
                        let cb_reveal = on_git_menu.clone();
                        let cb_copy = on_git_menu.clone();
                        let br_copy = current_branch.clone();
                        let repo_copy = repo_for_menu.clone();
                        let sha_copy = ctx.git_head_sha.clone();
                        let root_reveal = ctx.git_repo_root.clone();
                        let is_zh_git = current_language_code() == "zh-CN";
                        menu = menu.separator().item(
                            PopupMenuItem::new(t(L10nKey::StatusCheckoutViewFiles)).on_click(
                                move |_, w, cx| cb_files(StatusGitAction::OpenFiles, w, cx),
                            ),
                        );
                        if let Some(root_p) = root_reveal {
                            menu = menu.item(
                                PopupMenuItem::new(if is_zh_git {
                                    "在资源管理器中显示"
                                } else {
                                    "Reveal in Explorer"
                                })
                                .on_click(move |_, w, cx| {
                                    cb_reveal(
                                        StatusGitAction::RevealRepoInExplorer(root_p.clone()),
                                        w,
                                        cx,
                                    )
                                }),
                            );
                        }
                        menu.submenu(
                            t(L10nKey::StatusCheckoutCopy),
                            window,
                            cx,
                            move |mut sub, _w, _cx| {
                                let c1 = cb_copy.clone();
                                let c2 = cb_copy.clone();
                                let c3 = cb_copy.clone();
                                let c4 = cb_copy.clone();
                                let b = br_copy.clone();
                                let r = repo_copy.clone();
                                sub = sub
                                    .item(
                                        PopupMenuItem::new(t(L10nKey::StatusCheckoutCopyPath))
                                            .on_click(move |_, w, cx| {
                                                c1(StatusGitAction::CopyPath, w, cx)
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(t(L10nKey::StatusCheckoutCopyBranch))
                                            .on_click(move |_, w, cx| {
                                                c2(StatusGitAction::CopyBranch(b.clone()), w, cx)
                                            }),
                                    )
                                    .item(PopupMenuItem::new(r.clone()).on_click(
                                        move |_, w, cx| {
                                            c3(StatusGitAction::CopyRepo(r.clone()), w, cx)
                                        },
                                    ));
                                if let Some(sha) = sha_copy.clone() {
                                    sub = sub.item(PopupMenuItem::new("HEAD SHA").on_click(
                                        move |_, w, cx| {
                                            c4(StatusGitAction::CopyCommitSha(sha.clone()), w, cx)
                                        },
                                    ));
                                }
                                sub
                            },
                        )
                    }),
            ),
        );
        if ctx.git_added > 0 || ctx.git_removed > 0 {
            let added = group_line_count(ctx.git_added, '+');
            let removed = group_line_count(ctx.git_removed, '−');
            context = context.child(
                context_pill("status-git-counts-pill", cx)
                    .flex_none()
                    .child(
                        Button::new("status-git-counts")
                            .ghost()
                            .xsmall()
                            .flex_none()
                            .accessibility_label(format!("{added} {removed}"))
                            .tooltip(t(L10nKey::PanelScmTitle))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(div().text_color(added_ink).child(added))
                                    .child(div().text_color(removed_ink).child(removed)),
                            )
                            .on_click(move |_, window, cx| {
                                on_git_counts(StatusGitAction::OpenChanges, window, cx)
                            }),
                    ),
            );
        }
    }

    let caffeine_mode = cx
        .try_global::<CaffeineState>()
        .map_or(CaffeineMode::Off, |c| c.mode());
    let caffeine_held = cx
        .try_global::<CaffeineState>()
        .is_some_and(|c| c.is_held());
    let (sep_comma, sep_colon) = if current_language_code() == "zh-CN" {
        ("，", "：")
    } else {
        (", ", ": ")
    };
    let caffeine_tooltip = match caffeine_mode {
        CaffeineMode::Off => format!(
            "{}{sep_comma}{}{sep_colon}{}",
            t(L10nKey::StatusCaffeineTitle),
            t(L10nKey::StatusCaffeineModeOff),
            t(L10nKey::StatusCaffeineFooterOff),
        ),
        CaffeineMode::AlwaysOn => format!(
            "{}{sep_comma}{}{sep_colon}{}",
            t(L10nKey::StatusCaffeineTitle),
            t(L10nKey::StatusCaffeineModeAlwaysOn),
            t(L10nKey::StatusCaffeineFooterHolding),
        ),
        CaffeineMode::WhileAgentsWork => format!(
            "{}{sep_comma}{}{sep_colon}{}",
            t(L10nKey::StatusCaffeineTitle),
            t(L10nKey::StatusCaffeineModeWhileAgentsWork),
            t(L10nKey::StatusCaffeineFooterWaiting),
        ),
    };
    let caffeine_icon = if caffeine_held || caffeine_mode != CaffeineMode::Off {
        "icons/coffee-filled.svg"
    } else {
        "icons/coffee.svg"
    };

    let mut right = h_flex().flex_none().items_center().gap_2();
    if toolbar.caffeine {
        let on_caffeine = std::rc::Rc::new(on_cycle_caffeine);
        let c_mode = caffeine_mode;
        let c_held = caffeine_held;
        let c_err = cx
            .try_global::<CaffeineState>()
            .and_then(|c| c.last_error().map(ToOwned::to_owned));
        right = right.child(
            Button::new("status-caffeine")
                .ghost()
                .xsmall()
                .icon(
                    Icon::empty()
                        .path(caffeine_icon)
                        .text_color(if caffeine_held { theme.primary } else { muted }),
                )
                .accessibility_label(caffeine_tooltip.clone())
                .tooltip(caffeine_tooltip)
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _window, _cx| {
                    let cb1 = on_caffeine.clone();
                    let cb2 = on_caffeine.clone();
                    let cb3 = on_caffeine.clone();
                    let footer = if let Some(err) = c_err.as_deref() {
                        err.to_string()
                    } else if c_held {
                        t(L10nKey::StatusCaffeineFooterHolding).to_string()
                    } else if c_mode == CaffeineMode::WhileAgentsWork {
                        t(L10nKey::StatusCaffeineFooterWaiting).to_string()
                    } else {
                        t(L10nKey::StatusCaffeineFooterOff).to_string()
                    };
                    menu.min_w(px(210.))
                        .label(t(L10nKey::StatusCaffeineTitle))
                        .item(
                            PopupMenuItem::new(t(L10nKey::StatusCaffeineModeOff))
                                .checked(c_mode == CaffeineMode::Off)
                                .on_click(move |_, w, cx| {
                                    if cx.has_global::<CaffeineState>() {
                                        cx.global_mut::<CaffeineState>()
                                            .set_mode(CaffeineMode::Off, false);
                                    }
                                    cb1(w, cx);
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t(L10nKey::StatusCaffeineModeAlwaysOn))
                                .checked(c_mode == CaffeineMode::AlwaysOn)
                                .on_click(move |_, w, cx| {
                                    if cx.has_global::<CaffeineState>() {
                                        cx.global_mut::<CaffeineState>()
                                            .set_mode(CaffeineMode::AlwaysOn, true);
                                    }
                                    cb2(w, cx);
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t(L10nKey::StatusCaffeineModeWhileAgentsWork))
                                .checked(c_mode == CaffeineMode::WhileAgentsWork)
                                .on_click({
                                    let agents_working = ctx.agents_working;
                                    move |_, w, cx| {
                                        if cx.has_global::<CaffeineState>() {
                                            cx.global_mut::<CaffeineState>().set_mode(
                                                CaffeineMode::WhileAgentsWork,
                                                agents_working,
                                            );
                                        }
                                        cb3(w, cx);
                                    }
                                }),
                        )
                        .separator()
                        .label(footer)
                }),
        );
    }
    if toolbar.clock {
        right = right.child(clock);
    }
    if toolbar.notifications {
        let mut bell_btn = Button::new("status-notifications")
            .ghost()
            .xsmall()
            .icon(
                Icon::new(gpui_kit::component::IconName::Bell)
                    .size(px(14.))
                    .text_color(if ctx.unread_count > 0 || ctx.notifications_open {
                        foreground
                    } else {
                        muted
                    }),
            )
            .aria_expanded(ctx.notifications_open)
            .accessibility_label(t(L10nKey::ToolbarNotifications))
            .tooltip(t(L10nKey::ToolbarNotifications))
            .on_click(move |_, window, cx| on_toggle_notifications(window, cx));
        if ctx.unread_count > 0 {
            bell_btn = bell_btn.label(if ctx.unread_count > 99 {
                "99+".to_string()
            } else {
                ctx.unread_count.to_string()
            });
        }
        right = right.child(bell_btn);
    }

    h_flex()
        .id("workbench-status")
        .test_support()
        .flex_none()
        .w_full()
        .h(rems(lyrel_ui_base::display::GLOBAL_STATUS_BAR_HEIGHT_REM))
        .px(rems(0.75))
        .items_center()
        .gap_1()
        .border_t_1()
        .border_color(theme.border)
        .bg(crate::ui::theme::workspace_surface_color(cx))
        .text_xs()
        .text_color(muted)
        .when(toolbar.settings, |row| {
            row.child(
                Button::new("status-settings")
                    .ghost()
                    .xsmall()
                    .icon(Icon::empty().path("icons/settings/general.svg"))
                    .accessibility_label(t(L10nKey::CmdSettings))
                    .tooltip(t(L10nKey::CmdSettings))
                    .on_click(|_, _window, cx| {
                        crate::ui::settings_window::open_or_focus(
                            crate::ui::settings::SettingsSection::General,
                            cx,
                        );
                    }),
            )
        })
        .child(context)
        .child(right)
        .into_any_element()
}

pub(crate) fn render_notifications_popover<F1, F2, F3>(
    filter: NotificationFilter,
    window: &Window,
    cx: &App,
    on_filter: F1,
    on_mark_all_read: F2,
    on_clear: F3,
) -> AnyElement
where
    F1: Fn(NotificationFilter, &mut Window, &mut App) + 'static,
    F2: Fn(&mut Window, &mut App) + 'static,
    F3: Fn(&mut Window, &mut App) + 'static,
{
    let theme = cx.theme();
    let on_filter = std::rc::Rc::new(on_filter);
    let on_filter_all = on_filter.clone();
    let on_filter_unread = on_filter;

    let records: Vec<(String, Severity, bool)> = notification_history::history(cx)
        .read(cx)
        .records()
        .rev()
        .filter(|r| match filter {
            NotificationFilter::All => true,
            NotificationFilter::Unread => r.is_unread(),
        })
        .take(50)
        .map(|r| (r.message().to_string(), r.severity(), r.is_unread()))
        .collect();

    let pill = |id: &'static str, label: &'static str, active: bool| {
        div()
            .id(id)
            .px_2()
            .py_0p5()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .bg(if active {
                theme.muted
            } else {
                theme.transparent
            })
            .text_color(if active {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .child(label)
    };

    let mut body = v_flex()
        .id("notifications-popover-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_1p5()
        .mt_2();
    if records.is_empty() {
        body = body.child(
            div()
                .py_6()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(match filter {
                    NotificationFilter::All => t(L10nKey::NotificationEmpty),
                    NotificationFilter::Unread => t(L10nKey::NotificationNoUnread),
                }),
        );
    } else {
        for (idx, (msg, severity, unread)) in records.into_iter().enumerate() {
            let dot_color = match severity {
                Severity::Info => theme.info,
                Severity::Success => theme.success,
                Severity::Warning => theme.warning,
                Severity::Error => theme.danger,
            };
            let copy_msg = msg.clone();
            body = body.child(
                h_flex()
                    .id(SharedString::from(format!("notif-row-{idx}")))
                    .flex_none()
                    .w_full()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .gap_2()
                    .items_start()
                    .bg(if unread {
                        theme.muted.opacity(0.45)
                    } else {
                        theme.transparent
                    })
                    .child(
                        div()
                            .mt(px(5.))
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(dot_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(msg),
                    )
                    .child(
                        Button::new(("notif-copy", idx))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(gpui_kit::component::IconName::Copy).xsmall())
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                    copy_msg.clone(),
                                ));
                            }),
                    ),
            );
        }
    }

    div()
        .id("notifications-popover")
        .test_support()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .absolute()
        .right_3()
        .bottom_2()
        .w(px(480.))
        .max_h(px(420.))
        .rounded_xl()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_lg()
        .p_4()
        .flex()
        .flex_col()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(t(L10nKey::ToolbarNotifications)),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("notif-mark-all-read")
                                .ghost()
                                .xsmall()
                                .label(t(L10nKey::NotificationMarkAllRead))
                                .on_click(move |_, window, cx| on_mark_all_read(window, cx)),
                        )
                        .child(
                            Button::new("notif-clear-all")
                                .ghost()
                                .xsmall()
                                .label(t(L10nKey::NotificationClearHistory))
                                .on_click(move |_, window, cx| on_clear(window, cx)),
                        ),
                ),
        )
        .child(
            h_flex()
                .mt_2()
                .gap_1()
                .child(
                    pill(
                        "notif-filter-all",
                        t(L10nKey::NotificationFilterAll),
                        filter == NotificationFilter::All,
                    )
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        on_filter_all(NotificationFilter::All, window, cx);
                    }),
                )
                .child(
                    pill(
                        "notif-filter-unread",
                        t(L10nKey::NotificationUnread),
                        filter == NotificationFilter::Unread,
                    )
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        on_filter_unread(NotificationFilter::Unread, window, cx);
                    }),
                ),
        )
        .child(
            div()
                .mt_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(L10nKey::NotificationScope)),
        )
        .child(body)
        .map(|el| {
            if crate::ui::motion::is_reduced(cx) {
                el.into_any_element()
            } else {
                let offset = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window);
                el.with_animation(
                    "notifications-popover-enter",
                    crate::ui::motion::entrance(cx),
                    move |el, delta| el.opacity(delta).mt(offset * (1.0 - delta)),
                )
                .into_any_element()
            }
        })
        .into_any_element()
}

/// 6-position in-app floating notice toast matching `main`'s `notice.rs`,
/// honoring `Config::notification_position`.
pub(crate) fn render_in_app_notice(
    message: &str,
    generation: u64,
    exiting: bool,
    window: &Window,
    cx: &App,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let pos = cx
        .try_global::<Config>()
        .map_or(NotificationPosition::TopRight, |c| c.notification_position);

    let card = h_flex()
        .id("in-app-notice-toast")
        .items_center()
        .gap_2()
        .px_3()
        .py_1p5()
        .rounded_lg()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_md()
        .text_xs()
        .text_color(theme.foreground)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_dismiss(window, cx);
        })
        .child(SharedString::from(message.to_owned()));

    let animated_card: AnyElement = if crate::ui::motion::is_reduced(cx) {
        card.into_any_element()
    } else if exiting {
        let exit_anim = gpui_kit::Animation::new(crate::ui::motion::animation_duration_ms(
            crate::ui::motion::NOTICE_EXIT_MS,
            cx,
        ))
        .with_easing(gpui_kit::ease_out_quint());
        card.with_animation(
            ("in-app-notice-exit", generation),
            exit_anim,
            |el, delta| el.opacity((1.0 - delta).max(0.0)),
        )
        .into_any_element()
    } else {
        let offset = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window);
        let from_top = matches!(
            pos,
            NotificationPosition::TopLeft
                | NotificationPosition::TopCenter
                | NotificationPosition::TopRight
        );
        card.with_animation(
            ("in-app-notice-enter", generation),
            crate::ui::motion::entrance(cx),
            move |el, delta| {
                let shift = offset * (1.0 - delta);
                if from_top {
                    el.opacity(delta).mt(-shift)
                } else {
                    el.opacity(delta).mb(-shift)
                }
            },
        )
        .into_any_element()
    };

    let wrapper = div()
        .id("in-app-notice-layer")
        .absolute()
        .inset_0()
        .p_3()
        .flex();
    let positioned = match pos {
        NotificationPosition::TopLeft => wrapper.items_start().justify_start(),
        NotificationPosition::TopCenter => wrapper.items_start().justify_center(),
        NotificationPosition::TopRight => wrapper.items_start().justify_end(),
        NotificationPosition::BottomLeft => wrapper.items_end().justify_start(),
        NotificationPosition::BottomCenter => wrapper.items_end().justify_center(),
        NotificationPosition::BottomRight => wrapper.items_end().justify_end(),
    };
    positioned.child(animated_card).into_any_element()
}
