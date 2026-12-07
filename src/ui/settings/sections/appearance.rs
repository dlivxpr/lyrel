//! The text and window halves of the Appearance page: font family and size
//! rows, opacity, blur and the Windows backdrop, with the font/stepper
//! builders these rows share.

use std::rc::Rc;

use super::kit::{self, BtnKind, Stepper, Tk, fs};
#[cfg(target_os = "windows")]
use super::shell::MenuEntry;
use super::shell::SearchOption;
use super::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::color_picker::ColorPicker;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TerminalPreviewSnapshot {
    pub theme_id: String,
    pub font_family: String,
    pub font_family_bold: Option<String>,
    pub font_family_italic: Option<String>,
    pub font_size: f32,
    pub line_height: f32,
    pub ligatures: bool,
    pub cursor_style: CursorStyle,
    pub cursor_blink: bool,
    pub bg: u32,
    pub fg: u32,
    pub dim: u32,
    pub caret: u32,
}

impl SettingsWindow {
    pub(crate) fn terminal_preview_snapshot(cx: &App) -> TerminalPreviewSnapshot {
        let cfg = cx.global::<Config>();
        let theme_id = crate::ui::theme::effective_preset_id(cx);
        let theme = presets::by_id(cx, &theme_id);
        let neutrals = theme.neutrals();
        let ligatures = cfg.font_features.as_ref().is_some_and(|features| {
            features.is_calt_enabled() == Some(true)
                || features
                    .tag_value_list()
                    .iter()
                    .any(|(tag, value)| tag == "liga" && *value != 0)
        });
        TerminalPreviewSnapshot {
            theme_id,
            font_family: cfg.font_family.clone(),
            font_family_bold: cfg.font_family_bold.clone(),
            font_family_italic: cfg.font_family_italic.clone(),
            font_size: cfg.font_size,
            line_height: cfg.line_height,
            ligatures,
            cursor_style: cfg.cursor_style,
            cursor_blink: cfg.cursor_blink,
            bg: neutrals.background,
            fg: neutrals.foreground,
            dim: neutrals.muted_foreground,
            caret: neutrals.caret,
        }
    }

