//! 右侧详情面板 7 工具宿主（信息+端口/转发、文件、更改、GitHub、会话历史、活动监视器、浏览器），与 main 1:1 对齐。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, Entity, FontWeight, MouseButton, SharedString, Window, div,
    prelude::*, px, rems,
};
use gpui_kit::{AnimationExt as _, TestSupportExt as _};
use lyrel_foundation::core::config::{RightPanelTab, ToolbarVisibility};
use lyrel_foundation::host::lyrel_usage::LyrelUsageState;
use lyrel_foundation::host::procs::PortEntry;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};

use crate::ui::host_metrics::{MetricsSnapshot, format_bytes_gb, format_rate};
use crate::ui::tab_sidebar::RESIZE_HANDLE_WIDTH;

pub(crate) const MIN_RIGHT_PANEL_WIDTH: f32 = 240.;
pub(crate) const DEFAULT_RIGHT_PANEL_WIDTH: f32 = 280.;

const STEP: f32 = 1. / 16.;
pub(crate) const TEXT_REM: f32 = 14. * STEP;
pub(crate) const TEXT_MONO_REM: f32 = 13. * STEP;
pub(crate) const META_REM: f32 = 12. * STEP;
pub(crate) const HEADING_REM: f32 = 11.5 * STEP;

pub(crate) const TOOL_HOST_TOOLS: [(RightPanelTab, L10nKey, &str); 7] = [
    (
        RightPanelTab::Info,
        L10nKey::PanelInfoTitle,
        "icons/info.svg",
    ),
    (
        RightPanelTab::Files,
        L10nKey::PanelFilesTitle,
        "icons/file.svg",
    ),
    (
        RightPanelTab::Scm,
        L10nKey::PanelChangesTitle,
        "icons/git-branch.svg",
    ),
    (
        RightPanelTab::GitHub,
        L10nKey::PanelGitHubTitle,
        "icons/github.svg",
    ),
    (
        RightPanelTab::Sessions,
        L10nKey::PanelSessionsTitle,
        "icons/list-flat.svg",
    ),
    (
        RightPanelTab::Monitor,
        L10nKey::PanelMonitorTitle,
        "icons/list-tree.svg",
    ),
    (
        RightPanelTab::Browser,
        L10nKey::PanelBrowserTitle,
        "icons/globe.svg",
    ),
];

pub(crate) fn shown_tab(tab: RightPanelTab) -> RightPanelTab {
    match tab {
        RightPanelTab::Search => RightPanelTab::Files,
        other => other,
    }
}

pub(crate) fn tool_visible_in_toolbar(toolbar: &ToolbarVisibility, tab: RightPanelTab) -> bool {
    match shown_tab(tab) {
        RightPanelTab::Info => toolbar.panel_info,
        RightPanelTab::Files | RightPanelTab::Search => toolbar.panel_files,
        RightPanelTab::Scm => toolbar.panel_scm,
        RightPanelTab::GitHub => toolbar.panel_github,
        RightPanelTab::Sessions => toolbar.panel_sessions,
        RightPanelTab::Monitor => toolbar.panel_monitor,
        RightPanelTab::Browser => toolbar.panel_browser,
    }
}

pub(crate) fn tool_tab_id(tab: RightPanelTab) -> &'static str {
    match shown_tab(tab) {
        RightPanelTab::Info => "tool-tab-info",
        RightPanelTab::Files | RightPanelTab::Search => "tool-tab-files",
        RightPanelTab::Scm => "tool-tab-changes",
        RightPanelTab::GitHub => "tool-tab-github",
        RightPanelTab::Sessions => "tool-tab-sessions",
        RightPanelTab::Monitor => "tool-tab-monitor",
        RightPanelTab::Browser => "tool-tab-browser",
    }
}

pub(crate) fn tool_tab_close_id(tab: RightPanelTab) -> &'static str {
    match shown_tab(tab) {
        RightPanelTab::Info => "tool-tab-close-info",
        RightPanelTab::Files | RightPanelTab::Search => "tool-tab-close-files",
        RightPanelTab::Scm => "tool-tab-close-changes",
        RightPanelTab::GitHub => "tool-tab-close-github",
        RightPanelTab::Sessions => "tool-tab-close-sessions",
        RightPanelTab::Monitor => "tool-tab-close-monitor",
        RightPanelTab::Browser => "tool-tab-close-browser",
    }
}

