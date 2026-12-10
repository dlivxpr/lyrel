//! 设置中心视图（13 个导航分组、搜索设置框、仅显示已修改开关、标准双列偏好行与实时主题切换），与 main 1:1 对齐。

use chrono::Datelike as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{AnimationExt as _, TestSupportExt as _};
use gpui_kit::{
    App, BorrowAppContext as _, ClipboardItem, Context, ElementId, Entity, FontWeight, MouseButton,
    Render, SharedString, StatefulInteractiveElement as _, Subscription, Window, div, prelude::*,
    px,
};
use lyrel_foundation::core::agent_hooks::{HookAgent, HooksState};
use lyrel_foundation::core::config::{
    BellMode, ConfirmClose, CursorStyle, DiffViewMode, DocumentLayout, ExternalLinkPolicy,
    KeybindingOverride, MotionPreference, MouseZoomModifier, NewTabPosition, NotificationPosition,
    NotifyMode, PaneDensity, PaneHeaderVisibility, SemanticTokensMode, StartupMode, WindowBackdrop,
};
use lyrel_foundation::core::lsp::{BUILTIN_LSP_PRESETS, LspActivationMode};
use lyrel_foundation::host::SharedHost;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use lyrel_ui_base::presets;

#[derive(Clone, Debug)]
struct CachedHookEntry {
    agent: HookAgent,
    state: HooksState,
    target_display: String,
    parent_dir: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    #[default]
    General,
    Appearance,
    Toolbar,
    Terminal,
    Editor,
    Input,
    Ssh,
    Integrations,
    Skills,
    Statistics,
    Sessions,
    Usage,
    About,
}

impl SettingsSection {
    pub(crate) const ALL: [Self; 13] = [
        Self::General,
        Self::Appearance,
        Self::Toolbar,
        Self::Terminal,
        Self::Editor,
        Self::Input,
        Self::Ssh,
        Self::Integrations,
        Self::Skills,
        Self::Statistics,
        Self::Sessions,
        Self::Usage,
        Self::About,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::General => t(L10nKey::SettingsNavGeneral),
            Self::Appearance => t(L10nKey::SettingsNavAppearance),
            Self::Toolbar => t(L10nKey::SettingsNavToolbar),
            Self::Terminal => t(L10nKey::SettingsNavTerminal),
            Self::Editor => t(L10nKey::SettingsNavEditor),
            Self::Input => t(L10nKey::SettingsNavInput),
            Self::Ssh => t(L10nKey::SettingsNavSsh),
            Self::Integrations => t(L10nKey::SettingsNavAgents),
            Self::Skills => t(L10nKey::SettingsNavSkills),
            Self::Statistics => t(L10nKey::StatisticsTitle),
            Self::Sessions => t(L10nKey::SettingsNavSessions),
            Self::Usage => t(L10nKey::SettingsNavUsage),
            Self::About => t(L10nKey::SettingsNavAbout),
        }
    }

    pub(crate) fn icon_path(self) -> &'static str {
        match self {
            Self::General => "icons/settings/general.svg",
            Self::Appearance => "icons/settings/appearance.svg",
            Self::Toolbar => "icons/panel-left.svg",
            Self::Terminal => "icons/settings/terminal.svg",
            Self::Editor => "icons/file.svg",
            Self::Input => "icons/settings/keyboard.svg",
            Self::Ssh => "icons/settings/ssh.svg",
            Self::Integrations => "icons/settings/integrations.svg",
            Self::Skills => "icons/settings/integrations.svg",
            Self::Statistics => "icons/settings/integrations.svg",
            Self::Sessions => "icons/settings/terminal.svg",
            Self::Usage => "icons/settings/integrations.svg",
            Self::About => "icons/settings/about.svg",
        }
    }
}

pub(crate) struct SettingsView {
    section: SettingsSection,
    host: SharedHost,
    focus: Option<gpui_kit::FocusHandle>,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    search_query: String,
    only_modified: bool,
    status_message: Option<String>,
    recording_action: Option<String>,
    editing_shortcuts: bool,
    cached_hooks: Option<Vec<CachedHookEntry>>,
    loading_hooks: bool,
    agent_filter_input: Option<Entity<InputState>>,
    _agent_filter_sub: Option<Subscription>,
    agent_filter: String,
    cached_skills: Option<Vec<(String, String, Option<String>)>>,
    lyrel_guide_status: Option<lyrel_foundation::core::lyrel_skill::LyrelSkillStatus>,
    loading_skills: bool,
    skill_search_input: Option<Entity<InputState>>,
    _skill_search_sub: Option<Subscription>,
    skill_search: String,
    selected_skill: Option<usize>,
    cached_sessions: Option<Vec<lyrel_foundation::core::agent_history::PastSession>>,
    loading_sessions: bool,
    session_search_input: Option<Entity<InputState>>,
    _session_search_sub: Option<Subscription>,
    session_search: String,
    selected_session_ix: Option<usize>,
    stats_period: lyrel_insights::statistics::Period,
    stats_year: i32,
    stats_metric: lyrel_insights::statistics::analysis::Metric,
    stats_agent_filter: Option<String>,
    stats_show_details: bool,
    stats_selected_day: Option<chrono::NaiveDate>,
    cached_stats: Option<lyrel_insights::statistics::Snapshot>,
    loading_stats: bool,
    usage_accounts: Option<lyrel_insights::usage::accounts::Accounts>,
    usage_adding: bool,
    usage_adding_provider: &'static str,
    usage_name_input: Option<Entity<InputState>>,
    usage_token_input: Option<Entity<InputState>>,
    runtime_status: Option<lyrel_wire::push::RuntimeStatusInfo>,
    loading_runtime_status: bool,
    proxy_input: Option<Entity<InputState>>,
    _proxy_sub: Option<Subscription>,
    ssh_filter_input: Option<Entity<InputState>>,
    _ssh_filter_sub: Option<Subscription>,
    ssh_filter: String,
    ssh_adding: bool,
    ssh_name_input: Option<Entity<InputState>>,
    ssh_host_input: Option<Entity<InputState>>,
    ssh_user_input: Option<Entity<InputState>>,
    ssh_port_input: Option<Entity<InputState>>,
    ssh_password_input: Option<Entity<InputState>>,
}

impl SettingsView {
    pub(crate) fn new(section: SettingsSection) -> Self {
        let cur_year = chrono::Local::now().year();
        Self {
            section,
            host: lyrel_host::local::shared(),
            focus: None,
            search_input: None,
            _search_sub: None,
            search_query: String::new(),
            only_modified: false,
            status_message: None,
            recording_action: None,
            editing_shortcuts: false,
            cached_hooks: None,
            loading_hooks: false,
            agent_filter_input: None,
            _agent_filter_sub: None,
            agent_filter: String::new(),
            cached_skills: None,
            lyrel_guide_status: None,
            loading_skills: false,
            skill_search_input: None,
            _skill_search_sub: None,
            skill_search: String::new(),
            selected_skill: None,
            cached_sessions: None,
            loading_sessions: false,
            session_search_input: None,
            _session_search_sub: None,
            session_search: String::new(),
            selected_session_ix: None,
            stats_period: lyrel_insights::statistics::Period::Month,
            stats_year: cur_year,
            stats_metric: lyrel_insights::statistics::analysis::Metric::Tokens,
            stats_agent_filter: None,
            stats_show_details: false,
            stats_selected_day: None,
            cached_stats: None,
            loading_stats: false,
            usage_accounts: None,
            usage_adding: false,
            usage_adding_provider: "DeepSeek",
            usage_name_input: None,
            usage_token_input: None,
            runtime_status: None,
            loading_runtime_status: false,
            proxy_input: None,
            _proxy_sub: None,
            ssh_filter_input: None,
            _ssh_filter_sub: None,
            ssh_filter: String::new(),
            ssh_adding: false,
            ssh_name_input: None,
            ssh_host_input: None,
            ssh_user_input: None,
            ssh_port_input: None,
            ssh_password_input: None,
        }
    }