    pub(crate) fn render_terminal_live_preview(
        &self,
        suffix: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let cfg = cx.global::<Config>();
        let snap = Self::terminal_preview_snapshot(cx);
        let theme = presets::by_id(cx, &snap.theme_id);
        let active_palette = theme.active_palette(cfg.theme_legible_palette);
        let ansi = |i: usize| {
            let [r, g, b] = active_palette.ansi16()[i];
            rgb((r as u32) << 16 | (g as u32) << 8 | b as u32)
        };
        let gpui_features = if snap.ligatures {
            cfg.font_features
                .as_ref()
                .map(lyrel_ui_base::config::gpui_font_features)
                .unwrap_or_default()
        } else {
            gpui_kit::FontFeatures::disable_ligatures()
        };

        let line_px = (snap.font_size * snap.line_height).round().max(14.);
        let cell_w = (snap.font_size * 0.6).round().max(6.);
        let cursor_h = (snap.font_size * 1.15).round().max(12.);
        let caret = rgb(snap.caret);

        let cursor_el = match snap.cursor_style {
            CursorStyle::Block => div()
                .id(SharedString::from(format!(
                    "terminal-live-preview-cursor-{suffix}"
                )))
                .w(px(cell_w))
                .h(px(cursor_h))
                .rounded(px(1.))
                .bg(caret)
                .into_any_element(),
            CursorStyle::Bar => div()
                .id(SharedString::from(format!(
                    "terminal-live-preview-cursor-{suffix}"
                )))
                .w(px(2.))
                .h(px(cursor_h))
                .rounded(px(1.))
                .bg(caret)
                .into_any_element(),
            CursorStyle::Underline => div()
                .id(SharedString::from(format!(
                    "terminal-live-preview-cursor-{suffix}"
                )))
                .w(px(cell_w))
                .h(px(cursor_h))
                .flex()
                .items_end()
                .child(div().w_full().h(px(2.)).rounded(px(1.)).bg(caret))
                .into_any_element(),
        };

        let cursor_label = match snap.cursor_style {
            CursorStyle::Block => t(L10nKey::CursorShapeBlock),
            CursorStyle::Bar => t(L10nKey::CursorShapeBar),
            CursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
        };
        let ligatures_label = if snap.ligatures {
            t(L10nKey::SettingsTerminalPreviewLigaturesOn)
        } else {
            t(L10nKey::SettingsTerminalPreviewLigaturesOff)
        };
        let blink_label = if snap.cursor_blink {
            t(L10nKey::SettingsTerminalPreviewBlinkOn)
        } else {
            t(L10nKey::SettingsTerminalPreviewBlinkOff)
        };
        let meta = format!(
            "{} · {:.0} pt · {:.2}× · {} · {} ({})",
            snap.font_family,
            snap.font_size,
            snap.line_height,
            ligatures_label,
            cursor_label,
            blink_label
        );
        let bold_family: SharedString = snap
            .font_family_bold
            .clone()
            .unwrap_or_else(|| snap.font_family.clone())
            .into();
        let italic_family: SharedString = snap
            .font_family_italic
            .clone()
            .unwrap_or_else(|| snap.font_family.clone())
            .into();

        v_flex()
            .id(SharedString::from(format!(
                "terminal-live-preview-{suffix}"
            )))
            .my(px(6.))
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(tk.k04)
            .shadow(vec![kit::ring(tk.k08, 0.5, false)])
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(fs(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.k6)
                            .child(t(L10nKey::SettingsTerminalPreviewTitle)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "terminal-live-preview-meta-{suffix}"
                            )))
                            .min_w_0()
                            .truncate()
                            .text_size(fs(11.))
                            .text_color(tk.k45)
                            .child(meta),
                    ),
            )
            .child(
                v_flex()
                    .rounded(px(6.))
                    .bg(rgb(snap.bg))
                    .px(px(14.))
                    .py(px(10.))
                    .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                    .font_family(SharedString::from(snap.font_family))
                    .font_features(gpui_features)
                    .text_size(px(snap.font_size))
                    .line_height(px(line_px))
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .items_center()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(div().text_color(ansi(4)).child("~/lyrel "))
                            .child(div().text_color(ansi(5)).child("main "))
                            .child(div().text_color(ansi(2)).child("❯ "))
                            .child(
                                div()
                                    .font_family(bold_family.clone())
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(snap.fg))
                                    .child("cargo test"),
                            )
                            .child(div().text_color(rgb(snap.fg)).child(" \"你好\" "))
                            .child(cursor_el),
                    )
                    .child(
                        h_flex()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(
                                div()
                                    .font_family(bold_family)
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(ansi(5))
                                    .child("fn "),
                            )
                            .child(
                                div()
                                    .text_color(rgb(snap.fg))
                                    .child("check(a != b && x >= 0) => ok === true "),
                            )
                            .child(
                                div()
                                    .font_family(italic_family)
                                    .italic()
                                    .text_color(rgb(snap.dim))
                                    .child("// 中英文混排"),
                            ),
                    )
                    .child(
                        h_flex()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(div().text_color(ansi(2)).child("✓ 42 passed"))
                            .child(div().text_color(ansi(1)).child("   ✗ 0 failed"))
                            .child(div().text_color(rgb(snap.dim)).child("   0.42s")),
                    ),
            )
            .into_any_element()
    }
    /// A font menu over every installed family. `default_label` names the
    /// first row for the menus whose empty value means "follow something
    /// else".
    fn font_dropdown(
        &self,
        id: &'static str,
        current: Option<&str>,
        default_label: Option<&'static str>,
        cx: &mut Context<Self>,
        commit: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let names = self
            .active_settings()
            .map(|s| s.font_names.clone())
            .unwrap_or_default();
        let mut options: Vec<SearchOption> = Vec::with_capacity(names.len() + 1);
        let mut values: Vec<String> = Vec::with_capacity(names.len() + 1);
        if let Some(label) = default_label {
            options.push(SearchOption {
                label: label.into(),
                font: None,
            });
            values.push(label.to_string());
        }
        for name in names.iter() {
            options.push(SearchOption {
                label: name.clone().into(),
                font: Some(name.clone().into()),
            });
            values.push(name.clone());
        }
        let selected = match current {
            Some(name) => values.iter().position(|v| v == name),
            None => default_label.map(|_| 0),
        };
        let label = current
            .map(str::to_string)
            .or(default_label.map(str::to_string))
            .unwrap_or_default();
        let values = Rc::new(values);
        self.settings_search_dropdown(
            id,
            label,
            Rc::new(options),
            selected,
            Rc::new(move |this, ix, window, cx| {
                if let Some(value) = values.get(ix) {
                    commit(this, value.clone(), window, cx);
                }
            }),
            cx,
        )
    }

    fn stepper_control(
        &self,
        id: &'static str,
        value: String,
        unit: &str,
        (can_dec, can_inc): (bool, bool),
        cx: &mut Context<Self>,
        step: impl Fn(&mut Self, f32, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let step = Rc::new(step);
        let (dec, inc) = (step.clone(), step);
        kit::stepper(
            id,
            Stepper {
                value,
                unit: unit.to_string(),
                can_dec,
                can_inc,
            },
            &tk,
            cx.listener(move |this, _, _w, cx| dec(this, -1., cx)),
            cx.listener(move |this, _, _w, cx| inc(this, 1., cx)),
        )
    }

    pub(crate) fn render_settings_appearance(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use lyrel_core::core::config::{
            EDITOR_FONT_SIZE_MAX, EDITOR_FONT_SIZE_MIN, FONT_SIZE_MAX, FONT_SIZE_MIN,
            LINE_HEIGHT_MAX, LINE_HEIGHT_MIN, UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN,
        };
        let cfg = cx.global::<Config>();
        let cursor_style = cfg.cursor_style;
        let prompt_cursor_style = cfg.prompt_cursor_style;
        let cursor_blink = cfg.cursor_blink;
        let force_cursor_style = cfg.terminal_force_cursor_style;
        let motion_preference = cfg.motion_preference;
        let font_thicken = cfg.font_thicken;
        let font_family = cfg.font_family.clone();
        let font_bold = cfg.font_family_bold.clone();
        let font_italic = cfg.font_family_italic.clone();
        let ui_font = cfg.ui_font_family.clone();
        let editor_font = cfg.editor_font_family.clone();
        let font_ligatures = cfg.font_features.as_ref().is_some_and(|features| {
            features.is_calt_enabled() == Some(true)
                || features
                    .tag_value_list()
                    .iter()
                    .any(|(tag, value)| tag == "liga" && *value != 0)
        });
        let font_size = cfg.font_size;
        let line_height = cfg.line_height;
        let ui_font_size = self.ui_font_size(cx);
        let editor_font_size = self.editor_font_size(cx);

        let font_family_control = self.font_dropdown(
            "font-family",
            Some(&font_family),
            None,
            cx,
            |this, name, _w, cx| this.commit_font_family(name, cx),
        );
        let font_bold_control = self.font_dropdown(
            "font-family-bold",
            font_bold.as_deref(),
            Some(font_default_label()),
            cx,
            |this, name, _w, cx| this.commit_font_family_emphasis(true, name, cx),
        );
        let font_italic_control = self.font_dropdown(
            "font-family-italic",
            font_italic.as_deref(),
            Some(font_default_label()),
            cx,
            |this, name, _w, cx| this.commit_font_family_emphasis(false, name, cx),
        );
        let ui_font_control = self.font_dropdown(
            "ui-font-family",
            ui_font.as_deref(),
            Some(ui_font_default_label()),
            cx,
            |this, name, window, cx| this.commit_ui_font_family(name, window, cx),
        );
        let editor_font_control = self.font_dropdown(
            "editor-font-family",
            editor_font.as_deref(),
            Some(ui_font_default_label()),
            cx,
            |this, name, window, cx| this.commit_editor_font_family(name, window, cx),
        );
        let font_size_control = self.stepper_control(
            "font-size",
            format!("{font_size:.0}"),
            " pt",
            (font_size > FONT_SIZE_MIN, font_size < FONT_SIZE_MAX),
            cx,
            |this, dir, cx| this.change_font_size(dir * FONT_SIZE_STEP, cx),
        );
        let line_height_control = self.stepper_control(
            "line-height",
            format!("{line_height:.2}"),
            "",
            (line_height > LINE_HEIGHT_MIN, line_height < LINE_HEIGHT_MAX),
            cx,
            |this, dir, cx| this.change_line_height(dir * LINE_HEIGHT_STEP, cx),
        );
        let ui_font_size_control = self.stepper_control(
            "ui-font-size",
            format!("{ui_font_size:.0}"),
            " pt",
            (
                ui_font_size > UI_FONT_SIZE_MIN,
                ui_font_size < UI_FONT_SIZE_MAX,
            ),
            cx,
            |this, dir, cx| this.change_ui_font_size(dir * UI_FONT_SIZE_STEP, cx),
        );
        let editor_font_size_control = self.stepper_control(
            "editor-font-size",
            format!("{editor_font_size:.0}"),
            " pt",
            (
                editor_font_size > EDITOR_FONT_SIZE_MIN,
                editor_font_size < EDITOR_FONT_SIZE_MAX,
            ),
            cx,
            |this, dir, cx| this.change_editor_font_size(dir * EDITOR_FONT_SIZE_STEP, cx),
        );
        let ligatures =
            self.settings_switch("font-ligatures", font_ligatures, cx, |this, on, _, cx| {
                this.set_font_ligatures(on, cx)
            });
        // macOS alone dilates glyph strokes, so elsewhere there is no row.
        let thicken_row = cfg!(target_os = "macos").then(|| {
            let control =
                self.settings_switch("font-thicken", font_thicken, cx, |this, on, _, cx| {
                    this.set_font_thicken(on, cx)
                });
            self.settings_row(
                t(L10nKey::SettingsFontThicken),
                t(L10nKey::SettingsFontThickenDesc),
                control,
                cx,
            )
            .into_any_element()
        });

        let cursor_idx = match cursor_style {
            CursorStyle::Block => 0,
            CursorStyle::Bar => 1,
            CursorStyle::Underline => 2,
        };
        let cursor_style_control = self.settings_choice(
            "cursor-style",
            &[
                t(L10nKey::CursorShapeBlock),
                t(L10nKey::CursorShapeBar),
                t(L10nKey::CursorShapeUnderline),
            ],
            cursor_idx,
            cx,
            |this, ix, _w, cx| {
                let style = match ix {
                    0 => CursorStyle::Block,
                    1 => CursorStyle::Bar,
                    _ => CursorStyle::Underline,
                };
                this.set_cursor_style(style, cx);
            },
        );
        let prompt_cursor_idx = PROMPT_CURSOR_SHAPES
            .iter()
            .position(|s| *s == prompt_cursor_style)
            .unwrap_or(0);
        let prompt_cursor_labels = prompt_cursor_shape_labels();
        let prompt_cursor_labels: Vec<&str> =
            prompt_cursor_labels.iter().map(String::as_str).collect();
        let prompt_cursor_style_control = self.settings_choice(
            "prompt-cursor-style",
            &prompt_cursor_labels,
            prompt_cursor_idx,
            cx,
            |this, ix, _w, cx| {
                if let Some(style) = PROMPT_CURSOR_SHAPES.get(ix) {
                    this.set_prompt_cursor_style(*style, cx);
                }
            },
        );
        let blink = self.settings_switch("cursor-blink", cursor_blink, cx, |this, on, _, cx| {
            this.set_cursor_blink(on, cx)
        });
        let force_cursor = self.settings_switch(
            "force-cursor-style",
            force_cursor_style,
            cx,
            |this, on, _, cx| this.set_terminal_force_cursor_style(on, cx),
        );
        let motion_index = match motion_preference {
            MotionPreference::System => 0,
            MotionPreference::Reduce => 1,
            MotionPreference::Snappy => 2,
            MotionPreference::Fast => 3,
            MotionPreference::Allow => 4,
        };
        let motion_control = self.settings_choice(
            "motion-preference",
            &[
                t(L10nKey::SettingsMotionFollowSystem),
                t(L10nKey::SettingsMotionReduce),
                t(L10nKey::SettingsMotionSnappy),
                t(L10nKey::SettingsMotionFast),
                t(L10nKey::SettingsMotionAllow),
            ],
            motion_index,
            cx,
            |this, index, _window, cx| {
                let preference = match index {
                    0 => MotionPreference::System,
                    1 => MotionPreference::Reduce,
                    2 => MotionPreference::Snappy,
                    3 => MotionPreference::Fast,
                    _ => MotionPreference::Allow,
                };
                this.set_motion_preference(preference, cx);
            },
        );

        let mut groups = vec![self.render_theme_group(cx)];
        groups.extend(self.render_theme_editor_group(window, cx));
        groups.push(
            self.settings_group(
                Some(t(L10nKey::SettingsMotionGroup)),
                None,
                [self
                    .settings_row(
                        t(L10nKey::SettingsMotionPreference),
                        t(L10nKey::SettingsMotionPreferenceDesc),
                        motion_control,
                        cx,
                    )
                    .into_any_element()],
                cx,
            ),
        );
        groups.push(
            self.settings_group(
                Some(t(L10nKey::SettingsTerminalFontGroup)),
                None,
                [
                    self.render_terminal_live_preview("appearance", cx),
                    self.settings_row(
                        t(L10nKey::SettingsFontFamily),
                        t(L10nKey::SettingsFontFamilyDesc),
                        font_family_control,
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsFontSize),
                        t(L10nKey::SettingsFontSizeDesc),
                        font_size_control,
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsLineHeight),
                        t(L10nKey::SettingsLineHeightDesc),
                        line_height_control,
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsBoldFont),
                        t(L10nKey::SettingsBoldFontDesc),
                        font_bold_control,
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsItalicFont),
                        t(L10nKey::SettingsItalicFontDesc),
                        font_italic_control,
                        cx,
                    )
                    .into_any_element(),
                    self.settings_row(
                        t(L10nKey::SettingsFontLigatures),
                        t(L10nKey::SettingsFontLigaturesDesc),
                        ligatures,
                        cx,
                    )
                    .into_any_element(),
                ]
                .into_iter()
                .chain(thicken_row),
                cx,
            ),
        );
        groups.push(
            self.settings_group(
                Some(t(L10nKey::SettingsInterfaceFontGroup)),
                None,
                [
                    self.settings_row(
                        t(L10nKey::SettingsUiFontFamily),
                        t(L10nKey::SettingsUiFontFamilyDesc),
                        ui_font_control,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsUiFontSize),
                        t(L10nKey::SettingsUiFontSizeDesc),
                        ui_font_size_control,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsEditorFontFamily),
                        t(L10nKey::SettingsEditorFontFamilyDesc),
                        editor_font_control,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsEditorFontSize),
                        t(L10nKey::SettingsEditorFontSizeDesc),
                        editor_font_size_control,
                        cx,
                    ),
                ]
                .map(IntoElement::into_any_element),
                cx,
            ),
        );
        groups.push(
            self.settings_group(
                Some(t(L10nKey::SettingsCursor)),
                None,
                [
                    self.settings_row(
                        t(L10nKey::SettingsCursorShape),
                        t(L10nKey::SettingsCursorShapeDesc),
                        cursor_style_control,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsPromptCursorShape),
                        t(L10nKey::SettingsPromptCursorShapeDesc),
                        prompt_cursor_style_control,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsCursorBlink),
                        t(L10nKey::SettingsCursorBlinkDesc),
                        blink,
                        cx,
                    ),
                    self.settings_row(
                        t(L10nKey::SettingsForceCursorStyle),
                        t(L10nKey::SettingsForceCursorStyleDesc),
                        force_cursor,
                        cx,
                    ),
                ]
                .map(IntoElement::into_any_element),
                cx,
            ),
        );
        groups.push(self.render_terminal_presentation_group(cx));
        groups.push(self.render_window_section(cx));
        Self::settings_page(groups)
    }

    fn render_window_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let tk = Tk::of(cx);
        let config = cx.global::<Config>();
        let overridden = window_overrides_active(config, cfg!(target_os = "windows"));
        let dim_inactive_panes = config.dim_inactive_panes;
        let pane_density = config.pane_density;
        let pane_header_visibility = config.pane_header_visibility;
        let fill_padding = config.fill_padding_with_program_colors;
        let opacity = SettingsWindow::effective_window_opacity(cx);

        const MIN: f32 = 0.2;
        const MAX: f32 = 1.0;
        let app = cx.entity().downgrade();
        let release_app = app.clone();
        let opacity_control = kit::slider(
            "window-opacity",
            (opacity - MIN) / (MAX - MIN),
            format!("{:.0}%", opacity * 100.),
            &tk,
            Rc::new(move |f, _window, cx| {
                let v = ((MIN + f * (MAX - MIN)) * 100.).round() / 100.;
                cx.global_mut::<Config>().window_opacity = Some(v.clamp(MIN, MAX));
                // The drag previews: repaint only, the release callback persists.
                let _ = app.update(cx, |_, cx| {
                    cx.emit(SettingsEvent::ApplyTheme {
                        persist: false,
                        refresh_windows: false,
                        rebuild_editor: true,
                    });
                    cx.notify();
                });
            }),
            Rc::new(move |_window, cx| {
                let _ = release_app.update(cx, |this, cx| this.persist_settings_config(cx));
            }),
        );

        // Windows exposes the native backdrop materials directly; macOS keeps
        // the simple blur toggle, which drives its vibrancy.
        #[cfg(target_os = "windows")]
        let blur_control = {
            let current = config.window_backdrop;
            let entries = crate::ui::theme::backdrop_options(current)
                .into_iter()
                .map(|backdrop| {
                    MenuEntry::item(
                        t(window_backdrop_label_key(backdrop)),
                        backdrop == current,
                        move |this, window, cx| this.set_window_backdrop(backdrop, window, cx),
                    )
                })
                .collect();
            self.settings_dropdown(
                "window-backdrop",
                t(window_backdrop_label_key(current)),
                None,
                entries,
                cx,
            )
        };
        #[cfg(not(target_os = "windows"))]
        let blur_control = {
            let theme = presets::by_id(cx, &crate::ui::theme::effective_preset_id(cx));
            let blur = cx.global::<Config>().window_blur.unwrap_or(theme.blur);
            self.settings_switch("window-blur", blur, cx, |this, on, window, cx| {
                this.set_window_blur(on, window, cx)
            })
        };
        // `Auto` is the one backdrop that still defers to the legacy blur
        // flag. Offer that switch exactly when it has an effect — otherwise a
        // stored `window_blur: true` would blur the window with no control to
        // clear it.
        #[cfg(target_os = "windows")]
        let auto_blur_row =
            (cx.global::<Config>().window_backdrop == WindowBackdrop::Auto).then(|| {
                let theme = presets::by_id(cx, &crate::ui::theme::effective_preset_id(cx));
                let blur = cx.global::<Config>().window_blur.unwrap_or(theme.blur);
                let control =
                    self.settings_switch("window-blur", blur, cx, |this, on, window, cx| {
                        this.set_window_blur(on, window, cx)
                    });
                self.settings_row(
                    t(L10nKey::SettingsBlur),
                    t(L10nKey::SettingsBlurAutoDesc),
                    control,
                    cx,
                )
                .into_any_element()
            });
        #[cfg(not(target_os = "windows"))]
        let auto_blur_row: Option<AnyElement> = None;
        let dim = self.settings_switch(
            "dim-inactive-panes",
            dim_inactive_panes,
            cx,
            |this, on, _, cx| this.set_dim_inactive_panes(on, cx),
        );
        let density_control = self.settings_choice(
            "pane-density",
            &[
                t(L10nKey::SettingsPaneDensityComfortable),
                t(L10nKey::SettingsPaneDensityCompact),
            ],
            match pane_density {
                lyrel_core::core::config::PaneDensity::Comfortable => 0,
                lyrel_core::core::config::PaneDensity::Compact => 1,
            },
            cx,
            |this, ix, _w, cx| {
                let density = match ix {
                    0 => lyrel_core::core::config::PaneDensity::Comfortable,
                    _ => lyrel_core::core::config::PaneDensity::Compact,
                };
                this.set_pane_density(density, cx);
            },
        );
        let header_visibility_control = self.settings_choice(
            "pane-header-visibility",
            &[
                t(L10nKey::SettingsPaneHeaderAlways),
                t(L10nKey::SettingsPaneHeaderShowOnHover),
                t(L10nKey::SettingsPaneHeaderHidden),
            ],
            match pane_header_visibility {
                lyrel_core::core::config::PaneHeaderVisibility::Always => 0,
                lyrel_core::core::config::PaneHeaderVisibility::ShowOnHover => 1,
                lyrel_core::core::config::PaneHeaderVisibility::Hidden => 2,
            },
            cx,
            |this, ix, _w, cx| {
                let visibility = match ix {
                    0 => lyrel_core::core::config::PaneHeaderVisibility::Always,
                    1 => lyrel_core::core::config::PaneHeaderVisibility::ShowOnHover,
                    _ => lyrel_core::core::config::PaneHeaderVisibility::Hidden,
                };
                this.set_pane_header_visibility(visibility, cx);
            },
        );
        let fill_padding_control = self.settings_switch(
            "fill-padding-with-program-colors",
            fill_padding,
            cx,
            |this, on, _, cx| this.set_fill_padding_with_program_colors(on, cx),
        );
        let follow_theme = overridden.then(|| {
            h_flex()
                .pt(px(4.))
                .pb(px(8.))
                .child(
                    kit::button(
                        "follow-theme-window",
                        t(L10nKey::FollowTheme),
                        BtnKind::Link,
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.reset_window_overrides(window, cx)),
                    ),
                )
                .into_any_element()
        });

        let mut rows = vec![
            self.settings_row(
                t(L10nKey::SettingsOpacity),
                t(L10nKey::SettingsOpacityDesc),
                opacity_control,
                cx,
            )
            .into_any_element(),
            self.settings_row(
                t(if cfg!(target_os = "windows") {
                    L10nKey::SettingsBackdrop
                } else {
                    L10nKey::SettingsBlur
                }),
                t(if cfg!(target_os = "windows") {
                    L10nKey::SettingsBackdropDesc
                } else {
                    L10nKey::SettingsBlurDesc
                }),
                blur_control,
                cx,
            )
            .into_any_element(),
        ];
        rows.extend(auto_blur_row);
        rows.extend(follow_theme);
        rows.push(
            self.settings_row(
                t(L10nKey::SettingsDimInactivePanes),
                t(L10nKey::SettingsDimInactivePanesDesc),
                dim,
                cx,
            )
            .into_any_element(),
        );
        rows.push(
            self.settings_row(
                t(L10nKey::SettingsPaneDensity),
                t(L10nKey::SettingsPaneDensityDesc),
                density_control,
                cx,
            )
            .into_any_element(),
        );
        rows.push(
            self.settings_row(
                t(L10nKey::SettingsPaneHeaderVisibility),
                t(L10nKey::SettingsPaneHeaderVisibilityDesc),
                header_visibility_control,
                cx,
            )
            .into_any_element(),
        );
        rows.push(
            self.settings_row(
                t(L10nKey::SettingsFillPaddingWithProgramColors),
                t(L10nKey::SettingsFillPaddingWithProgramColorsDesc),
                fill_padding_control,
                cx,
            )
            .into_any_element(),
        );
        self.settings_group(Some(t(L10nKey::SettingsTransparency)), None, rows, cx)
    }

    fn render_terminal_presentation_group(&self, cx: &mut Context<Self>) -> AnyElement {
        use lyrel_core::core::config::{
            ACTIVE_PANE_EDGE_OPACITY_MAX, ACTIVE_PANE_EDGE_OPACITY_MIN, TerminalAnchor,
        };
        let tk = Tk::of(cx);
        let cfg = cx.global::<Config>();
        let force_palette = cfg.terminal_force_theme_palette;
        let anchor = cfg.terminal_anchor;
        let edge_enabled = cfg.active_pane_edge_highlight;
        let edge_custom_color = cfg.active_pane_edge_color.is_some();
        let edge_opacity = cfg
            .active_pane_edge_opacity
            .clamp(ACTIVE_PANE_EDGE_OPACITY_MIN, ACTIVE_PANE_EDGE_OPACITY_MAX);
        let edge_resolved = crate::ui::pane::resolve_active_pane_edge_highlight(cfg, cx.theme());
        let font_family = cfg.font_family.clone();

        let preset = presets::by_id(cx, &crate::ui::theme::effective_preset_id(cx));
        let preview_bg = rgb(preset.background_color());
        let default_fg = rio_vt::config::colors::ColorRgb {
            r: ((preset.foreground >> 16) & 0xff) as u8,
            g: ((preset.foreground >> 8) & 0xff) as u8,
            b: (preset.foreground & 0xff) as u8,
        };
        let palette = crate::legacy_terminal::palette::effective(
            &crate::legacy_terminal::palette::build(),
            Some(&preset.active_palette(cfg.theme_legible_palette)),
            &Default::default(),
        );
        let samples: [(&str, rio_vt::config::colors::ColorRgb); 5] = [
            (
                "ERR",
                rio_vt::config::colors::ColorRgb {
                    r: 255,
                    g: 59,
                    b: 48,
                },
            ),
            (
                "OK",
                rio_vt::config::colors::ColorRgb {
                    r: 52,
                    g: 199,
                    b: 89,
                },
            ),
            (
                "INFO",
                rio_vt::config::colors::ColorRgb {
                    r: 10,
                    g: 132,
                    b: 255,
                },
            ),
            (
                "WARN",
                rio_vt::config::colors::ColorRgb {
                    r: 255,
                    g: 159,
                    b: 10,
                },
            ),
            (
                "NOTE",
                rio_vt::config::colors::ColorRgb {
                    r: 142,
                    g: 142,
                    b: 147,
                },
            ),
        ];
        let to_rgba = |c: rio_vt::config::colors::ColorRgb| {
            rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32))
        };

        let force_palette_switch = self.settings_switch(
            "force-theme-palette",
            force_palette,
            cx,
            |this, on, _, cx| this.set_terminal_force_theme_palette(on, cx),
        );
        let palette_preview = h_flex()
            .id("force-theme-palette-preview")
            .test_support()
            .mt(px(4.))
            .mb(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(6.))
            .bg(preview_bg)
            .border_1()
            .border_color(tk.k15)
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(fs(11.5))
                    .text_color(tk.k6)
                    .child(t(if force_palette {
                        L10nKey::SettingsForceThemePalettePreviewMapped
                    } else {
                        L10nKey::SettingsForceThemePalettePreviewOriginal
                    })),
            )
            .child(
                h_flex()
                    .gap(px(10.))
                    .font_family(font_family.clone())
                    .text_size(fs(12.))
                    .children(samples.into_iter().map(|(label, raw)| {
                        let shown = if force_palette {
                            crate::legacy_terminal::element::map_text_color_to_palette(
                                raw, &palette, default_fg,
                            )
                        } else {
                            raw
                        };
                        div().text_color(to_rgba(shown)).child(label)
                    })),
            )
            .into_any_element();

        let anchor_idx = match anchor {
            TerminalAnchor::Top => 0,
            TerminalAnchor::Bottom => 1,
        };
        let anchor_control = self.settings_choice(
            "terminal-anchor",
            &[
                t(L10nKey::SettingsTerminalAnchorTop),
                t(L10nKey::SettingsTerminalAnchorBottom),
            ],
            anchor_idx,
            cx,
            |this, ix, _w, cx| {
                let mode = match ix {
                    0 => TerminalAnchor::Top,
                    _ => TerminalAnchor::Bottom,
                };
                this.set_terminal_anchor(mode, cx);
            },
        );
        let anchor_preview = v_flex()
            .id("terminal-anchor-preview")
            .test_support()
            .mt(px(4.))
            .mb(px(8.))
            .h(px(44.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(preview_bg)
            .border_1()
            .border_color(tk.k15)
            .when(anchor == TerminalAnchor::Top, |d| d.justify_start())
            .when(anchor == TerminalAnchor::Bottom, |d| d.justify_end())
            .child(
                div()
                    .font_family(font_family.clone())
                    .text_size(fs(12.))
                    .text_color(to_rgba(default_fg))
                    .child("$ ls -la"),
            )
            .into_any_element();

        let edge_switch = self.settings_switch(
            "active-pane-edge-highlight",
            edge_enabled,
            cx,
            |this, on, _, cx| this.set_active_pane_edge_highlight(on, cx),
        );

        let mut rows = vec![
            self.settings_row(
                t(L10nKey::SettingsForceThemePalette),
                t(L10nKey::SettingsForceThemePaletteDesc),
                force_palette_switch,
                cx,
            )
            .into_any_element(),
            palette_preview,
            self.settings_row(
                t(L10nKey::SettingsTerminalAnchor),
                t(L10nKey::SettingsTerminalAnchorDesc),
                anchor_control,
                cx,
            )
            .into_any_element(),
            anchor_preview,
            self.settings_row(
                t(L10nKey::SettingsActivePaneEdgeHighlight),
                t(L10nKey::SettingsActivePaneEdgeHighlightDesc),
                edge_switch,
                cx,
            )
            .into_any_element(),
        ];

        if edge_enabled {
            if let Some(picker) = self
                .active_settings()
                .map(|s| s.active_pane_edge_color_picker.clone())
            {
                let color_control = h_flex()
                    .items_center()
                    .gap(px(8.))
                    .when(edge_custom_color, |d| {
                        d.child(
                            kit::button(
                                "active-pane-edge-follow-theme",
                                t(L10nKey::FollowTheme),
                                BtnKind::Link,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_active_pane_edge_color(None, cx);
                            })),
                        )
                    })
                    .child(ColorPicker::new(&picker).small())
                    .into_any_element();
                rows.push(
                    self.settings_row(
                        t(L10nKey::SettingsActivePaneEdgeColor),
                        t(L10nKey::SettingsActivePaneEdgeColorDesc),
                        color_control,
                        cx,
                    )
                    .into_any_element(),
                );
            }

            let app = cx.entity().downgrade();
            let release_app = app.clone();
            let opacity_control = kit::slider(
                "active-pane-edge-opacity",
                (edge_opacity - ACTIVE_PANE_EDGE_OPACITY_MIN)
                    / (ACTIVE_PANE_EDGE_OPACITY_MAX - ACTIVE_PANE_EDGE_OPACITY_MIN),
                format!("{:.0}%", edge_opacity * 100.),
                &tk,
                Rc::new(move |f, _window, cx| {
                    let v = ((ACTIVE_PANE_EDGE_OPACITY_MIN
                        + f * (ACTIVE_PANE_EDGE_OPACITY_MAX - ACTIVE_PANE_EDGE_OPACITY_MIN))
                        * 100.)
                        .round()
                        / 100.;
                    cx.global_mut::<Config>().active_pane_edge_opacity =
                        v.clamp(ACTIVE_PANE_EDGE_OPACITY_MIN, ACTIVE_PANE_EDGE_OPACITY_MAX);
                    let _ = app.update(cx, |_, cx| cx.notify());
                }),
                Rc::new(move |_window, cx| {
                    let _ = release_app.update(cx, |this, cx| this.persist_settings_config(cx));
                }),
            );
            rows.push(
                self.settings_row(
                    t(L10nKey::SettingsActivePaneEdgeOpacity),
                    t(L10nKey::SettingsActivePaneEdgeOpacityDesc),
                    opacity_control,
                    cx,
                )
                .into_any_element(),
            );

            if let Some(border_color) = edge_resolved {
                rows.push(
                    h_flex()
                        .id("active-pane-edge-preview")
                        .test_support()
                        .mt(px(4.))
                        .mb(px(8.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .bg(preview_bg)
                        .border_2()
                        .border_color(border_color)
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(font_family)
                                .text_size(fs(12.))
                                .text_color(to_rgba(default_fg))
                                .child(t(L10nKey::SettingsActivePaneEdgePreview)),
                        )
                        .into_any_element(),
                );
            }
        }

        self.settings_group(
            Some(t(L10nKey::SettingsTerminalPresentation)),
            None,
            rows,
            cx,
        )
    }
}
