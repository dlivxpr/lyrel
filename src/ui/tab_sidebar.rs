//! 左侧标签侧栏与顶部标签条（工作区切换芯片、自动 Git 仓库分组、圆形图标徽章、
//! 行内重命名、悬停详情卡、状态点、完整右键上下文菜单与边界拖拽调宽），与 main 1:1 对齐。

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
    rems,
};
use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_foundation::core::machine::TabId;
use lyrel_ui_base::actions::{
    CloseActiveTab, CloseOtherTabs, CloseTabsToTheRight, CopyWorkingDirectory, RenameTab,
    SplitDown, SplitRight, ToggleSwitcher,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use lyrel_wire::terminal::{TerminalProgress, TerminalProgressState};

pub(crate) const MIN_SIDEBAR_WIDTH: f32 = 180.;
pub(crate) const DEFAULT_SIDEBAR_WIDTH: f32 = 220.;
pub(crate) const RESIZE_HANDLE_WIDTH: f32 = 8.;
#[allow(dead_code)]
pub(crate) const TOP_STRIP_HEIGHT: f32 = 34.;
const ROW_HEIGHT: f32 = 30.;
const AVATAR_SIZE: f32 = 20.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabStatusKind {
    Working,
    Waiting,
    Done,
    Error,
}

#[derive(Clone, Debug)]
pub(crate) struct SidebarTabItem {
    pub(crate) id: TabId,
    pub(crate) index: usize,
    pub(crate) label: String,
    pub(crate) full_title: String,
    pub(crate) cwd: String,
    pub(crate) active: bool,
    pub(crate) muted: bool,
    pub(crate) unread: bool,
    pub(crate) zoomed: bool,
    pub(crate) hibernated: bool,
    pub(crate) pane_count: usize,
    pub(crate) progress: Option<u8>,
    pub(crate) progress_state: Option<TerminalProgress>,
    pub(crate) status: Option<TabStatusKind>,
    pub(crate) agent: Option<CLIAgent>,
    pub(crate) badge_hint: Option<u8>,
    pub(crate) repo_name: Option<String>,
    pub(crate) git_branch: Option<String>,
    pub(crate) git_added: u32,
    pub(crate) git_removed: u32,
}

#[derive(Clone, Debug)]
pub(crate) enum TabContextCommand {
    Select(usize),
    Close(usize),
    Rename(usize),
    ToggleMute(usize),
    ToggleUnread(usize),
    ToggleHibernate(usize),
    SplitRight(usize),
    SplitDown(usize),
    CopyWorkingDir(usize),
    CloseOthers(usize),
    CloseBelow(usize),
    MoveToNewWindow(usize),
    MoveLeft(usize),
    MoveRight(usize),
    NewWorktreeTab(usize),
    NewTab,
    OpenDiff(usize),
    ToggleGroupFold(String),
}

pub(crate) fn short_path_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Terminal".into();
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from);
    let abbreviated = lyrel_ui_base::path_display::abbreviate_home(trimmed, home.as_deref());
    let path = abbreviated.as_ref();
    let sep = if path.contains('\\') && !path.starts_with('~') {
        '\\'
    } else {
        '/'
    };
    let normalized = path.replace('\\', "/");
    let (prefix, rest) = if let Some(r) = normalized.strip_prefix("~/") {
        ("~", r)
    } else if normalized == "~" {
        return "~".into();
    } else if let Some(r) = normalized.strip_prefix('/') {
        ("", r)
    } else {
        ("", normalized.as_str())
    };
    let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return if prefix.is_empty() {
            normalized
        } else {
            prefix.into()
        };
    }
    let full_formatted = if prefix == "~" {
        format!("~/{}", segments.join("/"))
    } else {
        segments.join(&sep.to_string())
    };
    if segments.len() > 2 && full_formatted.chars().count() > 28 {
        let leaf = segments[segments.len() - 1];
        if prefix == "~" {
            format!("~/…/{leaf}")
        } else {
            format!("…{sep}{leaf}")
        }
    } else {
        full_formatted
    }
}