fn tool_spec(tab: RightPanelTab) -> (RightPanelTab, L10nKey, &'static str) {
    let tab = shown_tab(tab);
    TOOL_HOST_TOOLS
        .into_iter()
        .find(|(t_tab, _, _)| *t_tab == tab)
        .unwrap_or(TOOL_HOST_TOOLS[0])
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum RightPanelCommand {
    SelectTab(RightPanelTab),
    CloseTab(RightPanelTab),
    AddTab(RightPanelTab),
    MoveLeft(RightPanelTab),
    MoveRight(RightPanelTab),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForwardKindUi {
    Local,
    Remote,
    Dynamic,
}

impl ForwardKindUi {
    pub(crate) fn flag(self) -> &'static str {
        match self {
            Self::Local => "-L",
            Self::Remote => "-R",
            Self::Dynamic => "-D",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Local => Self::Remote,
            Self::Remote => Self::Dynamic,
            Self::Dynamic => Self::Local,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ManagedForwardItem {
    pub(crate) kind: ForwardKindUi,
    pub(crate) bind_port: u16,
    pub(crate) target_host: String,
    pub(crate) target_port: u16,
    pub(crate) enabled: bool,
    pub(crate) active: bool,
    pub(crate) starting: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum InfoAction {
    CopyText(String),
    RevealPath(PathBuf),
    OpenDiff,
    OpenPortInBrowser(u16),
    OpenPortExternal(u16),
    ToggleAddForward,
    CycleForwardKind,
    SubmitForward,
    ToggleForward(usize),
    DeleteForward(usize),
}

pub(crate) struct InfoTabData {
    pub(crate) cwd_display: String,
    pub(crate) cwd_full: PathBuf,
    pub(crate) is_local: bool,
    pub(crate) shell: String,
    pub(crate) remote_target: Option<String>,
    pub(crate) link_rtt_ms: Option<u64>,
    pub(crate) branch: Option<String>,
    pub(crate) git_added: u32,
    pub(crate) git_removed: u32,
    pub(crate) ports: Vec<PortEntry>,
    pub(crate) forwards: Vec<ManagedForwardItem>,
    pub(crate) adding_forward: bool,
    pub(crate) forward_kind: ForwardKindUi,
    pub(crate) forward_bind_input: Option<Entity<InputState>>,
    pub(crate) forward_target_input: Option<Entity<InputState>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MonitorRange {
    #[default]
    TwoMinutes,
    QuarterHour,
    Hour,
}

impl MonitorRange {
    pub(crate) fn seconds(self) -> usize {
        match self {
            Self::TwoMinutes => 120,
            Self::QuarterHour => 900,
            Self::Hour => 3600,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum MonitorAction {
    SetRange(MonitorRange),
    ToggleLyrelExpanded,
    SetScopeCurrentPane(bool),
    SetSortByMemory(bool),
    KillProcess(u32, Option<u64>),
}

pub(crate) struct MonitorUiState {
    pub(crate) range: MonitorRange,
    pub(crate) lyrel_expanded: bool,
    pub(crate) scope_current_pane: bool,
    pub(crate) sort_by_memory: bool,
    pub(crate) filter_input: Entity<InputState>,
    pub(crate) active_pid: Option<u32>,
    pub(crate) pane_pids: BTreeSet<u32>,
    pub(crate) disk_dir_label: String,
}

#[derive(Clone, Debug)]
pub(crate) enum SessionRowAction {
    Resume(lyrel_foundation::core::agent_history::PastSession),
    ResumeSplit(lyrel_foundation::core::agent_history::PastSession),
    CopyId(String),
    Delete(lyrel_foundation::core::agent_history::PastSession),
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_right_panel<F, R>(
    width: f32,
    open_tabs: &[RightPanelTab],
    active_tab: RightPanelTab,
    scm_change_count: usize,
    body: AnyElement,
    window: &mut Window,
    cx: &mut App,
    on_command: F,
    on_resize_start: R,
) -> AnyElement
where
    F: Fn(RightPanelCommand, &mut Window, &mut App) + 'static,
    R: Fn(f32, &mut Window, &mut App) + 'static,
{
    let theme = cx.theme().clone();
    let toolbar = cx
        .try_global::<Config>()
        .map(|c| c.toolbar)
        .unwrap_or_default();
    let surface = crate::ui::theme::workspace_surface_color(cx);
    let hover_bg: gpui_kit::Hsla = cx
        .try_global::<lyrel_ui_base::presets::Surfaces>()
        .map(|s| gpui_kit::rgb(s.sidebar.hover).into())
        .unwrap_or_else(|| theme.muted.opacity(0.6));
    let selected_bg = theme.sidebar_accent;
    let on_command = Rc::new(on_command);

    let visible_open: Vec<RightPanelTab> = open_tabs
        .iter()
        .copied()
        .filter(|&tab| tool_visible_in_toolbar(&toolbar, tab))
        .collect();
    let shown_active = shown_tab(active_tab);

    let mut strip = h_flex()
        .id("side-panel-tool-scroll")
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_1()
        .overflow_x_scroll();

    for (slot_ix, &tab) in visible_open.iter().enumerate() {
        let (_, label_key, icon_path) = tool_spec(tab);
        let is_active = shown_tab(tab) == shown_active;
        let cmd_sel = on_command.clone();
        let cmd_close = on_command.clone();
        let cmd_ctx = on_command.clone();
        let scm_badge = (tab == RightPanelTab::Scm && scm_change_count > 0)
            .then(|| scm_change_count.to_string());
        let grp_name = SharedString::from(format!("tool-pill-grp-{slot_ix}"));
        let can_left = slot_ix > 0;
        let can_right = slot_ix + 1 < visible_open.len();

        let active_alpha = gpui_kit::base::transition(
            format!("right-panel-tool-pill:{}", tab as usize),
            if is_active { 1.0_f32 } else { 0.0_f32 },
            crate::ui::motion::transition(crate::ui::motion::TRANSITION_MS, cx),
            window,
            cx,
        )
        .clamp(0.0, 1.0);

        let pill = h_flex()
            .id(tool_tab_id(tab))
            .group(grp_name.clone())
            .test_support()
            .flex_none()
            .h(px(26.))
            .pl_2()
            .pr_1()
            .gap_1p5()
            .items_center()
            .rounded(px(5.))
            .cursor_pointer()
            .bg(if active_alpha > 0.005 {
                selected_bg.opacity(selected_bg.a * active_alpha)
            } else {
                theme.transparent
            })
            .hover(move |s| s.bg(if is_active { selected_bg } else { hover_bg }))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cmd_sel(RightPanelCommand::SelectTab(tab), window, cx);
            })
            .child(
                Icon::empty()
                    .path(icon_path)
                    .size(px(13.))
                    .text_color(if is_active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(
                div()
                    .text_size(rems(lyrel_ui_base::display::TAB_TEXT))
                    .text_color(if is_active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(t(label_key)),
            )
            .when_some(scm_badge, |pill, badge| {
                pill.child(
                    div()
                        .text_xs()
                        .font_features(crate::ui::theme::tabular_figures())
                        .text_color(theme.muted_foreground)
                        .child(badge),
                )
            })
            .child(
                div()
                    .id(tool_tab_close_id(tab))
                    .test_support()
                    .flex_none()
                    .size(px(16.))
                    .rounded_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(if is_active { 0.85 } else { 0.0 })
                    .group_hover(grp_name, |s| s.opacity(1.0))
                    .hover({
                        let close_bg = theme.muted;
                        let close_fg = theme.foreground;
                        move |s| s.bg(close_bg).text_color(close_fg)
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cmd_close(RightPanelCommand::CloseTab(tab), window, cx);
                        cx.stop_propagation();
                    })
                    .child(
                        Icon::empty()
                            .path("icons/close.svg")
                            .size(px(9.5))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .context_menu(move |mut menu, _w, _cx| {
                let c_close = cmd_ctx.clone();
                let c_left = cmd_ctx.clone();
                let c_right = cmd_ctx.clone();
                if can_left {
                    menu =
                        menu.item(PopupMenuItem::new(t(L10nKey::CmdMoveTabLeft)).on_click(
                            move |_, w, cx| c_left(RightPanelCommand::MoveLeft(tab), w, cx),
                        ));
                }
                if can_right {
                    menu = menu.item(PopupMenuItem::new(t(L10nKey::CmdMoveTabRight)).on_click(
                        move |_, w, cx| c_right(RightPanelCommand::MoveRight(tab), w, cx),
                    ));
                }
                if can_left || can_right {
                    menu = menu.separator();
                }
                menu.item(
                    PopupMenuItem::new(t(L10nKey::Close))
                        .on_click(move |_, w, cx| c_close(RightPanelCommand::CloseTab(tab), w, cx)),
                )
            })
            .occlude(true);

        strip = strip.child(pill);
    }

    let cmd_add = on_command.clone();
    let add_btn = Button::new("right-panel-add-tool")
        .ghost()
        .xsmall()
        .icon(Icon::empty().path("icons/plus.svg").size(px(13.)))
        .accessibility_label(t(L10nKey::ToolHostAdd))
        .tooltip(t(L10nKey::ToolHostAdd))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _window, _cx| {
            for (tab, label_key, icon_path) in TOOL_HOST_TOOLS {
                if !tool_visible_in_toolbar(&toolbar, tab) {
                    continue;
                }
                let is_open = visible_open.contains(&tab);
                let c = cmd_add.clone();
                menu = menu.item(
                    PopupMenuItem::new(t(label_key))
                        .checked(is_open)
                        .icon(Icon::empty().path(icon_path).size(px(14.)))
                        .on_click(move |_, w, cx| c(RightPanelCommand::AddTab(tab), w, cx)),
                );
            }
            menu
        });

    let header = h_flex()
        .w_full()
        .h(px(38.))
        .px_2p5()
        .gap_1()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .child(strip)
        .child(add_btn);

    let resize_handle = div()
        .id("right-panel-resize-handle")
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(-RESIZE_HANDLE_WIDTH / 2.))
        .w(px(RESIZE_HANDLE_WIDTH))
        .cursor_col_resize()
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            on_resize_start(event.position.x.as_f32(), window, cx);
            cx.stop_propagation();
        });

    let body_slot: AnyElement = {
        let base = div()
            .id(("right-panel-body", shown_active as usize))
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body);
        if crate::ui::motion::is_reduced(cx) || shown_active == RightPanelTab::Browser {
            base.into_any_element()
        } else {
            let offset = crate::ui::motion::rem_px(crate::ui::motion::CONTEXT_NUDGE, window);
            base.with_animation(
                ("right-panel-tool-switch", shown_active as usize),
                crate::ui::motion::entrance(cx),
                move |el, delta| el.opacity(delta).mt(offset * (1.0 - delta)),
            )
            .into_any_element()
        }
    };

    div()
        .id("shell-region-right-panel")
        .test_support()
        .relative()
        .flex_none()
        .w(px(width.max(MIN_RIGHT_PANEL_WIDTH)))
        .h_full()
        .border_l_1()
        .border_color(theme.border)
        .bg(surface)
        .flex()
        .flex_col()
        .child(header)
        .child(body_slot)
        .child(resize_handle)
        .into_any_element()
}

pub(crate) fn format_rtt_ms(ms: u64) -> String {
    if ms == 0 {
        "<1 ms".into()
    } else if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

pub(crate) fn render_info_tab(
    data: &InfoTabData,
    cx: &App,
    on_action: impl Fn(InfoAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let hover_bg = theme.muted.opacity(0.5);
    let on_action = Rc::new(on_action);

    let info_row = |row_id: &'static str,
                    label: &'static str,
                    val_el: AnyElement,
                    copy_val: Option<String>,
                    reveal_path: Option<PathBuf>| {
        let interactive = copy_val.is_some() || reveal_path.is_some();
        let grp = SharedString::from(format!("info-grp-{row_id}"));
        let cb_copy = on_action.clone();
        let cb_rev = on_action.clone();
        h_flex()
            .id(row_id)
            .group(grp.clone())
            .flex_none()
            .relative()
            .w_full()
            .h(px(28.))
            .px_2()
            .gap_2p5()
            .rounded(px(6.))
            .items_center()
            .when(interactive, |r| r.hover(move |s| s.bg(hover_bg)))
            .child(
                div()
                    .w(px(76.))
                    .flex_none()
                    .text_size(rems(TEXT_REM))
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(TEXT_MONO_REM))
                    .text_color(theme.foreground)
                    .child(val_el),
            )
            .when(interactive, |r| {
                r.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .opacity(0.0)
                        .group_hover(grp, |s| s.opacity(1.0))
                        .when_some(reveal_path, |strip, p| {
                            strip.child(
                                Button::new(SharedString::from(format!("{row_id}-reveal")))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::empty().path("icons/folder.svg").size(px(12.)))
                                    .tooltip(
                                        if lyrel_ui_base::i18n::current_language_code() == "zh-CN" {
                                            "在文件管理器中显示"
                                        } else {
                                            "Reveal in File Manager"
                                        },
                                    )
                                    .on_click(move |_, w, cx| {
                                        cb_rev(InfoAction::RevealPath(p.clone()), w, cx);
                                    }),
                            )
                        })
                        .when_some(copy_val, |strip, txt| {
                            strip.child(
                                Button::new(SharedString::from(format!("{row_id}-copy")))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::empty().path("icons/copy.svg").size(px(12.)))
                                    .tooltip(
                                        if lyrel_ui_base::i18n::current_language_code() == "zh-CN" {
                                            "复制"
                                        } else {
                                            "Copy"
                                        },
                                    )
                                    .on_click(move |_, w, cx| {
                                        cb_copy(InfoAction::CopyText(txt.clone()), w, cx);
                                    }),
                            )
                        }),
                )
            })
    };

    let home_dir = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let cwd_abbr = lyrel_ui_base::path_display::abbreviate_home(
        &data.cwd_full.to_string_lossy(),
        home_dir.as_deref(),
    )
    .replace('\\', "/");
    let (cwd_prefix, cwd_leaf) = match cwd_abbr.rfind('/') {
        Some(pos) if pos + 1 < cwd_abbr.len() => (
            Some(cwd_abbr[..=pos].to_owned()),
            cwd_abbr[pos + 1..].to_owned(),
        ),
        _ => (
            None,
            data.cwd_full
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| data.cwd_display.clone()),
        ),
    };
    let cwd_value_el = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .when_some(cwd_prefix, |row, prefix| {
            row.child(
                div()
                    .flex_shrink(1.0)
                    .min_w_0()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(prefix),
            )
        })
        .child(
            div()
                .flex_none()
                .text_color(theme.foreground)
                .child(cwd_leaf),
        )
        .into_any_element();

    let mut body = v_flex()
        .id("right-panel-info-body")
        .size_full()
        .px_3()
        .py_3()
        .gap_0p5()
        .overflow_y_scroll()
        .child(
            div()
                .flex_none()
                .px_2()
                .pb_1()
                .text_size(rems(HEADING_REM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(t(L10nKey::PanelSessionSubtitle)),
        )
        .child(info_row(
            "info-row-cwd",
            t(L10nKey::PanelCwd),
            cwd_value_el,
            Some(data.cwd_full.display().to_string()),
            data.is_local.then(|| data.cwd_full.clone()),
        ))
        .child(info_row(
            "info-row-shell",
            t(L10nKey::PanelShell),
            div()
                .truncate()
                .child(data.shell.clone())
                .into_any_element(),
            None,
            None,
        ));

    if let Some(ref target) = data.remote_target {
        body = body.child(info_row(
            "info-row-ssh",
            "SSH",
            div().truncate().child(target.clone()).into_any_element(),
            Some(target.clone()),
            None,
        ));
    }
    if let Some(rtt_ms) = data.link_rtt_ms {
        body = body.child(info_row(
            "info-row-rtt",
            t(L10nKey::PanelLatency),
            div()
                .font_features(crate::ui::theme::tabular_figures())
                .child(format_rtt_ms(rtt_ms))
                .into_any_element(),
            None,
            None,
        ));
    }

    if let Some(ref branch) = data.branch {
        body = body.child(info_row(
            "info-row-branch",
            t(L10nKey::PanelBranch),
            div().truncate().child(branch.clone()).into_any_element(),
            Some(branch.clone()),
            None,
        ));

        let cb_diff = on_action.clone();
        let has_diff = data.git_added > 0 || data.git_removed > 0;
        let diff_el: AnyElement = if !has_diff {
            div()
                .text_color(theme.muted_foreground)
                .child("—")
                .into_any_element()
        } else {
            h_flex()
                .id("info-open-diff")
                .gap_1p5()
                .items_center()
                .cursor_pointer()
                .font_features(crate::ui::theme::tabular_figures())
                .hover(|s| s.underline())
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    cb_diff(InfoAction::OpenDiff, w, cx);
                })
                .child(
                    div()
                        .text_color(theme.success)
                        .child(format!("+{}", data.git_added)),
                )
                .child(
                    div()
                        .text_color(theme.danger)
                        .child(format!("−{}", data.git_removed)),
                )
                .into_any_element()
        };
        body = body.child(
            h_flex()
                .id("info-row-changes")
                .flex_none()
                .w_full()
                .h(px(28.))
                .px_2()
                .gap_2p5()
                .rounded(px(6.))
                .items_center()
                .when(has_diff, |r| r.hover(move |s| s.bg(hover_bg)))
                .child(
                    div()
                        .w(px(76.))
                        .flex_none()
                        .text_size(rems(TEXT_REM))
                        .text_color(theme.muted_foreground)
                        .child(t(L10nKey::PanelChangesRow)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems(TEXT_MONO_REM))
                        .child(diff_el),
                ),
        );
    }

    // Listening Ports & Port Forwards section (matching `main`'s Info tab: omit empty block on local panes when no ports/forwards are active)
    let show_ports_section = !data.is_local
        || !data.ports.is_empty()
        || !data.forwards.is_empty()
        || data.adding_forward;
    if show_ports_section {
        let cb_add_fwd = on_action.clone();
        body = body.child(
            h_flex()
                .flex_none()
                .w_full()
                .mt_3()
                .px_2()
                .pb_1()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(rems(HEADING_REM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(t(L10nKey::PanelPortsSubtitle)),
                )
                .child(
                    Button::new("info-add-forward")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path("icons/plus.svg").size(px(12.)))
                        .tooltip(t(L10nKey::CmdSshPortForwarding))
                        .on_click(move |_, w, cx| {
                            cb_add_fwd(InfoAction::ToggleAddForward, w, cx);
                        }),
                ),
        );

        if data.adding_forward {
            let cb_kind = on_action.clone();
            let cb_submit = on_action.clone();
            let cb_cancel = on_action.clone();
            body = body.child(
                v_flex()
                    .id("info-forward-form")
                    .flex_none()
                    .w_full()
                    .p_2()
                    .mb_1()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.35))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .items_center()
                            .child(
                                Button::new("info-fwd-kind")
                                    .outline()
                                    .xsmall()
                                    .label(data.forward_kind.flag())
                                    .on_click(move |_, w, cx| {
                                        cb_kind(InfoAction::CycleForwardKind, w, cx);
                                    }),
                            )
                            .when_some(data.forward_bind_input.as_ref(), |row, inp| {
                                row.child(
                                    div().w(px(74.)).flex_none().child(Input::new(inp).xsmall()),
                                )
                            })
                            .when(data.forward_kind != ForwardKindUi::Dynamic, |row| {
                                row.when_some(data.forward_target_input.as_ref(), |r, inp| {
                                    r.child(
                                        div().flex_1().min_w_0().child(Input::new(inp).xsmall()),
                                    )
                                })
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap_1()
                            .child(
                                Button::new("info-fwd-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label(t(L10nKey::Cancel))
                                    .on_click(move |_, w, cx| {
                                        cb_cancel(InfoAction::ToggleAddForward, w, cx);
                                    }),
                            )
                            .child(
                                Button::new("info-fwd-save")
                                    .primary()
                                    .xsmall()
                                    .label(t(L10nKey::Save))
                                    .on_click(move |_, w, cx| {
                                        cb_submit(InfoAction::SubmitForward, w, cx);
                                    }),
                            ),
                    ),
            );
        }

        if data.ports.is_empty() && data.forwards.is_empty() {
            body = body.child(
                div()
                    .flex_none()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("—"),
            );
        } else {
            for (p_ix, port_entry) in data.ports.iter().enumerate() {
                let port = port_entry.port;
                let cb_open = on_action.clone();
                let cb_ext = on_action.clone();
                let grp = SharedString::from(format!("info-port-grp-{p_ix}"));
                body = body.child(
                    h_flex()
                        .id(("info-port-row", p_ix))
                        .group(grp.clone())
                        .flex_none()
                        .w_full()
                        .h(px(26.))
                        .px_2()
                        .gap_2()
                        .rounded(px(6.))
                        .items_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                            cb_open(InfoAction::OpenPortInBrowser(port), w, cx);
                        })
                        .child(
                            div()
                                .flex_none()
                                .font_features(crate::ui::theme::tabular_figures())
                                .text_size(rems(TEXT_MONO_REM))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent)
                                .child(format!(":{port}")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(port_entry.name.clone()),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .opacity(0.0)
                                .group_hover(grp, |s| s.opacity(1.0))
                                .child(
                                    Button::new(("info-port-ext", p_ix))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::empty().path("icons/globe.svg").size(px(12.)))
                                        .tooltip(t(L10nKey::PanelBrowserTitle))
                                        .on_click(move |_, w, cx| {
                                            cb_ext(InfoAction::OpenPortExternal(port), w, cx);
                                        }),
                                ),
                        ),
                );
            }

            for (f_ix, fwd) in data.forwards.iter().enumerate() {
                let cb_tog = on_action.clone();
                let cb_del = on_action.clone();
                let cb_open = on_action.clone();
                let bind_port = fwd.bind_port;
                let can_open_in_browser = fwd.kind == ForwardKindUi::Local && fwd.active;
                let spec = match fwd.kind {
                    ForwardKindUi::Dynamic => format!("{} :{}", fwd.kind.flag(), fwd.bind_port),
                    _ => format!(
                        "{} :{} → {}:{}",
                        fwd.kind.flag(),
                        fwd.bind_port,
                        fwd.target_host,
                        fwd.target_port
                    ),
                };
                let dot_color = if !fwd.enabled {
                    theme.muted_foreground
                } else if fwd.error.is_some() {
                    theme.danger
                } else if fwd.active {
                    theme.success
                } else {
                    theme.warning
                };
                let status_label = if !fwd.enabled {
                    "OFF"
                } else if fwd.starting {
                    "..."
                } else {
                    "ON"
                };
                body = body.child(
                    v_flex()
                        .id(("info-fwd-row", f_ix))
                        .flex_none()
                        .w_full()
                        .px_2()
                        .py_0p5()
                        .rounded(px(6.))
                        .hover(move |s| s.bg(hover_bg))
                        .child(
                            h_flex()
                                .w_full()
                                .h(px(24.))
                                .gap_1p5()
                                .items_center()
                                .child(div().flex_none().size(px(6.)).rounded_full().bg(dot_color))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .font_features(crate::ui::theme::tabular_figures())
                                        .text_color(if fwd.enabled {
                                            theme.foreground
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child(spec),
                                )
                                .when(can_open_in_browser, |row| {
                                    row.child(
                                        Button::new(("info-fwd-open", f_ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(
                                                Icon::empty().path("icons/globe.svg").size(px(12.)),
                                            )
                                            .tooltip(t(L10nKey::PanelBrowserTitle))
                                            .on_click(move |_, w, cx| {
                                                cb_open(
                                                    InfoAction::OpenPortInBrowser(bind_port),
                                                    w,
                                                    cx,
                                                );
                                            }),
                                    )
                                })
                                .child(
                                    Button::new(("info-fwd-toggle", f_ix))
                                        .ghost()
                                        .xsmall()
                                        .label(status_label)
                                        .on_click(move |_, w, cx| {
                                            cb_tog(InfoAction::ToggleForward(f_ix), w, cx);
                                        }),
                                )
                                .child(
                                    Button::new(("info-fwd-del", f_ix))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::empty().path("icons/close.svg").size(px(10.)))
                                        .on_click(move |_, w, cx| {
                                            cb_del(InfoAction::DeleteForward(f_ix), w, cx);
                                        }),
                                ),
                        )
                        .when_some(fwd.error.as_ref(), |col, err| {
                            col.child(
                                div()
                                    .w_full()
                                    .pl_3()
                                    .pb_0p5()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .truncate()
                                    .child(err.clone()),
                            )
                        }),
                );
            }
        }
    }

    body.into_any_element()
}

pub(crate) fn render_monitor_tab(
    snapshot: &MetricsSnapshot,
    ui: &MonitorUiState,
    window: &mut Window,
    cx: &mut App,
    on_action: impl Fn(MonitorAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme().clone();
    let on_action = Rc::new(on_action);
    let cpu_pct = snapshot.cpu_percent.unwrap_or(0.0);
    let ram_used = snapshot.ram_used_bytes.unwrap_or(0);
    let ram_total = snapshot.ram_total_bytes.unwrap_or(1).max(1);
    let gpu_pct = snapshot.gpu_percent.unwrap_or(0.0);
    let gpu_vram = snapshot
        .gpu_vram_used
        .map(|b| format!("VRAM {}", format_bytes_gb(b)));

    let net_rx = snapshot.net_rx_bps.unwrap_or(0);
    let net_tx = snapshot.net_tx_bps.unwrap_or(0);
    let (disk_val, disk_meta, disk_pct) = snapshot.disk.as_ref().map_or_else(
        || ("—".into(), None, 0.0_f32),
        |d| match d.state() {
            lyrel_foundation::host::disk::DiskState::Scanned(scan) => {
                let size = scan.size_bytes();
                let total = scan.volume_total_bytes();
                let pct = total
                    .filter(|&t| t > 0)
                    .map(|t| ((size as f64 / t as f64) * 100.0).clamp(0.0, 100.0) as f32)
                    .unwrap_or(0.0);
                (
                    format_bytes_gb(size),
                    total.map(|t| format!("/ {}", format_bytes_gb(t))),
                    pct,
                )
            }
            lyrel_foundation::host::disk::DiskState::Unavailable(_) => ("—".into(), None, 0.0),
        },
    );

    let filter_q = ui.filter_input.read(cx).value().trim().to_ascii_lowercase();
    let mut filtered_procs: Vec<_> = snapshot
        .procs
        .as_ref()
        .map(|p| p.procs.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    if ui.scope_current_pane {
        if !ui.pane_pids.is_empty() {
            filtered_procs.retain(|p| ui.pane_pids.contains(&p.pid));
        } else if let Some(pid) = ui.active_pid {
            filtered_procs.retain(|p| p.pid == pid);
        }
    }
    if !filter_q.is_empty() {
        filtered_procs.retain(|p| {
            p.name.to_ascii_lowercase().contains(&filter_q) || p.pid.to_string().contains(&filter_q)
        });
    }
    if ui.sort_by_memory {
        filtered_procs.sort_by_key(|a| std::cmp::Reverse(a.rss));
    } else {
        filtered_procs.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    // Prefer authoritative `snapshot.lyrel_usage` (`LyrelUsageState::Sample`),
    // merged with any visible `lyrel*` desktop/holder processes in `snapshot.procs`.
    let (lyrel_proc_cpu, lyrel_proc_rss, lyrel_proc_rows): (
        f32,
        u64,
        Vec<(String, u32, f32, u64)>,
    ) = snapshot
        .procs
        .as_ref()
        .map(|procs| {
            let mut rows = Vec::new();
            let mut total_c = 0.0_f32;
            let mut total_r = 0_u64;
            for p in &procs.procs {
                let lower = p.name.to_ascii_lowercase();
                if lower.starts_with("lyrel") {
                    total_c += p.cpu_percent;
                    total_r = total_r.saturating_add(p.rss);
                    rows.push((p.name.clone(), p.pid, p.cpu_percent, p.rss));
                }
            }
            (total_c, total_r, rows)
        })
        .unwrap_or_default();

    let (lyrel_cpu, lyrel_rss, lyrel_ready) = match snapshot.lyrel_usage.as_ref().map(|u| u.state())
    {
        Some(LyrelUsageState::Sample(sample)) => {
            let srv = sample.server();
            let already_counted = lyrel_proc_rows
                .iter()
                .any(|(_, pid, _, _)| *pid == srv.pid());
            if already_counted {
                (lyrel_proc_cpu, lyrel_proc_rss, true)
            } else {
                (
                    lyrel_proc_cpu + srv.cpu_percent(),
                    lyrel_proc_rss.saturating_add(srv.memory_used_bytes()),
                    true,
                )
            }
        }
        _ => (lyrel_proc_cpu, lyrel_proc_rss, !lyrel_proc_rows.is_empty()),
    };

    let mut proc_rows = v_flex().w_full().gap_0p5();
    let row_hover = theme.muted.opacity(0.45);
    for (pidx, proc_row) in filtered_procs.into_iter().take(80).enumerate() {
        let mem_mb = proc_row.rss / (1024 * 1024);
        let pid = proc_row.pid;
        let started = proc_row.started;
        let on_kill = on_action.clone();
        let grp_name = SharedString::from(format!("mon-proc-grp-{pidx}"));
        let is_root = ui.active_pid == Some(pid);
        proc_rows = proc_rows.child(
            h_flex()
                .id(("mon-proc-row", pidx))
                .group(grp_name.clone())
                .flex_none()
                .w_full()
                .h(px(26.))
                .px_1p5()
                .rounded_sm()
                .gap_2()
                .items_center()
                .text_xs()
                .font_features(crate::ui::theme::tabular_figures())
                .hover(move |s| s.bg(row_hover))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(!is_root && ui.scope_current_pane, |d| d.pl_3())
                        .text_color(theme.foreground)
                        .child(proc_row.name.clone()),
                )
                .child(
                    div()
                        .w(px(46.))
                        .flex_none()
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(pid.to_string()),
                )
                .child(
                    div()
                        .w(px(40.))
                        .flex_none()
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format!("{:.1}%", proc_row.cpu_percent)),
                )
                .child(
                    div()
                        .w(px(52.))
                        .flex_none()
                        .text_right()
                        .text_color(theme.muted_foreground)
                        .child(format!("{mem_mb} MB")),
                )
                .child(
                    div()
                        .id(("mon-proc-kill", pidx))
                        .flex_none()
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .text_color(theme.danger)
                        .opacity(0.0)
                        .group_hover(grp_name, |s| s.opacity(1.0))
                        .hover(|s| s.bg(theme.danger.opacity(0.15)))
                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                            cx.stop_propagation();
                            on_kill(MonitorAction::KillProcess(pid, started), w, cx);
                        })
                        .child("×"),
                ),
        );
    }

    let hostname = if snapshot.hostname.is_empty() {
        t(L10nKey::RemoteThisComputer).to_string()
    } else {
        snapshot.hostname.to_ascii_uppercase()
    };
    let range_secs = ui.range.seconds();

    let spark_card = |id: &'static str,
                      title: &'static str,
                      right_meta: Option<String>,
                      big_val: String,
                      sub_val: Option<String>,
                      line: bool,
                      scale: f32,
                      samples: &std::collections::VecDeque<f32>,
                      accent: gpui_kit::Hsla| {
        let buckets = crate::ui::host_metrics::range_buckets(samples, range_secs, 28);
        let chart =
            crate::ui::host_metrics::trend_chart(id, buckets, line, accent, scale, None, 22.);
        v_flex()
            .flex_1()
            .min_w_0()
            .p_2p5()
            .gap_1p5()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.6))
            .font_features(crate::ui::theme::tabular_figures())
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title)
                    .when_some(right_meta, |r, m| r.child(m)),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(big_val),
            )
            .when_some(sub_val, |col, sub| {
                col.child(
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(sub),
                )
            })
            .child(chart)
    };

    let disk_card = v_flex()
        .id("monitor-disk-card")
        .flex_1()
        .min_w_0()
        .p_2p5()
        .gap_1p5()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background.opacity(0.6))
        .font_features(crate::ui::theme::tabular_figures())
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(L10nKey::MonitorColDisk))
                .when_some(disk_meta, |r, m| r.child(m)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(disk_val),
        )
        .when(!ui.disk_dir_label.is_empty(), |col| {
            col.child(
                div()
                    .w_full()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(ui.disk_dir_label.clone()),
            )
        })
        .child(
            div()
                .w_full()
                .h(px(6.))
                .mt_1()
                .rounded_full()
                .bg(theme.muted)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui_kit::relative(disk_pct / 100.0))
                        .rounded_full()
                        .bg(theme.primary),
                ),
        );

    let range_btn = |id: &'static str, range: MonitorRange, label: &'static str| {
        let active = ui.range == range;
        let cb = on_action.clone();
        div()
            .id(id)
            .px_1p5()
            .py_0p5()
            .rounded_md()
            .cursor_pointer()
            .when(active, |d| d.bg(theme.muted).text_color(theme.foreground))
            .when(!active, |d| {
                d.text_color(theme.muted_foreground)
                    .hover(|s| s.text_color(theme.foreground))
            })
            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                cb(MonitorAction::SetRange(range), w, cx);
            })
            .child(label)
    };

    let cb_lyrel = on_action.clone();
    let cb_host = on_action.clone();
    let cb_pane = on_action.clone();
    let cb_cpu = on_action.clone();
    let cb_mem = on_action.clone();

    v_flex()
        .id("right-panel-monitor-body")
        .size_full()
        .p_3()
        .gap_2p5()
        .overflow_y_scroll()
        .child(
            h_flex()
                .flex_none()
                .w_full()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::empty()
                                .path("icons/machine-local.svg")
                                .size(px(13.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(hostname),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(range_btn(
                            "monitor-range-2m",
                            MonitorRange::TwoMinutes,
                            t(L10nKey::MonitorRangeTwoMinutes),
                        ))
                        .child(range_btn(
                            "monitor-range-15m",
                            MonitorRange::QuarterHour,
                            t(L10nKey::MonitorRangeQuarterHour),
                        ))
                        .child(range_btn(
                            "monitor-range-1h",
                            MonitorRange::Hour,
                            t(L10nKey::MonitorRangeHour),
                        )),
                ),
        )
        .child(
            h_flex()
                .flex_none()
                .w_full()
                .gap_2()
                .child(spark_card(
                    "monitor-cpu-spark",
                    "CPU",
                    None,
                    format!("{:.0}%", cpu_pct.round()),
                    None,
                    false,
                    100.0,
                    &snapshot.cpu_history,
                    theme.accent,
                ))
                .child(spark_card(
                    "monitor-ram-spark",
                    t(L10nKey::MonitorColMemory),
                    Some(format!("/ {}", format_bytes_gb(ram_total))),
                    format_bytes_gb(ram_used),
                    None,
                    true,
                    100.0,
                    &snapshot.ram_history,
                    theme.success,
                )),
        )
        .when(snapshot.gpu_percent.is_some(), |col| {
            col.child(div().flex_none().w_full().child(spark_card(
                "monitor-gpu-spark",
                "GPU",
                gpu_vram.clone(),
                format!("{:.0}%", gpu_pct.round()),
                snapshot.gpu_name.clone(),
                false,
                100.0,
                &snapshot.gpu_history,
                theme.warning,
            )))
        })
        .child(
            h_flex()
                .flex_none()
                .w_full()
                .gap_2()
                .child(spark_card(
                    "monitor-net-spark",
                    t(L10nKey::MonitorColNetwork),
                    None,
                    format!("↓ {}", format_rate(net_rx)),
                    Some(format!("↑ {}", format_rate(net_tx))),
                    true,
                    snapshot
                        .net_history
                        .iter()
                        .copied()
                        .fold(64.0_f32, f32::max),
                    &snapshot.net_history,
                    theme.warning,
                ))
                .child(disk_card),
        )
        .child({
            let lyrel_disc = crate::ui::tree_disclosure::sample(
                "monitor-lyrel-tree",
                ui.lyrel_expanded,
                lyrel_proc_rows.len(),
                window,
                cx,
            );
            v_flex()
                .flex_none()
                .w_full()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background.opacity(0.6))
                .child(
                    h_flex()
                        .id("monitor-lyrel-toggle")
                        .w_full()
                        .px_2p5()
                        .py_1p5()
                        .gap_1p5()
                        .items_center()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                            cb_lyrel(MonitorAction::ToggleLyrelExpanded, w, cx);
                        })
                        .child(crate::ui::tree_disclosure::chevron(
                            lyrel_disc.progress,
                            px(11.),
                            theme.muted_foreground,
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("Lyrel"),
                        )
                        .child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(theme.muted)
                                .child(t(L10nKey::RemoteThisComputer)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_features(crate::ui::theme::tabular_figures())
                                .child(if lyrel_ready {
                                    format!(
                                        "CPU {:.1}% · RAM {} MB",
                                        lyrel_cpu,
                                        lyrel_rss / (1024 * 1024)
                                    )
                                } else {
                                    "CPU … · RAM …".to_string()
                                }),
                        ),
                )
                .when(lyrel_disc.show_children, |card| {
                    let mut breakdown = v_flex()
                        .px_3()
                        .py_1p5()
                        .gap_1()
                        .border_t_1()
                        .border_color(theme.border.opacity(0.5))
                        .text_xs()
                        .font_features(crate::ui::theme::tabular_figures())
                        .text_color(theme.muted_foreground);
                    for (name, pid, c, r) in &lyrel_proc_rows {
                        breakdown = breakdown.child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .child(format!("{name} ({pid})"))
                                .child(format!("{c:.1}% · {} MB", r / (1024 * 1024))),
                        );
                    }
                    let natural_h = (lyrel_proc_rows.len() as f32) * 20.0 + 14.0;
                    card.child(crate::ui::tree_disclosure::wrap_children(
                        "monitor-lyrel-children",
                        lyrel_disc,
                        natural_h,
                        breakdown,
                    ))
                })
        })
        .child(
            v_flex()
                .flex_none()
                .w_full()
                .mt_1()
                .gap_1p5()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child(t(L10nKey::MonitorProcsTitle)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .id("monitor-scope-host")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .when(!ui.scope_current_pane, |d| {
                                            d.bg(theme.muted).text_color(theme.foreground)
                                        })
                                        .when(ui.scope_current_pane, |d| {
                                            d.text_color(theme.muted_foreground)
                                        })
                                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                            cb_host(
                                                MonitorAction::SetScopeCurrentPane(false),
                                                w,
                                                cx,
                                            );
                                        })
                                        .child(t(L10nKey::MonitorScopeHost)),
                                )
                                .child(
                                    div()
                                        .id("monitor-scope-pane")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .when(ui.scope_current_pane, |d| {
                                            d.bg(theme.muted).text_color(theme.foreground)
                                        })
                                        .when(!ui.scope_current_pane, |d| {
                                            d.text_color(theme.muted_foreground)
                                        })
                                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                            cb_pane(
                                                MonitorAction::SetScopeCurrentPane(true),
                                                w,
                                                cx,
                                            );
                                        })
                                        .child(t(L10nKey::MonitorScopeCurrentPane)),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .h(px(28.))
                        .px_2()
                        .gap_1p5()
                        .items_center()
                        .rounded_md()
                        .bg(theme.muted.opacity(0.6))
                        .child(
                            Icon::empty()
                                .path("icons/search.svg")
                                .size(px(12.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&ui.filter_input).appearance(false).xsmall()),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .px_1p5()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(div().flex_1().min_w_0().child(t(L10nKey::MonitorColName)))
                        .child(
                            div()
                                .w(px(46.))
                                .flex_none()
                                .text_right()
                                .child(t(L10nKey::MonitorColPid)),
                        )
                        .child(
                            div()
                                .id("monitor-sort-cpu")
                                .w(px(44.))
                                .flex_none()
                                .text_right()
                                .cursor_pointer()
                                .when(!ui.sort_by_memory, |d| {
                                    d.font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                })
                                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                    cb_cpu(MonitorAction::SetSortByMemory(false), w, cx);
                                })
                                .child(if !ui.sort_by_memory {
                                    format!("{} ↓", t(L10nKey::MonitorColCpu))
                                } else {
                                    t(L10nKey::MonitorColCpu).to_string()
                                }),
                        )
                        .child(
                            div()
                                .id("monitor-sort-mem")
                                .w(px(56.))
                                .flex_none()
                                .text_right()
                                .cursor_pointer()
                                .when(ui.sort_by_memory, |d| {
                                    d.font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                })
                                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                    cb_mem(MonitorAction::SetSortByMemory(true), w, cx);
                                })
                                .child(if ui.sort_by_memory {
                                    format!("{} ↓", t(L10nKey::MonitorColMemory))
                                } else {
                                    t(L10nKey::MonitorColMemory).to_string()
                                }),
                        ),
                )
                .child(proc_rows),
        )
        .into_any_element()
}