    pub(crate) fn new_in_window(
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SearchSettings)));
        let sub = cx.subscribe_in(&input, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let mut s = Self::new(section);
        s.focus = Some(cx.focus_handle());
        s.search_input = Some(input);
        s._search_sub = Some(sub);
        s
    }

    fn ensure_hooks_loaded(&mut self, cx: &mut Context<Self>) {
        if self.cached_hooks.is_some() || self.loading_hooks {
            return;
        }
        self.loading_hooks = true;
        let host = self.host.clone();
        let launch_cmds = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move {
                    let home = host
                        .agent_environment()
                        .ok()
                        .and_then(|env| env.get("USERPROFILE").or_else(|| env.get("HOME")).cloned())
                        .map(std::path::PathBuf::from);
                    let Some(base_tgt) =
                        lyrel_foundation::core::agent_hooks::HookTarget::local(&*host)
                    else {
                        return Vec::new();
                    };
                    let tgt = base_tgt.with_launch_commands(&launch_cmds);
                    HookAgent::ALL
                        .into_iter()
                        .map(|ha| {
                            let st = lyrel_foundation::core::agent_hooks::hooks_state(&tgt, ha);
                            let disp = ha.target_display(&tgt);
                            let expanded = if let Some(rest) =
                                disp.strip_prefix("~/").or_else(|| disp.strip_prefix("~\\"))
                            {
                                home.as_ref().map(|h| h.join(rest))
                            } else {
                                Some(std::path::PathBuf::from(&disp))
                            };
                            let parent =
                                expanded.and_then(|p| p.parent().map(std::path::Path::to_path_buf));
                            CachedHookEntry {
                                agent: ha,
                                state: st,
                                target_display: disp,
                                parent_dir: parent,
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cached_hooks = Some(entries);
                this.loading_hooks = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn focus_search(&self, window: &mut Window, cx: &mut App) {
        if let Some(inp) = &self.search_input {
            inp.update(cx, |i, cx| i.focus(window, cx));
        }
    }

    fn ensure_skills_loaded(&mut self, cx: &mut Context<Self>) {
        if self.cached_skills.is_some() || self.loading_skills {
            return;
        }
        self.loading_skills = true;
        let host = self.host.clone();
        let launch_cmds = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let (found, guide_st) = cx
                .background_executor()
                .spawn(async move {
                    let home = host
                        .agent_environment()
                        .ok()
                        .and_then(|env| env.get("USERPROFILE").or_else(|| env.get("HOME")).cloned())
                        .map(std::path::PathBuf::from)
                        .or_else(|| {
                            std::env::var_os("USERPROFILE")
                                .or_else(|| std::env::var_os("HOME"))
                                .map(std::path::PathBuf::from)
                        })
                        .unwrap_or_else(|| std::path::PathBuf::from("."));
                    let req = lyrel_insights::skills::ScanRequest::new(home)
                        .with_launch_commands(launch_cmds.clone());
                    let mut out: Vec<(String, String, Option<String>)> = Vec::new();
                    if let Ok(snap) = lyrel_insights::skills::scan(&*host, &req) {
                        for inst in snap.installations() {
                            out.push((
                                inst.name().to_owned(),
                                inst.path().display().to_string(),
                                inst.description().map(str::to_owned),
                            ));
                        }
                    }
                    out.sort_by(|a, b| a.0.cmp(&b.0));
                    let guide = lyrel_foundation::core::lyrel_skill::status(
                        &*host,
                        Some(&launch_cmds),
                        &lyrel_foundation::core::lyrel_skill::LyrelSkillTarget::Shared,
                    )
                    .ok();
                    (out, guide)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cached_skills = Some(found);
                this.lyrel_guide_status = guide_st;
                this.loading_skills = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_stats_loaded(&mut self, cx: &mut Context<Self>) {
        if self.cached_stats.is_some() || self.loading_stats {
            return;
        }
        self.loading_stats = true;
        let host = self.host.clone();
        let launch = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move {
                    let mut cache = lyrel_insights::statistics::StatisticsCache::default();
                    let mut sources = Vec::new();
                    for slug in ["omp", "pi", "kimi", "hermes", "opencode"] {
                        if let Ok(found) = cache.discover(&*host, slug, &launch) {
                            sources.extend(found);
                        }
                    }
                    lyrel_insights::statistics::scan(&*host, &sources, &mut cache).ok()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cached_stats = snap;
                this.loading_stats = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_usage_loaded(&mut self) {
        if self.usage_accounts.is_some() {
            return;
        }
        let dir =
            lyrel_foundation::core::config::config_dir_path().unwrap_or_else(std::env::temp_dir);
        let path = dir.join("usage-accounts.json");
        let vault = std::sync::Arc::new(crate::core::keychain::OsCredentialStore);
        if let Ok(acc) = lyrel_insights::usage::accounts::Accounts::load(path, vault) {
            self.usage_accounts = Some(acc);
        }
    }

    fn ensure_runtime_status_loaded(&mut self, cx: &mut Context<Self>) {
        if self.runtime_status.is_some() || self.loading_runtime_status {
            return;
        }
        self.loading_runtime_status = true;
        cx.spawn(async move |this, cx| {
            let info = cx
                .background_executor()
                .spawn(async move {
                    let state = lyrel_foundation::runtime_helpers::runtime_state_dir()?;
                    let mut client = lyrel_client::PushClient::prefer_current(&state).ok()??;
                    client.runtime_status().ok()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.runtime_status = info;
                this.loading_runtime_status = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_sessions_loaded(&mut self, cx: &mut Context<Self>) {
        if self.cached_sessions.is_some() || self.loading_sessions {
            return;
        }
        self.loading_sessions = true;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    lyrel_foundation::core::agent_history::Roots::local()
                        .map(|r| lyrel_foundation::core::agent_history::scan(&r, None))
                        .unwrap_or_default()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cached_sessions = Some(found);
                this.loading_sessions = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }

    fn mutate_config(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Config),
    ) {
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                f(cfg);
                cfg.save();
            });
            crate::ui::theme::apply_theme(Some(window), cx);
            let snapshot = cx.global::<Config>().clone();
            for (_, weak) in crate::ui::windows::WindowRegistry::open_windows(cx) {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |app, cx| app.apply_config(&snapshot, cx));
                }
            }
            cx.refresh_windows();
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn toggle_disk_history(&mut self, cx: &mut Context<Self>) -> bool {
        let mut enabled = true;
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.disk_history = !cfg.disk_history;
                enabled = cfg.disk_history;
                cfg.save();
            });
        }
        self.status_message = Some(format!(
            "Cold disk history {}",
            if enabled { "enabled" } else { "disabled" }
        ));
        cx.notify();
        enabled
    }

    #[cfg(test)]
    pub(crate) fn adjust_font_size(&mut self, delta: f32, cx: &mut Context<Self>) -> f32 {
        let mut next = 14.0;
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.font_size = (cfg.font_size + delta).clamp(
                    lyrel_foundation::core::config::FONT_SIZE_MIN,
                    lyrel_foundation::core::config::FONT_SIZE_MAX,
                );
                next = cfg.font_size;
                cfg.save();
            });
        }
        self.status_message = Some(format!("Terminal font size: {next:.0}px"));
        cx.notify();
        next
    }

    pub(crate) fn toggle_language(&mut self, cx: &mut Context<Self>) -> String {
        let mut next = "en".to_string();
        if cx.has_global::<Config>() {
            cx.update_global::<Config, _>(|cfg, _| {
                cfg.gui_language = match cfg.gui_language.as_str() {
                    "" | "system" => "zh-CN".to_string(),
                    "zh-CN" => "en".to_string(),
                    _ => String::new(),
                };
                next = cfg.gui_language.clone();
                cfg.save();
            });
            lyrel_ui_base::i18n::set_locale(&next);
            crate::ui::theme::set_menus(cx);
            cx.refresh_windows();
        }
        self.status_message = Some(format!("Language switched to {next}"));
        cx.notify();
        next
    }

    pub(crate) fn select_theme(
        &mut self,
        theme_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mutate_config(window, cx, |cfg| {
            cfg.theme_follow_system = false;
            cfg.theme_preset = theme_id.clone();
            cfg.theme = theme_id.clone();
        });
        self.status_message = Some(format!("已切换主题：{theme_id}"));
        cx.notify();
    }
}

fn pref_row(
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .py_3()
        .gap_6()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(desc.into()),
                ),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

fn section_heading(label: impl Into<SharedString>, cx: &App) -> gpui_kit::AnyElement {
    div()
        .mt_5()
        .mb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(label.into())
        .into_any_element()
}

fn ink_switch(
    id: &'static str,
    checked: bool,
    cx: &App,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let track_bg = if checked {
        theme.foreground
    } else {
        theme.muted
    };
    let knob_bg = theme.background;
    div()
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Switch)
        .aria_toggled(if checked {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .w(px(30.))
        .h(px(18.))
        .p(px(2.))
        .rounded_full()
        .border_1()
        .border_color(if checked {
            theme.foreground
        } else {
            theme.border
        })
        .bg(track_bg)
        .flex()
        .items_center()
        .when(checked, |d| d.justify_end())
        .when(!checked, |d| d.justify_start())
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_toggle(window, cx);
            cx.stop_propagation();
        })
        .child(div().size(px(12.)).rounded_full().bg(knob_bg).shadow_xs())
        .into_any_element()
}

fn cycle_btn(
    id: &'static str,
    label: impl Into<SharedString>,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .w(px(180.))
        .h(px(30.))
        .px_2p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .items_center()
        .justify_between()
        .cursor_pointer()
        .text_xs()
        .text_color(theme.foreground)
        .child(div().truncate().child(label.into()))
        .child(
            Icon::empty()
                .path("icons/settings/chevron-down.svg")
                .size(px(12.))
                .text_color(theme.muted_foreground),
        )
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let surface = crate::ui::theme::workspace_surface_color(cx);
        let hover_bg: gpui_kit::Hsla = cx
            .try_global::<presets::Surfaces>()
            .map(|s| gpui_kit::rgb(s.sidebar.hover).into())
            .unwrap_or_else(|| theme.muted.opacity(0.6));
        let selected_bg = theme.sidebar_accent;
        let cfg = cx
            .try_global::<Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let defaults = lyrel_foundation::core::config::Config::default();
        let query_lower = self.search_query.trim().to_ascii_lowercase();
        let only_modified = self.only_modified;

        let mut nav_list = v_flex()
            .id("settings-nav-list")
            .flex_1()
            .min_h_0()
            .gap_0p5()
            .overflow_y_scroll();
        for sec in SettingsSection::ALL {
            let active = self.section == sec;
            let active_alpha = gpui_kit::base::transition(
                format!("settings-nav-pill:{}", sec as usize),
                if active { 1.0_f32 } else { 0.0_f32 },
                crate::ui::motion::transition(crate::ui::motion::TRANSITION_MS, cx),
                window,
                cx,
            )
            .clamp(0.0, 1.0);
            nav_list = nav_list.child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "settings-sec-{sec:?}"
                    ))))
                    .test_support()
                    .w_full()
                    .h(px(32.))
                    .px_2p5()
                    .gap_2p5()
                    .items_center()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if active_alpha > 0.005 {
                        selected_bg.opacity(selected_bg.a * active_alpha)
                    } else {
                        theme.transparent
                    })
                    .hover(move |s| s.bg(if active { selected_bg } else { hover_bg }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.set_section(sec, cx)),
                    )
                    .child(
                        Icon::empty()
                            .path(sec.icon_path())
                            .size(px(15.))
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(sec.label()),
                    ),
            );
        }

        let sidebar = v_flex()
            .id("settings-nav-sidebar")
            .w(px(220.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme.sidebar_border)
            .bg(surface)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .pt(px(28.))
                    .px_3()
                    .pb_3()
                    .gap_3()
                    .when_some(self.search_input.clone(), |col, input| {
                        col.child(
                            h_flex()
                                .w_full()
                                .h(px(32.))
                                .px_2p5()
                                .gap_2()
                                .items_center()
                                .rounded_md()
                                .bg(theme.muted.opacity(0.65))
                                .child(
                                    Icon::empty()
                                        .path("icons/settings/search.svg")
                                        .size(px(13.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Input::new(&input).appearance(false).xsmall()),
                                ),
                        )
                    })
                    .child(nav_list),
            )
            .child(
                v_flex()
                    .w_full()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(t(L10nKey::SettingsModifiedOnly)),
                            )
                            .child(ink_switch(
                                "settings-only-modified",
                                self.only_modified,
                                cx,
                                {
                                    let entity = cx.entity().downgrade();
                                    move |_, cx| {
                                        let _ = entity.update(cx, |this, cx| {
                                            this.only_modified = !this.only_modified;
                                            cx.notify();
                                        });
                                    }
                                },
                            )),
                    ),
            );

        let page_body: gpui_kit::AnyElement = match self.section {
            SettingsSection::General => {
                self.render_sec_general(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Appearance => {
                self.render_sec_appearance(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Toolbar => {
                self.render_sec_toolbar(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Terminal => {
                self.render_sec_terminal(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Editor => {
                self.render_sec_editor(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Input => {
                self.render_sec_input(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Ssh => {
                self.render_sec_ssh(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Integrations => self.render_sec_integrations(
                &cfg,
                &defaults,
                &query_lower,
                only_modified,
                window,
                cx,
            ),
            SettingsSection::Skills => {
                self.render_sec_skills(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Statistics => {
                self.render_sec_statistics(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Sessions => {
                self.render_sec_sessions(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::Usage => {
                self.render_sec_usage(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
            SettingsSection::About => {
                self.render_sec_about(&cfg, &defaults, &query_lower, only_modified, window, cx)
            }
        };

        let content = v_flex()
            .id("settings-content-pane")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(crate::ui::theme::overlay_background(cx))
            .px(px(48.))
            .py_6()
            .overflow_y_scroll()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .mb_4()
                    .child(self.section.label()),
            )
            .when_some(self.status_message.as_ref(), |c, msg| {
                c.child(
                    div()
                        .mb_3()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .bg(theme.secondary.opacity(0.5))
                        .text_xs()
                        .text_color(theme.info)
                        .child(msg.clone()),
                )
            })
            .child({
                let section_body = div()
                    .id(("settings-section-body", self.section as usize))
                    .w_full()
                    .child(page_body);
                if crate::ui::motion::is_reduced(cx) {
                    section_body.into_any_element()
                } else {
                    let fade = gpui_kit::Animation::new(crate::ui::motion::animation_duration_ms(
                        crate::ui::motion::TRANSITION_MS,
                        cx,
                    ))
                    .with_easing(gpui_kit::ease_out_quint());
                    section_body
                        .with_animation(
                            ("settings-section-fade", self.section as usize),
                            fade,
                            |el, delta| el.opacity(delta),
                        )
                        .into_any_element()
                }
            });

        let mut root_view = h_flex()
            .id("settings-view")
            .test_support()
            .size_full()
            .bg(crate::ui::theme::overlay_background(cx))
            .text_color(theme.foreground)
            .on_key_down(
                cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    let Some(action) = this.recording_action.clone() else {
                        return;
                    };
                    let key = ev.keystroke.key.as_str();
                    if matches!(
                        key,
                        "control" | "shift" | "alt" | "platform" | "super" | "meta"
                    ) {
                        return;
                    }
                    if key == "escape" && !ev.keystroke.modifiers.modified() {
                        this.recording_action = None;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    let mut parts = Vec::new();
                    if ev.keystroke.modifiers.control {
                        parts.push("ctrl");
                    }
                    if ev.keystroke.modifiers.alt {
                        parts.push("alt");
                    }
                    if ev.keystroke.modifiers.shift {
                        parts.push("shift");
                    }
                    if ev.keystroke.modifiers.platform {
                        parts.push("cmd");
                    }
                    let chord = if parts.is_empty() {
                        key.to_owned()
                    } else {
                        format!("{}-{key}", parts.join("-"))
                    };
                    this.recording_action = None;
                    this.mutate_config(window, cx, move |c| {
                        c.keybindings
                            .insert(action, KeybindingOverride::Exact(vec![chord]));
                    });
                    crate::ui::keymap::rebind(cx);
                    cx.stop_propagation();
                }),
            );
        if let Some(fh) = &self.focus {
            root_view = root_view.track_focus(fh);
        }
        root_view.child(sidebar).child(content)
    }
}

impl SettingsView {
    #[inline(never)]
    fn render_sec_general(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let show_row = |title: &str, desc: &str, modified: bool| -> bool {
            if only_modified && !modified {
                return false;
            }
            if query_lower.is_empty() {
                return true;
            }
            title.to_ascii_lowercase().contains(query_lower)
                || desc.to_ascii_lowercase().contains(query_lower)
        };
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        let lang_label = match cfg.gui_language.as_str() {
            "zh-CN" => t(L10nKey::SettingsLanguageChinese),
            "en" => t(L10nKey::SettingsLanguageEnglish),
            _ => t(L10nKey::SettingsLanguageSystem),
        };
        let startup_label = match cfg.startup_mode {
            StartupMode::Normal => t(L10nKey::SettingsStartupNormal),
            StartupMode::Maximized => t(L10nKey::SettingsStartupMaximized),
            StartupMode::Fullscreen => t(L10nKey::SettingsStartupFullscreen),
        };
        let new_tab_pos_label = match cfg.new_tab_position {
            NewTabPosition::AfterCurrent => t(L10nKey::SettingsAfterCurrent),
            NewTabPosition::End => t(L10nKey::SettingsAtEnd),
        };
        let confirm_close_label = match cfg.confirm_close {
            ConfirmClose::Never => t(L10nKey::ConfirmCloseNever),
            ConfirmClose::WhenBusy => t(L10nKey::ConfirmCloseWhenBusy),
            ConfirmClose::Always => t(L10nKey::ConfirmCloseAlways),
        };
        {
            let mut col = v_flex().w_full();
            if show_row(
                t(L10nKey::SettingsLanguage),
                t(L10nKey::SettingsLanguageDesc),
                cfg.gui_language != defaults.gui_language,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsLanguage),
                    t(L10nKey::SettingsLanguageDesc),
                    cycle_btn("settings-lang-select", lang_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_language(cx);
                        }),
                    ),
                    cx,
                ));
            }
            if query_lower.is_empty() && !only_modified {
                col = col.child(section_heading(t(L10nKey::SettingsStartupRestore), cx));
            }
            if show_row(
                t(L10nKey::SettingsStartupWindow),
                t(L10nKey::SettingsStartupWindowDesc),
                cfg.startup_mode != defaults.startup_mode,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsStartupWindow),
                    t(L10nKey::SettingsStartupWindowDesc),
                    cycle_btn("settings-startup-select", startup_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.startup_mode = match c.startup_mode {
                                    StartupMode::Normal => StartupMode::Maximized,
                                    StartupMode::Maximized => StartupMode::Fullscreen,
                                    StartupMode::Fullscreen => StartupMode::Normal,
                                };
                            });
                        }),
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsRememberWindowSize),
                t(L10nKey::SettingsRememberWindowSizeDesc),
                cfg.remember_window_size != defaults.remember_window_size,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsRememberWindowSize),
                    t(L10nKey::SettingsRememberWindowSizeDesc),
                    toggle_cfg(
                        "settings-remember-window-size",
                        cfg.remember_window_size,
                        |c, v| c.remember_window_size = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsRestoreLastLayout),
                t(L10nKey::SettingsRestoreLastLayoutDesc),
                cfg.restore_session != defaults.restore_session,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsRestoreLastLayout),
                    t(L10nKey::SettingsRestoreLastLayoutDesc),
                    toggle_cfg(
                        "settings-restore-session",
                        cfg.restore_session,
                        |c, v| c.restore_session = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsShowTrayIcon),
                t(L10nKey::SettingsShowTrayIconDesc),
                cfg.show_tray_icon != defaults.show_tray_icon,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsShowTrayIcon),
                    t(L10nKey::SettingsShowTrayIconDesc),
                    toggle_cfg(
                        "settings-tray-icon",
                        cfg.show_tray_icon,
                        |c, v| c.show_tray_icon = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if query_lower.is_empty() && !only_modified {
                col = col.child(section_heading(t(L10nKey::SettingsTabs), cx));
            }
            if show_row(
                t(L10nKey::SettingsNewTabPosition),
                t(L10nKey::SettingsNewTabPositionDesc),
                cfg.new_tab_position != defaults.new_tab_position,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsNewTabPosition),
                    t(L10nKey::SettingsNewTabPositionDesc),
                    cycle_btn("settings-new-tab-pos", new_tab_pos_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.new_tab_position = match c.new_tab_position {
                                    NewTabPosition::AfterCurrent => NewTabPosition::End,
                                    NewTabPosition::End => NewTabPosition::AfterCurrent,
                                };
                            });
                        }),
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsSidebarGrouping),
                t(L10nKey::SettingsSidebarGroupingDesc),
                cfg.sidebar_auto_grouping != defaults.sidebar_auto_grouping,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsSidebarGrouping),
                    t(L10nKey::SettingsSidebarGroupingDesc),
                    toggle_cfg(
                        "settings-sidebar-grouping",
                        cfg.sidebar_auto_grouping,
                        |c, v| c.sidebar_auto_grouping = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsConfirmClose),
                t(L10nKey::SettingsConfirmCloseDesc),
                cfg.confirm_close != defaults.confirm_close,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsConfirmClose),
                    t(L10nKey::SettingsConfirmCloseDesc),
                    cycle_btn("settings-confirm-close", confirm_close_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.confirm_close = match c.confirm_close {
                                    ConfirmClose::Never => ConfirmClose::WhenBusy,
                                    ConfirmClose::WhenBusy => ConfirmClose::Always,
                                    ConfirmClose::Always => ConfirmClose::Never,
                                };
                            });
                        }),
                    ),
                    cx,
                ));
            }
            // Notifications section (matching `main`'s General page 1:1)
            if query_lower.is_empty() && !only_modified {
                col = col.child(section_heading(t(L10nKey::SettingsNotifications), cx));
            }
            let notify_label = match cfg.notify_on_command_finish {
                NotifyMode::Never => t(L10nKey::NotifyModeNever),
                NotifyMode::Unfocused => t(L10nKey::NotifyModeUnfocused),
                NotifyMode::Always => t(L10nKey::NotifyModeAlways),
            };
            if show_row(
                t(L10nKey::SettingsNotifyOnCommandFinish),
                t(L10nKey::SettingsNotifyOnCommandFinishDesc),
                cfg.notify_on_command_finish != defaults.notify_on_command_finish,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsNotifyOnCommandFinish),
                    t(L10nKey::SettingsNotifyOnCommandFinishDesc),
                    cycle_btn("settings-notify-when", notify_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.notify_on_command_finish = match c.notify_on_command_finish {
                                    NotifyMode::Never => NotifyMode::Unfocused,
                                    NotifyMode::Unfocused => NotifyMode::Always,
                                    NotifyMode::Always => NotifyMode::Never,
                                };
                            });
                        }),
                    ),
                    cx,
                ));
            }
            let threshold_label = format!("{}s", cfg.notify_threshold_secs);
            if show_row(
                t(L10nKey::SettingsNotifyThreshold),
                t(L10nKey::SettingsNotifyThresholdDesc),
                cfg.notify_threshold_secs != defaults.notify_threshold_secs,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsNotifyThreshold),
                    t(L10nKey::SettingsNotifyThresholdDesc),
                    cycle_btn("settings-min-dur", &threshold_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.notify_threshold_secs = match c.notify_threshold_secs {
                                    0..=5 => 10,
                                    6..=10 => 30,
                                    11..=30 => 60,
                                    _ => 5,
                                };
                            });
                        }),
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsCommandDesktop),
                t(L10nKey::SettingsCommandDesktopDesc),
                cfg.terminal_notifications.command_desktop
                    != defaults.terminal_notifications.command_desktop,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsCommandDesktop),
                    t(L10nKey::SettingsCommandDesktopDesc),
                    toggle_cfg(
                        "settings-cmd-desktop",
                        cfg.terminal_notifications.command_desktop,
                        |c, v| c.terminal_notifications.command_desktop = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsOscDesktop),
                t(L10nKey::SettingsOscDesktopDesc),
                cfg.terminal_notifications.osc_desktop
                    != defaults.terminal_notifications.osc_desktop,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsOscDesktop),
                    t(L10nKey::SettingsOscDesktopDesc),
                    toggle_cfg(
                        "settings-osc-desktop",
                        cfg.terminal_notifications.osc_desktop,
                        |c, v| c.terminal_notifications.osc_desktop = v,
                        cx,
                    ),
                    cx,
                ));
            }
            // 4×4 Program Activity Notification Matrix (Tab / Desktop / Sound / Badge)
            if query_lower.is_empty() && !only_modified {
                let matrix_header = h_flex()
                    .w_full()
                    .pt_3()
                    .pb_1()
                    .items_center()
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .gap_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                div()
                                    .w(px(36.))
                                    .text_center()
                                    .child(t(L10nKey::ActivityChannelTab)),
                            )
                            .child(
                                div()
                                    .w(px(36.))
                                    .text_center()
                                    .child(t(L10nKey::ActivityChannelDesktop)),
                            )
                            .child(
                                div()
                                    .w(px(36.))
                                    .text_center()
                                    .child(t(L10nKey::ActivityChannelSound)),
                            )
                            .child(
                                div()
                                    .w(px(36.))
                                    .text_center()
                                    .child(t(L10nKey::ActivityChannelBadge)),
                            ),
                    );
                col = col
                    .child(matrix_header)
                    .child(pref_row(
                        t(L10nKey::ActivityRowRunning),
                        t(L10nKey::ActivityRowRunningDesc),
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(toggle_cfg(
                                "act-run-tab",
                                cfg.program_activity.running.tab,
                                |c, v| c.program_activity.running.tab = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-run-desk",
                                cfg.program_activity.running.desktop,
                                |c, v| c.program_activity.running.desktop = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-run-snd",
                                cfg.program_activity.running.sound,
                                |c, v| c.program_activity.running.sound = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-run-bdg",
                                cfg.program_activity.running.badge,
                                |c, v| c.program_activity.running.badge = v,
                                cx,
                            )),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::ActivityRowWaiting),
                        t(L10nKey::ActivityRowWaitingDesc),
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(toggle_cfg(
                                "act-wait-tab",
                                cfg.program_activity.waiting.tab,
                                |c, v| c.program_activity.waiting.tab = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-wait-desk",
                                cfg.program_activity.waiting.desktop,
                                |c, v| c.program_activity.waiting.desktop = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-wait-snd",
                                cfg.program_activity.waiting.sound,
                                |c, v| c.program_activity.waiting.sound = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-wait-bdg",
                                cfg.program_activity.waiting.badge,
                                |c, v| c.program_activity.waiting.badge = v,
                                cx,
                            )),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::ActivityRowEnded),
                        t(L10nKey::ActivityRowEndedDesc),
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(toggle_cfg(
                                "act-end-tab",
                                cfg.program_activity.ended.tab,
                                |c, v| c.program_activity.ended.tab = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-end-desk",
                                cfg.program_activity.ended.desktop,
                                |c, v| c.program_activity.ended.desktop = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-end-snd",
                                cfg.program_activity.ended.sound,
                                |c, v| c.program_activity.ended.sound = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-end-bdg",
                                cfg.program_activity.ended.badge,
                                |c, v| c.program_activity.ended.badge = v,
                                cx,
                            )),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::ActivityRowFailed),
                        t(L10nKey::ActivityRowFailedDesc),
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(toggle_cfg(
                                "act-fail-tab",
                                cfg.program_activity.failed.tab,
                                |c, v| c.program_activity.failed.tab = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-fail-desk",
                                cfg.program_activity.failed.desktop,
                                |c, v| c.program_activity.failed.desktop = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-fail-snd",
                                cfg.program_activity.failed.sound,
                                |c, v| c.program_activity.failed.sound = v,
                                cx,
                            ))
                            .child(toggle_cfg(
                                "act-fail-bdg",
                                cfg.program_activity.failed.badge,
                                |c, v| c.program_activity.failed.badge = v,
                                cx,
                            )),
                        cx,
                    ));
            }
            // Sound volume + 6-position In-App Notice Grid + Waiting Tab Animation
            if show_row(
                t(L10nKey::SettingsNotificationVolume),
                t(L10nKey::SettingsNotificationVolumeDesc),
                (cfg.notification_volume - defaults.notification_volume).abs() > 0.01,
            ) {
                let vol_pct = (cfg.notification_volume * 100.0).round() as u32;
                col = col.child(pref_row(
                    t(L10nKey::SettingsNotificationVolume),
                    t(L10nKey::SettingsNotificationVolumeDesc),
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("settings-vol-dec")
                                .outline()
                                .xsmall()
                                .label("-")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.notification_volume =
                                            (c.notification_volume - 0.1).clamp(0.0, 1.0);
                                    });
                                })),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .text_center()
                                .text_xs()
                                .child(format!("{vol_pct}%")),
                        )
                        .child(
                            Button::new("settings-vol-inc")
                                .outline()
                                .xsmall()
                                .label("+")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.notification_volume =
                                            (c.notification_volume + 0.1).clamp(0.0, 1.0);
                                    });
                                })),
                        ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsNotificationPosition),
                t(L10nKey::SettingsNotificationPositionDesc),
                cfg.notification_position != defaults.notification_position,
            ) {
                let pos_btn = |id: &'static str, pos: NotificationPosition, label: &'static str| {
                    let active = cfg.notification_position == pos;
                    let weak = entity_weak.clone();
                    div()
                        .id(id)
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if active {
                            theme.foreground
                        } else {
                            theme.border
                        })
                        .bg(if active {
                            theme.muted
                        } else {
                            theme.background
                        })
                        .text_xs()
                        .text_color(if active {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.notification_position = pos;
                                });
                            });
                        })
                        .child(label)
                };
                let grid = v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(pos_btn(
                                "npos-tl",
                                NotificationPosition::TopLeft,
                                t(L10nKey::NotificationPositionTopLeft),
                            ))
                            .child(pos_btn(
                                "npos-tc",
                                NotificationPosition::TopCenter,
                                t(L10nKey::NotificationPositionTopCenter),
                            ))
                            .child(pos_btn(
                                "npos-tr",
                                NotificationPosition::TopRight,
                                t(L10nKey::NotificationPositionTopRight),
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(pos_btn(
                                "npos-bl",
                                NotificationPosition::BottomLeft,
                                t(L10nKey::NotificationPositionBottomLeft),
                            ))
                            .child(pos_btn(
                                "npos-bc",
                                NotificationPosition::BottomCenter,
                                t(L10nKey::NotificationPositionBottomCenter),
                            ))
                            .child(pos_btn(
                                "npos-br",
                                NotificationPosition::BottomRight,
                                t(L10nKey::NotificationPositionBottomRight),
                            )),
                    );
                col = col.child(pref_row(
                    t(L10nKey::SettingsNotificationPosition),
                    t(L10nKey::SettingsNotificationPositionDesc),
                    grid,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsAnimateBlockedTabs),
                t(L10nKey::SettingsAnimateBlockedTabsDesc),
                cfg.animate_blocked_tabs != defaults.animate_blocked_tabs,
            ) {
                col = col.child(pref_row(
                    t(L10nKey::SettingsAnimateBlockedTabs),
                    t(L10nKey::SettingsAnimateBlockedTabsDesc),
                    toggle_cfg(
                        "settings-animate-blocked",
                        cfg.animate_blocked_tabs,
                        |c, v| c.animate_blocked_tabs = v,
                        cx,
                    ),
                    cx,
                ));
            }
            col.into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_appearance(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            let all_presets = presets::all(cx);
            let active_id = lyrel_ui_base::presentation::effective_preset_id(cx);
            let active_preset = all_presets.iter().find(|p| p.id == active_id);
            let active_is_dark = active_preset.is_some_and(|p| p.dark);
            let is_zh_app = current_language_code() == "zh-CN";

            let render_swatch_grid = |dark_group: bool, cx: &mut Context<Self>| {
                let mut g = div().flex().flex_row().flex_wrap().gap_3().mt_1p5();
                for preset in all_presets.iter().filter(|p| p.dark == dark_group) {
                    let id = preset.id.clone();
                    let selected = id == active_id;
                    let swatch_bg = gpui_kit::rgb(preset.background.color());
                    let swatch_fg = gpui_kit::rgb(preset.foreground);
                    let swatch_accent = gpui_kit::rgb(preset.accent);
                    let (g_r, g_g, g_b) = preset.ansi16[2];
                    let ansi_green =
                        gpui_kit::rgb(((g_r as u32) << 16) | ((g_g as u32) << 8) | g_b as u32);
                    let (b_r, b_g, b_b) = preset.ansi16[4];
                    let ansi_blue =
                        gpui_kit::rgb(((b_r as u32) << 16) | ((b_g as u32) << 8) | b_b as u32);
                    let mut dots = h_flex().gap_1().items_center().pt_0p5();
                    for &(dr, dg, db) in preset.ansi16.iter().take(8) {
                        let c =
                            gpui_kit::rgb(((dr as u32) << 16) | ((dg as u32) << 8) | (db as u32));
                        dots = dots.child(div().size(px(6.)).rounded_full().bg(c));
                    }
                    g = g.child(
                        v_flex()
                            .id(SharedString::from(format!("settings-preset-{id}")))
                            .w(px(196.))
                            .p_2p5()
                            .gap_1p5()
                            .rounded_xl()
                            .border_2()
                            .border_color(if selected {
                                theme.foreground
                            } else {
                                theme.border
                            })
                            .bg(if selected {
                                theme.foreground.opacity(0.08)
                            } else {
                                theme.secondary.opacity(0.55)
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.select_theme(id.clone(), window, cx);
                                }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(preset.name.clone()),
                            )
                            .child(
                                v_flex()
                                    .w_full()
                                    .px_2p5()
                                    .py_1p5()
                                    .gap_0p5()
                                    .rounded_lg()
                                    .bg(swatch_bg)
                                    .border_1()
                                    .border_color(theme.border.opacity(0.4))
                                    .font_family(cfg.font_family.clone())
                                    .text_size(px(11.))
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(div().text_color(ansi_green).child(">"))
                                            .child(
                                                div().text_color(swatch_fg).child("echo \"你好\""),
                                            )
                                            .child(div().w(px(6.)).h(px(12.)).bg(swatch_accent)),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(div().text_color(ansi_blue).child("✓ ok"))
                                            .child(
                                                div().text_color(swatch_fg.opacity(0.55)).child(
                                                    if is_zh_app {
                                                        "· 低对比度"
                                                    } else {
                                                        "· subtle"
                                                    },
                                                ),
                                            ),
                                    ),
                            )
                            .child(dots),
                    );
                }
                g
            };

            let light_grid = render_swatch_grid(false, cx);
            let dark_grid = render_swatch_grid(true, cx);

            let light_presets: Vec<String> = all_presets
                .iter()
                .filter(|p| !p.dark)
                .map(|p| p.id.clone())
                .collect();
            let dark_presets: Vec<String> = all_presets
                .iter()
                .filter(|p| p.dark)
                .map(|p| p.id.clone())
                .collect();

            let mode_idx: u8 = if cfg.theme_follow_system {
                2
            } else if active_is_dark {
                1
            } else {
                0
            };
            let lp_mode = light_presets.clone();
            let dp_mode = dark_presets.clone();
            let mode_card =
                |idx: u8, id: &'static str, label: &'static str, dark_left: bool, split: bool| {
                    let active = mode_idx == idx;
                    let weak = entity_weak.clone();
                    let lp_c = lp_mode.clone();
                    let dp_c = dp_mode.clone();
                    let preview_lines = |bg_hex: u32, fg_hex: u32| {
                        v_flex()
                            .flex_1()
                            .h_full()
                            .px_2()
                            .py_1p5()
                            .gap_1()
                            .justify_center()
                            .bg(gpui_kit::rgb(bg_hex))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(px(4.))
                                            .rounded_full()
                                            .bg(gpui_kit::rgb(0x2563eb)),
                                    )
                                    .child(
                                        div()
                                            .w(px(22.))
                                            .h(px(3.))
                                            .rounded_full()
                                            .bg(gpui_kit::rgb(fg_hex)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(px(4.))
                                            .rounded_full()
                                            .bg(gpui_kit::rgb(0x16a34a)),
                                    )
                                    .child(
                                        div()
                                            .w(px(16.))
                                            .h(px(3.))
                                            .rounded_full()
                                            .bg(gpui_kit::rgb(fg_hex).opacity(0.65)),
                                    ),
                            )
                    };
                    let box_inner = if split {
                        h_flex()
                            .w(px(74.))
                            .h(px(44.))
                            .rounded_lg()
                            .overflow_hidden()
                            .border_2()
                            .border_color(if active {
                                theme.foreground
                            } else {
                                theme.border
                            })
                            .child(preview_lines(0xffffff, 0x334155))
                            .child(preview_lines(0x18181b, 0xe2e8f0))
                    } else if dark_left {
                        h_flex()
                            .w(px(74.))
                            .h(px(44.))
                            .rounded_lg()
                            .overflow_hidden()
                            .border_2()
                            .border_color(if active {
                                theme.foreground
                            } else {
                                theme.border
                            })
                            .child(preview_lines(0x18181b, 0xe2e8f0))
                    } else {
                        h_flex()
                            .w(px(74.))
                            .h(px(44.))
                            .rounded_lg()
                            .overflow_hidden()
                            .border_2()
                            .border_color(if active {
                                theme.foreground
                            } else {
                                theme.border
                            })
                            .child(preview_lines(0xffffff, 0x334155))
                    };
                    v_flex()
                        .id(id)
                        .gap_1()
                        .items_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            let lp_i = lp_c.clone();
                            let dp_i = dp_c.clone();
                            let _ = weak.update(cx, |this, cx| {
                                this.mutate_config(window, cx, |c| match idx {
                                    0 => {
                                        c.theme_follow_system = false;
                                        let pick = if lp_i.contains(&c.theme_preset_light) {
                                            c.theme_preset_light.clone()
                                        } else {
                                            lp_i.first().cloned().unwrap_or_else(|| "light".into())
                                        };
                                        c.theme_preset = pick.clone();
                                        c.theme = pick;
                                    }
                                    1 => {
                                        c.theme_follow_system = false;
                                        let pick = if dp_i.contains(&c.theme_preset_dark) {
                                            c.theme_preset_dark.clone()
                                        } else {
                                            dp_i.first().cloned().unwrap_or_else(|| "dark".into())
                                        };
                                        c.theme_preset = pick.clone();
                                        c.theme = pick;
                                    }
                                    _ => {
                                        c.theme_follow_system = true;
                                    }
                                });
                            });
                        })
                        .child(box_inner)
                        .child(
                            div()
                                .text_xs()
                                .text_color(if active {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .child(label),
                        )
                };

            let backdrop_label = match cfg.window_backdrop {
                WindowBackdrop::Auto => "自动",
                WindowBackdrop::Blur => "模糊",
                WindowBackdrop::Mica => "Mica",
                WindowBackdrop::MicaAlt => "Mica Alt",
                WindowBackdrop::Acrylic => "亚克力",
                WindowBackdrop::Off => "关闭",
            };
            let motion_label = match cfg.motion_preference {
                MotionPreference::System => t(L10nKey::SettingsMotionFollowSystem),
                MotionPreference::Reduce => t(L10nKey::SettingsMotionReduce),
                MotionPreference::Snappy => t(L10nKey::SettingsMotionSnappy),
                MotionPreference::Fast => t(L10nKey::SettingsMotionFast),
                MotionPreference::Allow => t(L10nKey::SettingsMotionAllow),
            };
            let cursor_label = match cfg.cursor_style {
                CursorStyle::Block => t(L10nKey::CursorShapeBlock),
                CursorStyle::Bar => t(L10nKey::CursorShapeBar),
                CursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
            };
            let density_label = match cfg.pane_density {
                PaneDensity::Compact => {
                    if is_zh_app {
                        "紧凑"
                    } else {
                        "Compact"
                    }
                }
                PaneDensity::Comfortable => {
                    if is_zh_app {
                        "舒适"
                    } else {
                        "Comfortable"
                    }
                }
            };
            let header_vis_label = match cfg.pane_header_visibility {
                PaneHeaderVisibility::ShowOnHover => {
                    if is_zh_app {
                        "悬停时显示"
                    } else {
                        "On Hover"
                    }
                }
                PaneHeaderVisibility::Always => {
                    if is_zh_app {
                        "始终显示"
                    } else {
                        "Always"
                    }
                }
                PaneHeaderVisibility::Hidden => {
                    if is_zh_app {
                        "隐藏"
                    } else {
                        "Hidden"
                    }
                }
            };
            let active_preset_name = active_preset
                .map(|p| p.name.clone())
                .unwrap_or_else(|| active_id.clone());

            v_flex()
                .w_full()
                .child(section_heading(t(L10nKey::SettingsThemes), cx))
                .child(pref_row(
                    if is_zh_app { "外观" } else { "Appearance" },
                    if cfg.theme_follow_system {
                        t(L10nKey::SettingsThemeModeSystemDesc)
                    } else if active_is_dark {
                        if is_zh_app {
                            "始终使用深色主题。"
                        } else {
                            "Always use dark theme."
                        }
                    } else if is_zh_app {
                        "始终使用浅色主题。"
                    } else {
                        "Always use light theme."
                    },
                    h_flex()
                        .gap_2p5()
                        .items_center()
                        .child(mode_card(
                            0,
                            "theme-mode-light",
                            if is_zh_app { "浅色" } else { "Light" },
                            false,
                            false,
                        ))
                        .child(mode_card(
                            1,
                            "theme-mode-dark",
                            if is_zh_app { "深色" } else { "Dark" },
                            true,
                            false,
                        ))
                        .child(mode_card(
                            2,
                            "theme-mode-system",
                            if is_zh_app { "跟随系统" } else { "System" },
                            false,
                            true,
                        )),
                    cx,
                ))
                .child(pref_row(
                    if active_is_dark {
                        if is_zh_app {
                            "深色主题"
                        } else {
                            "Dark Theme"
                        }
                    } else if is_zh_app {
                        "浅色主题"
                    } else {
                        "Light Theme"
                    },
                    if is_zh_app {
                        "终端和界面使用的主题。"
                    } else {
                        "Color preset used across terminal and workbench."
                    },
                    cycle_btn("settings-active-preset", active_preset_name, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            let list = if active_is_dark {
                                &dark_presets
                            } else {
                                &light_presets
                            };
                            if list.is_empty() {
                                return;
                            }
                            let ix = list.iter().position(|p| p == &active_id).unwrap_or(0);
                            let next = list[(ix + 1) % list.len()].clone();
                            this.select_theme(next, window, cx);
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_app {
                        "低对比度颜色纠偏"
                    } else {
                        "Legible Contrast Palette"
                    },
                    if is_zh_app {
                        "自动调整在背景上看不清的亮色。"
                    } else {
                        "Nudge low-contrast ANSI colors for readability."
                    },
                    toggle_cfg(
                        "settings-legible-palette",
                        cfg.theme_legible_palette,
                        |c, v| c.theme_legible_palette = v,
                        cx,
                    ),
                    cx,
                ))
                .child(
                    div()
                        .mt_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_app {
                            "浅色主题"
                        } else {
                            "Light Themes"
                        }),
                )
                .child(light_grid)
                .child(
                    div()
                        .mt_4()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_app {
                            "深色主题"
                        } else {
                            "Dark Themes"
                        }),
                )
                .child(dark_grid)
                .child(section_heading(
                    if is_zh_app {
                        "动效与字体"
                    } else {
                        "Motion & Fonts"
                    },
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsMotionPreference),
                    t(L10nKey::SettingsMotionPreferenceDesc),
                    cycle_btn("settings-motion", motion_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.motion_preference = match c.motion_preference {
                                    MotionPreference::System => MotionPreference::Reduce,
                                    MotionPreference::Reduce => MotionPreference::Snappy,
                                    MotionPreference::Snappy => MotionPreference::Fast,
                                    MotionPreference::Fast => MotionPreference::Allow,
                                    MotionPreference::Allow => MotionPreference::System,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsFontFamily),
                    t(L10nKey::SettingsFontFamilyDesc),
                    cycle_btn("app-font-family", &cfg.font_family, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                let presets =
                                    ["Hack", "JetBrains Mono", "Cascadia Mono", "Consolas"];
                                let cur = presets
                                    .iter()
                                    .position(|f| f.eq_ignore_ascii_case(&c.font_family))
                                    .unwrap_or(0);
                                c.font_family = presets[(cur + 1) % presets.len()].to_string();
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsFontSize),
                    t(L10nKey::SettingsFontSizeDesc),
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("app-font-dec")
                                .outline()
                                .xsmall()
                                .label("-")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.font_size = (c.font_size - 1.0).clamp(
                                            lyrel_foundation::core::config::FONT_SIZE_MIN,
                                            lyrel_foundation::core::config::FONT_SIZE_MAX,
                                        );
                                    });
                                })),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .text_center()
                                .text_xs()
                                .child(format!("{:.0}pt", cfg.font_size)),
                        )
                        .child(
                            Button::new("app-font-inc")
                                .outline()
                                .xsmall()
                                .label("+")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.font_size = (c.font_size + 1.0).clamp(
                                            lyrel_foundation::core::config::FONT_SIZE_MIN,
                                            lyrel_foundation::core::config::FONT_SIZE_MAX,
                                        );
                                    });
                                })),
                        ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsLineHeight),
                    t(L10nKey::SettingsLineHeightDesc),
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("app-lh-dec")
                                .outline()
                                .xsmall()
                                .label("-")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.line_height = (c.line_height - 0.05).clamp(1.0, 2.0);
                                    });
                                })),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .text_center()
                                .text_xs()
                                .child(format!("{:.2}×", cfg.line_height)),
                        )
                        .child(
                            Button::new("app-lh-inc")
                                .outline()
                                .xsmall()
                                .label("+")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.line_height = (c.line_height + 0.05).clamp(1.0, 2.0);
                                    });
                                })),
                        ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsUiFontSize),
                    t(L10nKey::SettingsUiFontSizeDesc),
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("settings-ui-font-dec")
                                .outline()
                                .xsmall()
                                .label("-")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.ui_font_size = (c.ui_font_size - 1.0).clamp(12.0, 22.0);
                                    });
                                })),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .text_center()
                                .text_xs()
                                .child(format!("{:.0}px", cfg.ui_font_size)),
                        )
                        .child(
                            Button::new("settings-ui-font-inc")
                                .outline()
                                .xsmall()
                                .label("+")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.ui_font_size = (c.ui_font_size + 1.0).clamp(12.0, 22.0);
                                    });
                                })),
                        ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsEditorFontSize),
                    t(L10nKey::SettingsEditorFontSizeDesc),
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("app-ed-font-dec")
                                .outline()
                                .xsmall()
                                .label("-")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.editor_font_size =
                                            (c.editor_font_size - 1.0).clamp(10.0, 28.0);
                                    });
                                })),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .text_center()
                                .text_xs()
                                .child(format!("{:.0}px", cfg.editor_font_size)),
                        )
                        .child(
                            Button::new("app-ed-font-inc")
                                .outline()
                                .xsmall()
                                .label("+")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.editor_font_size =
                                            (c.editor_font_size + 1.0).clamp(10.0, 28.0);
                                    });
                                })),
                        ),
                    cx,
                ))
                .child(section_heading(
                    if is_zh_app { "光标" } else { "Cursor" },
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsCursorShape),
                    t(L10nKey::SettingsCursorShapeDesc),
                    cycle_btn("app-cursor-style", cursor_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.cursor_style = match c.cursor_style {
                                    CursorStyle::Block => CursorStyle::Bar,
                                    CursorStyle::Bar => CursorStyle::Underline,
                                    CursorStyle::Underline => CursorStyle::Block,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsCursorBlink),
                    t(L10nKey::SettingsCursorBlinkDesc),
                    toggle_cfg(
                        "app-cursor-blink",
                        cfg.cursor_blink,
                        |c, v| c.cursor_blink = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_app {
                        "强制光标样式"
                    } else {
                        "Force Cursor Style"
                    },
                    if is_zh_app {
                        "忽略应用程序发送的光标样式转义序列（DECSCUSR），始终使用已配置的光标形状。"
                    } else {
                        "Ignore application DECSCUSR escape sequences."
                    },
                    toggle_cfg(
                        "app-force-cursor",
                        cfg.terminal_force_cursor_style,
                        |c, v| c.terminal_force_cursor_style = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_app {
                        "当前窗格边框高亮"
                    } else {
                        "Active Pane Edge Highlight"
                    },
                    if is_zh_app {
                        "为当前聚焦的窗格绘制边框高亮。"
                    } else {
                        "Draw a subtle border highlight around the focused pane."
                    },
                    toggle_cfg(
                        "app-pane-edge",
                        cfg.active_pane_edge_highlight,
                        |c, v| c.active_pane_edge_highlight = v,
                        cx,
                    ),
                    cx,
                ))
                .child(section_heading(
                    if is_zh_app {
                        "窗口与窗格"
                    } else {
                        "Window & Panes"
                    },
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsBackdrop),
                    t(L10nKey::SettingsBackdropDesc),
                    cycle_btn("settings-backdrop", backdrop_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.window_backdrop = match c.window_backdrop {
                                    WindowBackdrop::Auto => WindowBackdrop::Mica,
                                    WindowBackdrop::Mica => WindowBackdrop::MicaAlt,
                                    WindowBackdrop::MicaAlt => WindowBackdrop::Acrylic,
                                    WindowBackdrop::Acrylic => WindowBackdrop::Off,
                                    WindowBackdrop::Off => WindowBackdrop::Blur,
                                    WindowBackdrop::Blur => WindowBackdrop::Auto,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsDimInactivePanes),
                    t(L10nKey::SettingsDimInactivePanesDesc),
                    toggle_cfg(
                        "settings-dim-inactive",
                        cfg.dim_inactive_panes,
                        |c, v| c.dim_inactive_panes = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_app {
                        "窗格密度"
                    } else {
                        "Pane Density"
                    },
                    if is_zh_app {
                        "调整终端窗格的内边距与标题栏间距。"
                    } else {
                        "Adjust terminal pane padding and header spacing."
                    },
                    cycle_btn("app-pane-density", density_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.pane_density = match c.pane_density {
                                    PaneDensity::Compact => PaneDensity::Comfortable,
                                    PaneDensity::Comfortable => PaneDensity::Compact,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_app {
                        "窗格标题栏显示"
                    } else {
                        "Pane Header Display"
                    },
                    if is_zh_app {
                        "选择窗格标题栏与菜单手柄的显示时机。"
                    } else {
                        "Choose when pane headers and action handles appear."
                    },
                    cycle_btn("app-pane-header", header_vis_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.pane_header_visibility = match c.pane_header_visibility {
                                    PaneHeaderVisibility::ShowOnHover => {
                                        PaneHeaderVisibility::Always
                                    }
                                    PaneHeaderVisibility::Always => PaneHeaderVisibility::Hidden,
                                    PaneHeaderVisibility::Hidden => {
                                        PaneHeaderVisibility::ShowOnHover
                                    }
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_toolbar(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let entity_weak = cx.entity().downgrade();
        let show_row = |title: &str, desc: &str, modified: bool| -> bool {
            if only_modified && !modified {
                return false;
            }
            if query_lower.is_empty() {
                return true;
            }
            title.to_ascii_lowercase().contains(query_lower)
                || desc.to_ascii_lowercase().contains(query_lower)
        };
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            let default_cfg = lyrel_foundation::core::config::Config::default();
            let is_zh_tb = current_language_code() == "zh-CN";
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            let add_tb = |rows: &mut Vec<gpui_kit::AnyElement>,
                          title: &str,
                          desc: &str,
                          modified: bool,
                          ctrl: gpui_kit::AnyElement| {
                if show_row(title, desc, modified) {
                    rows.push(pref_row(title.to_string(), desc.to_string(), ctrl, cx));
                }
            };
            rows.push(
                section_heading(if is_zh_tb { "顶栏" } else { "Top Bar" }, cx).into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb {
                    "CPU 利用率"
                } else {
                    "CPU Usage"
                },
                "",
                cfg.toolbar.cpu != default_cfg.toolbar.cpu,
                toggle_cfg("tb-cpu", cfg.toolbar.cpu, |c, v| c.toolbar.cpu = v, cx)
                    .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb { "RAM 用量" } else { "RAM Usage" },
                "",
                cfg.toolbar.ram != default_cfg.toolbar.ram,
                toggle_cfg("tb-ram", cfg.toolbar.ram, |c, v| c.toolbar.ram = v, cx)
                    .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb {
                    "GPU 利用率"
                } else {
                    "GPU Usage"
                },
                "",
                cfg.toolbar.gpu != default_cfg.toolbar.gpu,
                toggle_cfg("tb-gpu", cfg.toolbar.gpu, |c, v| c.toolbar.gpu = v, cx)
                    .into_any_element(),
            );
            rows.push(
                section_heading(if is_zh_tb { "状态栏" } else { "Status Bar" }, cx)
                    .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb {
                    "设置入口"
                } else {
                    "Settings Button"
                },
                "",
                cfg.toolbar.settings != default_cfg.toolbar.settings,
                toggle_cfg(
                    "tb-settings",
                    cfg.toolbar.settings,
                    |c, v| c.toolbar.settings = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb { "主机" } else { "Host" },
                "",
                cfg.toolbar.host != default_cfg.toolbar.host,
                toggle_cfg("tb-host", cfg.toolbar.host, |c, v| c.toolbar.host = v, cx)
                    .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb { "路径" } else { "Path" },
                "",
                cfg.toolbar.path != default_cfg.toolbar.path,
                toggle_cfg("tb-path", cfg.toolbar.path, |c, v| c.toolbar.path = v, cx)
                    .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb {
                    "Git 分支与改动数"
                } else {
                    "Git Branch & Diff"
                },
                "",
                cfg.toolbar.git != default_cfg.toolbar.git,
                toggle_cfg("tb-git", cfg.toolbar.git, |c, v| c.toolbar.git = v, cx)
                    .into_any_element(),
            );
            add_tb(
                &mut rows,
                if is_zh_tb {
                    "运行状态"
                } else {
                    "Running Status"
                },
                "",
                cfg.toolbar.running != default_cfg.toolbar.running,
                toggle_cfg(
                    "tb-running",
                    cfg.toolbar.running,
                    |c, v| c.toolbar.running = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::StatusCaffeineTitle),
                t(L10nKey::ToolbarCaffeineDescription),
                cfg.toolbar.caffeine != default_cfg.toolbar.caffeine,
                toggle_cfg(
                    "tb-caffeine",
                    cfg.toolbar.caffeine,
                    |c, v| c.toolbar.caffeine = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::ToolbarClock),
                "",
                cfg.toolbar.clock != default_cfg.toolbar.clock,
                toggle_cfg(
                    "tb-clock",
                    cfg.toolbar.clock,
                    |c, v| c.toolbar.clock = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::ToolbarNotifications),
                "",
                cfg.toolbar.notifications != default_cfg.toolbar.notifications,
                toggle_cfg(
                    "tb-notifications",
                    cfg.toolbar.notifications,
                    |c, v| c.toolbar.notifications = v,
                    cx,
                )
                .into_any_element(),
            );
            rows.push(
                section_heading(
                    if is_zh_tb {
                        "右侧边栏"
                    } else {
                        "Right Sidebar"
                    },
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelInfoTitle),
                "",
                cfg.toolbar.panel_info != default_cfg.toolbar.panel_info,
                toggle_cfg(
                    "tb-p-info",
                    cfg.toolbar.panel_info,
                    |c, v| c.toolbar.panel_info = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelFilesTitle),
                "",
                cfg.toolbar.panel_files != default_cfg.toolbar.panel_files,
                toggle_cfg(
                    "tb-p-files",
                    cfg.toolbar.panel_files,
                    |c, v| c.toolbar.panel_files = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelChangesTitle),
                "",
                cfg.toolbar.panel_scm != default_cfg.toolbar.panel_scm,
                toggle_cfg(
                    "tb-p-scm",
                    cfg.toolbar.panel_scm,
                    |c, v| c.toolbar.panel_scm = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelGitHubTitle),
                "",
                cfg.toolbar.panel_github != default_cfg.toolbar.panel_github,
                toggle_cfg(
                    "tb-p-gh",
                    cfg.toolbar.panel_github,
                    |c, v| c.toolbar.panel_github = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelSessionsTitle),
                "",
                cfg.toolbar.panel_sessions != default_cfg.toolbar.panel_sessions,
                toggle_cfg(
                    "tb-p-sess",
                    cfg.toolbar.panel_sessions,
                    |c, v| c.toolbar.panel_sessions = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelMonitorTitle),
                "",
                cfg.toolbar.panel_monitor != default_cfg.toolbar.panel_monitor,
                toggle_cfg(
                    "tb-p-mon",
                    cfg.toolbar.panel_monitor,
                    |c, v| c.toolbar.panel_monitor = v,
                    cx,
                )
                .into_any_element(),
            );
            add_tb(
                &mut rows,
                t(L10nKey::PanelBrowserTitle),
                "",
                cfg.toolbar.panel_browser != default_cfg.toolbar.panel_browser,
                toggle_cfg(
                    "tb-p-br",
                    cfg.toolbar.panel_browser,
                    |c, v| c.toolbar.panel_browser = v,
                    cx,
                )
                .into_any_element(),
            );
            v_flex().w_full().children(rows).into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_terminal(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            let is_zh_tm = current_language_code() == "zh-CN";
            let cursor_label = match cfg.cursor_style {
                CursorStyle::Block => t(L10nKey::CursorShapeBlock),
                CursorStyle::Bar => t(L10nKey::CursorShapeBar),
                CursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
            };
            let bell_label = match cfg.bell {
                BellMode::None => t(L10nKey::SettingsBellModeOff),
                BellMode::Visual => t(L10nKey::SettingsBellModeVisual),
                BellMode::Audible => t(L10nKey::SettingsBellModeAudible),
                BellMode::Both => t(L10nKey::SettingsBellModeBoth),
            };
            let ext_link_label = match cfg.external_link_policy {
                ExternalLinkPolicy::AskFirst => {
                    if is_zh_tm {
                        "先询问"
                    } else {
                        "Ask First"
                    }
                }
                ExternalLinkPolicy::Always => {
                    if is_zh_tm {
                        "直接打开"
                    } else {
                        "Always Open"
                    }
                }
                ExternalLinkPolicy::Never => {
                    if is_zh_tm {
                        "禁止打开"
                    } else {
                        "Never"
                    }
                }
            };
            let scrollback_label = format!("{}", cfg.scrollback_limit);
            let shells = lyrel_foundation::core::shells::inventory();
            let current_shell_label = cfg
                .shell
                .as_ref()
                .map(|s| s.program.clone())
                .unwrap_or_else(|| shells.default_name.clone());
            let shell_programs: Vec<String> =
                shells.shells.iter().map(|s| s.program.clone()).collect();

            let preview_meta = format!(
                "{} · {:.0} pt · {:.2}× · {}",
                cfg.font_family, cfg.font_size, cfg.line_height, cursor_label
            );
            let live_preview = v_flex()
                .w_full()
                .p_3()
                .mt_1()
                .mb_2()
                .gap_2()
                .rounded_xl()
                .bg(theme.secondary.opacity(0.65))
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_tm {
                            "实时预览"
                        } else {
                            "Live Preview"
                        })
                        .child(preview_meta),
                )
                .child(
                    v_flex()
                        .w_full()
                        .p_3()
                        .gap_1()
                        .rounded_lg()
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border.opacity(0.5))
                        .font_family(cfg.font_family.clone())
                        .text_size(px(cfg.font_size))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(div().text_color(theme.info).child("~/lyrel"))
                                .child(div().text_color(theme.accent).child("main >"))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("cargo test \"你好\""),
                                )
                                .child(
                                    div().w(px(8.)).h(px(cfg.font_size + 2.0)).bg(theme.primary),
                                ),
                        )
                        .child(
                            div()
                                .text_color(theme.foreground)
                                .child("fn check(a != b && x >= 0) => ok === true // 中英文混排"),
                        )
                        .child(
                            h_flex()
                                .gap_3()
                                .items_center()
                                .child(div().text_color(theme.success).child("✓ 42 passed"))
                                .child(div().text_color(theme.danger).child("✗ 0 failed"))
                                .child(div().text_color(theme.muted_foreground).child("0.42s")),
                        ),
                );

            v_flex()
                    .w_full()
                    .child(section_heading(
                        if is_zh_tm { "实时预览" } else { "Live Preview" },
                        cx,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .mb_1()
                            .child(if is_zh_tm {
                                "实时呈现当前主题、字体、字号、行高和光标效果。"
                            } else {
                                "Live preview of active theme, font family, size, line height, and cursor."
                            }),
                    )
                    .child(live_preview)
                    .child(section_heading("Shell", cx))
                    .child(pref_row(
                        if is_zh_tm { "Shell 程序" } else { "Shell Program" },
                        if is_zh_tm {
                            "PATH 中的命令名或绝对路径，如 pwsh、zsh、fish。"
                        } else {
                            "Command name on PATH or absolute path to shell executable."
                        },
                        cycle_btn("term-shell-prog", current_shell_label, cx).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                if shell_programs.is_empty() {
                                    return;
                                }
                                let progs = shell_programs.clone();
                                this.mutate_config(window, cx, move |c| {
                                    let cur = c
                                        .shell
                                        .as_ref()
                                        .and_then(|s| progs.iter().position(|p| p == &s.program));
                                    let next_opt = match cur {
                                        None => Some(progs[0].clone()),
                                        Some(ix) if ix + 1 < progs.len() => {
                                            Some(progs[ix + 1].clone())
                                        }
                                        Some(_) => None,
                                    };
                                    c.shell = next_opt.map(|program| {
                                        lyrel_foundation::core::config::ShellConfig {
                                            program,
                                            args: Vec::new(),
                                        }
                                    });
                                });
                            }),
                        ),
                        cx,
                    ))
                    .child(section_heading(
                        if is_zh_tm {
                            "提示符与命令历史"
                        } else {
                            "Prompt & Command History"
                        },
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_tm {
                            "lyrel 提示符编辑器"
                        } else {
                            "Lyrel Prompt Editor"
                        },
                        if is_zh_tm {
                            "在输入行上提供选择、撤销和菜单。关闭后交还给 shell。"
                        } else {
                            "Inline prompt editing, selection, and completion menus."
                        },
                        toggle_cfg(
                            "term-prompt-editor",
                            cfg.prompt_editor,
                            |c, v| c.prompt_editor = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_tm { "Tab 补全" } else { "Tab Completion" },
                        if is_zh_tm {
                            "Tab 打开 lyrel 的补全菜单，关闭后交给 shell。"
                        } else {
                            "Open Lyrel completion menu on Tab."
                        },
                        toggle_cfg(
                            "term-tab-comp",
                            cfg.tab_completion,
                            |c, v| c.tab_completion = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsHistorySearch),
                        t(L10nKey::SettingsHistorySearchDesc),
                        toggle_cfg(
                            "settings-history-search",
                            cfg.history_search,
                            |c, v| c.history_search = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsScrollback),
                        t(L10nKey::SettingsScrollbackDesc),
                        cycle_btn("settings-scrollback", &scrollback_label, cx).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.scrollback_limit = match c.scrollback_limit {
                                        0..=5_000 => 10_000,
                                        5_001..=10_000 => 50_000,
                                        50_001..=100_000 => 5_000,
                                        _ => 100_000,
                                    };
                                });
                            }),
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_tm {
                            "落盘冷历史与终端休眠"
                        } else {
                            "Cold Disk History"
                        },
                        if is_zh_tm {
                            "加密保存终端回滚历史分页并支持低内存窗格休眠（Next Runtime）。"
                        } else {
                            "Persist encrypted recoverable terminal scrollback pages on disk."
                        },
                        toggle_cfg(
                            "settings-disk-history",
                            cfg.disk_history,
                            |c, v| c.disk_history = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(section_heading(
                        if is_zh_tm {
                            "滚动与反馈"
                        } else {
                            "Scrolling & Feedback"
                        },
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsSmoothScroll),
                        t(L10nKey::SettingsSmoothScrollDesc),
                        toggle_cfg(
                            "term-smooth-scroll",
                            cfg.smooth_scroll,
                            |c, v| c.smooth_scroll = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsTerminalBell),
                        t(L10nKey::SettingsTerminalBellDesc),
                        cycle_btn("settings-bell", bell_label, cx).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.bell = match c.bell {
                                        BellMode::None => BellMode::Visual,
                                        BellMode::Visual => BellMode::Audible,
                                        BellMode::Audible => BellMode::Both,
                                        BellMode::Both => BellMode::None,
                                    };
                                });
                            }),
                        ),
                        cx,
                    ))
                    .child(section_heading(
                        if is_zh_tm { "链接" } else { "Links" },
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_tm { "检测 URL" } else { "Detect URLs" },
                        if is_zh_tm {
                            "悬停显示下划线，Ctrl+点击打开。"
                        } else {
                            "Underline URLs on hover and open with Ctrl+Click."
                        },
                        toggle_cfg("term-link-url", cfg.link_url, |c, v| c.link_url = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_tm {
                            "打开外部应用的链接"
                        } else {
                            "External Application Links"
                        },
                        if is_zh_tm {
                            "设置点击自定义协议链接（如 vscode://、mailto:）时是否打开外部应用。"
                        } else {
                            "Policy when clicking custom scheme links."
                        },
                        cycle_btn("term-ext-link", ext_link_label, cx).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.external_link_policy = match c.external_link_policy {
                                        ExternalLinkPolicy::AskFirst => ExternalLinkPolicy::Always,
                                        ExternalLinkPolicy::Always => ExternalLinkPolicy::Never,
                                        ExternalLinkPolicy::Never => ExternalLinkPolicy::AskFirst,
                                    };
                                });
                            }),
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_tm {
                            "转发远程端口"
                        } else {
                            "Forward Remote Localhost Links"
                        },
                        if is_zh_tm {
                            "在本机打开远程窗格的 localhost 链接。"
                        } else {
                            "Forward remote localhost links for local preview."
                        },
                        toggle_cfg(
                            "term-ssh-loopback",
                            cfg.ssh_loopback_forward,
                            |c, v| c.ssh_loopback_forward = v,
                            cx,
                        ),
                        cx,
                    ))
                    .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_editor(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            let is_zh_ed = current_language_code() == "zh-CN";
            let doc_layout_label = match cfg.document_layout {
                DocumentLayout::Dock => t(L10nKey::DocumentDock),
                DocumentLayout::Fill => t(L10nKey::DocumentFill),
            };
            let diff_view_label = match cfg.diff_view {
                DiffViewMode::Split => t(L10nKey::DiffViewSplit),
                DiffViewMode::Unified => t(L10nKey::DiffViewUnified),
                DiffViewMode::Content => t(L10nKey::DiffViewContent),
            };
            let sem_label = match cfg.editor_semantic_tokens {
                SemanticTokensMode::Combined => {
                    if is_zh_ed {
                        "组合"
                    } else {
                        "Combined"
                    }
                }
                SemanticTokensMode::Off => {
                    if is_zh_ed {
                        "关闭"
                    } else {
                        "Off"
                    }
                }
            };
            let idle_label = match cfg.lsp_idle_shutdown_secs {
                Some(secs) => {
                    if is_zh_ed {
                        format!("{secs} 秒")
                    } else {
                        format!("{secs}s")
                    }
                }
                None => if is_zh_ed { "从不" } else { "Never" }.to_string(),
            };

            let mut lsp_rows = v_flex().w_full().gap_1p5().mt_2();
            for (p_ix, preset) in BUILTIN_LSP_PRESETS.iter().enumerate() {
                let srv_id = preset.id.to_string();
                let enabled = cfg.lsp_servers.get(preset.id).is_none_or(|s| s.enabled);
                let weak_lsp = entity_weak.clone();
                lsp_rows = lsp_rows.child(
                    h_flex()
                        .id(("ed-lsp-srv", p_ix))
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(preset.id),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme.muted_foreground)
                                                .child(preset.languages.join(", ")),
                                        ),
                                )
                                .child(div().text_color(theme.muted_foreground).child(format!(
                                    "{} {}",
                                    preset.command,
                                    preset.default_args.join(" ")
                                ))),
                        )
                        .child(ink_switch(
                            Box::leak(format!("lsp-en-{}", preset.id).into_boxed_str()),
                            enabled,
                            cx,
                            move |window, cx| {
                                let sid = srv_id.clone();
                                let _ = weak_lsp.update(cx, |this, cx| {
                                    this.mutate_config(window, cx, move |c| {
                                        let entry = c.lsp_servers.entry(sid).or_default();
                                        entry.enabled = !enabled;
                                    });
                                });
                            },
                        )),
                );
            }

            v_flex()
                .w_full()
                .child(section_heading(
                    if is_zh_ed {
                        "编辑与显示"
                    } else {
                        "Editing & Display"
                    },
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsEditorSoftWrap),
                    t(L10nKey::SettingsEditorSoftWrapDesc),
                    toggle_cfg(
                        "ed-wrap",
                        cfg.editor_soft_wrap,
                        |c, v| c.editor_soft_wrap = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsEditorGitGutter),
                    t(L10nKey::SettingsEditorGitGutterDesc),
                    toggle_cfg(
                        "ed-gutter",
                        cfg.editor_git_gutter,
                        |c, v| c.editor_git_gutter = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_ed {
                        "文档布局"
                    } else {
                        "Document Layout"
                    },
                    if is_zh_ed {
                        "文件停靠在终端旁打开，或铺满整个工作区。"
                    } else {
                        "Dock editor beside terminal or fill workspace."
                    },
                    cycle_btn("ed-doc-layout", doc_layout_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.document_layout = match c.document_layout {
                                    DocumentLayout::Dock => DocumentLayout::Fill,
                                    DocumentLayout::Fill => DocumentLayout::Dock,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_ed {
                        "差异视图模式"
                    } else {
                        "Diff View Mode"
                    },
                    if is_zh_ed {
                        "Git 更改差异的默认展示方式。"
                    } else {
                        "Default presentation mode for Git diffs."
                    },
                    cycle_btn("ed-diff-view", diff_view_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.diff_view = match c.diff_view {
                                    DiffViewMode::Split => DiffViewMode::Unified,
                                    DiffViewMode::Unified => DiffViewMode::Content,
                                    DiffViewMode::Content => DiffViewMode::Split,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(section_heading(
                    if is_zh_ed { "保存" } else { "Saving" },
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsEditorAutoSave),
                    t(L10nKey::SettingsEditorAutoSaveDesc),
                    toggle_cfg(
                        "ed-autosave",
                        cfg.editor_auto_save,
                        |c, v| c.editor_auto_save = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsEditorFormatOnSave),
                    t(L10nKey::SettingsEditorFormatOnSaveDesc),
                    toggle_cfg(
                        "ed-fmt",
                        cfg.editor_format_on_save,
                        |c, v| c.editor_format_on_save = v,
                        cx,
                    ),
                    cx,
                ))
                .child(section_heading(
                    if is_zh_ed {
                        "语法高亮"
                    } else {
                        "Syntax Highlighting"
                    },
                    cx,
                ))
                .child(pref_row(
                    if is_zh_ed {
                        "语义高亮"
                    } else {
                        "Semantic Highlighting"
                    },
                    if is_zh_ed {
                        "在语言服务器运行时，将 LSP 语义标记叠加到语法高亮之上。"
                    } else {
                        "Overlay LSP semantic tokens onto Tree-sitter syntax highlighting."
                    },
                    cycle_btn("ed-sem-tokens", sem_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.editor_semantic_tokens = match c.editor_semantic_tokens {
                                    SemanticTokensMode::Combined => SemanticTokensMode::Off,
                                    SemanticTokensMode::Off => SemanticTokensMode::Combined,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::SettingsEditorDiffSyntaxHighlight),
                    t(L10nKey::SettingsEditorDiffSyntaxHighlightDesc),
                    toggle_cfg(
                        "ed-diff-hl",
                        cfg.editor_diff_syntax_highlight,
                        |c, v| c.editor_diff_syntax_highlight = v,
                        cx,
                    ),
                    cx,
                ))
                .child(section_heading(
                    if is_zh_ed {
                        "语言服务器"
                    } else {
                        "Language Servers"
                    },
                    cx,
                ))
                .child(pref_row(
                    if is_zh_ed {
                        "本地语言服务器激活模式"
                    } else {
                        "Local Language Server Mode"
                    },
                    if is_zh_ed {
                        "本地工作区中语言服务器的默认激活策略。"
                    } else {
                        "When language servers activate for local workspaces."
                    },
                    cycle_btn(
                        "ed-lsp-local",
                        match cfg.lsp_local_mode {
                            LspActivationMode::OnDemand => {
                                if is_zh_ed {
                                    "按需"
                                } else {
                                    "On Demand"
                                }
                            }
                            LspActivationMode::Auto => {
                                if is_zh_ed {
                                    "自动"
                                } else {
                                    "Auto"
                                }
                            }
                            LspActivationMode::Off => {
                                if is_zh_ed {
                                    "关闭"
                                } else {
                                    "Off"
                                }
                            }
                        },
                        cx,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.lsp_local_mode = match c.lsp_local_mode {
                                    LspActivationMode::OnDemand => LspActivationMode::Auto,
                                    LspActivationMode::Auto => LspActivationMode::Off,
                                    LspActivationMode::Off => LspActivationMode::OnDemand,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_ed {
                        "远端语言服务器激活模式"
                    } else {
                        "Remote Language Server Mode"
                    },
                    if is_zh_ed {
                        "通过 SSH、WSL 或 stdio 连接远端工作区时语言服务器的默认激活策略。"
                    } else {
                        "When language servers activate on remote SSH hosts."
                    },
                    cycle_btn(
                        "ed-lsp-remote",
                        match cfg.lsp_remote_mode {
                            LspActivationMode::OnDemand => {
                                if is_zh_ed {
                                    "按需"
                                } else {
                                    "On Demand"
                                }
                            }
                            LspActivationMode::Auto => {
                                if is_zh_ed {
                                    "自动"
                                } else {
                                    "Auto"
                                }
                            }
                            LspActivationMode::Off => {
                                if is_zh_ed {
                                    "关闭"
                                } else {
                                    "Off"
                                }
                            }
                        },
                        cx,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.lsp_remote_mode = match c.lsp_remote_mode {
                                    LspActivationMode::OnDemand => LspActivationMode::Auto,
                                    LspActivationMode::Auto => LspActivationMode::Off,
                                    LspActivationMode::Off => LspActivationMode::OnDemand,
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(pref_row(
                    if is_zh_ed {
                        "空闲关闭"
                    } else {
                        "Idle Shutdown"
                    },
                    if is_zh_ed {
                        "最后一个打开的文件关闭后，语言服务器在空闲该时长后自动停止。"
                    } else {
                        "Stop idle language servers after their last file closes."
                    },
                    cycle_btn("ed-lsp-idle", idle_label, cx).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.mutate_config(window, cx, |c| {
                                c.lsp_idle_shutdown_secs = match c.lsp_idle_shutdown_secs {
                                    Some(60) => Some(300),
                                    Some(300) => None,
                                    _ => Some(60),
                                };
                            });
                        }),
                    ),
                    cx,
                ))
                .child(lsp_rows)
                .child(pref_row(
                    if is_zh_ed {
                        "打开 config.json"
                    } else {
                        "Open config.json"
                    },
                    if is_zh_ed {
                        "直接编辑高级编辑器与自定义 LSP 配置。"
                    } else {
                        "Edit advanced editor and custom LSP configuration."
                    },
                    Button::new("ed-open-config-json")
                        .outline()
                        .xsmall()
                        .label(if is_zh_ed {
                            "打开 config.json"
                        } else {
                            "Open config.json"
                        })
                        .on_click(|_, _, _| {
                            if let Some(dir) = lyrel_foundation::core::config::config_dir_path() {
                                let path = dir.join("config.json");
                                if !path.exists() {
                                    Config::default().save();
                                }
                                crate::ui::open_external_path(&path);
                            }
                        }),
                    cx,
                ))
                .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_input(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            let zoom_label = match cfg.mouse_zoom_modifier {
                MouseZoomModifier::None => t(L10nKey::SettingsMouseZoomOff),
                MouseZoomModifier::Ctrl => "Ctrl",
                MouseZoomModifier::Alt => "Alt",
                MouseZoomModifier::Platform => "Platform",
            };
            let is_zh_in = current_language_code() == "zh-CN";
            let show_kb_table = self.editing_shortcuts || !query_lower.is_empty() || only_modified;
            let mut kb_list = v_flex().w_full().gap_1().mt_2();
            if show_kb_table {
                let mut seen_actions = std::collections::BTreeSet::new();
                let mut all_actions: Vec<String> = Vec::new();
                for (action_name, _) in crate::ui::keymap::default_bindings() {
                    if seen_actions.insert(action_name) {
                        all_actions.push(action_name.to_owned());
                    }
                }
                for (kb_ix, action_name) in all_actions.iter().enumerate() {
                    let (group, label_str) = crate::ui::keymap::action_entry(action_name);
                    let group_tag = group.label();
                    let is_custom = cfg.keybindings.contains_key(action_name);
                    if only_modified && !is_custom {
                        continue;
                    }
                    if !query_lower.is_empty()
                        && !label_str.to_lowercase().contains(query_lower)
                        && !action_name.to_lowercase().contains(query_lower)
                        && !group_tag.to_lowercase().contains(query_lower)
                    {
                        continue;
                    }
                    let is_rec = self.recording_action.as_deref() == Some(action_name.as_str());
                    let stroke = crate::ui::keymap::effective_key(action_name, cx);
                    let tokens = stroke
                        .as_deref()
                        .and_then(|s| s.split_whitespace().next())
                        .map(crate::ui::keymap::key_tokens)
                        .unwrap_or_default();
                    let mut caps = h_flex().gap_1().items_center();
                    if is_rec {
                        caps = caps.child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.primary)
                                .text_color(theme.primary_foreground)
                                .text_xs()
                                .child(if is_zh_in {
                                    "请按下新快捷键… (Esc 取消)"
                                } else {
                                    "Press shortcut… (Esc cancel)"
                                }),
                        );
                    } else if tokens.is_empty() {
                        caps = caps.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if is_zh_in { "未绑定" } else { "Unbound" }),
                        );
                    } else {
                        for tok in tokens {
                            caps = caps.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.muted.opacity(0.6))
                                    .text_size(px(11.))
                                    .text_color(theme.foreground)
                                    .child(SharedString::from(tok)),
                            );
                        }
                    }
                    let act_rec = action_name.clone();
                    let act_rst = action_name.clone();
                    caps = caps.child(
                        Button::new(("kb-rec-btn", kb_ix))
                            .ghost()
                            .xsmall()
                            .label(if is_rec {
                                "×"
                            } else if is_zh_in {
                                "录制"
                            } else {
                                "Record"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.recording_action.as_deref() == Some(act_rec.as_str()) {
                                    this.recording_action = None;
                                } else {
                                    this.recording_action = Some(act_rec.clone());
                                    if let Some(fh) = &this.focus {
                                        window.focus(fh, cx);
                                    }
                                }
                                cx.notify();
                            })),
                    );
                    if is_custom {
                        caps = caps.child(
                            Button::new(("kb-rst-btn", kb_ix))
                                .ghost()
                                .xsmall()
                                .label(if is_zh_in { "重置" } else { "Reset" })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let key = act_rst.clone();
                                    this.mutate_config(window, cx, move |c| {
                                        c.keybindings.remove(&key);
                                    });
                                    crate::ui::keymap::rebind(cx);
                                })),
                        );
                    }
                    kb_list = kb_list.child(
                        h_flex()
                            .id(("kb-row", kb_ix))
                            .flex_none()
                            .w_full()
                            .py_1p5()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.4))
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(label_str),
                                    )
                                    .when(!group_tag.is_empty(), |r| {
                                        r.child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(theme.muted_foreground)
                                                .child(group_tag),
                                        )
                                    }),
                            )
                            .child(caps),
                    );
                }
            }

            v_flex()
                    .w_full()
                    .child(pref_row(
                        if is_zh_in { "快捷键" } else { "Shortcuts" },
                        if is_zh_in {
                            "点击快捷键后按新按键，连按可组成序列（如 Ctrl-B X）。Esc 取消。"
                        } else {
                            "Click Record on any action and press a new key chord. Esc cancels."
                        },
                        Button::new("in-toggle-shortcuts")
                            .outline()
                            .xsmall()
                            .label(if self.editing_shortcuts {
                                if is_zh_in { "收起快捷键" } else { "Done" }
                            } else if is_zh_in {
                                "编辑快捷键"
                            } else {
                                "Edit Shortcuts"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.editing_shortcuts = !this.editing_shortcuts;
                                cx.notify();
                            })),
                        cx,
                    ))
                    .when(show_kb_table, |col| col.child(kb_list))
                    .child(section_heading(
                        if is_zh_in {
                            "选择与剪贴板"
                        } else {
                            "Selection & Clipboard"
                        },
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_in { "智能选择" } else { "Smart Selection" },
                        if is_zh_in {
                            "双击选中完整的 URL、路径、邮箱或括号对。"
                        } else {
                            "Double-click selects complete URLs, paths, emails, or bracket pairs."
                        },
                        toggle_cfg("in-smart-select", cfg.smart_select, |c, v| c.smart_select = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsCopyOnSelect),
                        t(L10nKey::SettingsCopyOnSelectDesc),
                        toggle_cfg("in-copy-on-select", cfg.copy_on_select, |c, v| c.copy_on_select = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_in {
                            "复制时去除末尾空格"
                        } else {
                            "Trim Trailing Spaces on Copy"
                        },
                        if is_zh_in {
                            "去除每行复制文本末尾的空白。"
                        } else {
                            "Strip trailing whitespace from copied terminal lines."
                        },
                        toggle_cfg(
                            "in-trim-spaces",
                            cfg.clipboard_trim_trailing_spaces,
                            |c, v| c.clipboard_trim_trailing_spaces = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(section_heading(
                        if is_zh_in { "键盘" } else { "Keyboard" },
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_in {
                            "选择器中使用 Ctrl+J / Ctrl+K 导航"
                        } else {
                            "Ctrl+J / Ctrl+K Navigation in Pickers"
                        },
                        if is_zh_in {
                            "在全局搜索和列表选择器中聚焦列表导航时，使用 Ctrl+J 和 Ctrl+K 上下移动选中项。"
                        } else {
                            "Use Ctrl+J and Ctrl+K to move up/down in Search Everywhere and list pickers."
                        },
                        toggle_cfg(
                            "in-ctrl-jk",
                            cfg.picker_ctrl_jk_navigation,
                            |c, v| c.picker_ctrl_jk_navigation = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(section_heading(
                        if is_zh_in { "鼠标" } else { "Mouse" },
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsFocusFollowsMouse),
                        t(L10nKey::SettingsFocusFollowsMouseDesc),
                        toggle_cfg("in-ffm", cfg.focus_follows_mouse, |c, v| c.focus_follows_mouse = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsHideMouseWhileTyping),
                        t(L10nKey::SettingsHideMouseWhileTypingDesc),
                        toggle_cfg("in-hide-mouse", cfg.mouse_hide_while_typing, |c, v| c.mouse_hide_while_typing = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_in {
                            "向应用报告鼠标"
                        } else {
                            "Report Mouse to Applications"
                        },
                        if is_zh_in {
                            "让 vim、tmux 等应用处理点击，按住 Shift 则留在本地。"
                        } else {
                            "Forward mouse events to TUI apps like vim and tmux."
                        },
                        toggle_cfg("in-mouse-report", cfg.mouse_reporting, |c, v| c.mouse_reporting = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsMouseZoom),
                        t(L10nKey::SettingsMouseZoomDesc),
                        cycle_btn("settings-mouse-zoom", zoom_label, cx).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.mouse_zoom_modifier = match c.mouse_zoom_modifier {
                                        MouseZoomModifier::None => MouseZoomModifier::Ctrl,
                                        MouseZoomModifier::Ctrl => MouseZoomModifier::Alt,
                                        MouseZoomModifier::Alt => MouseZoomModifier::Platform,
                                        MouseZoomModifier::Platform => MouseZoomModifier::None,
                                    };
                                });
                            }),
                        ),
                        cx,
                    ))
                    .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_ssh(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            let is_zh_ssh = current_language_code() == "zh-CN";
            if self.ssh_filter_input.is_none() {
                let inp = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(if is_zh_ssh {
                        "筛选主机…"
                    } else {
                        "Filter hosts…"
                    })
                });
                let sub = cx.subscribe_in(&inp, window, |this, input, event, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.ssh_filter = input.read(cx).value().to_string();
                        cx.notify();
                    }
                });
                self.ssh_filter_input = Some(inp);
                self._ssh_filter_sub = Some(sub);
            }
            let ssh_q = self.ssh_filter.trim().to_ascii_lowercase();
            let mut hosts_col = v_flex().w_full().gap_2().mt_2();
            let filtered_hosts: Vec<(usize, &lyrel_foundation::core::ssh_profile::SshProfile)> =
                cfg.ssh_profiles
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        ssh_q.is_empty()
                            || p.name.to_ascii_lowercase().contains(&ssh_q)
                            || p.host.to_ascii_lowercase().contains(&ssh_q)
                            || p.user.to_ascii_lowercase().contains(&ssh_q)
                    })
                    .collect();

            if filtered_hosts.is_empty() {
                hosts_col = hosts_col.child(
                    div()
                        .py_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_ssh {
                            "还没有主机"
                        } else {
                            "No saved hosts yet"
                        }),
                );
            } else {
                for (idx, profile) in filtered_hosts {
                    let p_conn = profile.clone();
                    let p_id = profile.id;
                    hosts_col = hosts_col.child(
                            h_flex()
                                .id(("settings-ssh-host", idx))
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .items_center()
                                .justify_between()
                                .child(
                                    v_flex()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(profile.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!(
                                                    "{}@{}:{}",
                                                    lyrel_foundation::core::ssh_profile::login_user(&profile.user),
                                                    profile.host,
                                                    profile.port
                                                )),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .child(
                                            Button::new(("ssh-connect-btn", idx))
                                                .outline()
                                                .xsmall()
                                                .label(if is_zh_ssh { "连接" } else { "Connect" })
                                                .on_click(move |_, _, cx| {
                                                    let known_hosts = lyrel_foundation::core::config::config_dir_path()
                                                        .map(|d| d.join("known_hosts"))
                                                        .unwrap_or_default();
                                                    let identity = p_conn
                                                        .expanded_identity_files()
                                                        .into_iter()
                                                        .next()
                                                        .map(std::path::PathBuf::from)
                                                        .unwrap_or_default();
                                                    let route = crate::ui::terminal_view::Route::Managed(
                                                        lyrel_wire::terminal::ManagedSsh {
                                                            host: lyrel_wire::terminal::SshHost {
                                                                host: p_conn.host.clone(),
                                                                port: p_conn.port,
                                                                user: lyrel_foundation::core::ssh_profile::login_user(&p_conn.user),
                                                                identity,
                                                                known_hosts,
                                                                passphrase: None,
                                                                password: None,
                                                            },
                                                            runtime: String::new(),
                                                            state: String::new(),
                                                        },
                                                    );
                                                    crate::ui::windows::open_with_route(cx, None, None, route, None);
                                                }),
                                        )
                                        .child(
                                            Button::new(("ssh-del-btn", idx))
                                                .ghost()
                                                .xsmall()
                                                .label("×")
                                                .on_click(cx.listener(move |_this, _, window, cx| {
                                                    let answer = window.prompt(
                                                        gpui_kit::PromptLevel::Warning,
                                                        "确认删除此 SSH 主机配置？",
                                                        Some("此操作将从配置中移除该主机条目。"),
                                                        &[
                                                            gpui_kit::PromptButton::cancel("取消"),
                                                            gpui_kit::PromptButton::ok("删除"),
                                                        ],
                                                        cx,
                                                    );
                                                    cx.spawn_in(window, async move |this, cx| {
                                                        if matches!(answer.await, Ok(1)) {
                                                            let _ = this.update_in(cx, |this, window, cx| {
                                                                this.mutate_config(window, cx, |c| {
                                                                    c.ssh_profiles.retain(|p| p.id != p_id);
                                                                });
                                                            });
                                                        }
                                                    })
                                                    .detach();
                                                })),
                                        ),
                                ),
                        );
                }
            }
            if self.ssh_adding && self.ssh_name_input.is_none() {
                self.ssh_name_input =
                    Some(cx.new(|cx| {
                        InputState::new(window, cx).placeholder("名称（如 Prod Server）")
                    }));
                self.ssh_host_input =
                    Some(cx.new(|cx| {
                        InputState::new(window, cx).placeholder("主机地址（如 10.0.0.5）")
                    }));
                self.ssh_user_input = Some(cx.new(|cx| {
                    InputState::new(window, cx).placeholder("用户名（留空使用当前用户）")
                }));
                self.ssh_port_input = Some(cx.new(|cx| {
                    let mut st = InputState::new(window, cx).placeholder("端口");
                    st.set_value("22".to_string(), window, cx);
                    st
                }));
                self.ssh_password_input = Some(cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("可选密码（加密存入系统凭据库 / Keychain）")
                        .masked(true)
                }));
            }
            let add_form = if self.ssh_adding {
                let (n_inp, h_inp, u_inp, p_inp, pw_inp) = (
                    self.ssh_name_input.clone(),
                    self.ssh_host_input.clone(),
                    self.ssh_user_input.clone(),
                    self.ssh_port_input.clone(),
                    self.ssh_password_input.clone(),
                );
                Some(
                        v_flex()
                            .w_full()
                            .p_3()
                            .my_2()
                            .gap_2()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary.opacity(0.35))
                            .children(n_inp.as_ref().map(|i| Input::new(i).xsmall()))
                            .children(h_inp.as_ref().map(|i| Input::new(i).xsmall()))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .children(u_inp.as_ref().map(|i| div().flex_1().child(Input::new(i).xsmall())))
                                    .children(p_inp.as_ref().map(|i| div().w(px(90.)).child(Input::new(i).xsmall()))),
                            )
                            .children(pw_inp.as_ref().map(|i| Input::new(i).xsmall()))
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("ssh-add-cancel")
                                            .ghost()
                                            .xsmall()
                                            .label("取消")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ssh_adding = false;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ssh-add-save")
                                            .primary()
                                            .xsmall()
                                            .label("保存主机")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                use crate::core::keychain::{
                                                    CredentialStore as _, OsCredentialStore,
                                                };
                                                let host = this
                                                    .ssh_host_input
                                                    .as_ref()
                                                    .map(|i| i.read(cx).value().trim().to_string())
                                                    .unwrap_or_default();
                                                if host.is_empty() {
                                                    return;
                                                }
                                                let name = this
                                                    .ssh_name_input
                                                    .as_ref()
                                                    .map(|i| i.read(cx).value().trim().to_string())
                                                    .filter(|s| !s.is_empty())
                                                    .unwrap_or_else(|| host.clone());
                                                let user = this
                                                    .ssh_user_input
                                                    .as_ref()
                                                    .map(|i| i.read(cx).value().trim().to_string())
                                                    .unwrap_or_default();
                                                let port: u16 = this
                                                    .ssh_port_input
                                                    .as_ref()
                                                    .and_then(|i| i.read(cx).value().trim().parse().ok())
                                                    .unwrap_or(22);
                                                let pw = this
                                                    .ssh_password_input
                                                    .as_ref()
                                                    .map(|i| i.read(cx).value().to_string())
                                                    .unwrap_or_default();
                                                let mut profile =
                                                    lyrel_foundation::core::ssh_profile::SshProfile::new(
                                                        name,
                                                    );
                                                profile.host = host.clone();
                                                profile.user = user.clone();
                                                profile.port = port;
                                                if !pw.is_empty() {
                                                    let eff_user =
                                                        lyrel_foundation::core::ssh_profile::login_user(
                                                            &user,
                                                        );
                                                    if let Ok(cref) = OsCredentialStore
                                                        .set_password(&eff_user, &host, port, &pw)
                                                    {
                                                        profile.credential_ref = Some(cref);
                                                    }
                                                }
                                                this.mutate_config(window, cx, |c| {
                                                    c.ssh_profiles.push(profile);
                                                });
                                                this.ssh_adding = false;
                                                this.ssh_name_input = None;
                                                this.ssh_host_input = None;
                                                this.ssh_user_input = None;
                                                this.ssh_port_input = None;
                                                this.ssh_password_input = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
            } else {
                None
            };

            v_flex()
                    .w_full()
                    .child(section_heading(if is_zh_ssh { "主机" } else { "Hosts" }, cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .mb_2()
                            .child(if is_zh_ssh {
                                "最近使用的主机。搜索可找到任意已保存的主机。"
                            } else {
                                "Recently used hosts. Filter to find any saved SSH host."
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .children(
                                self.ssh_filter_input
                                    .as_ref()
                                    .map(|inp| div().w(px(240.)).child(Input::new(inp).xsmall())),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Button::new("ssh-import-config")
                                            .ghost()
                                            .xsmall()
                                            .label(if is_zh_ssh {
                                                "从 ~/.ssh/config 导入"
                                            } else {
                                                "Import from ~/.ssh/config"
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let imported =
                                                    lyrel_ui_base::ssh_config::import_profiles();
                                                if imported.is_empty() {
                                                    return;
                                                }
                                                this.mutate_config(window, cx, |c| {
                                                    for item in imported {
                                                        let exists = c.ssh_profiles.iter().any(|p| {
                                                            p.host == item.profile.host
                                                                && p.port == item.profile.port
                                                                && p.user == item.profile.user
                                                        });
                                                        if !exists {
                                                            c.ssh_profiles.push(item.profile);
                                                        }
                                                    }
                                                });
                                            })),
                                    )
                                    .child(
                                        Button::new("ssh-add-open")
                                            .outline()
                                            .xsmall()
                                            .label(if is_zh_ssh { "+ 添加主机" } else { "+ Add Host" })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ssh_adding = !this.ssh_adding;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .children(add_form)
                    .child(hosts_col)
                    .child(section_heading("SSH Agent", cx))
                    .child(pref_row(
                        if is_zh_ssh {
                            "允许查看本地 SSH Agent 密钥"
                        } else {
                            "Allow Inspecting Local SSH Agent Keys"
                        },
                        if is_zh_ssh {
                            "仅在本地读取公钥元数据，不会自动开启任何远端主机的 ForwardAgent 凭据转发。"
                        } else {
                            "Read local public key metadata only; never enables ForwardAgent automatically."
                        },
                        toggle_cfg(
                            "ssh-agent-auth",
                            cfg.ssh_agent_status_authorized,
                            |c, v| c.ssh_agent_status_authorized = v,
                            cx,
                        ),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_ssh { "Agent 状态" } else { "Agent Status" },
                        if cfg.ssh_agent_status_authorized {
                            if is_zh_ssh {
                                "已授权在本地读取系统 SSH Agent 公钥状态。"
                            } else {
                                "Authorized to inspect local SSH Agent public keys."
                            }
                        } else if is_zh_ssh {
                            "未授权 —— 开启上方开关后才会查询本地 SSH Agent 密钥状态。"
                        } else {
                            "Not authorized — enable the toggle above to query local SSH Agent status."
                        },
                        div(),
                        cx,
                    ))
                    .child(section_heading(
                        if is_zh_ssh { "安全" } else { "Security" },
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsVerifyHostKeys),
                        t(L10nKey::SettingsVerifyHostKeysDesc),
                        toggle_cfg("ssh-verify", cfg.verify_host_keys, |c, v| c.verify_host_keys = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_ssh { "关闭前警告" } else { "Warn Before Closing" },
                        if is_zh_ssh {
                            "关闭有活动 SSH 会话的标签页前确认。"
                        } else {
                            "Confirm before closing tabs with active SSH sessions."
                        },
                        toggle_cfg("ssh-warn", cfg.ssh_warn_on_close, |c, v| c.ssh_warn_on_close = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_ssh { "SSH 环回转发" } else { "SSH Loopback Forwarding" },
                        if is_zh_ssh {
                            "允许远端工具使用本地环回端口转发。"
                        } else {
                            "Allow remote tools to use local loopback port forwarding."
                        },
                        toggle_cfg("ssh-loopback", cfg.ssh_loopback_forward, |c, v| c.ssh_loopback_forward = v, cx),
                        cx,
                    ))
                    .child(pref_row(
                        if is_zh_ssh {
                            "允许远端读取剪贴板"
                        } else {
                            "Allow Remote Clipboard Read"
                        },
                        if is_zh_ssh {
                            "允许远端终端通过 OSC 52 查询本地剪贴板。"
                        } else {
                            "Allow remote terminals to read local clipboard via OSC 52."
                        },
                        toggle_cfg("ssh-clip", cfg.allow_remote_clipboard_read, |c, v| c.allow_remote_clipboard_read = v, cx),
                        cx,
                    ))
                    .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_integrations(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            // CRITICAL: Load hook states asynchronously off the UI thread so `guard_off_ui`
            // in `lyrel_foundation::host` is never tripped during rendering!
            self.ensure_hooks_loaded(cx);
            let is_zh_int = current_language_code() == "zh-CN";
            if self.agent_filter_input.is_none() {
                let inp = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(if is_zh_int {
                        "搜索 Agent"
                    } else {
                        "Search agents"
                    })
                });
                let sub = cx.subscribe_in(&inp, window, |this, input, event, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.agent_filter = input.read(cx).value().to_string();
                        cx.notify();
                    }
                });
                self.agent_filter_input = Some(inp);
                self._agent_filter_sub = Some(sub);
            }

            let ag_q = self.agent_filter.trim().to_ascii_lowercase();
            let entries = self.cached_hooks.clone().unwrap_or_else(|| {
                HookAgent::ALL
                    .into_iter()
                    .map(|agent| CachedHookEntry {
                        agent,
                        state: HooksState::NotInstalled,
                        target_display: "…".into(),
                        parent_dir: None,
                    })
                    .collect()
            });
            let total_agents = entries.len();
            let installed_count = entries
                .iter()
                .filter(|e| matches!(e.state, HooksState::Installed))
                .count();

            let mut agent_rows = v_flex().w_full().gap_2().mt_2();
            for (idx, entry) in entries.into_iter().enumerate() {
                let ha = entry.agent;
                let name = ha.display_name();
                if !ag_q.is_empty()
                    && !name.to_ascii_lowercase().contains(&ag_q)
                    && !entry.target_display.to_ascii_lowercase().contains(&ag_q)
                {
                    continue;
                }
                let is_installed = matches!(entry.state, HooksState::Installed);
                let monogram: &'static str = match ha {
                    HookAgent::OhMyPi => "O",
                    HookAgent::Kimi => "K",
                    HookAgent::Pi => "P",
                    HookAgent::OpenCode => "OC",
                    HookAgent::Hermes => "H",
                    HookAgent::Antigravity => "A",
                };
                let host_reinstall = self.host.clone();
                let host_toggle = self.host.clone();
                let launch_reinstall = cfg.agent_launch.clone();
                let launch_toggle = cfg.agent_launch.clone();
                let open_parent = entry.parent_dir.clone();
                let weak_tog = entity_weak.clone();

                agent_rows = agent_rows.child(
                        h_flex()
                            .id(("int-agent-row", idx))
                            .w_full()
                            .py_2()
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_3()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(28.))
                                            .rounded_full()
                                            .bg(theme.foreground)
                                            .text_color(theme.background)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .child(monogram),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.foreground)
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_family(cfg.font_family.clone())
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(entry.target_display),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Button::new(("int-hook-reinstall", idx))
                                            .ghost()
                                            .xsmall()
                                            .icon(
                                                Icon::empty()
                                                    .path("icons/refresh-cw.svg")
                                                    .size(px(13.)),
                                            )
                                            .tooltip(if is_zh_int {
                                                "重新安装"
                                            } else {
                                                "Reinstall"
                                            })
                                            .on_click(cx.listener(move |_this, _, _, cx| {
                                                let h = host_reinstall.clone();
                                                let cmds = launch_reinstall.clone();
                                                cx.spawn(async move |weak, cx| {
                                                    let res = cx
                                                        .background_executor()
                                                        .spawn(async move {
                                                            let Some(base) =
                                                                lyrel_foundation::core::agent_hooks::HookTarget::local(&*h)
                                                            else {
                                                                anyhow::bail!("Hook target unavailable");
                                                            };
                                                            let tgt = base.with_launch_commands(&cmds);
                                                            lyrel_foundation::core::agent_hooks::install_hooks(&tgt, ha)
                                                        })
                                                        .await;
                                                    let _ = weak.update(cx, |this, cx| {
                                                        if let Err(e) = res {
                                                            this.status_message = Some(format!("Hook error: {e}"));
                                                        }
                                                        this.cached_hooks = None;
                                                        this.ensure_hooks_loaded(cx);
                                                        cx.notify();
                                                    });
                                                })
                                                .detach();
                                            })),
                                    )
                                    .when_some(open_parent, |row, dir| {
                                        row.child(
                                            Button::new(("int-hook-dir", idx))
                                                .ghost()
                                                .xsmall()
                                                .icon(
                                                    Icon::empty()
                                                        .path("icons/folder.svg")
                                                        .size(px(13.)),
                                                )
                                                .tooltip(if is_zh_int {
                                                    "打开钩子所在目录"
                                                } else {
                                                    "Open Hook Directory"
                                                })
                                                .on_click(move |_, _, _| {
                                                    crate::ui::open_external_path(&dir);
                                                }),
                                        )
                                    })
                                    .child(ink_switch(
                                        Box::leak(
                                            format!("int-hook-sw-{}", ha.slug()).into_boxed_str(),
                                        ),
                                        is_installed,
                                        cx,
                                        move |_window, cx| {
                                            let h = host_toggle.clone();
                                            let cmds = launch_toggle.clone();
                                            let w = weak_tog.clone();
                                            let _ = w.update(cx, |_this, cx| {
                                                cx.spawn(async move |weak, cx| {
                                                    let res = cx
                                                        .background_executor()
                                                        .spawn(async move {
                                                            let Some(base) =
                                                                lyrel_foundation::core::agent_hooks::HookTarget::local(&*h)
                                                            else {
                                                                anyhow::bail!("Hook target unavailable");
                                                            };
                                                            let tgt = base.with_launch_commands(&cmds);
                                                            if is_installed {
                                                                lyrel_foundation::core::agent_hooks::uninstall_hooks(&tgt, ha)
                                                            } else {
                                                                lyrel_foundation::core::agent_hooks::install_hooks(&tgt, ha)
                                                            }
                                                        })
                                                        .await;
                                                    let _ = weak.update(cx, |this, cx| {
                                                        if let Err(e) = res {
                                                            this.status_message = Some(format!("Hook error: {e}"));
                                                        }
                                                        this.cached_hooks = None;
                                                        this.ensure_hooks_loaded(cx);
                                                        cx.notify();
                                                    });
                                                })
                                                .detach();
                                            });
                                        },
                                    )),
                            ),
                    );
            }

            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut root_col = v_flex()
                    .w_full()
                    .child(section_heading(
                        if is_zh_int { "Agent 钩子" } else { "Agent Hooks" },
                        cx,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .mb_2()
                            .child(if is_zh_int {
                                "安装 hook 后，agent 的状态（进行中 / 等待中 / 已完成）会显示在标签栏。"
                            } else {
                                "Install status hooks so coding agent states appear live on sidebar tabs."
                            }),
                    )
                    .child(pref_row(
                        if is_zh_int { "机器" } else { "Machine" },
                        if is_zh_int {
                            "钩子按机器安装。远程机器在连接期间会出现在这里。"
                        } else {
                            "Hooks are installed per machine."
                        },
                        cycle_btn(
                            "int-machine-select",
                            if is_zh_int { "本机" } else { "Local" },
                            cx,
                        ),
                        cx,
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .mt_2()
                            .items_center()
                            .justify_between()
                            .children(
                                self.agent_filter_input
                                    .as_ref()
                                    .map(|inp| div().w(px(240.)).child(Input::new(inp).xsmall())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if is_zh_int {
                                        format!("已安装 {installed_count} / {total_agents}")
                                    } else {
                                        format!("Installed {installed_count} / {total_agents}")
                                    }),
                            ),
                    )
                    .child(agent_rows)
                    .child(section_heading(
                        if is_zh_int { "命令行" } else { "Command Line" },
                        cx,
                    ))
                    .child(pref_row(
                        t(L10nKey::SettingsInstallCliOnPath),
                        if is_zh_int {
                            "把 lyrel 命令加入 PATH，下次启动生效。"
                        } else {
                            "Install the bundled lyrel CLI on system PATH."
                        },
                        toggle_cfg(
                            "int-cli-path",
                            cfg.install_cli_on_path,
                            |c, v| {
                                c.install_cli_on_path = v;
                                std::thread::spawn(move || {
                                    let _ = crate::core::cli_install::install(v);
                                });
                            },
                            cx,
                        ),
                        cx,
                    ));
            #[cfg(windows)]
            {
                root_col = root_col.child(pref_row(
                    if is_zh_int {
                        "资源管理器右键菜单"
                    } else {
                        "Explorer Context Menu"
                    },
                    if is_zh_int {
                        "在文件夹空白处右键添加“在 Lyrel 中打开”菜单项。"
                    } else {
                        "Add 'Open in Lyrel' to Windows File Explorer context menu."
                    },
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("int-exp-reg")
                                .outline()
                                .xsmall()
                                .label(if is_zh_int { "注册" } else { "Register" })
                                .on_click(|_, _, _| {
                                    let _ = crate::core::explorer_context_menu::register();
                                }),
                        )
                        .child(
                            Button::new("int-exp-unreg")
                                .ghost()
                                .xsmall()
                                .label(if is_zh_int { "移除" } else { "Remove" })
                                .on_click(|_, _, _| {
                                    let _ = crate::core::explorer_context_menu::unregister();
                                }),
                        ),
                    cx,
                ));
            }
            root_col.into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_skills(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let hover_bg: gpui_kit::Hsla = cx
            .try_global::<presets::Surfaces>()
            .map(|s| gpui_kit::rgb(s.sidebar.hover).into())
            .unwrap_or_else(|| theme.muted.opacity(0.6));
        let selected_bg = theme.sidebar_accent;
        {
            self.ensure_skills_loaded(cx);
            let is_zh_sk = current_language_code() == "zh-CN";
            if self.skill_search_input.is_none() {
                let inp = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(if is_zh_sk {
                        "搜索技能…"
                    } else {
                        "Search skills…"
                    })
                });
                let sub = cx.subscribe_in(&inp, window, |this, input, event, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.skill_search = input.read(cx).value().to_string();
                        cx.notify();
                    }
                });
                self.skill_search_input = Some(inp);
                self._skill_search_sub = Some(sub);
            }

            let guide_installed = self.lyrel_guide_status.as_ref().is_some_and(|st| {
                matches!(
                    st.state,
                    lyrel_foundation::core::lyrel_skill::LyrelSkillState::Installed
                )
            });
            let guide_card = h_flex()
                    .w_full()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.4))
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(if is_zh_sk {
                                                "Lyrel 使用指南"
                                            } else {
                                                "Lyrel Usage Guide"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if guide_installed {
                                                theme.success
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child(if guide_installed {
                                                if is_zh_sk { "已安装" } else { "Installed" }
                                            } else if is_zh_sk {
                                                "未安装"
                                            } else {
                                                "Not installed"
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(format!(
                                        "{} · ~/.agents/skills/lyrel",
                                        if is_zh_sk { "本机" } else { "Local" }
                                    )),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1p5()
                            .items_center()
                            .child(
                                Button::new("skills-lyrel-guide-install")
                                    .primary()
                                    .xsmall()
                                    .label(if is_zh_sk { "安装" } else { "Install" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let host = this.host.clone();
                                        let cmds = cx
                                            .try_global::<Config>()
                                            .map(|c| c.agent_launch.clone())
                                            .unwrap_or_default();
                                        cx.spawn(async move |weak, cx| {
                                            let _ = cx
                                                .background_executor()
                                                .spawn(async move {
                                                    let target = lyrel_foundation::core::lyrel_skill::LyrelSkillTarget::Shared;
                                                    let _ = lyrel_foundation::core::lyrel_skill::setup(
                                                        &*host,
                                                        Some(&cmds),
                                                        &target,
                                                        lyrel_foundation::core::lyrel_skill::SetupOptions {
                                                            dry_run: false,
                                                            force: true,
                                                        },
                                                    );
                                                })
                                                .await;
                                            let _ = weak.update(cx, |this, cx| {
                                                this.cached_skills = None;
                                                this.lyrel_guide_status = None;
                                                this.ensure_skills_loaded(cx);
                                            });
                                        })
                                        .detach();
                                    })),
                            )
                            .child(
                                Button::new("skills-lyrel-guide-remove")
                                    .ghost()
                                    .xsmall()
                                    .disabled(!guide_installed)
                                    .label(if is_zh_sk { "卸载" } else { "Uninstall" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let host = this.host.clone();
                                        let cmds = cx
                                            .try_global::<Config>()
                                            .map(|c| c.agent_launch.clone())
                                            .unwrap_or_default();
                                        cx.spawn(async move |weak, cx| {
                                            let _ = cx
                                                .background_executor()
                                                .spawn(async move {
                                                    let target = lyrel_foundation::core::lyrel_skill::LyrelSkillTarget::Shared;
                                                    let _ = lyrel_foundation::core::lyrel_skill::remove(
                                                        &*host,
                                                        Some(&cmds),
                                                        &target,
                                                        Default::default(),
                                                    );
                                                })
                                                .await;
                                            let _ = weak.update(cx, |this, cx| {
                                                this.cached_skills = None;
                                                this.lyrel_guide_status = None;
                                                this.ensure_skills_loaded(cx);
                                            });
                                        })
                                        .detach();
                                    })),
                            ),
                    );

            let sk_q = if !self.skill_search.trim().is_empty() {
                self.skill_search.trim().to_ascii_lowercase()
            } else {
                query_lower.to_owned()
            };
            let all_found = self.cached_skills.as_deref().unwrap_or(&[]);
            let filtered_skills: Vec<(usize, &(String, String, Option<String>))> = all_found
                .iter()
                .enumerate()
                .filter(|(_, (name, source, desc))| {
                    sk_q.is_empty()
                        || name.to_ascii_lowercase().contains(&sk_q)
                        || source.to_ascii_lowercase().contains(&sk_q)
                        || desc
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(&sk_q)
                })
                .collect();

            let mut left_list = v_flex()
                .id("settings-skills-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .gap_0p5()
                .pr_1();
            if self.loading_skills {
                left_list = left_list.child(
                    div()
                        .p_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_sk {
                            "正在扫描所选机器…"
                        } else {
                            "Scanning selected machine…"
                        }),
                );
            } else if filtered_skills.is_empty() {
                left_list = left_list.child(
                    div()
                        .p_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_sk {
                            "未发现匹配技能。"
                        } else {
                            "No matching skills found."
                        }),
                );
            } else {
                for (orig_ix, (name, source, _)) in &filtered_skills {
                    let ix = *orig_ix;
                    let is_sel = self.selected_skill == Some(ix);
                    left_list = left_list.child(
                        v_flex()
                            .id(("settings-skill-item", ix))
                            .flex_none()
                            .w_full()
                            .px_2p5()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .when(is_sel, |d| d.bg(selected_bg))
                            .when(!is_sel, |d| d.hover(move |s| s.bg(hover_bg)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.selected_skill = Some(ix);
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(source.clone()),
                            ),
                    );
                }
            }

            let detail_pane: gpui_kit::AnyElement = if let Some((name, source, desc)) =
                self.selected_skill.and_then(|ix| all_found.get(ix))
            {
                let copy_path = source.clone();
                let open_path = std::path::PathBuf::from(source);
                v_flex()
                    .id("settings-skill-detail")
                    .flex_1()
                    .h_full()
                    .pl_4()
                    .gap_2p5()
                    .overflow_y_scroll()
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(name.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(
                                        Button::new("skill-copy-path")
                                            .outline()
                                            .xsmall()
                                            .label(if is_zh_sk {
                                                "复制路径"
                                            } else {
                                                "Copy Path"
                                            })
                                            .on_click(move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_path.clone(),
                                                ));
                                            }),
                                    )
                                    .child(
                                        Button::new("skill-open-dir")
                                            .ghost()
                                            .xsmall()
                                            .label(if is_zh_sk { "打开目录" } else { "Reveal" })
                                            .on_click(move |_, _, _| {
                                                if let Some(p) = open_path.parent() {
                                                    crate::ui::open_external_path(p);
                                                }
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(cfg.font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(source.clone()),
                    )
                    .child(
                        div()
                            .mt_1()
                            .p_3()
                            .rounded_lg()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary.opacity(0.35))
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(desc.clone().unwrap_or_else(|| {
                                if is_zh_sk {
                                    "该技能未提供描述摘要。".into()
                                } else {
                                    "No description provided in SKILL.md.".into()
                                }
                            })),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if is_zh_sk {
                        "选择技能以查看详情"
                    } else {
                        "Select a skill to inspect details"
                    })
                    .into_any_element()
            };

            v_flex()
                .w_full()
                .gap_3()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_sk {
                            "浏览所选机器和项目中的技能"
                        } else {
                            "Browse installed agent skills across user and project scopes"
                        }),
                )
                .child(guide_card)
                .child(
                    h_flex()
                        .w_full()
                        .h(px(420.))
                        .pt_1()
                        .child(
                            v_flex()
                                .w(px(250.))
                                .flex_none()
                                .h_full()
                                .pr_3()
                                .gap_2()
                                .border_r_1()
                                .border_color(theme.border)
                                .children(
                                    self.skill_search_input
                                        .as_ref()
                                        .map(|inp| Input::new(inp).xsmall()),
                                )
                                .child(left_list)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .pt_2()
                                        .border_t_1()
                                        .border_color(theme.border)
                                        .items_center()
                                        .justify_between()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(if is_zh_sk {
                                            format!(
                                                "{} / {} 项技能",
                                                filtered_skills.len(),
                                                all_found.len()
                                            )
                                        } else {
                                            format!(
                                                "{} / {} skills",
                                                filtered_skills.len(),
                                                all_found.len()
                                            )
                                        })
                                        .child(
                                            Button::new("skills-refresh")
                                                .ghost()
                                                .xsmall()
                                                .icon(
                                                    Icon::empty()
                                                        .path("icons/refresh-cw.svg")
                                                        .size(px(12.)),
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cached_skills = None;
                                                    this.lyrel_guide_status = None;
                                                    this.ensure_skills_loaded(cx);
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(detail_pane),
                )
                .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_statistics(
        &mut self,
        _cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        {
            self.ensure_stats_loaded(cx);
            self.ensure_sessions_loaded(cx);
            let is_zh_st = current_language_code() == "zh-CN";
            let cur_period = self.stats_period;
            let cur_year = self.stats_year;
            let cur_metric = self.stats_metric;
            let now_local = chrono::Local::now();
            let window_range =
                lyrel_insights::statistics::DateWindow::calendar(cur_period, now_local, None)
                    .unwrap_or_else(|_| lyrel_insights::statistics::DateWindow::all("Local"));

            let range_label = match cur_period {
                lyrel_insights::statistics::Period::Today => {
                    let d = now_local.date_naive().format("%Y-%m-%d");
                    format!("{d} — {d}")
                }
                lyrel_insights::statistics::Period::LastSevenDays
                | lyrel_insights::statistics::Period::Week => {
                    let end = now_local.date_naive();
                    let start = end - chrono::Duration::days(6);
                    format!("{} — {}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"))
                }
                lyrel_insights::statistics::Period::Month => {
                    let end = now_local.date_naive();
                    let start =
                        chrono::NaiveDate::from_ymd_opt(end.year(), end.month(), 1).unwrap_or(end);
                    format!("{} — {}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"))
                }
                lyrel_insights::statistics::Period::Year => {
                    let end = now_local.date_naive();
                    let start = chrono::NaiveDate::from_ymd_opt(end.year(), 1, 1).unwrap_or(end);
                    format!("{} — {}", start.format("%Y-%m-%d"), end.format("%Y-%m-%d"))
                }
                lyrel_insights::statistics::Period::All
                | lyrel_insights::statistics::Period::Custom => {
                    if is_zh_st {
                        "全部时间".to_string()
                    } else {
                        "All Time".to_string()
                    }
                }
            };

            let analysis = self.cached_stats.as_ref().and_then(|snap| {
                snap.analyze(
                    &window_range,
                    now_local,
                    self.stats_agent_filter.as_deref(),
                    cur_year,
                )
                .ok()
            });
            let available_agents: Vec<String> = self
                .cached_stats
                .as_ref()
                .map(|snap| {
                    let mut set = std::collections::BTreeSet::new();
                    for s in snap.sources() {
                        set.insert(s.agent().to_owned());
                    }
                    set.into_iter().collect()
                })
                .unwrap_or_default();

            let compact_num = |n: u64| -> String {
                if n >= 1_000_000_000 {
                    format!("{:.2}B", n as f64 / 1_000_000_000.0)
                } else if n >= 1_000_000 {
                    format!("{:.2}M", n as f64 / 1_000_000.0)
                } else if n >= 10_000 {
                    format!("{:.1}K", n as f64 / 1_000.0)
                } else {
                    format!("{n}")
                }
            };

            let totals = analysis.as_ref().map(|a| a.totals());
            let tok_in = totals.and_then(|t| t.tokens().input()).unwrap_or(0);
            let tok_out = totals.and_then(|t| t.tokens().output()).unwrap_or(0);
            let tok_cr = totals.and_then(|t| t.tokens().cache_read()).unwrap_or(0);
            let tok_cw = totals.and_then(|t| t.tokens().cache_write()).unwrap_or(0);
            let total_tokens = totals
                .and_then(|t| t.tokens().total().or_else(|| t.known_tokens()))
                .unwrap_or(tok_in + tok_out + tok_cr + tok_cw);
            let total_calls = totals.map_or(0, |t| t.calls());
            let unpriced = totals.map_or(0, |t| t.unpriced_calls());
            let main_sess = totals.map_or(0, |t| t.main_sessions());
            let usd = totals.and_then(|t| t.recorded_usd().or_else(|| t.estimated_usd()));

            let seg_sum = (tok_in + tok_out + tok_cr + tok_cw).max(1) as f32;
            let pct = |v: u64| -> f32 { (v as f32 / seg_sum).clamp(0.0, 1.0) };

            let period_tabs = h_flex()
                .gap_1()
                .p(px(2.))
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.35))
                .children(
                    [
                        (
                            lyrel_insights::statistics::Period::Today,
                            if is_zh_st { "今日" } else { "Today" },
                        ),
                        (
                            lyrel_insights::statistics::Period::LastSevenDays,
                            if is_zh_st { "7 天" } else { "7 Days" },
                        ),
                        (
                            lyrel_insights::statistics::Period::Month,
                            if is_zh_st { "本月" } else { "Month" },
                        ),
                        (
                            lyrel_insights::statistics::Period::All,
                            if is_zh_st { "全部" } else { "All" },
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(p_ix, (p, label))| {
                        let active = cur_period == p;
                        Button::new(("stats-period", p_ix))
                            .xsmall()
                            .when(active, |b| b.primary())
                            .when(!active, |b| b.ghost())
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.stats_period = p;
                                cx.notify();
                            }))
                    }),
                );

            let agent_filter_label = self.stats_agent_filter.clone().unwrap_or_else(|| {
                if is_zh_st {
                    "全部智能体".into()
                } else {
                    "All Agents".into()
                }
            });
            let cycle_agents = available_agents.clone();

            let header_bar = h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(range_label),
                        )
                        .child(
                            div()
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .bg(theme.secondary.opacity(0.5))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if is_zh_st { "本机" } else { "Local" }),
                        )
                        .child(
                            Button::new("stats-agent-cycle")
                                .outline()
                                .xsmall()
                                .label(agent_filter_label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if cycle_agents.is_empty() {
                                        this.stats_agent_filter = None;
                                    } else {
                                        this.stats_agent_filter = match &this.stats_agent_filter {
                                            None => Some(cycle_agents[0].clone()),
                                            Some(cur) => {
                                                let pos =
                                                    cycle_agents.iter().position(|a| a == cur);
                                                match pos {
                                                    Some(i) if i + 1 < cycle_agents.len() => {
                                                        Some(cycle_agents[i + 1].clone())
                                                    }
                                                    _ => None,
                                                }
                                            }
                                        };
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    h_flex().gap_1p5().items_center().child(period_tabs).child(
                        Button::new("stats-refresh")
                            .outline()
                            .xsmall()
                            .icon(Icon::empty().path("icons/refresh-cw.svg").size(px(12.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cached_stats = None;
                                this.cached_sessions = None;
                                this.ensure_stats_loaded(cx);
                                this.ensure_sessions_loaded(cx);
                                cx.notify();
                            })),
                    ),
                );

            let hero_tokens = v_flex()
                .flex_1()
                .min_w(px(200.))
                .p_3()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.28))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Token"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{total_calls} calls")),
                        ),
                )
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(compact_num(total_tokens)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .h(px(6.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(theme.border.opacity(0.4))
                        .when(tok_in > 0, |r| {
                            r.child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(pct(tok_in)))
                                    .bg(theme.accent),
                            )
                        })
                        .when(tok_out > 0, |r| {
                            r.child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(pct(tok_out)))
                                    .bg(theme.success),
                            )
                        })
                        .when(tok_cr > 0, |r| {
                            r.child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(pct(tok_cr)))
                                    .bg(theme.info),
                            )
                        })
                        .when(tok_cw > 0, |r| {
                            r.child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(pct(tok_cw)))
                                    .bg(theme.warning),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("输入 {}", compact_num(tok_in)))
                        .child(format!("输出 {}", compact_num(tok_out)))
                        .child(format!("缓存读 {}", compact_num(tok_cr)))
                        .when(tok_cw > 0, |r| {
                            r.child(format!("缓存写 {}", compact_num(tok_cw)))
                        }),
                );

            let hero_cost =
                v_flex()
                    .flex_1()
                    .min_w(px(160.))
                    .p_3()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.28))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if is_zh_st {
                                "记录费用"
                            } else {
                                "Recorded Cost"
                            }),
                    )
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(usd.map_or_else(|| "$0.00".into(), |v| format!("${v:.2}"))),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        if unpriced > 0 {
                            format!("{unpriced} 次未计价调用")
                        } else if is_zh_st {
                            "基于已记录与估算单价".into()
                        } else {
                            "Recorded & estimated".into()
                        },
                    ));

            let sessions = self.cached_sessions.as_deref().unwrap_or(&[]);
            let hero_sessions = v_flex()
                .flex_1()
                .min_w(px(140.))
                .p_3()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.28))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_st {
                            "主会话"
                        } else {
                            "Main Sessions"
                        }),
                )
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("{}", main_sess.max(sessions.len() as u64))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if is_zh_st {
                            format!("已扫描 {} 个来源", available_agents.len())
                        } else {
                            format!("{} sources scanned", available_agents.len())
                        }),
                );

            // 365-day Activity Heatmap (53 columns x 7 weekday rows)
            let max_val = analysis
                .as_ref()
                .map(|a| {
                    a.days()
                        .iter()
                        .filter_map(|d| d.activity_value(cur_metric))
                        .fold(0.0_f64, f64::max)
                })
                .unwrap_or(0.0);

            let first_day = chrono::NaiveDate::from_ymd_opt(cur_year, 1, 1)
                .unwrap_or_else(|| now_local.date_naive());
            let leading_blanks = first_day.weekday().num_days_from_monday() as usize;
            let days_slice = analysis.as_ref().map(|a| a.days()).unwrap_or(&[]);
            let total_slots = leading_blanks + days_slice.len().max(365);
            let num_weeks = total_slots.div_ceil(7);

            let mut week_cols = h_flex().gap(px(3.)).items_start();
            for w in 0..num_weeks {
                let mut col_div = v_flex().gap(px(3.));
                for dow in 0..7 {
                    let slot = w * 7 + dow;
                    if slot < leading_blanks {
                        col_div = col_div.child(div().size(px(11.)));
                    } else if let Some(day) = days_slice.get(slot - leading_blanks) {
                        let val = day.activity_value(cur_metric).unwrap_or(0.0);
                        let level = if !day.is_in_range() || val <= 0.0 {
                            0
                        } else if max_val <= 0.0 {
                            1
                        } else {
                            let ratio = val / max_val;
                            if ratio < 0.25 {
                                1
                            } else if ratio < 0.50 {
                                2
                            } else if ratio < 0.75 {
                                3
                            } else {
                                4
                            }
                        };
                        let cell_bg = match level {
                            0 => theme.secondary.opacity(0.45),
                            1 => theme.accent.opacity(0.28),
                            2 => theme.accent.opacity(0.50),
                            3 => theme.accent.opacity(0.75),
                            _ => theme.accent,
                        };
                        let d_date = day.date();
                        let is_sel = self.stats_selected_day == Some(d_date);
                        col_div = col_div.child(
                            div()
                                .id(("hm-day", slot))
                                .size(px(11.))
                                .rounded(px(2.))
                                .bg(cell_bg)
                                .when(is_sel, |c| c.border_1().border_color(theme.foreground))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.stats_selected_day = Some(d_date);
                                        cx.notify();
                                    }),
                                ),
                        );
                    } else {
                        col_div = col_div.child(
                            div()
                                .size(px(11.))
                                .rounded(px(2.))
                                .bg(theme.secondary.opacity(0.3)),
                        );
                    }
                }
                week_cols = week_cols.child(col_div);
            }

            let selected_day_summary = self.stats_selected_day.and_then(|sel| {
                let day = days_slice.iter().find(|d| d.date() == sel)?;
                let dt = day.totals();
                let t_tok = dt
                    .tokens()
                    .total()
                    .or_else(|| dt.known_tokens())
                    .unwrap_or(0);
                let t_usd = dt
                    .recorded_usd()
                    .or_else(|| dt.estimated_usd())
                    .unwrap_or(0.0);
                Some(format!(
                    "{} · Token {} · 费用 ${:.2} · {} 会话",
                    sel.format("%Y-%m-%d"),
                    compact_num(t_tok),
                    t_usd,
                    dt.main_sessions()
                ))
            });

            let heatmap_card = v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.22))
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(if is_zh_st {
                                            "年度活跃热力图"
                                        } else {
                                            "Activity Heatmap"
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            Button::new("stats-yr-prev")
                                                .ghost()
                                                .xsmall()
                                                .label("<")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stats_year -= 1;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(format!("{cur_year}")),
                                        )
                                        .child(
                                            Button::new("stats-yr-next")
                                                .ghost()
                                                .xsmall()
                                                .label(">")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.stats_year += 1;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            h_flex().gap_1().children(
                                [
                                    (
                                        lyrel_insights::statistics::analysis::Metric::Tokens,
                                        "Token",
                                    ),
                                    (lyrel_insights::statistics::analysis::Metric::Cost, "费用"),
                                    (
                                        lyrel_insights::statistics::analysis::Metric::Sessions,
                                        "会话",
                                    ),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(m_ix, (m, lbl))| {
                                    let active = cur_metric == m;
                                    Button::new(("stats-metric", m_ix))
                                        .xsmall()
                                        .when(active, |b| b.primary())
                                        .when(!active, |b| b.ghost())
                                        .label(lbl)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.stats_metric = m;
                                            cx.notify();
                                        }))
                                }),
                            ),
                        ),
                )
                .child(
                    h_flex()
                        .id("stats-heatmap-box")
                        .w_full()
                        .overflow_x_scroll()
                        .gap_2()
                        .items_start()
                        .child(
                            v_flex().gap(px(3.)).pt(px(16.)).children(
                                ["一", "二", "三", "四", "五", "六", "日"]
                                    .into_iter()
                                    .map(|d| {
                                        div()
                                            .h(px(11.))
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(d)
                                    }),
                            ),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .children([
                                            "01", "02", "03", "04", "05", "06", "07", "08", "09",
                                            "10", "11", "12",
                                        ]),
                                )
                                .child(week_cols),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(selected_day_summary.unwrap_or_else(|| {
                            if is_zh_st {
                                "点击任意日期方块查看当日统计".into()
                            } else {
                                "Click any day cell to inspect daily totals".into()
                            }
                        }))
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child("少")
                                .child(
                                    div()
                                        .size(px(10.))
                                        .rounded(px(2.))
                                        .bg(theme.secondary.opacity(0.45)),
                                )
                                .child(
                                    div()
                                        .size(px(10.))
                                        .rounded(px(2.))
                                        .bg(theme.accent.opacity(0.28)),
                                )
                                .child(
                                    div()
                                        .size(px(10.))
                                        .rounded(px(2.))
                                        .bg(theme.accent.opacity(0.50)),
                                )
                                .child(
                                    div()
                                        .size(px(10.))
                                        .rounded(px(2.))
                                        .bg(theme.accent.opacity(0.75)),
                                )
                                .child(div().size(px(10.)).rounded(px(2.)).bg(theme.accent))
                                .child("多"),
                        ),
                );

            let details_toggle = Button::new("stats-details-toggle")
                .ghost()
                .xsmall()
                .label(if self.stats_show_details {
                    "▾ 数值与覆盖详情"
                } else {
                    "▸ 数值与覆盖详情"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.stats_show_details = !this.stats_show_details;
                    cx.notify();
                }));

            let mut col = v_flex()
                .w_full()
                .gap_3()
                .child(header_bar)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2p5()
                        .flex_wrap()
                        .child(hero_tokens)
                        .child(hero_cost)
                        .child(hero_sessions),
                )
                .child(heatmap_card)
                .child(h_flex().w_full().child(details_toggle));

            if self.stats_show_details
                && let Some(an) = &analysis
            {
                let mut detail_box = v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.22));
                if an.agents().is_empty() && an.models().is_empty() {
                    detail_box = detail_box.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("当前时间范围内暂无细分记录"),
                    );
                } else {
                    for (i, row) in an.agents().iter().take(12).enumerate() {
                        let t_tok = row
                            .totals()
                            .tokens()
                            .total()
                            .or_else(|| row.totals().known_tokens())
                            .unwrap_or(0);
                        detail_box = detail_box.child(
                            h_flex()
                                .id(("stats-ag-row", i))
                                .w_full()
                                .justify_between()
                                .text_xs()
                                .child(div().text_color(theme.foreground).child(format!(
                                    "{} ({})",
                                    row.agent(),
                                    row.scope()
                                )))
                                .child(div().text_color(theme.muted_foreground).child(format!(
                                    "{} tokens · {} sessions",
                                    compact_num(t_tok),
                                    row.totals().main_sessions()
                                ))),
                        );
                    }
                    for (i, row) in an.models().iter().take(12).enumerate() {
                        let t_tok = row
                            .totals()
                            .tokens()
                            .total()
                            .or_else(|| row.totals().known_tokens())
                            .unwrap_or(0);
                        let lbl = row.label().unwrap_or(row.agent()).to_owned();
                        detail_box = detail_box.child(
                            h_flex()
                                .id(("stats-md-row", i))
                                .w_full()
                                .justify_between()
                                .text_xs()
                                .child(div().text_color(theme.foreground).truncate().child(lbl))
                                .child(div().text_color(theme.accent).child(compact_num(t_tok))),
                        );
                    }
                }
                let detail_box = detail_box.id("stats-details-card");
                let detail_el: gpui_kit::AnyElement = if crate::ui::motion::is_reduced(cx) {
                    detail_box.into_any_element()
                } else {
                    let offset =
                        crate::ui::motion::rem_px(crate::ui::motion::CONTEXT_NUDGE, window);
                    let anim = gpui_kit::Animation::new(crate::ui::motion::animation_duration_ms(
                        crate::ui::motion::CARD_EXPAND_MS,
                        cx,
                    ))
                    .with_easing(gpui_kit::ease_out_quint());
                    detail_box
                        .with_animation("stats-details-expand", anim, move |el, delta| {
                            el.opacity(delta).mt(-offset * (1.0 - delta))
                        })
                        .into_any_element()
                };
                col = col.child(detail_el);
            }
            col.into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_sessions(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            self.ensure_sessions_loaded(cx);
            if self.session_search_input.is_none() {
                let inp = cx.new(|cx| InputState::new(window, cx).placeholder("搜索标题或 ID…"));
                let sub = cx.subscribe_in(&inp, window, |this, inp, ev, _, cx| {
                    if matches!(ev, InputEvent::Change) {
                        this.session_search = inp.read(cx).value().to_string();
                        cx.notify();
                    }
                });
                self.session_search_input = Some(inp);
                self._session_search_sub = Some(sub);
            }
            let sess_q = if !self.session_search.trim().is_empty() {
                self.session_search.trim().to_lowercase()
            } else {
                query_lower.to_owned()
            };
            let all_sessions = self.cached_sessions.as_deref().unwrap_or(&[]);
            let filtered: Vec<(usize, &lyrel_foundation::core::agent_history::PastSession)> =
                all_sessions
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| {
                        sess_q.is_empty()
                            || s.title.to_lowercase().contains(&sess_q)
                            || s.id.to_lowercase().contains(&sess_q)
                            || s.agent.display_name().to_lowercase().contains(&sess_q)
                    })
                    .take(120)
                    .collect();

            let active_sel = self
                .selected_session_ix
                .filter(|&ix| filtered.iter().any(|(orig, _)| *orig == ix))
                .or_else(|| filtered.first().map(|(orig, _)| *orig));

            let mut left_list = v_flex()
                .id("settings-sess-list")
                .w(px(300.))
                .flex_none()
                .h(px(420.))
                .overflow_y_scroll()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.22));
            if filtered.is_empty() {
                left_list = left_list.child(
                    div()
                        .p_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if self.loading_sessions {
                            "正在扫描会话历史…"
                        } else {
                            "暂无匹配的智能体会话"
                        }),
                );
            } else {
                for (orig_ix, sess) in &filtered {
                    let orig_ix = *orig_ix;
                    let is_sel = active_sel == Some(orig_ix);
                    let title = if sess.title.trim().is_empty() {
                        sess.id.clone()
                    } else {
                        sess.title.clone()
                    };
                    let dir = sess
                        .cwd
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    left_list = left_list.child(
                        v_flex()
                            .id(("settings-sess-item", orig_ix))
                            .flex_none()
                            .w_full()
                            .px_2p5()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.35))
                            .when(is_sel, |d| d.bg(theme.accent.opacity(0.16)))
                            .hover(|s| s.bg(theme.secondary.opacity(0.45)))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.selected_session_ix = Some(orig_ix);
                                    cx.notify();
                                }),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded_sm()
                                            .bg(theme.secondary.opacity(0.6))
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(sess.agent.display_name()),
                                    ),
                            )
                            .when(!dir.is_empty(), |c| {
                                c.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(dir),
                                )
                            }),
                    );
                }
            }

            let detail_pane = if let Some((_, sess)) =
                active_sel.and_then(|sel| filtered.iter().find(|(o, _)| *o == sel))
            {
                let title = if sess.title.trim().is_empty() {
                    sess.id.clone()
                } else {
                    sess.title.clone()
                };
                let sid_copy = sess.id.clone();
                let dir = sess
                    .cwd
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let dir_copy = dir.clone();
                let del_path = sess.scope.as_ref().and_then(|s| s.session_file.clone());
                let branch = sess.branch.clone().unwrap_or_default();
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(420.))
                    .p_4()
                    .gap_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.18))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(sess.agent.display_name())
                                    .when(!branch.is_empty(), |r| r.child(format!("· {branch}"))),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .text_xs()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div().text_color(theme.muted_foreground).child("会话 ID:"),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(sess.id.clone()),
                                    ),
                            )
                            .when(!dir.is_empty(), |c| {
                                c.child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_color(theme.muted_foreground)
                                                .child("工作目录:"),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme.foreground)
                                                .truncate()
                                                .child(dir.clone()),
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("sess-detail-copy-id")
                                    .outline()
                                    .xsmall()
                                    .label("复制会话 ID")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            sid_copy.clone(),
                                        ));
                                    }),
                            )
                            .when(!dir_copy.is_empty(), |r| {
                                r.child(
                                    Button::new("sess-detail-copy-dir")
                                        .outline()
                                        .xsmall()
                                        .label("复制目录")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                dir_copy.clone(),
                                            ));
                                        }),
                                )
                            })
                            .when_some(del_path, |r, p| {
                                r.child(
                                    Button::new("sess-detail-del")
                                        .outline()
                                        .xsmall()
                                        .label("删除会话文件")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let host = this.host.clone();
                                            let target = p.clone();
                                            cx.spawn(async move |weak, cx| {
                                                let _ = cx
                                                    .background_executor()
                                                    .spawn(
                                                        async move { host.remove(&target, false) },
                                                    )
                                                    .await;
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.cached_sessions = None;
                                                    this.selected_session_ix = None;
                                                    this.ensure_sessions_loaded(cx);
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        })),
                                )
                            }),
                    )
            } else {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(420.))
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.18))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("从左侧选择一个会话查看详情"),
                    )
            };

            v_flex()
                .w_full()
                .gap_3()
                .child(pref_row(
                    "恢复智能体会话",
                    "恢复工作区时自动续接兼容的智能体会话",
                    toggle_cfg(
                        "sess-restore-agent",
                        cfg.restore_agent_sessions,
                        |c, v| c.restore_agent_sessions = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    "按窗格保留命令历史",
                    "为每个终端窗格独立维护 Shell 命令历史",
                    toggle_cfg(
                        "sess-per-pane",
                        cfg.per_pane_history,
                        |c, v| c.per_pane_history = v,
                        cx,
                    ),
                    cx,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .children(
                            self.session_search_input
                                .as_ref()
                                .map(|i| div().flex_1().child(Input::new(i).xsmall())),
                        )
                        .child(
                            div()
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .bg(theme.secondary.opacity(0.5))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("本机"),
                        )
                        .child(
                            Button::new("settings-sess-refresh")
                                .outline()
                                .xsmall()
                                .label("刷新")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cached_sessions = None;
                                    this.ensure_sessions_loaded(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_start()
                        .child(left_list)
                        .child(detail_pane),
                )
                .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_usage(
        &mut self,
        _cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        {
            self.ensure_usage_loaded();
            let is_zh_us = current_language_code() == "zh-CN";
            if self.usage_adding && self.usage_name_input.is_none() {
                let prov_label = self.usage_adding_provider;
                self.usage_name_input = Some(cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(format!("账户名称（例如 {prov_label}）"))
                }));
                self.usage_token_input = Some(cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(format!("{prov_label} API Key（安全存于系统凭据库）"))
                        .masked(true)
                }));
            }
            let add_card = if self.usage_adding {
                let n_inp = self.usage_name_input.clone();
                let t_inp = self.usage_token_input.clone();
                let prov_label = self.usage_adding_provider;
                Some(
                        v_flex()
                            .w_full()
                            .p_3()
                            .gap_2()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary.opacity(0.35))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format!("添加 {prov_label} 账户")),
                            )
                            .children(n_inp.as_ref().map(|i| Input::new(i).xsmall()))
                            .children(t_inp.as_ref().map(|i| Input::new(i).xsmall()))
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("usage-add-cancel")
                                            .ghost()
                                            .xsmall()
                                            .label(if is_zh_us { "取消" } else { "Cancel" })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.usage_adding = false;
                                                this.usage_name_input = None;
                                                this.usage_token_input = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("usage-add-save")
                                            .primary()
                                            .xsmall()
                                            .label(if is_zh_us { "验证并保存" } else { "Verify & Save" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let name = this
                                                    .usage_name_input
                                                    .as_ref()
                                                    .map(|i| i.read(cx).value().trim().to_string())
                                                    .filter(|s| !s.is_empty())
                                                    .unwrap_or_else(|| prov_label.into());
                                                let secret = this
                                                    .usage_token_input
                                                    .as_ref()
                                                    .map(|i| i.read(cx).value().trim().to_string())
                                                    .unwrap_or_default();
                                                if secret.is_empty() {
                                                    return;
                                                }
                                                cx.spawn(async move |weak, cx| {
                                                    let secret_c = secret.clone();
                                                    let fetched = cx
                                                        .background_executor()
                                                        .spawn(async move {
                                                            use gpui_kit::http_client::HttpClient as _;
                                                            use smol::io::AsyncReadExt as _;
                                                            let req = lyrel_insights::usage::UsageRequest {
                                                                source: lyrel_insights::usage::HttpSource::Official,
                                                                secret: &secret_c,
                                                                org: None,
                                                            };
                                                            let client = reqwest_client::ReqwestClient::user_agent(
                                                                concat!("lyrel/", env!("CARGO_PKG_VERSION")),
                                                            )
                                                            .ok()?;
                                                            let http_req = gpui_kit::http_client::Request::get(
                                                                req.endpoint(),
                                                            )
                                                            .header(
                                                                req.header_name(),
                                                                req.authorization_value(),
                                                            )
                                                            .body(gpui_kit::http_client::AsyncBody::default())
                                                            .ok()?;
                                                            let mut resp = client.send(http_req).await.ok()?;
                                                            let status = resp.status().as_u16();
                                                            let mut body = Vec::new();
                                                            resp.body_mut().read_to_end(&mut body).await.ok()?;
                                                            lyrel_insights::usage::accounts::decode(
                                                                status, &body,
                                                            )
                                                            .ok()
                                                        })
                                                        .await;
                                                    let _ = weak.update(cx, |this, cx| {
                                                        if let (Some(balance), Some(accs)) =
                                                            (fetched, this.usage_accounts.as_mut())
                                                        {
                                                            let now = chrono::Utc::now()
                                                                .timestamp()
                                                                .max(0)
                                                                as u64;
                                                            let _ = accs.save_verified(
                                                                None,
                                                                &name,
                                                                lyrel_insights::usage::accounts::VerifiedSource::ApiKey(&secret),
                                                                balance,
                                                                now,
                                                            );
                                                            this.usage_adding = false;
                                                            this.usage_name_input = None;
                                                            this.usage_token_input = None;
                                                        } else {
                                                            this.status_message = Some(
                                                                "余额验证失败，请检查 API Key".into(),
                                                            );
                                                        }
                                                        cx.notify();
                                                    });
                                                })
                                                .detach();
                                            })),
                                    ),
                            ),
                    )
            } else {
                None
            };

            let account_list = self
                .usage_accounts
                .as_ref()
                .map(|a| a.stored.accounts.clone())
                .unwrap_or_default();

            let render_provider_card =
                |prov_ix: usize,
                 mono: &'static str,
                 title: &'static str,
                 provider: lyrel_insights::usage::providers::Provider,
                 cx: &mut Context<Self>| {
                    let matching: Vec<_> = account_list
                        .iter()
                        .filter(|a| a.provider == provider)
                        .cloned()
                        .collect();
                    let mut card = v_flex()
                        .w_full()
                        .p_3()
                        .gap_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary.opacity(0.22))
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .size(px(22.))
                                                .rounded_sm()
                                                .bg(theme.accent.opacity(0.18))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.accent)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(mono),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(title),
                                        ),
                                )
                                .child(
                                    Button::new(("usage-add", prov_ix))
                                        .outline()
                                        .xsmall()
                                        .label("+ 添加账户")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.usage_adding = true;
                                            this.usage_adding_provider = title;
                                            this.usage_name_input = None;
                                            this.usage_token_input = None;
                                            cx.notify();
                                        })),
                                ),
                        );
                    if matching.is_empty() {
                        card = card.child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded_sm()
                                .bg(theme.secondary.opacity(0.35))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("暂无账户"),
                        );
                    } else {
                        for (a_ix, acc) in matching.into_iter().enumerate() {
                            let acc_id = acc.id;
                            let slot_id = prov_ix * 1000 + a_ix;
                            let bal_summary = acc
                                .snapshot
                                .as_ref()
                                .and_then(|s| s.balance.official())
                                .map(|ob| {
                                    ob.balance_infos
                                        .iter()
                                        .map(|b| format!("{} {}", b.total_balance, b.currency))
                                        .collect::<Vec<_>>()
                                        .join(" · ")
                                })
                                .unwrap_or_else(|| "已连接".into());
                            card = card.child(
                                h_flex()
                                    .id(("usage-acc", slot_id))
                                    .w_full()
                                    .px_2p5()
                                    .py_1p5()
                                    .rounded_sm()
                                    .bg(theme.secondary.opacity(0.4))
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .child(
                                        v_flex()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.foreground)
                                                    .child(acc.name),
                                            )
                                            .child(
                                                div().text_color(theme.success).child(bal_summary),
                                            ),
                                    )
                                    .child(
                                        Button::new(("usage-rm", slot_id))
                                            .ghost()
                                            .xsmall()
                                            .label("×")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(accs) = this.usage_accounts.as_mut() {
                                                    let _ = accs.remove(acc_id);
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            );
                        }
                    }
                    card
                };

            v_flex()
                .w_full()
                .gap_3()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("查看 Coding 套餐额度与 API 账户余额"),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .px_2()
                                        .py(px(2.))
                                        .rounded_sm()
                                        .bg(theme.secondary.opacity(0.5))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("仅手动"),
                                )
                                .child(
                                    Button::new("usage-refresh-all")
                                        .outline()
                                        .xsmall()
                                        .icon(
                                            Icon::empty()
                                                .path("icons/refresh-cw.svg")
                                                .size(px(12.)),
                                        )
                                        .label("全部刷新")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.usage_accounts = None;
                                            this.ensure_usage_loaded();
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .children(add_card)
                .child(
                    h_flex()
                        .gap_2()
                        .items_baseline()
                        .pt_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Coding 套餐"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("周期额度与 Credits"),
                        ),
                )
                .child(render_provider_card(
                    0,
                    "K",
                    "Kimi Code",
                    lyrel_insights::usage::providers::Provider::Kimi,
                    cx,
                ))
                .child(render_provider_card(
                    1,
                    "C",
                    "Command Code",
                    lyrel_insights::usage::providers::Provider::CommandCode,
                    cx,
                ))
                .child(render_provider_card(
                    2,
                    "S",
                    "StepFun Plan",
                    lyrel_insights::usage::providers::Provider::StepFun,
                    cx,
                ))
                .child(
                    div()
                        .w_full()
                        .h(px(1.))
                        .bg(theme.border.opacity(0.5))
                        .my_1(),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_baseline()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("API 账户"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("服务商余额与账户额度"),
                        ),
                )
                .child(render_provider_card(
                    3,
                    "D",
                    "DeepSeek",
                    lyrel_insights::usage::providers::Provider::DeepSeek,
                    cx,
                ))
                .child(render_provider_card(
                    4,
                    "M",
                    "Xiaomi MiMo",
                    lyrel_insights::usage::providers::Provider::MiMo,
                    cx,
                ))
                .into_any_element()
        }
    }

    #[inline(never)]
    fn render_sec_about(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let entity_weak = cx.entity().downgrade();
        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };
        {
            self.ensure_runtime_status_loaded(cx);
            if self.proxy_input.is_none() {
                let initial_proxy = cfg.http_proxy.clone().unwrap_or_default();
                let inp = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("http://127.0.0.1:7890")
                        .default_value(initial_proxy)
                });
                let sub = cx.subscribe_in(&inp, window, |this, inp, ev, window, cx| {
                    if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        let val = inp.read(cx).value().trim().to_string();
                        this.mutate_config(window, cx, move |c| {
                            c.http_proxy = if val.is_empty() { None } else { Some(val) };
                        });
                    }
                });
                self.proxy_input = Some(inp);
                self._proxy_sub = Some(sub);
            }
            let config_dir_str = lyrel_foundation::core::config::config_dir_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let config_file_str = lyrel_foundation::core::config::config_dir_path()
                .map(|p| p.join("config.json").display().to_string())
                .unwrap_or_default();
            let open_dir = config_dir_str.clone();
            let available_upd = cx
                .try_global::<crate::core::update::UpdateStatus>()
                .and_then(|u| u.available.clone());
            let upd_summary = cx
                .try_global::<crate::core::update::UpdateStatus>()
                .map(|u| match &u.phase {
                    crate::core::update::UpdatePhase::Idle => {
                        if let Some(av) = &u.available {
                            format!("发现新版本 v{}", av.version)
                        } else if let Some(ready) = &u.ready {
                            format!("v{} 已下载就绪，重启后安装", ready.version)
                        } else {
                            "已是最新版本".to_string()
                        }
                    }
                    crate::core::update::UpdatePhase::Checking => "正在检查更新…".to_string(),
                    crate::core::update::UpdatePhase::UpToDate => "当前已是最新版本".to_string(),
                    crate::core::update::UpdatePhase::Downloading { received, total } => {
                        if let Some(tot) = total.filter(|&t| t > 0) {
                            format!("正在下载更新（{}%）…", received.saturating_mul(100) / tot)
                        } else {
                            format!("正在下载更新（{} KB）…", received / 1024)
                        }
                    }
                    crate::core::update::UpdatePhase::Verifying => "正在校验更新包…".to_string(),
                    crate::core::update::UpdatePhase::Installing => "正在安装更新…".to_string(),
                    crate::core::update::UpdatePhase::Failed(f) => format!("检查更新失败：{f:?}"),
                })
                .unwrap_or_else(|| "已是最新版本".to_string());
            let rt_summary = match &self.runtime_status {
                Some(rt) => format!(
                    "PID {} · build {} · {} terminals · {} workspaces · up {}s",
                    rt.pid, rt.build, rt.terminals, rt.workspaces, rt.uptime_secs
                ),
                None if self.loading_runtime_status => "正在查询 lyrel runtime 状态…".into(),
                None => "lyrel runtime 按需自启动（就绪）".into(),
            };
            let ver_info = format!(
                "Lyrel v{} ({} {})",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            let debug_info = format!(
                "Lyrel v{}\nOS: {} {}\nRuntime: {}\nConfig: {}",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                rt_summary,
                config_dir_str
            );
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    v_flex()
                        .w_full()
                        .p_4()
                        .gap_3()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary.opacity(0.25))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .items_center()
                                        .child(crate::ui::window_chrome::app_logo(36.))
                                        .child(
                                            v_flex()
                                                .gap_1()
                                                .child(
                                                    h_flex()
                                                        .gap_2()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .text_base()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(theme.foreground)
                                                                .child("Lyrel"),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_1p5()
                                                                .py(px(1.))
                                                                .rounded_sm()
                                                                .bg(theme.secondary.opacity(0.7))
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(format!(
                                                                    "v{}",
                                                                    env!("CARGO_PKG_VERSION")
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(upd_summary),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("桌面本地与远程开发工作台"),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .when_some(available_upd, |row, av| {
                                            row.child(
                                                Button::new("about-download-stage")
                                                    .primary()
                                                    .xsmall()
                                                    .label(format!("下载 v{}", av.version))
                                                    .on_click(move |_, _, cx| {
                                                        crate::core::update::stage_for_next_launch(
                                                            av.clone(),
                                                            cx,
                                                        );
                                                    }),
                                            )
                                        })
                                        .child(
                                            Button::new("about-check-now")
                                                .outline()
                                                .xsmall()
                                                .label("立即检查")
                                                .on_click(|_, _, cx| {
                                                    crate::core::update::spawn_check(cx);
                                                }),
                                        ),
                                ),
                        )
                        .child(div().w_full().h(px(1.)).bg(theme.border.opacity(0.5)))
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    Button::new("about-github-link")
                                        .ghost()
                                        .xsmall()
                                        .label("github.com/dlivxpr/lyrel")
                                        .on_click(|_, _, _| {
                                            crate::core::update::open_releases_page();
                                        }),
                                )
                                .child(format!(
                                    "GUI v{} · next-runtime",
                                    env!("CARGO_PKG_VERSION")
                                )),
                        ),
                )
                .child(section_heading("设置文件", cx))
                .child(pref_row(
                    "config.json",
                    &config_file_str,
                    Button::new("about-open-cfg")
                        .outline()
                        .xsmall()
                        .label("显示")
                        .on_click(move |_, _, _| {
                            if !open_dir.is_empty() {
                                crate::ui::open_external_path(std::path::Path::new(&open_dir));
                            }
                        }),
                    cx,
                ))
                .child(section_heading("更新", cx))
                .child(pref_row(
                    t(L10nKey::SettingsAutoDownload),
                    t(L10nKey::SettingsAutoDownloadDesc),
                    toggle_cfg(
                        "about-auto-dl",
                        cfg.auto_download_updates,
                        |c, v| c.auto_download_updates = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    t(L10nKey::AppMenuCheckForUpdates),
                    "启动时自动检查是否有可用更新",
                    toggle_cfg(
                        "about-check-upd",
                        cfg.check_for_updates,
                        |c, v| c.check_for_updates = v,
                        cx,
                    ),
                    cx,
                ))
                .child(pref_row(
                    "更新代理",
                    "用于检查更新与下载安装包的 HTTP/SOCKS 代理地址",
                    div()
                        .w(px(220.))
                        .children(self.proxy_input.as_ref().map(|i| Input::new(i).xsmall())),
                    cx,
                ))
                .child(section_heading("服务器诊断", cx))
                .child(pref_row(
                    "lyrel runtime",
                    &rt_summary,
                    Button::new("about-refresh-rt")
                        .outline()
                        .xsmall()
                        .label("刷新 runtime 状态")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.runtime_status = None;
                            this.ensure_runtime_status_loaded(cx);
                            cx.notify();
                        })),
                    cx,
                ))
                .child(pref_row(
                    "诊断信息",
                    "复制版本与环境信息用于问题反馈",
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("about-copy-ver")
                                .outline()
                                .xsmall()
                                .label("复制版本信息")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        ver_info.clone(),
                                    ));
                                }),
                        )
                        .child(
                            Button::new("about-copy-diag")
                                .outline()
                                .xsmall()
                                .label("复制调试信息")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        debug_info.clone(),
                                    ));
                                }),
                        ),
                    cx,
                ))
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn settings_view_toggles_disk_history_font_size_and_language(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Config::default());
        });

        let (view, cx_win) =
            cx.add_window_view(|_window, _cx| SettingsView::new(SettingsSection::General));

        cx_win.update(|_window, cx| {
            view.update(cx, |this, cx| {
                assert!(!this.toggle_disk_history(cx));
                assert!(this.toggle_disk_history(cx));
                let bigger = this.adjust_font_size(2.0, cx);
                assert!(bigger > 14.0);
                let lang = this.toggle_language(cx);
                assert!(!lang.is_empty());
            });
        });
    }
}