/// Normalizes default OS shell executable OSC titles (e.g. Windows PowerShell's
/// `C:\Program Files\WindowsApps\Microsoft.PowerShell_...\pwsh.exe` or `cmd.exe`)
/// so tabs and Parked Deck cards display readable titles matching `main`.
pub(crate) fn clean_shell_title(raw_title: &str, fallback_cwd: &str) -> String {
    let trimmed = raw_title.trim();
    if trimmed.is_empty() || trimmed == "Terminal" {
        return if fallback_cwd.is_empty() {
            "Terminal".into()
        } else {
            fallback_cwd.to_owned()
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_win_shell_path = (lower.contains(":\\") || lower.starts_with("\\\\"))
        && (lower.ends_with("\\pwsh.exe")
            || lower.ends_with("\\powershell.exe")
            || lower.ends_with("\\cmd.exe")
            || lower.ends_with("\\wsl.exe")
            || lower.ends_with("\\bash.exe")
            || lower.ends_with("\\conhost.exe"));
    if is_win_shell_path {
        if !fallback_cwd.is_empty() {
            return fallback_cwd.to_owned();
        }
        if let Some(stem) = std::path::Path::new(trimmed)
            .file_stem()
            .and_then(|s| s.to_str())
        {
            return stem.to_owned();
        }
    }
    trimmed.to_owned()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tab_sidebar<F, R>(
    width: f32,
    workspace_name: &str,
    tabs: &[SidebarTabItem],
    folded_groups: &std::collections::BTreeSet<String>,
    renaming: Option<(TabId, Entity<gpui_kit::component::input::InputState>)>,
    cx: &App,
    on_command: F,
    on_resize_start: R,
) -> AnyElement
where
    F: Fn(TabContextCommand, &mut Window, &mut App) + 'static,
    R: Fn(f32, &mut Window, &mut App) + 'static,
{
    let theme = cx.theme();
    let surface = crate::ui::theme::rail_surface_color(cx);
    let hover_bg: gpui_kit::Hsla = cx
        .try_global::<lyrel_ui_base::presets::Surfaces>()
        .map(|s| gpui_kit::rgb(s.rail.hover).into())
        .unwrap_or_else(|| theme.muted.opacity(0.6));
    let selected_bg: gpui_kit::Hsla = cx
        .try_global::<lyrel_ui_base::presets::Surfaces>()
        .map(|s| gpui_kit::rgb(s.rail.selected).into())
        .unwrap_or(theme.sidebar_accent);
    let auto_group = cx
        .try_global::<Config>()
        .is_none_or(|cfg| cfg.sidebar_auto_grouping);
    let total_tabs = tabs.len();
    let on_command = Rc::new(on_command);

    // 1. 顶部工作区切换芯片（对齐 main `tab_sidebar::workspace_head`：`px_3 pt_1 pb_4`）
    let initial = workspace_name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "L".into());
    let switcher_chip = h_flex()
        .id("rail-workspace-head")
        .role(gpui_kit::Role::Button)
        .aria_label(t(L10nKey::HomeSwitchWorkspace))
        .test_support()
        .w_full()
        .h(rems(1.75))
        .px(px(6.))
        .gap_2()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(ToggleSwitcher), cx);
        })
        .child(
            div()
                .flex_none()
                .size(px(18.))
                .rounded_full()
                .bg(theme.muted)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(initial),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(SharedString::from(workspace_name.to_owned())),
        )
        .child(
            Icon::empty()
                .path("icons/chevrons-up-down.svg")
                .size(px(12.))
                .text_color(theme.muted_foreground),
        );

    let workspace_head = v_flex()
        .w_full()
        .flex_none()
        .px_3()
        .pt_1()
        .pb_4()
        .child(switcher_chip);

    // 2. 分组（按 Git 仓库自动分组，与 main 一致）
    let mut grouped: BTreeMap<Option<String>, Vec<&SidebarTabItem>> = BTreeMap::new();
    for tab in tabs {
        let key = if auto_group {
            tab.repo_name.clone()
        } else {
            None
        };
        grouped.entry(key).or_default().push(tab);
    }
    // Named repo groups first, ungrouped (`None`) last — matching main.
    let mut sections: Vec<(Option<String>, Vec<&SidebarTabItem>)> = Vec::new();
    for (k, v) in grouped.iter() {
        if k.is_some() {
            sections.push((k.clone(), v.clone()));
        }
    }
    if let Some(ungrouped) = grouped.get(&None) {
        sections.push((None, ungrouped.clone()));
    }

    let mut list = v_flex()
        .id("tab-sidebar-list")
        .role(gpui_kit::Role::TabList)
        .aria_label(t(L10nKey::SidebarNavigation))
        .test_support()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .px_3()
        .pb(px(20.))
        .gap(px(10.));

    for (sec_idx, (group_name, group_tabs)) in sections.into_iter().enumerate() {
        let mut block = v_flex().w_full().gap(px(2.));

        let mut lifted_branch: Option<(String, u32, u32, usize)> = None;
        if let Some(ref repo) = group_name {
            let folded = folded_groups.contains(repo);
            // If every tab in this repo group shares the same branch, lift
            // branch + diff counts onto the group header just like `main`.
            let first_branch = group_tabs.iter().find_map(|t| t.git_branch.as_deref());
            if let Some(branch) = first_branch
                && group_tabs
                    .iter()
                    .all(|t| t.git_branch.as_deref().is_none_or(|b| b == branch))
            {
                let first_tab = group_tabs[0];
                lifted_branch = Some((
                    branch.to_string(),
                    first_tab.git_added,
                    first_tab.git_removed,
                    first_tab.index,
                ));
            }

            let repo_key = repo.clone();
            let on_fold = on_command.clone();
            let mut header = h_flex()
                .id(("sidebar-group-header", sec_idx))
                .role(gpui_kit::Role::Button)
                .aria_label(SharedString::from(repo.clone()))
                .test_support()
                .w_full()
                .h(px(22.))
                .px_1p5()
                .gap_1p5()
                .items_center()
                .justify_between()
                .rounded_sm()
                .cursor_pointer()
                .text_size(rems(11. / 16.))
                .text_color(theme.muted_foreground)
                .font_features(crate::ui::theme::tabular_figures())
                .hover(move |s| s.text_color(theme.foreground))
                .on_click(move |_, window, cx| {
                    on_fold(
                        TabContextCommand::ToggleGroupFold(repo_key.clone()),
                        window,
                        cx,
                    );
                })
                .child(
                    h_flex()
                        .flex_none()
                        .max_w(px(88.))
                        .items_center()
                        .gap_1()
                        .when(folded, |h| {
                            h.child(Icon::new(IconName::ChevronRight).xsmall())
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(SharedString::from(repo.clone())),
                        ),
                );

            if let Some((ref branch, added, removed, first_idx)) = lifted_branch {
                let mut git_meta = h_flex()
                    .flex_1()
                    .min_w_0()
                    .justify_end()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .child(SharedString::from(branch.clone())),
                    );
                if added > 0 || removed > 0 {
                    let on_diff = on_command.clone();
                    let mut counts = h_flex()
                        .id(("sidebar-group-diff", sec_idx))
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            on_diff(TabContextCommand::OpenDiff(first_idx), window, cx);
                        });
                    if added > 0 {
                        counts = counts.child(format!("+{added}"));
                    }
                    if removed > 0 {
                        counts = counts.child(format!("−{removed}"));
                    }
                    git_meta = git_meta.child(div().flex_none().child("·")).child(counts);
                }
                header = header.child(git_meta);
            }

            block = block.child(header);
            if folded {
                list = list.child(block);
                continue;
            }
        }

        for tab in group_tabs {
            let idx = tab.index;
            let is_active = tab.active;
            let is_muted = tab.muted;
            let is_unread = tab.unread;
            let is_zoomed = tab.zoomed;
            let is_renaming = renaming.as_ref().is_some_and(|(rid, _)| *rid == tab.id);
            let rename_input = renaming
                .as_ref()
                .and_then(|(rid, input)| (*rid == tab.id).then(|| input.clone()));
            let on_select = on_command.clone();
            let on_close = on_command.clone();
            let on_dbl = on_command.clone();
            let on_menu = on_command.clone();

            let avatar_bg = if let Some(agent) = tab.agent {
                match agent {
                    CLIAgent::OhMyPi | CLIAgent::Pi => theme.primary.opacity(0.18),
                    CLIAgent::OpenCode => theme.info.opacity(0.18),
                    CLIAgent::Kimi => theme.accent.opacity(0.22),
                    CLIAgent::Hermes => theme.warning.opacity(0.18),
                    CLIAgent::Antigravity => theme.success.opacity(0.18),
                }
            } else if is_active {
                theme.background
            } else {
                theme.background.opacity(0.75)
            };
            let avatar_border = theme.border.opacity(if is_active { 0.65 } else { 0.35 });
            let avatar_inner: AnyElement = if let Some(agent) = tab.agent {
                let ch = agent
                    .display_name()
                    .chars()
                    .next()
                    .unwrap_or('A')
                    .to_ascii_uppercase();
                div()
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.foreground)
                    .child(ch.to_string())
                    .into_any_element()
            } else {
                Icon::empty()
                    .path("icons/terminal.svg")
                    .size(px(11.))
                    .text_color(if is_active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .into_any_element()
            };
            let avatar = div()
                .flex_none()
                .size(px(AVATAR_SIZE))
                .rounded_full()
                .bg(avatar_bg)
                .border_1()
                .border_color(avatar_border)
                .flex()
                .items_center()
                .justify_center()
                .child(avatar_inner);

            let status_dot = tab.status.map(|st| {
                let color = match st {
                    TabStatusKind::Working => theme.accent,
                    TabStatusKind::Waiting => theme.warning,
                    TabStatusKind::Done => theme.success,
                    TabStatusKind::Error => theme.danger,
                };
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .when(st == TabStatusKind::Waiting, |d| {
                        d.border_1().border_color(color)
                    })
                    .when(st != TabStatusKind::Waiting, |d| d.bg(color))
            });

            let tip_title = tab.full_title.clone();
            let tip_cwd = tab.cwd.clone();
            let tip_branch = tab.git_branch.clone();
            let tip_added = tab.git_added;
            let tip_removed = tab.git_removed;
            let show_row_git = lifted_branch.is_none() && tab.git_branch.is_some();

            let label_widget: AnyElement = if let Some(input) = rename_input {
                div()
                    .id(("sidebar-rename-input", idx))
                    .flex_1()
                    .min_w_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(Input::new(&input).appearance(false).px_0().xsmall())
                    .into_any_element()
            } else {
                let mut col = v_flex().flex_1().min_w_0().justify_center().child(
                    div()
                        .w_full()
                        .truncate()
                        .text_sm()
                        .when(is_active, |d| d.font_weight(FontWeight::MEDIUM))
                        .text_color(if is_active {
                            theme.foreground
                        } else {
                            theme.sidebar_foreground
                        })
                        .child(SharedString::from(tab.label.clone())),
                );
                if let Some(prog) = tab.progress_state.or_else(|| {
                    tab.progress.map(|p| TerminalProgress {
                        state: TerminalProgressState::Normal,
                        percent: Some(p),
                    })
                }) {
                    let pct = prog.percent.unwrap_or(50).clamp(4, 100);
                    let bar_color = match prog.state {
                        TerminalProgressState::Normal => theme.primary,
                        TerminalProgressState::Error => theme.danger,
                        TerminalProgressState::Paused => theme.warning,
                        TerminalProgressState::Indeterminate => theme.accent,
                    };
                    col = col.child(
                        div()
                            .w_full()
                            .h(px(3.))
                            .mt_0p5()
                            .rounded_full()
                            .bg(theme.muted)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(f32::from(pct) / 100.0))
                                    .rounded_full()
                                    .bg(bar_color),
                            ),
                    );
                } else if show_row_git && let Some(ref br) = tab.git_branch {
                    let mut g = h_flex()
                        .gap_1p5()
                        .text_size(rems(11. / 16.))
                        .text_color(theme.muted_foreground)
                        .font_features(crate::ui::theme::tabular_figures())
                        .child(div().truncate().child(SharedString::from(br.clone())));
                    if tab.git_added > 0 {
                        g = g.child(format!("+{}", tab.git_added));
                    }
                    if tab.git_removed > 0 {
                        g = g.child(format!("−{}", tab.git_removed));
                    }
                    col = col.child(g);
                }
                col.into_any_element()
            };

            let close_btn = div()
                .id(("sidebar-tab-close", idx))
                .role(gpui_kit::Role::Button)
                .aria_label(t(L10nKey::AppMenuClosePaneTab))
                .test_support()
                .flex_none()
                .size(px(18.))
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.0)
                .group_hover(SharedString::from(format!("tab-row-{idx}")), |s| {
                    s.opacity(1.0)
                })
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    on_close(TabContextCommand::Close(idx), window, cx);
                })
                .child(
                    Icon::empty()
                        .path("icons/close.svg")
                        .size(px(10.))
                        .text_color(theme.muted_foreground),
                );

            let row_height = if show_row_git || tab.progress.is_some() {
                ROW_HEIGHT + 14.
            } else {
                ROW_HEIGHT
            };

            let row = h_flex()
                .id(("sidebar-tab", idx))
                .group(SharedString::from(format!("tab-row-{idx}")))
                .role(gpui_kit::Role::Tab)
                .aria_label(SharedString::from(tab.label.clone()))
                .test_support()
                .w_full()
                .h(px(row_height))
                .px_2()
                .gap_2()
                .items_center()
                .rounded(lyrel_ui_base::rounding::ROW_RADIUS)
                .cursor_pointer()
                .when(is_active, |d| d.bg(selected_bg))
                .when(!is_active, |d| d.hover(move |s| s.bg(hover_bg)))
                .when(!is_renaming, |d| {
                    let muted_c = theme.muted_foreground;
                    let success_c = theme.success;
                    let danger_c = theme.danger;
                    d.tooltip(move |window, cx| {
                        let t_title = tip_title.clone();
                        let t_cwd = tip_cwd.clone();
                        let t_br = tip_branch.clone();
                        Tooltip::element(move |_, _| {
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .max_w(px(380.))
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(SharedString::from(t_title.clone())),
                                )
                                .when_some(t_br.clone(), |c, br| {
                                    let mut line = h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .text_xs()
                                        .text_color(muted_c)
                                        .child(SharedString::from(br));
                                    if tip_added > 0 {
                                        line = line.child(
                                            div()
                                                .text_color(success_c)
                                                .child(format!("+{tip_added}")),
                                        );
                                    }
                                    if tip_removed > 0 {
                                        line = line.child(
                                            div()
                                                .text_color(danger_c)
                                                .child(format!("−{tip_removed}")),
                                        );
                                    }
                                    c.child(line)
                                })
                                .when(!t_cwd.is_empty(), |c| {
                                    c.child(
                                        div()
                                            .max_w(px(380.))
                                            .text_xs()
                                            .text_color(muted_c)
                                            .child(SharedString::from(t_cwd.clone())),
                                    )
                                })
                        })
                        .build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev, window, cx| {
                            if ev.click_count == 2 {
                                on_dbl(TabContextCommand::Rename(idx), window, cx);
                            } else {
                                on_select(TabContextCommand::Select(idx), window, cx);
                            }
                        },
                    )
                })
                .child(avatar)
                .when(is_zoomed, |r| {
                    r.child(
                        Icon::empty()
                            .path("icons/maximize.svg")
                            .size(px(11.))
                            .text_color(theme.accent),
                    )
                })
                .when(is_muted, |r| {
                    r.child(
                        Icon::empty()
                            .path("icons/bell-off.svg")
                            .size(px(11.))
                            .text_color(theme.muted_foreground),
                    )
                })
                .child(label_widget)
                .when(tab.pane_count > 1, |r| {
                    r.child(
                        div()
                            .flex_none()
                            .px(px(4.))
                            .rounded_sm()
                            .bg(theme.muted)
                            .text_size(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(tab.pane_count.to_string()),
                    )
                })
                .when(tab.hibernated, |r| {
                    r.child(
                        div()
                            .flex_none()
                            .px_1()
                            .rounded_sm()
                            .bg(theme.muted)
                            .text_size(px(9.5))
                            .text_color(theme.muted_foreground)
                            .child("zzZ"),
                    )
                })
                .when(is_unread, |r| {
                    r.child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(theme.accent),
                    )
                })
                .children(status_dot)
                .child(if let Some(hint) = tab.badge_hint {
                    div()
                        .flex_none()
                        .px_1()
                        .rounded_sm()
                        .bg(theme.muted)
                        .text_size(px(10.))
                        .font_features(crate::ui::theme::tabular_figures())
                        .text_color(theme.muted_foreground)
                        .child(hint.to_string())
                        .into_any_element()
                } else {
                    close_btn.into_any_element()
                })
                .context_menu(move |menu, _window, cx| {
                    build_tab_context_menu(
                        menu,
                        idx,
                        total_tabs,
                        is_muted,
                        is_unread,
                        on_menu.clone(),
                        cx,
                    )
                });

            block = block.child(row);
        }

        list = list.child(block);
    }

    // Empty area below tabs — right-click opens New Tab menu (matches `main`)
    let on_empty_new = on_command.clone();
    list = list.child(
        div()
            .id("tab-sidebar-empty")
            .flex_1()
            .min_h(px(ROW_HEIGHT))
            .context_menu(move |menu, _window, _cx| {
                let cb = on_empty_new.clone();
                menu.min_w(px(180.)).item(
                    PopupMenuItem::new(t(L10nKey::AppMenuNewTab))
                        .on_click(move |_, window, cx| cb(TabContextCommand::NewTab, window, cx)),
                )
            }),
    );

    let resize_handle = div()
        .id("tab-sidebar-resize")
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(-(RESIZE_HANDLE_WIDTH / 2.)))
        .w(px(RESIZE_HANDLE_WIDTH))
        .cursor_col_resize()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            on_resize_start(ev.position.x.as_f32(), window, cx);
        });

    v_flex()
        .id("tab-sidebar")
        .relative()
        .flex_none()
        .w(px(width))
        .h_full()
        .bg(surface)
        .border_r_1()
        .border_color(theme.border.opacity(0.6))
        .child(workspace_head)
        .child(list)
        .child(resize_handle)
        .into_any_element()
}

