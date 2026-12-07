//! Interactive Settings Center for Lyrel Next.
//!
//! Reads and persists `lyrel_ui_base::config::Config` (including `disk_history`,
//! theme presets, font family/size, language, SSH profiles, and updater info)
//! and applies live theme updates without restarting.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    BorrowAppContext as _, Context, ElementId, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, SharedString, Styled as _, Window, div,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    #[default]
    General,
    Appearance,
    Terminal,
    Editor,
    Shortcuts,
    About,
}

impl SettingsSection {
    const ALL: [Self; 6] = [
        Self::General,
        Self::Appearance,
        Self::Terminal,
        Self::Editor,
        Self::Shortcuts,
        Self::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::Editor => "Editor",
            Self::Shortcuts => "Shortcuts",
            Self::About => "About",
        }
    }
}

/// Interactive Settings view rendered as a drawer/modal or dedicated window.
pub(crate) struct SettingsView {
    section: SettingsSection,
    status_message: Option<String>,
}

impl SettingsView {
    pub(crate) fn new(section: SettingsSection) -> Self {
        Self {
            section,
            status_message: None,
        }
    }

    pub(crate) fn section(&self) -> SettingsSection {
        self.section
    }

    pub(crate) fn set_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }

    pub(crate) fn toggle_disk_history(&mut self, cx: &mut Context<Self>) -> bool {
        let mut enabled = true;
        if cx.has_global::<lyrel_ui_base::config::Config>() {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
                cfg.disk_history = !cfg.disk_history;
                enabled = cfg.disk_history;
                let _ = cfg.save();
            });
        }
        self.status_message = Some(format!(
            "Cold disk history {}",
            if enabled {
                "enabled"
            } else {
                "disabled (RAM-only)"
            }
        ));
        cx.notify();
        enabled
    }

    pub(crate) fn adjust_font_size(&mut self, delta: f32, cx: &mut Context<Self>) -> f32 {
        let mut next = 14.0;
        if cx.has_global::<lyrel_ui_base::config::Config>() {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
                cfg.font_size = (cfg.font_size + delta).clamp(
                    lyrel_foundation::core::config::FONT_SIZE_MIN,
                    lyrel_foundation::core::config::FONT_SIZE_MAX,
                );
                next = cfg.font_size;
                let _ = cfg.save();
            });
        }
        self.status_message = Some(format!("Terminal font size: {next:.0}px"));
        cx.notify();
        next
    }

    pub(crate) fn toggle_language(&mut self, cx: &mut Context<Self>) -> String {
        let mut next = "en".to_string();
        if cx.has_global::<lyrel_ui_base::config::Config>() {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
                cfg.gui_language = if cfg.gui_language == "zh-CN" {
                    "en".to_string()
                } else {
                    "zh-CN".to_string()
                };
                next = cfg.gui_language.clone();
                let _ = cfg.save();
            });
            lyrel_ui_base::i18n::set_locale(&next);
        }
        self.status_message = Some(format!("Language switched to {next}"));
        cx.notify();
        next
    }

    pub(crate) fn select_theme(
        &mut self,
        theme_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.has_global::<lyrel_ui_base::config::Config>() {
            cx.update_global::<lyrel_ui_base::config::Config, _>(|cfg, _| {
                cfg.theme = theme_name.clone();
                let _ = cfg.save();
            });
            crate::ui::theme::apply_theme(Some(window), cx);
        }
        self.status_message = Some(format!("Theme set to {theme_name}"));
        cx.notify();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let cfg = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map(|c| c.0.clone())
            .unwrap_or_default();

        let mut sidebar = div()
            .w(gpui_kit::px(140.0))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.secondary);
        for sec in SettingsSection::ALL {
            let active = self.section == sec;
            sidebar = sidebar.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "settings-sec-{}",
                        sec.label()
                    ))))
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
                        cx.listener(move |this, _, _, cx| this.set_section(sec, cx)),
                    )
                    .child(sec.label()),
            );
        }

        let content = match self.section {
            SettingsSection::General => div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .text_xs()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("General Preferences"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(format!("UI Language: {}", cfg.gui_language))
                        .child(
                            div()
                                .id("settings-toggle-lang")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_language(cx);
                                    }),
                                )
                                .child("Switch EN / 中文"),
                        ),
                )
                .child(format!("Confirm Close: {:?}", cfg.confirm_close))
                .child(format!("SSH Profiles Configured: {}", cfg.ssh_profiles.len())),
            SettingsSection::Appearance => {
                let presets = ["Catppuccin Mocha", "Catppuccin Latte", "Tokyo Night", "One Dark"];
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .text_xs()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(format!("Appearance · Active Theme: {}", cfg.theme)),
                    );
                let mut row = div().flex().flex_row().flex_wrap().gap_1();
                for name in presets {
                    let owned = name.to_string();
                    row = row.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "settings-theme-{name}"
                            ))))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.select_theme(owned.clone(), window, cx);
                                }),
                            )
                            .child(name),
                    );
                }
                col = col.child(row).child(format!(
                    "Font Family: {} · Line Height: {:.2}",
                    cfg.font_family, cfg.line_height
                ));
                col
            }
            SettingsSection::Terminal => div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .text_xs()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("Terminal Engine (Next Clean-Room VT)"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(format!(
                            "AES-256-GCM Cold Disk History & Hibernation: {}",
                            if cfg.disk_history { "Enabled" } else { "RAM-Only" }
                        ))
                        .child(
                            div()
                                .id("settings-toggle-disk-history")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.primary)
                                .text_color(theme.primary_foreground)
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_disk_history(cx);
                                    }),
                                )
                                .child(if cfg.disk_history { "Disable" } else { "Enable" }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(format!("Font Size: {:.0}px", cfg.font_size))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child(
                                    div()
                                        .id("settings-font-dec")
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.secondary)
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.adjust_font_size(-1.0, cx);
                                            }),
                                        )
                                        .child("-"),
                                )
                                .child(
                                    div()
                                        .id("settings-font-inc")
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.secondary)
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.adjust_font_size(1.0, cx);
                                            }),
                                        )
                                        .child("+"),
                                ),
                        ),
                ),
            SettingsSection::Editor => div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .text_xs()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("Workbench Editor & Multimodal Documents"),
                )
                .child(format!("Editor Font Size: {:.0}px", cfg.editor_font_size))
                .child("Conditional Save: WriteBaseline (StartSave/BULK/FinishSave)")
                .child("Supported Rich Formats: PDF, EPUB, SQLite, CSV/TSV, Draw.io, SVG, Image, JSON/TOML/YAML/XML, Markdown"),
            SettingsSection::Shortcuts => div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .text_xs()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("Keybindings"),
                )
                .child("Ctrl+R — Interactive Reverse History Search")
                .child("Ctrl+Shift+E — Toggle Syntax-Highlighted Command Composer")
                .child("Ctrl+Shift+F — Find in Terminal")
                .child("Ctrl+Shift+P — Command Palette")
                .child("Ctrl+P — Quick Block / File Switcher")
                .child("Ctrl+, — Open Settings Center"),
            SettingsSection::About => div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .text_xs()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(format!("Lyrel Next v{}", env!("CARGO_PKG_VERSION"))),
                )
                .child("Engine: lyrel-vt clean-room 8-byte Cell + push v4 + dual-half Luau sandbox")
                .child("UI Framework: GPUI Kit 0.12.0 (gpui-fast)"),
        };

        let mut right = div().flex_1().min_w_0().flex().flex_col().child(content);
        if let Some(status) = &self.status_message {
            right = right.child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(theme.info)
                    .child(status.clone()),
            );
        }

        div()
            .id("settings-center")
            .size_full()
            .flex()
            .flex_row()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(sidebar)
            .child(right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn settings_view_toggles_disk_history_and_font_size_on_config(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (view, cx) = cx.add_window_view(|_, _| SettingsView::new(SettingsSection::Terminal));
        view.update_in(cx, |this, _window, cx| {
            assert_eq!(this.section(), SettingsSection::Terminal);
            assert!(!this.toggle_disk_history(cx));
            assert!(this.toggle_disk_history(cx));
            let bumped = this.adjust_font_size(2.0, cx);
            assert!(bumped >= 15.0);
        });
    }
}