fn sanitize_session_title(raw: &str) -> String {
    let trimmed = raw.trim();
    let cleaned = trimmed.trim_start_matches(|c: char| {
        let code = c as u32;
        code >= 0x1F000 || (0x2600..=0x27BF).contains(&code) || (0xE000..=0xF8FF).contains(&code)
    });
    let s = cleaned.trim();
    if s.is_empty() {
        trimmed.to_string()
    } else {
        s.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_sessions_tab(
    sessions: &[lyrel_foundation::core::agent_history::PastSession],
    current_cwd: &Path,
    filter_current_dir: bool,
    search_input: &Entity<InputState>,
    cx: &App,
    on_toggle_scope: impl Fn(&mut Window, &mut App) + 'static,
    on_refresh: impl Fn(&mut Window, &mut App) + 'static,
    on_action: impl Fn(SessionRowAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let hover_bg = theme.muted.opacity(0.6);
    let on_action = Rc::new(on_action);
    let query = search_input.read(cx).value().trim().to_ascii_lowercase();
    let cwd_norm = current_cwd
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let short_dir = crate::ui::tab_sidebar::short_path_label(&current_cwd.to_string_lossy());
    let now_secs = crate::ui::home::now_secs();

    let filtered: Vec<_> = sessions
        .iter()
        .filter(|s| {
            if filter_current_dir {
                let s_dir = s
                    .cwd
                    .as_ref()
                    .map(|p| p.to_string_lossy().replace('\\', "/").to_ascii_lowercase())
                    .unwrap_or_default();
                if !s_dir.starts_with(&cwd_norm) && s_dir != cwd_norm {
                    return false;
                }
            }
            if !query.is_empty() {
                let title_ok = s.title.to_ascii_lowercase().contains(&query);
                let agent_ok = s.agent.display_name().to_ascii_lowercase().contains(&query);
                let id_ok = s.id.to_ascii_lowercase().contains(&query);
                return title_ok || agent_ok || id_ok;
            }
            true
        })
        .take(200)
        .collect();

    let header = v_flex()
        .flex_none()
        .w_full()
        .px_3()
        .pt_2p5()
        .pb_2()
        .gap_2()
        .child(
            h_flex()
                .id("sessions-dir-scope")
                .w_full()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .text_xs()
                .text_color(theme.muted_foreground)
                .on_mouse_down(MouseButton::Left, move |_, w, cx| on_toggle_scope(w, cx))
                .child(div().flex_none().child(t(L10nKey::PanelCwd)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.foreground)
                        .child(if filter_current_dir {
                            short_dir
                        } else {
                            t(L10nKey::SearchTabAll).to_string()
                        }),
                )
                .child(
                    Icon::empty()
                        .path("icons/chevron-down.svg")
                        .size(px(11.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .id("sessions-refresh-btn")
                        .ml_1()
                        .p(px(3.))
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                            cx.stop_propagation();
                            on_refresh(w, cx);
                        })
                        .child(
                            Icon::empty()
                                .path("icons/refresh-cw.svg")
                                .size(px(11.))
                                .text_color(theme.muted_foreground),
                        ),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .h(px(28.))
                .px_2()
                .gap_1p5()
                .items_center()
                .rounded_md()
                .bg(theme.muted.opacity(0.6))
                .child(
                    Icon::empty()
                        .path("icons/search.svg")
                        .size(px(12.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(search_input).appearance(false).xsmall()),
                ),
        );

    let mut list = v_flex()
        .id("right-panel-sessions-list")
        .flex_1()
        .min_h_0()
        .px_2()
        .pb_3()
        .gap_1()
        .overflow_y_scroll();

    if filtered.is_empty() {
        list = list.child(
            div()
                .flex_none()
                .px_2()
                .py_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(L10nKey::PanelSessionsEmpty)),
        );
    } else {
        for (idx, session) in filtered.into_iter().enumerate() {
            let raw_title = if session.title.trim().is_empty() {
                session.id.as_str()
            } else {
                session.title.as_str()
            };
            let title = sanitize_session_title(raw_title);
            let cwd_label = session
                .cwd
                .as_ref()
                .map(|p| crate::ui::tab_sidebar::short_path_label(&p.to_string_lossy()))
                .unwrap_or_default();
            let agent_name = session.agent.display_name().to_owned();
            let updated_secs = if session.updated > 10_000_000_000 {
                session.updated / 1000
            } else {
                session.updated
            };
            let rel_time = if updated_secs > 0 {
                crate::ui::home::relative_time(now_secs, updated_secs)
            } else {
                String::new()
            };
            let sess_click = session.clone();
            let sess_menu = session.clone();
            let cb_click = on_action.clone();
            let cb_menu = on_action.clone();
            list = list.child(
                v_flex()
                    .id(("session-history-row", idx))
                    .flex_none()
                    .w_full()
                    .px_2()
                    .py_1p5()
                    .gap_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                        if ev.modifiers.alt {
                            cb_click(
                                SessionRowAction::ResumeSplit(sess_click.clone()),
                                window,
                                cx,
                            );
                        } else {
                            cb_click(SessionRowAction::Resume(sess_click.clone()), window, cx);
                        }
                    })
                    .context_menu(move |menu, _w, _cx| {
                        let s1 = sess_menu.clone();
                        let s2 = sess_menu.clone();
                        let s3 = sess_menu.id.clone();
                        let s4 = sess_menu.clone();
                        let c1 = cb_menu.clone();
                        let c2 = cb_menu.clone();
                        let c3 = cb_menu.clone();
                        let c4 = cb_menu.clone();
                        menu.item(PopupMenuItem::new(t(L10nKey::SwitcherHintOpen)).on_click(
                            move |_, w, cx| c1(SessionRowAction::Resume(s1.clone()), w, cx),
                        ))
                        .item(PopupMenuItem::new(t(L10nKey::AppMenuSplitRight)).on_click(
                            move |_, w, cx| c2(SessionRowAction::ResumeSplit(s2.clone()), w, cx),
                        ))
                        .separator()
                        .item(PopupMenuItem::new(t(L10nKey::CmdCopySessionId)).on_click(
                            move |_, w, cx| c3(SessionRowAction::CopyId(s3.clone()), w, cx),
                        ))
                        .item(
                            PopupMenuItem::new(t(L10nKey::Delete)).on_click(move |_, w, cx| {
                                c4(SessionRowAction::Delete(s4.clone()), w, cx)
                            }),
                        )
                    })
                    .occlude(true)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(TEXT_REM))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .bg(theme.muted)
                                    .text_size(px(10.5))
                                    .text_color(theme.muted_foreground)
                                    .child(SharedString::from(agent_name)),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(META_REM))
                                    .text_color(theme.muted_foreground)
                                    .child(SharedString::from(cwd_label)),
                            )
                            .when(!rel_time.is_empty(), |r| {
                                r.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground.opacity(0.8))
                                        .child(SharedString::from(rel_time)),
                                )
                            }),
                    ),
            );
        }
    }

    v_flex()
        .id("right-panel-sessions-body")
        .size_full()
        .child(header)
        .child(list)
        .into_any_element()
}