/// Top Tab Strip rendered when `Config::tab_bar_position == TabBarPosition::Top`
/// (matches `main`'s `tab_strip.rs`).
#[allow(dead_code)]
pub(crate) fn render_top_tab_strip<F>(
    tabs: &[SidebarTabItem],
    renaming: Option<(TabId, Entity<gpui_kit::component::input::InputState>)>,
    cx: &App,
    on_command: F,
) -> AnyElement
where
    F: Fn(TabContextCommand, &mut Window, &mut App) + 'static,
{
    let theme = cx.theme();
    let surface = crate::ui::theme::rail_surface_color(cx);
    let hover_bg = theme.muted.opacity(0.55);
    let selected_bg = theme.background;
    let total_tabs = tabs.len();
    let on_command = Rc::new(on_command);

    let mut strip = h_flex()
        .id("top-tab-strip")
        .role(gpui_kit::Role::TabList)
        .test_support()
        .w_full()
        .h(px(TOP_STRIP_HEIGHT))
        .flex_none()
        .px_2()
        .gap_1()
        .items_center()
        .bg(surface)
        .border_b_1()
        .border_color(theme.border.opacity(0.6))
        .overflow_x_scroll();

    for tab in tabs {
        let idx = tab.index;
        let is_active = tab.active;
        let is_muted = tab.muted;
        let is_unread = tab.unread;
        let is_renaming = renaming.as_ref().is_some_and(|(rid, _)| *rid == tab.id);
        let rename_input = renaming
            .as_ref()
            .and_then(|(rid, input)| (*rid == tab.id).then(|| input.clone()));
        let on_sel = on_command.clone();
        let on_dbl = on_command.clone();
        let on_cls = on_command.clone();
        let on_menu = on_command.clone();

        let label_el: AnyElement = if let Some(input) = rename_input {
            div()
                .w(px(120.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Input::new(&input).appearance(false).px_0().xsmall())
                .into_any_element()
        } else {
            div()
                .max_w(px(180.))
                .truncate()
                .text_xs()
                .when(is_active, |d| d.font_weight(FontWeight::MEDIUM))
                .text_color(if is_active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(SharedString::from(tab.label.clone()))
                .into_any_element()
        };

        let pill = h_flex()
            .id(("top-strip-tab", idx))
            .role(gpui_kit::Role::Tab)
            .aria_label(SharedString::from(tab.label.clone()))
            .h(px(26.))
            .px_2()
            .gap_1p5()
            .items_center()
            .rounded_md()
            .cursor_pointer()
            .when(is_active, |d| {
                d.bg(selected_bg)
                    .border_1()
                    .border_color(theme.border.opacity(0.7))
            })
            .when(!is_active, |d| d.hover(move |s| s.bg(hover_bg)))
            .when(!is_renaming, |d| {
                d.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if ev.click_count == 2 {
                        on_dbl(TabContextCommand::Rename(idx), window, cx);
                    } else {
                        on_sel(TabContextCommand::Select(idx), window, cx);
                    }
                })
            })
            .child(
                Icon::empty()
                    .path("icons/terminal.svg")
                    .size(px(11.))
                    .text_color(theme.muted_foreground),
            )
            .child(label_el)
            .when(is_unread, |d| {
                d.child(div().size(px(5.)).rounded_full().bg(theme.accent))
            })
            .child(
                div()
                    .id(("top-strip-close", idx))
                    .size(px(16.))
                    .rounded_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_cls(TabContextCommand::Close(idx), window, cx);
                    })
                    .child(
                        Icon::empty()
                            .path("icons/close.svg")
                            .size(px(9.))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .context_menu(move |menu, _window, cx| {
                build_tab_context_menu(
                    menu,
                    idx,
                    total_tabs,
                    is_muted,
                    is_unread,
                    on_menu.clone(),
                    cx,
                )
            });

        strip = strip.child(pill);
    }

    let on_new = on_command.clone();
    strip = strip.child(
        div()
            .id("top-strip-new-tab")
            .size(px(24.))
            .rounded_md()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, window, cx| on_new(TabContextCommand::NewTab, window, cx))
            .child(
                Icon::empty()
                    .path("icons/plus.svg")
                    .size(px(12.))
                    .text_color(theme.muted_foreground),
            ),
    );

    strip.into_any_element()
}

