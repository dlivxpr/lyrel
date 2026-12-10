//! 设置中心视图（13 个导航分组、搜索设置框、仅显示已修改开关、标准双列偏好行与实时主题切换），与 main 1:1 对齐。

use std::rc::Rc;

use chrono::Datelike as _;
use gpui_kit::Focusable as _;
use gpui_kit::base::InteractiveElementExt as _;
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

mod kit;

use kit::{Tk, fs};

/// 导航栏宽度（px，随界面字号缩放）。
const NAV_W: f32 = 220.;
/// 每页内容的阅读列宽上限。
const READING_COLUMN: f32 = 620.;
/// 内容滚动条与窗口上下沿保持的距离，避免撞上窗口圆角。
const SCROLLBAR_WINDOW_INSET: f32 = 12.;
/// 关闭按钮的点击区。
const CLOSE_TILE: f32 = 26.;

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
    /// 快捷键编辑子页（不在导航列表内，从「键盘与鼠标」进入）。
    Keybindings,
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
            Self::Keybindings => t(L10nKey::SettingsNavKeybindings),
        }
    }

    /// 导航栏里高亮的条目：子页归属其父页。
    pub(crate) fn nav_section(self) -> Self {
        match self {
            Self::Keybindings => Self::Input,
            other => other,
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
            Self::Keybindings => "icons/settings/keyboard.svg",
        }
    }
}

pub(crate) struct SettingsView {
    section: SettingsSection,
    host: SharedHost,
    focus: Option<gpui_kit::FocusHandle>,
    content_scroll: gpui_kit::ScrollHandle,
    /// 当前展开的下拉（触发器 id）。
    open_menu: Option<SharedString>,
    // Per-page state, owned by each page module.
    page_appearance: appearance::State,
    page_terminal: terminal::State,
    page_editor: editor::State,
    page_ssh: ssh::State,
    page_integrations: integrations::State,
    page_skills: skills::State,
    page_statistics: statistics::State,
    page_sessions: sessions::State,
    page_usage: usage::State,
    page_about: about::State,
    page_keybindings: keybindings::State,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    search_query: String,
    only_modified: bool,
    status_message: Option<String>,
    recording_action: Option<String>,
    agent_filter_input: Option<Entity<InputState>>,
    _agent_filter_sub: Option<Subscription>,
    agent_filter: String,
    session_search_input: Option<Entity<InputState>>,
    _session_search_sub: Option<Subscription>,
    session_search: String,
    stats_period: lyrel_insights::statistics::Period,
    stats_year: i32,
    stats_metric: lyrel_insights::statistics::analysis::Metric,
    stats_agent_filter: Option<String>,
    stats_show_details: bool,
    stats_selected_day: Option<chrono::NaiveDate>,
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
}