pub(crate) struct ParkedPaneItem {
    pub(crate) index: usize,
    pub(crate) title: String,
    pub(crate) cwd: String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ParkedDeckAction {
    Restore(usize),
    Close(usize),
    Dismiss,
}

/// Top-centered Parked Deck card fan hanging directly below the titlebar Park
/// button (matching `main`'s `parked_deck.rs` placement and interaction).
pub(crate) fn render_parked_deck_overlay(
    items: &[ParkedPaneItem],
    window: &Window,
    cx: &App,
    on_action: impl Fn(ParkedDeckAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let on_action = Rc::new(on_action);
    let on_backdrop = on_action.clone();
    let on_close_btn = on_action.clone();

    let mut cards = v_flex()
        .id("parked-deck-cards")
        .w_full()
        .gap_1p5()
        .max_h(px(340.))
        .overflow_y_scroll();
    if items.is_empty() {
        cards = cards.child(
            div()
                .flex_none()
                .py_4()
                .text_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(L10nKey::ParkedEmpty)),
        );
    } else {
        for item in items {
            let idx = item.index;
            let on_restore = on_action.clone();
            let on_drop = on_action.clone();
            cards = cards.child(
                h_flex()
                    .id(("parked-card", idx))
                    .flex_none()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.muted.opacity(0.45)))
                    .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                        on_restore(ParkedDeckAction::Restore(idx), w, cx);
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(SharedString::from(item.title.clone())),
                            )
                            .when(!item.cwd.is_empty(), |col| {
                                col.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(SharedString::from(item.cwd.clone())),
                                )
                            }),
                    )
                    .child(
                        Button::new(("parked-close", idx))
                            .ghost()
                            .xsmall()
                            .icon(Icon::empty().path("icons/close.svg").size(px(11.)))
                            .on_click(move |_, w, cx| {
                                on_drop(ParkedDeckAction::Close(idx), w, cx);
                            }),
                    ),
            );
        }
    }

    let deck = v_flex()
        .id("parked-deck-popover")
        .occlude()
        .w(px(360.))
        .p_3()
        .gap_2()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(format!("{} ({})", t(L10nKey::ParkedDeckTitle), items.len())),
                )
                .child(
                    Button::new("parked-deck-dismiss")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path("icons/close.svg").size(px(11.)))
                        .on_click(move |_, w, cx| {
                            on_close_btn(ParkedDeckAction::Dismiss, w, cx);
                        }),
                ),
        )
        .child(cards);

    let animated_deck: AnyElement = if crate::ui::motion::is_reduced(cx) {
        deck.into_any_element()
    } else {
        let offset = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window);
        deck.with_animation(
            "parked-deck-enter",
            crate::ui::motion::entrance(cx),
            move |el, delta| el.opacity(delta).mt(-offset * (1.0 - delta)),
        )
        .into_any_element()
    };

    div()
        .id("parked-deck-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(50.))
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            on_backdrop(ParkedDeckAction::Dismiss, w, cx);
        })
        .child(animated_deck)
        .into_any_element()
}