fn build_tab_context_menu(
    mut menu: gpui_kit::component::menu::PopupMenu,
    idx: usize,
    total_tabs: usize,
    is_muted: bool,
    is_unread: bool,
    on_menu: Rc<dyn Fn(TabContextCommand, &mut Window, &mut App)>,
    cx: &App,
) -> gpui_kit::component::menu::PopupMenu {
    let cb = on_menu.clone();
    menu = menu
        .min_w(px(210.))
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuRenameTab))
                .action(Box::new(RenameTab))
                .on_click(move |_, window, cx| cb(TabContextCommand::Rename(idx), window, cx)),
        )
        .item({
            let cb = on_menu.clone();
            let label = if is_muted {
                t(L10nKey::TabContextUnmuteTab)
            } else {
                t(L10nKey::TabContextMuteTab)
            };
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                cb(TabContextCommand::ToggleMute(idx), window, cx);
            })
        })
        .item({
            let cb = on_menu.clone();
            let label = if is_unread {
                t(L10nKey::NotificationMarkAllRead)
            } else {
                t(L10nKey::TabContextMarkUnread)
            };
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                cb(TabContextCommand::ToggleUnread(idx), window, cx);
            })
        })
        .separator()
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::AppMenuSplitRight))
                .action(Box::new(SplitRight))
                .on_click(move |_, window, cx| cb(TabContextCommand::SplitRight(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::AppMenuSplitDown))
                .action(Box::new(SplitDown))
                .on_click(move |_, window, cx| cb(TabContextCommand::SplitDown(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::AppMenuCopyWorkingDirectory))
                .action(Box::new(CopyWorkingDirectory))
                .on_click(move |_, window, cx| {
                    cb(TabContextCommand::CopyWorkingDir(idx), window, cx)
                })
        })
        .separator()
        .item({
            let cb = on_menu.clone();
            let is_zh = current_language_code() == "zh-CN";
            PopupMenuItem::new(if is_zh {
                "新建工作树标签…"
            } else {
                "New Worktree Tab…"
            })
            .on_click(move |_, window, cx| cb(TabContextCommand::NewWorktreeTab(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            let is_zh = current_language_code() == "zh-CN";
            PopupMenuItem::new(if is_zh {
                "休眠 / 唤醒标签"
            } else {
                "Hibernate / Wake Tab"
            })
            .on_click(move |_, window, cx| cb(TabContextCommand::ToggleHibernate(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            let is_zh = current_language_code() == "zh-CN";
            PopupMenuItem::new(if is_zh { "上移标签" } else { "Move Tab Up" })
                .disabled(idx == 0)
                .on_click(move |_, window, cx| cb(TabContextCommand::MoveLeft(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            let is_zh = current_language_code() == "zh-CN";
            PopupMenuItem::new(if is_zh {
                "下移标签"
            } else {
                "Move Tab Down"
            })
            .disabled(idx + 1 >= total_tabs)
            .on_click(move |_, window, cx| cb(TabContextCommand::MoveRight(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::CmdMoveTabToNewWindow))
                .disabled(total_tabs <= 1)
                .on_click(move |_, window, cx| {
                    cb(TabContextCommand::MoveToNewWindow(idx), window, cx)
                })
        })
        .separator()
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::AppMenuClosePaneTab))
                .action(Box::new(CloseActiveTab))
                .on_click(move |_, window, cx| cb(TabContextCommand::Close(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::AppMenuCloseOtherTabs))
                .action(Box::new(CloseOtherTabs))
                .disabled(total_tabs <= 1)
                .on_click(move |_, window, cx| cb(TabContextCommand::CloseOthers(idx), window, cx))
        })
        .item({
            let cb = on_menu.clone();
            PopupMenuItem::new(t(L10nKey::AppMenuCloseTabsRight))
                .action(Box::new(CloseTabsToTheRight))
                .disabled(idx + 1 >= total_tabs)
                .on_click(move |_, window, cx| cb(TabContextCommand::CloseBelow(idx), window, cx))
        });
    let _ = cx;
    menu
}