impl SettingsView {
    pub(crate) fn new(section: SettingsSection) -> Self {
        let cur_year = chrono::Local::now().year();
        Self {
            section,
            host: lyrel_host::local::shared(),
            focus: None,
            content_scroll: gpui_kit::ScrollHandle::new(),
            open_menu: None,
            page_appearance: Default::default(),
            page_terminal: Default::default(),
            page_editor: Default::default(),
            page_ssh: Default::default(),
            page_integrations: Default::default(),
            page_skills: Default::default(),
            page_statistics: Default::default(),
            page_sessions: Default::default(),
            page_usage: Default::default(),
            page_about: Default::default(),
            page_keybindings: Default::default(),
            search_input: None,
            _search_sub: None,
            search_query: String::new(),
            only_modified: false,
            status_message: None,
            recording_action: None,
            agent_filter_input: None,
            _agent_filter_sub: None,
            agent_filter: String::new(),
            session_search_input: None,
            _session_search_sub: None,
            session_search: String::new(),
            stats_period: lyrel_insights::statistics::Period::Month,
            stats_year: cur_year,
            stats_metric: lyrel_insights::statistics::analysis::Metric::Tokens,
            stats_agent_filter: None,
            stats_show_details: false,
            stats_selected_day: None,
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

    pub(crate) fn focus_search(&self, window: &mut Window, cx: &mut App) {
        if let Some(inp) = &self.search_input {
            inp.update(cx, |i, cx| i.focus(window, cx));
        }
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

    pub(crate) fn set_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.section = section;
        self.open_menu = None;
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

    /// 把界面语言设为 `lang`（`""` 跟随系统、`"zh-CN"`、`"en"`），保存并立即刷新界面。
    pub(crate) fn set_language(&mut self, lang: &str, cx: &mut Context<Self>) {
        if !cx.has_global::<Config>() {
            return;
        }
        cx.update_global::<Config, _>(|cfg, _| {
            cfg.gui_language = lang.to_owned();
            cfg.save();
        });
        lyrel_ui_base::i18n::set_locale(lang);
        crate::ui::theme::set_menus(cx);
        cx.refresh_windows();
        self.status_message = Some(format!("Language switched to {lang}"));
        cx.notify();
    }

    #[cfg(test)]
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
}

/// 一条设置行：左侧标题 + 说明，右侧控件。行高与间距沿用 main 的设置页设计。
fn pref_row(
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> gpui_kit::AnyElement {
    let tk = Tk::of(cx);
    let desc: SharedString = desc.into();
    h_flex()
        .w_full()
        .min_h(fs(52.))
        .py(fs(12.))
        .gap(fs(32.))
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(fs(2.))
                .child(
                    div()
                        .text_size(fs(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tk.fg)
                        .child(title.into()),
                )
                .when(!desc.is_empty(), |col| {
                    col.child(
                        div()
                            .text_size(fs(12.))
                            .line_height(fs(17.))
                            .text_color(tk.k5)
                            .child(desc),
                    )
                }),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// 分组标题；与上一组之间留 40px，与 main 一致。
fn section_heading(label: impl Into<SharedString>, cx: &App) -> gpui_kit::AnyElement {
    let tk = Tk::of(cx);
    let label: SharedString = label.into();
    div()
        .mt(fs(40.))
        .child(kit::section_head(&label, None, &tk))
        .into_any_element()
}

/// 带说明的分组标题。
#[allow(dead_code)]
fn section_heading_with_desc(
    label: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let tk = Tk::of(cx);
    let label: SharedString = label.into();
    let desc: SharedString = desc.into();
    div()
        .mt(fs(40.))
        .child(kit::section_head(&label, Some(desc.to_string()), &tk))
        .into_any_element()
}

fn ink_switch(
    id: &'static str,
    checked: bool,
    _cx: &App,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui_kit::AnyElement {
    kit::switch(id)
        .checked(checked)
        .on_click(move |_, window, cx| on_toggle(window, cx))
        .into_any_element()
}

/// 下拉菜单的一项。
pub(super) struct DropdownItem {
    pub label: SharedString,
    pub checked: bool,
    pub on_pick: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl DropdownItem {
    pub(super) fn new(
        label: impl Into<SharedString>,
        checked: bool,
        on_pick: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            checked,
            on_pick: Rc::new(on_pick),
        }
    }
}

impl SettingsView {
    /// 设置页的下拉：`kit::select_trigger` + 贴在触发器下方的菜单面板（与 main 同一设计），
    /// 同一时刻只开一个；面板外点击（scrim）与 Esc 关闭。
    pub(super) fn dropdown(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        items: Vec<DropdownItem>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let open = self.open_menu.as_deref() == Some(id);
        let trigger = kit::select_trigger(id, label, None, open, &tk).on_click(cx.listener(
            move |this, _, _, cx| {
                this.open_menu = if this.open_menu.as_deref() == Some(id) {
                    None
                } else {
                    Some(SharedString::from(id))
                };
                cx.notify();
            },
        ));
        let panel = open.then(|| {
            let mut menu = kit::menu_panel(&tk)
                .id(SharedString::from(format!("{id}-menu")))
                .min_w(fs(kit::CONTROL_W))
                .max_h(fs(320.))
                .overflow_y_scroll();
            for (ix, item) in items.iter().enumerate() {
                let pick = item.on_pick.clone();
                menu = menu.child(
                    kit::menu_row(SharedString::from(format!("{id}-item-{ix}")), false, &tk)
                        .aria_label(item.label.clone())
                        .child(kit::check_mark(item.checked, &tk))
                        .child(item.label.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_menu = None;
                            pick(window, cx);
                            cx.notify();
                        })),
                );
            }
            kit::popover_below(true, 4., menu)
        });
        div()
            .relative()
            .child(trigger)
            .children(panel)
            .into_any_element()
    }

    /// Esc 逐层关闭：先关下拉，再清空搜索，其余交给窗口。返回是否已消费。
    pub(crate) fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.open_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.recording_action.take().is_some() {
            cx.notify();
            return true;
        }
        if self.search_query.is_empty() && !self.only_modified {
            return false;
        }
        self.only_modified = false;
        if let Some(input) = self.search_input.clone() {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.search_query.clear();
        cx.notify();
        true
    }

    /// 页面是否占满内容区宽度（数据页），而非 620px 阅读列。
    fn is_data_page(&self) -> bool {
        matches!(
            self.section,
            SettingsSection::Skills
                | SettingsSection::Statistics
                | SettingsSection::Sessions
                | SettingsSection::Usage
        )
    }

    fn render_nav(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let rail = cx.try_global::<presets::Surfaces>().map(|s| s.rail);
        let rail_base: gpui_kit::Hsla = rail
            .map(|r| gpui_kit::rgb(r.base).into())
            .unwrap_or_else(|| cx.theme().sidebar);
        let rail_selected: gpui_kit::Hsla = rail
            .map(|r| gpui_kit::rgb(r.selected).into())
            .unwrap_or(tk.k08);
        let rail_hover: gpui_kit::Hsla = rail
            .map(|r| gpui_kit::rgb(r.hover).into())
            .unwrap_or(tk.k05);
        let search_focused = self
            .search_input
            .as_ref()
            .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window));

        let mut nav_list = v_flex()
            .id("settings-nav-list")
            .flex_1()
            .min_h_0()
            .px(fs(12.))
            .gap(fs(1.))
            .overflow_y_scroll();
        let transparent = cx.theme().transparent;
        for sec in SettingsSection::ALL {
            let active = self.section.nav_section() == sec;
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
                    .role(gpui_kit::Role::Button)
                    .aria_label(sec.label())
                    .w_full()
                    .h(fs(28.))
                    .flex_shrink_0()
                    .px(fs(8.))
                    .gap(fs(10.))
                    .items_center()
                    .rounded(fs(7.))
                    .cursor_pointer()
                    .bg(if active_alpha > 0.005 {
                        rail_selected.opacity(rail_selected.a * active_alpha)
                    } else {
                        transparent
                    })
                    .hover(move |s| s.bg(if active { rail_selected } else { rail_hover }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.set_section(sec, cx)),
                    )
                    .child(
                        Icon::empty()
                            .path(sec.icon_path())
                            .size(fs(14.))
                            .text_color(if active { tk.fg } else { tk.nav }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if active { tk.fg } else { tk.nav })
                            .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(sec.label()),
                    ),
            );
        }

        v_flex()
            .id("settings-nav-sidebar")
            .w(fs(NAV_W))
            .flex_shrink_0()
            .h_full()
            .bg(rail_base)
            .border_r_1()
            .border_color(tk.k08)
            .child(
                crate::ui::window_chrome::window_move_gesture(
                    div()
                        .id("settings-nav-titlebar-drag")
                        .h(px(crate::ui::window_chrome::TITLE_BAR_HEIGHT))
                        .flex_shrink_0(),
                    "settings-nav-titlebar-drag",
                    window,
                    cx,
                )
                .on_double_click(|_, window, _| window.titlebar_double_click()),
            )
            .when_some(self.search_input.clone(), |col, input| {
                col.child(
                    div()
                        .px(fs(12.))
                        .pt(fs(4.))
                        .pb(fs(16.))
                        .flex_shrink_0()
                        .child(
                            h_flex()
                                .h(fs(28.))
                                .px(fs(8.))
                                .gap(fs(7.))
                                .items_center()
                                .rounded(fs(7.))
                                .bg(tk.k04)
                                .child(kit::search_glass(11., &tk))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&input)
                                            .appearance(false)
                                            .px_0()
                                            .py_0()
                                            .h(fs(26.)),
                                    ),
                                )
                                .when(!search_focused, |r| {
                                    r.child(div().text_size(fs(11.)).text_color(tk.k35).child(
                                        if cfg!(target_os = "macos") {
                                            "⌘F"
                                        } else {
                                            "Ctrl F"
                                        },
                                    ))
                                }),
                        ),
                )
            })
            .child(nav_list)
            .child(
                div().p(fs(12.)).border_t_1().border_color(tk.k08).child(
                    h_flex()
                        .id("settings-modified-filter")
                        .h(fs(28.))
                        .px(fs(8.))
                        .gap(fs(10.))
                        .items_center()
                        .rounded(fs(7.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(tk.k05))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(tk.k6)
                                .child(t(L10nKey::SettingsModifiedOnly)),
                        )
                        .child(
                            kit::switch("settings-only-modified")
                                .label(t(L10nKey::SettingsModifiedOnly))
                                .small()
                                .checked(self.only_modified),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.only_modified = !this.only_modified;
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        kit::note_scale(window);
        let tk = Tk::of(cx);
        let cfg = cx
            .try_global::<Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let defaults = lyrel_foundation::core::config::Config::default();
        let query_lower = self.search_query.trim().to_ascii_lowercase();
        let only_modified = self.only_modified;
        let data_page = self.is_data_page();

        let nav = self.render_nav(window, cx);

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
            SettingsSection::Keybindings => self.render_sec_keybindings(
                &cfg,
                &defaults,
                &query_lower,
                only_modified,
                window,
                cx,
            ),
        };

        // 快捷键子页的返回按钮放在标题带里（与窗口 chrome 同一行），不占页面列的高度。
        let back = (self.section == SettingsSection::Keybindings).then(|| {
            h_flex()
                .id("settings-back")
                .test_support()
                .role(gpui_kit::Role::Button)
                .aria_label(t(L10nKey::SettingsNavInput))
                .h(fs(28.))
                .px(fs(10.))
                .ml(fs(-10.))
                .gap(fs(6.))
                .items_center()
                .rounded(fs(6.))
                .bg(tk.k04)
                .text_size(fs(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tk.k6)
                .occlude()
                .cursor_pointer()
                .hover(move |s| s.bg(tk.k08).text_color(tk.fg))
                .active(move |s| s.bg(tk.k15).text_color(tk.fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Icon::empty().path("icons/settings/back.svg").size(fs(11.)))
                .child(t(L10nKey::SettingsNavInput))
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_section(SettingsSection::Input, cx)),
                )
        });

        let header = h_flex().items_baseline().gap(fs(10.)).child(
            div()
                .text_size(fs(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tk.fg)
                .child(self.section.label()),
        );
        let notice = self.status_message.clone().map(|msg| {
            div()
                .px(fs(12.))
                .py(fs(6.))
                .rounded(fs(6.))
                .bg(tk.k05)
                .text_size(fs(12.))
                .text_color(tk.k6)
                .child(msg)
        });

        let animated_page_body: gpui_kit::AnyElement = {
            let section_body = div()
                .id(("settings-section-body", self.section as usize))
                .when(data_page, |d| d.size_full())
                .when(!data_page, |d| d.w_full())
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
        };

        let scroll = self.content_scroll.clone();
        let body = if data_page {
            v_flex()
                .id("settings-content")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .px(fs(20.))
                .pb(fs(16.))
                .gap(fs(16.))
                .child(header.flex_shrink_0())
                .children(notice)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .relative()
                        .child(animated_page_body),
                )
                .into_any_element()
        } else {
            v_flex()
                .id("settings-content")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(
                    // 块级容器而非 flex 子项：否则会与滚动区协商高度，导致部分内容落在滚动范围外。
                    div().w_full().px(fs(56.)).pb(fs(48.)).child(
                        v_flex()
                            .w_full()
                            .max_w(fs(READING_COLUMN))
                            .gap(fs(40.))
                            .child(header)
                            .children(notice)
                            .child(animated_page_body),
                    ),
                )
                .into_any_element()
        };

        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                crate::ui::window_chrome::window_move_gesture(
                    h_flex()
                        .id("settings-titlebar-drag")
                        .h(px(crate::ui::window_chrome::TITLE_BAR_HEIGHT))
                        .flex_shrink_0()
                        .items_center()
                        .px(fs(56.))
                        .children(back),
                    "settings-titlebar-drag",
                    window,
                    cx,
                )
                .on_double_click(|_, window, _| window.titlebar_double_click()),
            )
            .child(if data_page {
                body
            } else {
                lyrel_ui_base::scrollbar::with_inset_vertical_scrollbar(
                    "settings-content-scrollbar",
                    body,
                    &scroll,
                    px(SCROLLBAR_WINDOW_INSET),
                )
            });

        let close_top = (crate::ui::window_chrome::TITLE_BAR_HEIGHT
            - crate::ui::window_chrome::TITLE_BAR_BORDER)
            / 2.
            - CLOSE_TILE / 2.;

        let mut root_view = h_flex()
            .id("settings-view")
            .test_support()
            .relative()
            .size_full()
            .bg(crate::ui::theme::overlay_background(cx))
            .text_color(tk.fg)
            .text_size(fs(13.))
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
        let menu_open = self.open_menu.is_some();
        root_view
            .child(nav)
            .child(main)
            .when(!cfg!(target_os = "macos"), |root| {
                root.child(
                    div()
                        .id("settings-close")
                        .test_support()
                        .role(gpui_kit::Role::Button)
                        .aria_label(t(L10nKey::Close))
                        .absolute()
                        .top(px(close_top))
                        .right(px(12.))
                        .size(fs(CLOSE_TILE))
                        .rounded(fs(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .occlude()
                        .cursor_pointer()
                        .hover(move |s| s.bg(tk.k05))
                        .child(
                            Icon::empty()
                                .path("icons/settings/close.svg")
                                .size(fs(10.))
                                .text_color(tk.k45),
                        )
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(t(L10nKey::Close))
                                .build(window, cx)
                        })
                        .on_click(|_, window, _| window.remove_window()),
                )
            })
            // 下拉展开时，页面其余部分只吃一次点击：关闭下拉的那次。
            .when(menu_open, |root| {
                root.child(
                    div()
                        .id("settings-menu-scrim")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.open_menu = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.open_menu = None;
                                cx.notify();
                            }),
                        ),
                )
            })
    }
}

mod about;
mod appearance;
mod editor;
mod general;
mod input;
mod integrations;
mod keybindings;
mod sessions;
mod skills;
mod ssh;
mod statistics;
mod terminal;
mod toolbar;
mod usage;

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
