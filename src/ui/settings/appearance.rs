//! 设置页「appearance」分组。

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::{Hsla, KeyDownEvent, Rgba, rgb};
use lyrel_foundation::core::config::{
    ACTIVE_PANE_EDGE_OPACITY_MAX, ACTIVE_PANE_EDGE_OPACITY_MIN, EDITOR_FONT_SIZE_MAX,
    EDITOR_FONT_SIZE_MIN, FONT_SIZE_MAX, FONT_SIZE_MIN, FontFeatures, LINE_HEIGHT_MAX,
    LINE_HEIGHT_MIN, PromptCursorStyle, TerminalAnchor, UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN,
    parse_hex_rgb,
};
use lyrel_ui_base::i18n::t_fmt;
use lyrel_ui_base::presets::Fill;

use super::kit::{BtnKind, Stepper};
use super::*;

const FONT_SIZE_STEP: f32 = 1.0;
const LINE_HEIGHT_STEP: f32 = 0.05;
const UI_FONT_SIZE_STEP: f32 = 1.0;
const EDITOR_FONT_SIZE_STEP: f32 = 1.0;

const PROMPT_CURSOR_SHAPES: [PromptCursorStyle; 4] = [
    PromptCursorStyle::Follow,
    PromptCursorStyle::Block,
    PromptCursorStyle::Bar,
    PromptCursorStyle::Underline,
];

const ANSI_COLOR_LABELS: [L10nKey; 16] = [
    L10nKey::AppThemeAnsiBlack,
    L10nKey::AppThemeAnsiRed,
    L10nKey::AppThemeAnsiGreen,
    L10nKey::AppThemeAnsiYellow,
    L10nKey::AppThemeAnsiBlue,
    L10nKey::AppThemeAnsiMagenta,
    L10nKey::AppThemeAnsiCyan,
    L10nKey::AppThemeAnsiWhite,
    L10nKey::AppThemeAnsiBrightBlack,
    L10nKey::AppThemeAnsiBrightRed,
    L10nKey::AppThemeAnsiBrightGreen,
    L10nKey::AppThemeAnsiBrightYellow,
    L10nKey::AppThemeAnsiBrightBlue,
    L10nKey::AppThemeAnsiBrightMagenta,
    L10nKey::AppThemeAnsiBrightCyan,
    L10nKey::AppThemeAnsiBrightWhite,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ThemeModeChoice {
    Light,
    Dark,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeEdit {
    Background,
    Foreground,
    Accent,
    Cursor,
    Selection,
    Ansi(usize),
}

fn theme_edit_label(edit: ThemeEdit) -> &'static str {
    t(match edit {
        ThemeEdit::Background => L10nKey::AppThemeColorBackground,
        ThemeEdit::Foreground => L10nKey::AppThemeColorForeground,
        ThemeEdit::Accent => L10nKey::AppThemeColorAccent,
        ThemeEdit::Cursor => L10nKey::AppThemeColorCursor,
        ThemeEdit::Selection => L10nKey::AppThemeColorSelection,
        ThemeEdit::Ansi(i) => ANSI_COLOR_LABELS[i.min(15)],
    })
}

fn hsla_to_u32(color: Hsla) -> u32 {
    let rgba: Rgba = color.into();
    let to = |f: f32| (f.clamp(0.0, 1.0) * 255.0).round() as u32;
    (to(rgba.r) << 16) | (to(rgba.g) << 8) | to(rgba.b)
}

fn hsla_to_hex(color: Hsla) -> String {
    format!("#{:06x}", hsla_to_u32(color))
}

fn rgb_of([r, g, b]: [u8; 3]) -> Rgba {
    rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
}

fn closest_ansi_color(raw: [u8; 3], ansi16: &[[u8; 3]; 16]) -> [u8; 3] {
    let mut best = ansi16[0];
    let mut best_dist = u32::MAX;
    for &c in ansi16.iter().skip(1) {
        let dr = i32::from(raw[0]) - i32::from(c[0]);
        let dg = i32::from(raw[1]) - i32::from(c[1]);
        let db = i32::from(raw[2]) - i32::from(c[2]);
        let dist = (dr * dr + dg * dg + db * db) as u32;
        if dist < best_dist {
            best_dist = dist;
            best = c;
        }
    }
    best
}

struct Swatch {
    bg: Rgba,
    fg: Rgba,
    dim: Rgba,
    caret: Rgba,
    ansi: [Rgba; 16],
}

impl Swatch {
    fn of(p: &presets::Theme, legible: bool) -> Self {
        let neutrals = p.neutrals();
        let active = p.active_palette(legible);
        let ansi = std::array::from_fn(|i| rgb_of(active.ansi16()[i]));
        Self {
            bg: rgb(neutrals.background),
            fg: rgb(neutrals.foreground),
            dim: rgb(neutrals.muted_foreground),
            caret: rgb(neutrals.caret),
            ansi,
        }
    }
}

struct SearchOption {
    label: SharedString,
    font: Option<SharedString>,
}

struct ThemeEditorState {
    theme_id: String,
    seed: Vec<(ThemeEdit, Entity<ColorPickerState>)>,
    ansi: Vec<(ThemeEdit, Entity<ColorPickerState>)>,
    draft: Option<(presets::Theme, presets::Theme)>,
    _subs: Vec<Subscription>,
}

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    font_names: Option<Rc<Vec<String>>>,
    menu_query: Option<Entity<InputState>>,
    _menu_query_sub: Option<Subscription>,
    menu_hi: usize,
    menu_scroll: gpui_kit::ScrollHandle,
    last_open_menu: Option<SharedString>,
    preset_preview: Option<Rc<String>>,
    import_classification: Option<bool>,
    edge_color_picker: Option<Entity<ColorPickerState>>,
    _edge_color_sub: Option<Subscription>,
    edge_color_synced: Option<Option<String>>,
    theme_editor: Option<ThemeEditorState>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            font_names: None,
            menu_query: None,
            _menu_query_sub: None,
            menu_hi: 0,
            menu_scroll: gpui_kit::ScrollHandle::new(),
            last_open_menu: None,
            preset_preview: None,
            import_classification: None,
            edge_color_picker: None,
            _edge_color_sub: None,
            edge_color_synced: None,
            theme_editor: None,
        }
    }
}

fn font_default_label() -> &'static str {
    t(L10nKey::SettingsFontDefault)
}

fn ui_font_default_label() -> &'static str {
    t(L10nKey::SettingsUiFontDefault)
}

fn prompt_cursor_label(style: PromptCursorStyle) -> &'static str {
    match style {
        PromptCursorStyle::Follow => t(L10nKey::PromptCursorShapeFollow),
        PromptCursorStyle::Block => t(L10nKey::CursorShapeBlock),
        PromptCursorStyle::Bar => t(L10nKey::CursorShapeBar),
        PromptCursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
    }
}

#[cfg(target_os = "windows")]
fn window_backdrop_label_key(backdrop: WindowBackdrop) -> L10nKey {
    match backdrop {
        WindowBackdrop::Auto => L10nKey::SettingsBackdropAuto,
        WindowBackdrop::Blur => L10nKey::SettingsBackdropBlur,
        WindowBackdrop::Mica => L10nKey::SettingsBackdropMica,
        WindowBackdrop::MicaAlt => L10nKey::SettingsBackdropMicaAlt,
        WindowBackdrop::Acrylic => L10nKey::SettingsBackdropAcrylic,
        WindowBackdrop::Off => L10nKey::SettingsBackdropOff,
    }
}

#[cfg(target_os = "windows")]
fn backdrop_options(current: WindowBackdrop) -> Vec<WindowBackdrop> {
    let build = crate::ui::theme::windows_build_number();
    let mut list: Vec<WindowBackdrop> = if build >= 22_621 {
        vec![
            WindowBackdrop::Auto,
            WindowBackdrop::Blur,
            WindowBackdrop::Mica,
            WindowBackdrop::MicaAlt,
            WindowBackdrop::Acrylic,
            WindowBackdrop::Off,
        ]
    } else if build >= 17_763 {
        vec![
            WindowBackdrop::Auto,
            WindowBackdrop::Blur,
            WindowBackdrop::Off,
        ]
    } else {
        vec![WindowBackdrop::Auto, WindowBackdrop::Off]
    };
    if !list.contains(&current) {
        list.push(current);
    }
    list
}

fn has_ligatures(cfg: &lyrel_foundation::core::config::Config) -> bool {
    cfg.font_features.as_ref().is_some_and(|features| {
        features.is_calt_enabled() == Some(true)
            || features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "liga" && *value != 0)
    })
}

fn window_overrides_active(cfg: &lyrel_foundation::core::config::Config) -> bool {
    cfg.window_opacity.is_some()
        || cfg.window_blur.is_some()
        || (cfg!(target_os = "windows") && cfg.window_backdrop != WindowBackdrop::Auto)
}

fn effective_window_opacity(cfg: &lyrel_foundation::core::config::Config, cx: &App) -> f32 {
    let theme = presets::by_id(cx, &lyrel_ui_base::presentation::effective_preset_id(cx));
    let blur = cfg.window_blur.unwrap_or(theme.blur);
    cfg.window_opacity
        .or(theme.opacity)
        .unwrap_or_else(|| crate::ui::theme::default_window_opacity(cfg.window_backdrop, blur))
}

fn appearance_theme_mode(
    cfg: &lyrel_foundation::core::config::Config,
    cx: &App,
) -> ThemeModeChoice {
    if cfg.theme_follow_system {
        ThemeModeChoice::System
    } else if presets::by_id(cx, &cfg.theme_preset).dark {
        ThemeModeChoice::Dark
    } else {
        ThemeModeChoice::Light
    }
}

fn slot_themes(dark_slot: bool, current_id: &str, cx: &App) -> Vec<presets::Theme> {
    let mut themes: Vec<presets::Theme> = presets::all(cx)
        .into_iter()
        .filter(|p| p.dark == dark_slot || p.id == current_id)
        .collect();
    themes.sort_by_key(|p| p.path.is_some());
    themes
}

fn is_theme_slot_menu(id: Option<&str>) -> bool {
    matches!(id, Some("theme-slot-light" | "theme-slot-dark"))
}

fn appearance_group(
    title: Option<&str>,
    desc: Option<String>,
    body: impl IntoIterator<Item = gpui_kit::AnyElement>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let tk = Tk::of(cx);
    v_flex()
        .w_full()
        .when_some(title, |col, title| {
            col.child(kit::section_head(title, desc, &tk))
        })
        .children(body)
        .into_any_element()
}

impl SettingsView {
    fn ensure_appearance_font_names(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        cx: &App,
    ) -> Rc<Vec<String>> {
        if let Some(names) = &self.page_appearance.font_names {
            return names.clone();
        }
        let mut names = cx.text_system().all_font_names();
        for configured in [
            Some(&cfg.font_family),
            cfg.ui_font_family.as_ref(),
            cfg.editor_font_family.as_ref(),
            cfg.font_family_bold.as_ref(),
            cfg.font_family_italic.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if !configured.is_empty() && !names.contains(configured) {
                names.push(configured.clone());
            }
        }
        names.sort_unstable();
        names.dedup();
        let rc = Rc::new(names);
        self.page_appearance.font_names = Some(rc.clone());
        rc
    }

    fn ensure_appearance_menu_query(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.page_appearance.menu_query {
            return input.clone();
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SearchSettings)));
        let sub = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.page_appearance.menu_hi = 0;
                cx.notify();
            }
        });
        self.page_appearance.menu_query = Some(input.clone());
        self.page_appearance._menu_query_sub = Some(sub);
        input
    }

    fn sync_appearance_menu_lifecycle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_menu != self.page_appearance.last_open_menu {
            self.page_appearance.last_open_menu = self.open_menu.clone();
            if !is_theme_slot_menu(self.open_menu.as_deref()) {
                self.cancel_appearance_preset_preview(window, cx);
            }
            if let Some(input) = self.page_appearance.menu_query.clone() {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            self.page_appearance.menu_hi = 0;
        }
    }

    fn toggle_appearance_search_menu(
        &mut self,
        id: SharedString,
        start_hi: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closing = self.open_menu.as_ref() == Some(&id);
        if closing {
            self.open_menu = None;
            self.page_appearance.last_open_menu = None;
            self.cancel_appearance_preset_preview(window, cx);
        } else {
            self.cancel_appearance_preset_preview(window, cx);
            let input = self.ensure_appearance_menu_query(window, cx);
            input.update(cx, |i, cx| {
                i.set_value("", window, cx);
                i.focus(window, cx);
            });
            self.page_appearance.menu_hi = start_hi;
            self.page_appearance.menu_scroll.scroll_to_item(start_hi);
            self.open_menu = Some(id.clone());
            self.page_appearance.last_open_menu = Some(id);
        }
        cx.notify();
    }

    fn close_appearance_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu = None;
        self.page_appearance.last_open_menu = None;
        self.cancel_appearance_preset_preview(window, cx);
        if let Some(input) = self.page_appearance.menu_query.clone() {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        cx.notify();
    }

    fn preview_appearance_preset(
        &mut self,
        preset_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .page_appearance
            .theme_editor
            .as_ref()
            .is_some_and(|e| e.draft.is_some())
        {
            return;
        }
        self.page_appearance.preset_preview =
            Some(lyrel_ui_base::presentation::preview_preset(preset_id, cx));
        crate::ui::theme::apply_theme(Some(window), cx);
        cx.refresh_windows();
        cx.notify();
    }

    fn cancel_appearance_preset_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_appearance.preset_preview.take().is_some() {
            crate::ui::theme::apply_theme(Some(window), cx);
            cx.refresh_windows();
            cx.notify();
        }
    }

    fn set_appearance_theme_mode(
        &mut self,
        mode: ThemeModeChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_appearance_preset_preview(window, cx);
        let manual_dark = cx
            .try_global::<Config>()
            .map(|c| presets::by_id(cx, &c.theme_preset).dark)
            .unwrap_or(false);
        self.mutate_config(window, cx, |cfg| match mode {
            ThemeModeChoice::System => {
                cfg.theme_follow_system = true;
                let manual = cfg.theme_preset.clone();
                if manual_dark {
                    cfg.theme_preset_dark = manual;
                } else {
                    cfg.theme_preset_light = manual;
                }
            }
            ThemeModeChoice::Light => {
                cfg.theme_follow_system = false;
                let pick = cfg.theme_preset_light.clone();
                cfg.theme_preset = pick.clone();
                cfg.theme = pick;
            }
            ThemeModeChoice::Dark => {
                cfg.theme_follow_system = false;
                let pick = cfg.theme_preset_dark.clone();
                cfg.theme_preset = pick.clone();
                cfg.theme = pick;
            }
        });
    }

    fn pick_appearance_slot_theme(
        &mut self,
        dark_slot: bool,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_appearance_preset_preview(window, cx);
        let id_owned = id.to_owned();
        self.mutate_config(window, cx, |cfg| {
            if dark_slot {
                cfg.theme_preset_dark = id_owned.clone();
            } else {
                cfg.theme_preset_light = id_owned.clone();
            }
            if !cfg.theme_follow_system {
                cfg.theme_preset = id_owned.clone();
                cfg.theme = id_owned;
            }
        });
    }

    fn fork_appearance_slot_theme(
        &mut self,
        dark_slot: bool,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = presets::by_id(cx, id);
        match presets::fork_to_file(&theme) {
            Ok(new_id) => {
                presets::load_registry(cx);
                self.pick_appearance_slot_theme(dark_slot, &new_id, window, cx);
            }
            Err(err) => {
                log::warn!("failed to duplicate theme: {err}");
                lyrel_ui_base::host_ops::HostOps::notify_err(
                    window,
                    cx,
                    t(L10nKey::ThemeDuplicateFailed),
                    &err,
                );
            }
        }
    }

    fn open_appearance_themes_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = presets::themes_dir() else {
            log::warn!("no config directory, so no themes folder to open");
            return;
        };
        if let Err(err) = std::fs::create_dir_all(&dir) {
            log::warn!("could not create {}: {err}", dir.display());
            lyrel_ui_base::host_ops::HostOps::notify_err(
                window,
                cx,
                &t_fmt(
                    L10nKey::OpenInFileManagerFailed,
                    &[("path", &dir.display().to_string())],
                ),
                &err,
            );
            return;
        }
        cx.open_with_system(&dir);
    }

    fn pick_appearance_import_theme(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    let dark_override = this.page_appearance.import_classification;
                    match presets::import_theme_file(&path, dark_override) {
                        Ok(imported) => {
                            presets::load_registry(cx);
                            this.pick_appearance_slot_theme(
                                imported.dark,
                                &imported.id,
                                window,
                                cx,
                            );
                        }
                        Err(err) => {
                            log::warn!("failed to import theme {}: {err}", path.display());
                            lyrel_ui_base::host_ops::HostOps::notify_err(
                                window,
                                cx,
                                t(L10nKey::ThemeImportFailed),
                                &std::io::Error::other(err),
                            );
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn ensure_edge_color_picker(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ColorPickerState> {
        if let Some(picker) = &self.page_appearance.edge_color_picker
            && self.page_appearance.edge_color_synced.as_ref() == Some(&cfg.active_pane_edge_color)
        {
            return picker.clone();
        }
        let initial = cfg
            .active_pane_edge_color
            .as_deref()
            .and_then(parse_hex_rgb)
            .map(|(r, g, b)| {
                Hsla::from(Rgba {
                    r: f32::from(r) / 255.,
                    g: f32::from(g) / 255.,
                    b: f32::from(b) / 255.,
                    a: 1.,
                })
            })
            .unwrap_or_else(|| cx.theme().ring);
        let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(initial));
        let sub = cx.subscribe_in(
            &picker,
            window,
            |this, _picker, ev: &ColorPickerEvent, window, cx| {
                if let ColorPickerEvent::Change(Some(color)) = ev {
                    let hex = hsla_to_hex(*color);
                    this.page_appearance.edge_color_synced = Some(Some(hex.clone()));
                    this.mutate_config(window, cx, |c| {
                        c.active_pane_edge_color = Some(hex);
                    });
                }
            },
        );
        self.page_appearance.edge_color_picker = Some(picker.clone());
        self.page_appearance._edge_color_sub = Some(sub);
        self.page_appearance.edge_color_synced = Some(cfg.active_pane_edge_color.clone());
        picker
    }

    fn ensure_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let effective_id = lyrel_ui_base::presentation::effective_preset_id(cx);
        let theme = presets::by_id(cx, &effective_id);
        if !theme.editable() {
            self.page_appearance.theme_editor = None;
            return;
        }
        if self
            .page_appearance
            .theme_editor
            .as_ref()
            .is_some_and(|e| e.theme_id == effective_id)
        {
            return;
        }

        let neutrals = theme.neutrals();
        let seed_specs: [(ThemeEdit, u32); 5] = [
            (ThemeEdit::Background, theme.background_color()),
            (ThemeEdit::Foreground, theme.foreground),
            (ThemeEdit::Accent, theme.accent),
            (ThemeEdit::Cursor, theme.caret.unwrap_or(theme.accent)),
            (ThemeEdit::Selection, neutrals.selection),
        ];

        let mut subs = Vec::new();
        let mut make =
            |edit: ThemeEdit, value: u32, subs: &mut Vec<Subscription>, cx: &mut Context<Self>| {
                let eff: Hsla = rgb(value).into();
                let state = cx.new(|cx| ColorPickerState::new(window, cx).default_value(eff));
                let target_id = effective_id.clone();
                subs.push(cx.subscribe_in(
                    &state,
                    window,
                    move |this, _picker, ev: &ColorPickerEvent, window, cx| {
                        let ColorPickerEvent::Change(Some(value)) = ev else {
                            return;
                        };
                        this.apply_theme_editor_color(
                            &target_id,
                            edit,
                            hsla_to_u32(*value),
                            window,
                            cx,
                        );
                    },
                ));
                state
            };

        let seed = seed_specs
            .iter()
            .map(|&(edit, value)| (edit, make(edit, value, &mut subs, cx)))
            .collect();
        let ansi = (0..16)
            .map(|i| {
                let (r, g, b) = theme.ansi16[i];
                let value = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
                (
                    ThemeEdit::Ansi(i),
                    make(ThemeEdit::Ansi(i), value, &mut subs, cx),
                )
            })
            .collect();

        self.page_appearance.theme_editor = Some(ThemeEditorState {
            theme_id: effective_id,
            seed,
            ansi,
            draft: None,
            _subs: subs,
        });
    }

    fn preview_theme_editor_change(
        &mut self,
        target_id: &str,
        mutate: impl FnOnce(&mut presets::Theme),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut theme = presets::by_id(cx, target_id);
        if !theme.editable() {
            return;
        }
        let Some(editor) = self.page_appearance.theme_editor.as_mut() else {
            return;
        };
        if editor.theme_id != target_id {
            return;
        }
        let original = editor
            .draft
            .as_ref()
            .map(|(orig, _)| orig.clone())
            .unwrap_or_else(|| theme.clone());
        mutate(&mut theme);
        editor.draft = (presets::to_yaml(&original) != presets::to_yaml(&theme))
            .then(|| (original, theme.clone()));

        let mut themes = presets::all(cx);
        if let Some(slot) = themes.iter_mut().find(|t| t.id == target_id) {
            *slot = theme;
        }
        cx.set_global(presets::Themes(themes));
        crate::ui::theme::apply_theme(Some(window), cx);
        cx.refresh_windows();
        cx.notify();
    }

    fn apply_theme_editor_color(
        &mut self,
        target_id: &str,
        edit: ThemeEdit,
        color: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preview_theme_editor_change(
            target_id,
            |theme| match edit {
                ThemeEdit::Background => theme.background = Fill::Solid(color),
                ThemeEdit::Foreground => theme.foreground = color,
                ThemeEdit::Accent => theme.accent = color,
                ThemeEdit::Cursor => theme.caret = Some(color),
                ThemeEdit::Selection => theme.selection = Some(color),
                ThemeEdit::Ansi(i) => {
                    theme.ansi16[i] = ((color >> 16) as u8, (color >> 8) as u8, color as u8);
                }
            },
            window,
            cx,
        );
    }

    fn save_theme_editor_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.page_appearance.theme_editor.as_mut() else {
            return;
        };
        let Some((_, draft)) = editor.draft.as_ref() else {
            return;
        };
        if let Err(err) = presets::write_theme_file(draft) {
            lyrel_ui_base::host_ops::HostOps::notify_err(
                window,
                cx,
                t(L10nKey::ThemeSaveFailed),
                &err,
            );
            return;
        }
        editor.draft = None;
        cx.notify();
    }

    fn cancel_theme_editor_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let original = self
            .page_appearance
            .theme_editor
            .as_mut()
            .and_then(|e| e.draft.take().map(|(orig, _)| orig));
        if let Some(original) = original {
            let mut themes = presets::all(cx);
            if let Some(slot) = themes.iter_mut().find(|t| t.id == original.id) {
                *slot = original;
            }
            cx.set_global(presets::Themes(themes));
            self.page_appearance.theme_editor = None;
            crate::ui::theme::apply_theme(Some(window), cx);
            cx.refresh_windows();
            cx.notify();
        }
    }

    fn pick_theme_editor_image(&mut self, target_id: String, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.preview_theme_editor_change(
                        &target_id,
                        |theme| {
                            let opacity = theme.image.as_ref().map(|i| i.opacity).unwrap_or(0.3);
                            theme.image = Some(presets::Image { path, opacity });
                        },
                        window,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn appearance_stepper(
        &self,
        id: &'static str,
        value: String,
        unit: &str,
        (can_dec, can_inc): (bool, bool),
        cx: &mut Context<Self>,
        step: impl Fn(&mut Self, f32, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui_kit::AnyElement {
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
            cx.listener(move |this, _, window, cx| dec(this, -1., window, cx)),
            cx.listener(move |this, _, window, cx| inc(this, 1., window, cx)),
        )
    }

    fn appearance_font_dropdown(
        &mut self,
        id: &'static str,
        current: Option<&str>,
        default_label: Option<&'static str>,
        font_names: &Rc<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        commit: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let id_str = SharedString::from(id);
        let open = self.open_menu.as_ref() == Some(&id_str);
        let mut options: Vec<SearchOption> = Vec::with_capacity(font_names.len() + 1);
        let mut values: Vec<String> = Vec::with_capacity(font_names.len() + 1);
        if let Some(label) = default_label {
            options.push(SearchOption {
                label: label.into(),
                font: None,
            });
            values.push(label.to_string());
        }
        for name in font_names.iter() {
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
            .or_else(|| default_label.map(str::to_string))
            .unwrap_or_default();
        let start = selected.unwrap_or(0);
        let toggle_id = id_str.clone();
        let trigger = kit::select_trigger(
            ElementId::Name(SharedString::from(format!("{id}-trigger"))),
            label,
            None,
            open,
            &tk,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.toggle_appearance_search_menu(toggle_id.clone(), start, window, cx);
        }));

        let commit = Rc::new(commit);
        let values = Rc::new(values);
        let popover = open.then(|| {
            let query_input = self.ensure_appearance_menu_query(window, cx);
            let query = query_input.read(cx).value().trim().to_lowercase();
            let visible: Rc<Vec<usize>> = Rc::new(
                options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| query.is_empty() || o.label.to_lowercase().contains(&query))
                    .map(|(i, _)| i)
                    .collect(),
            );
            let hi = self
                .page_appearance
                .menu_hi
                .min(visible.len().saturating_sub(1));
            let mut list = v_flex()
                .id(ElementId::Name(SharedString::from(format!("{id}-list"))))
                .max_h(fs(240.))
                .overflow_y_scroll()
                .track_scroll(&self.page_appearance.menu_scroll)
                .p(fs(4.))
                .gap(fs(1.));
            for (row, &ix) in visible.iter().enumerate() {
                let option = &options[ix];
                let commit_row = commit.clone();
                let value = values[ix].clone();
                list = list.child(
                    kit::menu_row(
                        ElementId::NamedInteger(id_str.clone(), ix as u64),
                        row == hi,
                        &tk,
                    )
                    .h(fs(28.))
                    .child(kit::check_mark(Some(ix) == selected, &tk))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when_some(option.font.clone(), |d, f| d.font_family(f))
                            .child(option.label.clone()),
                    )
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.page_appearance.menu_hi != row {
                            this.page_appearance.menu_hi = row;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_appearance_menu(window, cx);
                        commit_row(this, value.clone(), window, cx);
                    })),
                );
            }
            if visible.is_empty() {
                list = list.child(
                    div()
                        .h(fs(28.))
                        .px(fs(8.))
                        .flex()
                        .items_center()
                        .text_color(tk.k35)
                        .child(t(L10nKey::SettingsNoMatchesShort)),
                );
            }

            let keys_visible = visible.clone();
            let keys_values = values.clone();
            let keys_commit = commit.clone();
            let query_for_keys = query_input.clone();
            kit::menu_panel(&tk)
                .w(fs(260.))
                .p_0()
                .gap_0()
                .overflow_hidden()
                .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                    let composing = query_for_keys.read(cx).is_composing();
                    let len = keys_visible.len();
                    if let Some(step) =
                        lyrel_ui_base::config::picker_ctrl_jk_step(&ev.keystroke, composing, cx)
                    {
                        let cur = this.page_appearance.menu_hi.min(len.saturating_sub(1));
                        this.page_appearance.menu_hi = if step.is_down() {
                            (cur + 1).min(len.saturating_sub(1))
                        } else {
                            cur.saturating_sub(1)
                        };
                        this.page_appearance
                            .menu_scroll
                            .scroll_to_item(this.page_appearance.menu_hi);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    match ev.keystroke.key.as_str() {
                        "down" | "up" => {
                            let cur = this.page_appearance.menu_hi.min(len.saturating_sub(1));
                            this.page_appearance.menu_hi = if ev.keystroke.key.as_str() == "down" {
                                (cur + 1).min(len.saturating_sub(1))
                            } else {
                                cur.saturating_sub(1)
                            };
                            this.page_appearance
                                .menu_scroll
                                .scroll_to_item(this.page_appearance.menu_hi);
                            cx.stop_propagation();
                            cx.notify();
                        }
                        "enter" => {
                            let cur = this.page_appearance.menu_hi.min(len.saturating_sub(1));
                            if let Some(&ix) = keys_visible.get(cur)
                                && let Some(val) = keys_values.get(ix).cloned()
                            {
                                this.close_appearance_menu(window, cx);
                                keys_commit(this, val, window, cx);
                            }
                            cx.stop_propagation();
                        }
                        "escape" => {
                            this.close_appearance_menu(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
                .child(
                    h_flex()
                        .h(fs(32.))
                        .px(fs(12.))
                        .gap(fs(7.))
                        .items_center()
                        .border_b_1()
                        .border_color(tk.k08)
                        .child(kit::search_glass(11., &tk))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&query_input)
                                    .appearance(false)
                                    .px_0()
                                    .py_0()
                                    .h(fs(28.)),
                            ),
                        )
                        .child(div().text_size(fs(11.)).text_color(tk.k35).child("↑↓ ↵")),
                )
                .child(list)
        });

        div()
            .relative()
            .flex_shrink_0()
            .child(trigger)
            .when_some(popover, |d, p| d.child(kit::popover_below(true, 4., p)))
            .into_any_element()
    }

    fn render_theme_slot_dropdown(
        &mut self,
        dark_slot: bool,
        cfg: &lyrel_foundation::core::config::Config,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let current_id = match (cfg.theme_follow_system, dark_slot) {
            (false, _) => cfg.theme_preset.clone(),
            (true, true) => cfg.theme_preset_dark.clone(),
            (true, false) => cfg.theme_preset_light.clone(),
        };
        let current = presets::by_id(cx, &current_id);
        let id: SharedString = if dark_slot {
            "theme-slot-dark"
        } else {
            "theme-slot-light"
        }
        .into();
        let open = self.open_menu.as_ref() == Some(&id);
        let themes = slot_themes(dark_slot, &current_id, cx);
        let start = themes.iter().position(|p| p.id == current_id).unwrap_or(0);
        let legible = cfg.theme_legible_palette;
        let sw = Swatch::of(&current, legible);
        let leading = div()
            .w(fs(16.))
            .h(fs(12.))
            .flex_shrink_0()
            .rounded(fs(3.))
            .bg(sw.bg)
            .shadow(vec![kit::ring(tk.k15, 0.5, true)])
            .flex()
            .items_center()
            .px(fs(3.))
            .child(div().w(fs(6.)).h(fs(2.)).rounded(fs(1.)).bg(sw.fg))
            .into_any_element();
        let toggle = id.clone();
        let trigger = kit::select_trigger(
            ElementId::Name(SharedString::from(format!("{id}-trigger"))),
            current.name.clone(),
            Some(leading),
            open,
            &tk,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.toggle_appearance_search_menu(toggle.clone(), start, window, cx);
        }));

        let popover = open.then(|| {
            self.render_theme_popover(&id, dark_slot, &current_id, themes, legible, window, cx)
        });

        div()
            .relative()
            .flex_shrink_0()
            .child(trigger)
            .when_some(popover, |d, p| d.child(kit::popover_below(true, 6., p)))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_theme_popover(
        &mut self,
        id: &SharedString,
        dark_slot: bool,
        current_id: &str,
        themes: Vec<presets::Theme>,
        legible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let tk = Tk::of(cx);
        let query_input = self.ensure_appearance_menu_query(window, cx);
        let query = query_input.read(cx).value().trim().to_lowercase();
        let visible: Vec<presets::Theme> = themes
            .into_iter()
            .filter(|p| query.is_empty() || p.name.to_lowercase().contains(&query))
            .collect();
        let hi = self
            .page_appearance
            .menu_hi
            .min(visible.len().saturating_sub(1));
        let preview_theme = visible
            .get(hi)
            .cloned()
            .unwrap_or_else(|| presets::by_id(cx, current_id));
        let pv = Swatch::of(&preview_theme, legible);

        let (fg, dim) = (pv.fg, pv.dim);
        let [_, r, g, y, b, m, ..] = pv.ansi;
        let lines: [Vec<(&str, Rgba)>; 5] = [
            vec![
                ("~/code/orbit ", b),
                ("main ", m),
                ("❯ ", g),
                ("git status -s", fg),
            ],
            vec![(" M ", y), ("src/server.ts", fg)],
            vec![("?? ", r), ("notes.md", fg)],
            vec![
                ("~/code/orbit ", b),
                ("main ", m),
                ("❯ ", g),
                ("npm test", fg),
            ],
            vec![
                ("✓ 42 passed", g),
                ("   ", fg),
                ("✗ 1 failed", r),
                ("   0.8s", dim),
            ],
        ];
        let preview = div().p(fs(8.)).child(
            v_flex()
                .rounded(fs(6.))
                .bg(pv.bg)
                .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                .px(fs(11.))
                .py(fs(9.))
                .font_family(Tk::mono(cx))
                .text_size(fs(10.5))
                .line_height(fs(16.))
                .children(lines.into_iter().map(|spans| {
                    h_flex().whitespace_nowrap().overflow_hidden().children(
                        spans
                            .into_iter()
                            .map(|(text, c)| div().text_color(c).child(text)),
                    )
                })),
        );

        let picks: Rc<Vec<String>> = Rc::new(visible.iter().map(|p| p.id.clone()).collect());
        let mut list = v_flex()
            .id(ElementId::Name(SharedString::from(format!("{id}-list"))))
            .max_h(fs(196.))
            .overflow_y_scroll()
            .track_scroll(&self.page_appearance.menu_scroll)
            .px(fs(6.))
            .py(fs(4.))
            .gap(fs(1.));
        for (row, p) in visible.iter().enumerate() {
            let sw = Swatch::of(p, legible);
            let pick = p.id.clone();
            let hover_pick = p.id.clone();
            list = list.child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "theme-pick-{}",
                        p.id
                    ))))
                    .h(fs(28.))
                    .flex_shrink_0()
                    .px(fs(8.))
                    .gap(fs(9.))
                    .items_center()
                    .rounded(fs(6.))
                    .cursor_pointer()
                    .when(row == hi, |r| r.bg(tk.k06))
                    .child(kit::check_mark(p.id == current_id, &tk))
                    .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                    .when(p.path.is_some(), |r| {
                        r.child(
                            div()
                                .text_size(fs(11.))
                                .text_color(tk.k4)
                                .child(t(L10nKey::SettingsCustom)),
                        )
                    })
                    .child(
                        h_flex()
                            .gap(fs(2.))
                            .px(fs(4.))
                            .py(fs(3.))
                            .rounded(fs(3.))
                            .bg(sw.bg)
                            .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                            .children(
                                (1..=6).map(|i| div().size(fs(5.)).rounded_full().bg(sw.ansi[i])),
                            ),
                    )
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        if this.page_appearance.menu_hi != row {
                            this.page_appearance.menu_hi = row;
                            this.preview_appearance_preset(hover_pick.clone(), window, cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_appearance_menu(window, cx);
                        this.pick_appearance_slot_theme(dark_slot, &pick, window, cx);
                    })),
            );
        }
        if visible.is_empty() {
            list = list.child(
                div()
                    .h(fs(28.))
                    .px(fs(8.))
                    .flex()
                    .items_center()
                    .text_color(tk.k35)
                    .child(t(L10nKey::SettingsNoThemesMatch)),
            );
        }

        let rejected = presets::rejected(cx);
        let rejected_note = (!rejected.is_empty() && query.is_empty()).then(|| {
            v_flex()
                .px(fs(14.))
                .py(fs(8.))
                .gap(fs(4.))
                .border_t_1()
                .border_color(tk.k08)
                .text_size(fs(11.5))
                .child(
                    div()
                        .text_color(tk.fg)
                        .child(t(L10nKey::SettingsThemesRejected)),
                )
                .children(rejected.into_iter().map(|(name, why)| {
                    v_flex()
                        .child(div().text_color(tk.danger).child(name))
                        .child(div().text_color(tk.k45).child(why))
                }))
        });

        let fork_from = current_id.to_string();
        let key_picks = picks.clone();
        let query_for_keys = query_input.clone();

        kit::menu_panel(&tk)
            .w(fs(300.))
            .p_0()
            .gap_0()
            .overflow_hidden()
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let composing = query_for_keys.read(cx).is_composing();
                let len = key_picks.len();
                let move_hi =
                    |this: &mut Self, down: bool, window: &mut Window, cx: &mut Context<Self>| {
                        let cur = this.page_appearance.menu_hi.min(len.saturating_sub(1));
                        let next = if down {
                            (cur + 1).min(len.saturating_sub(1))
                        } else {
                            cur.saturating_sub(1)
                        };
                        if next != cur {
                            this.page_appearance.menu_hi = next;
                            this.page_appearance.menu_scroll.scroll_to_item(next);
                            if let Some(pick_id) = key_picks.get(next).cloned() {
                                this.preview_appearance_preset(pick_id, window, cx);
                            }
                        }
                    };
                if let Some(step) =
                    lyrel_ui_base::config::picker_ctrl_jk_step(&ev.keystroke, composing, cx)
                {
                    move_hi(this, step.is_down(), window, cx);
                    cx.stop_propagation();
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "down" | "up" => {
                        move_hi(this, ev.keystroke.key.as_str() == "down", window, cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        let cur = this.page_appearance.menu_hi.min(len.saturating_sub(1));
                        if let Some(pick) = key_picks.get(cur).cloned() {
                            this.close_appearance_menu(window, cx);
                            this.pick_appearance_slot_theme(dark_slot, &pick, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.close_appearance_menu(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(preview)
            .child(
                h_flex()
                    .h(fs(32.))
                    .px(fs(14.))
                    .gap(fs(7.))
                    .items_center()
                    .border_t_1()
                    .border_b_1()
                    .border_color(tk.k08)
                    .child(kit::search_glass(11., &tk))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&query_input)
                                .appearance(false)
                                .px_0()
                                .py_0()
                                .h(fs(28.)),
                        ),
                    )
                    .child(div().text_size(fs(11.)).text_color(tk.k35).child("↑↓ ↵")),
            )
            .child(list)
            .children(rejected_note)
            .child(
                h_flex()
                    .h(fs(34.))
                    .px(fs(14.))
                    .gap(fs(14.))
                    .items_center()
                    .border_t_1()
                    .border_color(tk.k08)
                    .child(
                        kit::button(
                            "theme-duplicate",
                            t(L10nKey::SettingsDuplicateToEdit),
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.close_appearance_menu(window, cx);
                                this.fork_appearance_slot_theme(dark_slot, &fork_from, window, cx);
                            },
                        )),
                    )
                    .child(
                        kit::button(
                            "theme-open-folder",
                            t(L10nKey::SettingsOpenThemesFolder),
                            BtnKind::Link,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_appearance_menu(window, cx);
                            this.open_appearance_themes_folder(window, cx);
                        })),
                    ),
            )
    }

    fn render_palette_cards(
        &self,
        cfg: &lyrel_foundation::core::config::Config,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let legible = cfg.theme_legible_palette;
        let follow_system = cfg.theme_follow_system;
        let active_light_id = if follow_system {
            cfg.theme_preset_light.clone()
        } else {
            cfg.theme_preset.clone()
        };
        let active_dark_id = if follow_system {
            cfg.theme_preset_dark.clone()
        } else {
            cfg.theme_preset.clone()
        };
        let all = presets::all(cx);
        let mut light_themes: Vec<presets::Theme> =
            all.iter().filter(|p| !p.dark).cloned().collect();
        let mut dark_themes: Vec<presets::Theme> = all.iter().filter(|p| p.dark).cloned().collect();
        light_themes.sort_by_key(|p| p.path.is_some());
        dark_themes.sort_by_key(|p| p.path.is_some());

        let groups = [
            (
                "theme-palette-group-light",
                t(L10nKey::SettingsPaletteLightGroup),
                false,
                active_light_id,
                light_themes,
            ),
            (
                "theme-palette-group-dark",
                t(L10nKey::SettingsPaletteDarkGroup),
                true,
                active_dark_id,
                dark_themes,
            ),
        ];

        let mono = Tk::mono(cx);
        v_flex()
            .id("theme-palette-cards")
            .pt(fs(8.))
            .gap(fs(14.))
            .children(
                groups
                    .into_iter()
                    .filter(|(_, _, _, _, items)| !items.is_empty())
                    .map(|(group_id, heading, is_dark_group, active_id, items)| {
                        let cards =
                            h_flex()
                                .flex_wrap()
                                .gap(fs(10.))
                                .children(items.into_iter().map(|theme| {
                                    let sw = Swatch::of(&theme, legible);
                                    let selected = theme.id == active_id;
                                    let pick_id = theme.id.clone();
                                    let card_id =
                                        SharedString::from(format!("theme-card-{}", theme.id));
                                    let custom = theme.path.is_some();
                                    v_flex()
                                        .id(ElementId::Name(card_id))
                                        .w(fs(178.))
                                        .p(fs(8.))
                                        .gap(fs(6.))
                                        .rounded(fs(7.))
                                        .bg(if selected { tk.k06 } else { tk.k04 })
                                        .border_1()
                                        .border_color(if selected { tk.fg } else { tk.k08 })
                                        .when(selected, |d| {
                                            d.shadow(vec![kit::ring(tk.fg, 0.75, true)])
                                        })
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(tk.k06))
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap(fs(5.))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(fs(12.))
                                                        .text_color(tk.fg)
                                                        .when(selected, |d| {
                                                            d.font_weight(FontWeight::MEDIUM)
                                                        })
                                                        .child(theme.name.clone()),
                                                )
                                                .when(custom, |r| {
                                                    r.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(fs(10.5))
                                                            .text_color(tk.k45)
                                                            .child(t(L10nKey::SettingsCustom)),
                                                    )
                                                }),
                                        )
                                        .child(
                                            v_flex()
                                                .rounded(fs(5.))
                                                .bg(sw.bg)
                                                .px(fs(8.))
                                                .py(fs(6.))
                                                .gap(fs(3.))
                                                .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                                                .font_family(mono.clone())
                                                .text_size(fs(10.))
                                                .line_height(fs(14.))
                                                .overflow_hidden()
                                                .child(
                                                    h_flex()
                                                        .items_center()
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .text_color(sw.ansi[2])
                                                                .child("❯ "),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_color(sw.fg)
                                                                .child("echo \"你好\" "),
                                                        )
                                                        .child(
                                                            div()
                                                                .w(fs(5.5))
                                                                .h(fs(11.))
                                                                .rounded(fs(1.))
                                                                .bg(sw.caret),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .text_color(sw.ansi[4])
                                                                .child("✓ ok "),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_color(sw.dim)
                                                                .child("· 低对比度"),
                                                        ),
                                                ),
                                        )
                                        .child(h_flex().gap(fs(4.)).items_center().children(
                                            (0..8).map(|i| {
                                                div()
                                                    .size(fs(6.))
                                                    .rounded_full()
                                                    .bg(sw.ansi[i])
                                                    .shadow(vec![kit::ring(tk.k15, 0.5, true)])
                                            }),
                                        ))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.pick_appearance_slot_theme(
                                                is_dark_group,
                                                &pick_id,
                                                window,
                                                cx,
                                            );
                                        }))
                                }));

                        v_flex()
                            .id(group_id)
                            .gap(fs(8.))
                            .child(
                                div()
                                    .text_size(fs(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tk.k5)
                                    .child(heading),
                            )
                            .child(cards)
                    }),
            )
            .into_any_element()
    }

    fn render_theme_editor_group(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        self.ensure_theme_editor(window, cx);
        let editor = self.page_appearance.theme_editor.as_ref()?;
        let tk = Tk::of(cx);
        let target_id = editor.theme_id.clone();
        let is_dirty = editor.draft.is_some();
        let seed: Vec<(String, Entity<ColorPickerState>)> = editor
            .seed
            .iter()
            .map(|(edit, state)| (theme_edit_label(*edit).to_string(), state.clone()))
            .collect();
        let ansi: Vec<Entity<ColorPickerState>> =
            editor.ansi.iter().map(|(_, s)| s.clone()).collect();

        let theme = presets::by_id(cx, &target_id);
        let image = theme.image.clone();
        let image_name = image.as_ref().map(|i| {
            i.path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| i.path.display().to_string())
        });

        let entity_weak = cx.entity().downgrade();
        let cls_target = target_id.clone();
        let cls_items = [
            (false, t(L10nKey::SettingsLight)),
            (true, t(L10nKey::SettingsDark)),
        ]
        .into_iter()
        .map(|(is_dark, label)| {
            let weak = entity_weak.clone();
            let tid = cls_target.clone();
            DropdownItem::new(label, theme.dark == is_dark, move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.preview_theme_editor_change(&tid, |t| t.dark = is_dark, window, cx);
                });
            })
        })
        .collect();
        let cls_label = if theme.dark {
            t(L10nKey::SettingsDark)
        } else {
            t(L10nKey::SettingsLight)
        };
        let cls_control = self.dropdown("theme-edit-classification", cls_label, cls_items, cx);

        let mut rows: Vec<gpui_kit::AnyElement> = vec![pref_row(
            t(L10nKey::SettingsThemeClassification),
            t(L10nKey::SettingsThemeClassificationDesc),
            cls_control,
            cx,
        )];

        for (label, state) in seed {
            rows.push(pref_row(
                label,
                "",
                ColorPicker::new(&state).small().into_any_element(),
                cx,
            ));
        }

        let remove_tid = target_id.clone();
        let pick_tid = target_id.clone();
        let image_control = h_flex()
            .gap(fs(12.))
            .items_center()
            .when_some(image_name, |r, name| {
                let tid = remove_tid.clone();
                r.child(
                    div()
                        .max_w(fs(160.))
                        .truncate()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(name),
                )
                .child(
                    kit::button(
                        "remove-theme-image",
                        t(L10nKey::SettingsRemoveThemeImage),
                        BtnKind::Link,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.preview_theme_editor_change(&tid, |t| t.image = None, window, cx);
                    })),
                )
            })
            .child(
                kit::button(
                    "pick-theme-image",
                    if image.is_some() {
                        t(L10nKey::SettingsChangeThemeImage)
                    } else {
                        t(L10nKey::SettingsChooseThemeImage)
                    },
                    BtnKind::Secondary,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_theme_editor_image(pick_tid.clone(), cx);
                })),
            )
            .into_any_element();
        rows.push(pref_row(
            t(L10nKey::SettingsBackgroundImage),
            t(L10nKey::SettingsBackgroundImageDesc),
            image_control,
            cx,
        ));

        if let Some(img) = image {
            let weak = entity_weak.clone();
            let tid = target_id.clone();
            let img_opacity = kit::slider(
                "theme-image-opacity",
                img.opacity,
                format!("{:.0}%", img.opacity * 100.),
                &tk,
                Rc::new(move |f, window, cx| {
                    let v = (f * 100.).round() / 100.;
                    let _ = weak.update(cx, |this, cx| {
                        this.preview_theme_editor_change(
                            &tid,
                            |t| {
                                if let Some(img) = t.image.as_mut() {
                                    img.opacity = v.clamp(0.0, 1.0);
                                }
                            },
                            window,
                            cx,
                        );
                    });
                }),
                Rc::new(|_, _| {}),
            );
            rows.push(pref_row(
                t(L10nKey::SettingsImageOpacity),
                t(L10nKey::SettingsImageOpacityDesc),
                img_opacity,
                cx,
            ));
        }

        let ansi_grid = v_flex()
            .gap(fs(6.))
            .children(ansi.chunks(8).map(|chunk| {
                h_flex()
                    .gap(fs(6.))
                    .children(chunk.iter().map(|state| ColorPicker::new(state).small()))
            }))
            .into_any_element();
        rows.push(pref_row(t(L10nKey::SettingsAnsiColors), "", ansi_grid, cx));

        rows.push(
            h_flex()
                .pt(fs(4.))
                .gap(fs(12.))
                .items_center()
                .child(
                    kit::button(
                        "open-themes-folder",
                        t(L10nKey::SettingsOpenThemesFolder),
                        BtnKind::Link,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_appearance_themes_folder(window, cx);
                    })),
                )
                .when(is_dirty, |r| {
                    r.child(
                        kit::button("theme-editor-save", t(L10nKey::Save), BtnKind::Primary)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_theme_editor_draft(window, cx);
                            })),
                    )
                    .child(
                        kit::button(
                            "theme-editor-cancel",
                            t(L10nKey::Cancel),
                            BtnKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_theme_editor_draft(window, cx);
                        })),
                    )
                })
                .into_any_element(),
        );

        Some(appearance_group(
            Some(t(L10nKey::SettingsEditTheme)),
            Some(t(L10nKey::SettingsEditThemeIntro).to_string()),
            rows,
            cx,
        ))
    }

    fn render_terminal_live_preview(
        &self,
        cfg: &lyrel_foundation::core::config::Config,
        cx: &App,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let theme_id = lyrel_ui_base::presentation::effective_preset_id(cx);
        let theme = presets::by_id(cx, &theme_id);
        let sw = Swatch::of(&theme, cfg.theme_legible_palette);
        let ligatures = has_ligatures(cfg);
        let gpui_features = if ligatures {
            cfg.font_features
                .as_ref()
                .map(lyrel_ui_base::config::gpui_font_features)
                .unwrap_or_default()
        } else {
            gpui_kit::FontFeatures::disable_ligatures()
        };

        let line_px = (cfg.font_size * cfg.line_height).round().max(14.);
        let cell_w = (cfg.font_size * 0.6).round().max(6.);
        let cursor_h = (cfg.font_size * 1.15).round().max(12.);

        let cursor_el = match cfg.cursor_style {
            CursorStyle::Block => div()
                .id("terminal-live-preview-cursor-appearance")
                .w(px(cell_w))
                .h(px(cursor_h))
                .rounded(px(1.))
                .bg(sw.caret)
                .into_any_element(),
            CursorStyle::Bar => div()
                .id("terminal-live-preview-cursor-appearance")
                .w(px(2.))
                .h(px(cursor_h))
                .rounded(px(1.))
                .bg(sw.caret)
                .into_any_element(),
            CursorStyle::Underline => div()
                .id("terminal-live-preview-cursor-appearance")
                .w(px(cell_w))
                .h(px(cursor_h))
                .flex()
                .items_end()
                .child(div().w_full().h(px(2.)).rounded(px(1.)).bg(sw.caret))
                .into_any_element(),
        };

        let cursor_label = match cfg.cursor_style {
            CursorStyle::Block => t(L10nKey::CursorShapeBlock),
            CursorStyle::Bar => t(L10nKey::CursorShapeBar),
            CursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
        };
        let ligatures_label = if ligatures {
            t(L10nKey::SettingsTerminalPreviewLigaturesOn)
        } else {
            t(L10nKey::SettingsTerminalPreviewLigaturesOff)
        };
        let blink_label = if cfg.cursor_blink {
            t(L10nKey::SettingsTerminalPreviewBlinkOn)
        } else {
            t(L10nKey::SettingsTerminalPreviewBlinkOff)
        };
        let meta = format!(
            "{} · {:.0} pt · {:.2}× · {} · {} ({})",
            cfg.font_family,
            cfg.font_size,
            cfg.line_height,
            ligatures_label,
            cursor_label,
            blink_label
        );
        let bold_family: SharedString = cfg
            .font_family_bold
            .clone()
            .unwrap_or_else(|| cfg.font_family.clone())
            .into();
        let italic_family: SharedString = cfg
            .font_family_italic
            .clone()
            .unwrap_or_else(|| cfg.font_family.clone())
            .into();

        v_flex()
            .id("terminal-live-preview-appearance")
            .my(fs(6.))
            .p(fs(10.))
            .gap(fs(8.))
            .rounded(fs(8.))
            .bg(tk.k04)
            .shadow(vec![kit::ring(tk.k08, 0.5, false)])
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(fs(12.))
                    .child(
                        div()
                            .text_size(fs(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.k6)
                            .child(t(L10nKey::SettingsTerminalPreviewTitle)),
                    )
                    .child(
                        div()
                            .id("terminal-live-preview-meta-appearance")
                            .min_w_0()
                            .truncate()
                            .text_size(fs(11.))
                            .text_color(tk.k45)
                            .child(meta),
                    ),
            )
            .child(
                v_flex()
                    .rounded(fs(6.))
                    .bg(sw.bg)
                    .px(fs(14.))
                    .py(fs(10.))
                    .shadow(vec![kit::ring(tk.k08, 0.5, true)])
                    .font_family(SharedString::from(cfg.font_family.clone()))
                    .font_features(gpui_features)
                    .text_size(px(cfg.font_size))
                    .line_height(px(line_px))
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .items_center()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(div().text_color(sw.ansi[4]).child("~/lyrel "))
                            .child(div().text_color(sw.ansi[5]).child("main "))
                            .child(div().text_color(sw.ansi[2]).child("❯ "))
                            .child(
                                div()
                                    .font_family(bold_family.clone())
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(sw.fg)
                                    .child("cargo test"),
                            )
                            .child(div().text_color(sw.fg).child(" \"你好\" "))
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
                                    .text_color(sw.ansi[5])
                                    .child("fn "),
                            )
                            .child(
                                div()
                                    .text_color(sw.fg)
                                    .child("check(a != b && x >= 0) => ok === true "),
                            )
                            .child(
                                div()
                                    .font_family(italic_family)
                                    .italic()
                                    .text_color(sw.dim)
                                    .child("// 中英文混排"),
                            ),
                    )
                    .child(
                        h_flex()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(div().text_color(sw.ansi[2]).child("✓ 42 passed"))
                            .child(div().text_color(sw.ansi[1]).child("   ✗ 0 failed"))
                            .child(div().text_color(sw.dim).child("   0.42s")),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_sec_appearance(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.sync_appearance_menu_lifecycle(window, cx);
        let tk = Tk::of(cx);
        let entity_weak = cx.entity().downgrade();
        let unfiltered = query_lower.is_empty() && !only_modified;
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

        let mut groups: Vec<gpui_kit::AnyElement> = Vec::new();

        // ── 1. 主题分组 ────────────────────────────────────────────────────────
        {
            let mode = appearance_theme_mode(cfg, cx);
            let light = Swatch::of(
                &presets::by_id(cx, &cfg.theme_preset_light),
                cfg.theme_legible_palette,
            );
            let dark = Swatch::of(
                &presets::by_id(cx, &cfg.theme_preset_dark),
                cfg.theme_legible_palette,
            );
            let mode_desc = match mode {
                ThemeModeChoice::System => t(L10nKey::SettingsThemeModeSystemDesc),
                ThemeModeChoice::Light => t(L10nKey::SettingsThemeModeLightDesc),
                ThemeModeChoice::Dark => t(L10nKey::SettingsThemeModeDarkDesc),
            };
            let mut theme_rows: Vec<gpui_kit::AnyElement> = Vec::new();

            if show_row(
                t(L10nKey::SettingsSyncWithSystem),
                mode_desc,
                cfg.theme_follow_system != defaults.theme_follow_system
                    || cfg.theme_preset != defaults.theme_preset,
            ) {
                let modes = [
                    (
                        ThemeModeChoice::Light,
                        t(L10nKey::SettingsLight),
                        vec![&light],
                    ),
                    (ThemeModeChoice::Dark, t(L10nKey::SettingsDark), vec![&dark]),
                    (
                        ThemeModeChoice::System,
                        t(L10nKey::SettingsThemeModeSystem),
                        vec![&light, &dark],
                    ),
                ];
                let mode_cards = h_flex()
                    .gap(fs(14.))
                    .children(modes.into_iter().map(|(m, label, halves)| {
                        let on = m == mode;
                        let bar = |w: f32, c: Rgba| div().w(fs(w)).h(fs(3.)).rounded(fs(1.)).bg(c);
                        v_flex()
                            .id(SharedString::from(format!("theme-mode-{m:?}")))
                            .items_center()
                            .gap(fs(7.))
                            .cursor_pointer()
                            .child(
                                h_flex()
                                    .w(fs(76.))
                                    .h(fs(50.))
                                    .rounded(fs(6.))
                                    .overflow_hidden()
                                    .shadow(if on {
                                        vec![
                                            kit::ring(tk.page, 1., false),
                                            kit::ring(tk.fg, 2.5, false),
                                        ]
                                    } else {
                                        vec![kit::ring(tk.k15, 0.5, false)]
                                    })
                                    .children(halves.into_iter().map(|s| {
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .bg(s.bg)
                                            .justify_center()
                                            .gap(fs(5.))
                                            .px(fs(9.))
                                            .overflow_hidden()
                                            .child(
                                                h_flex()
                                                    .gap(fs(3.))
                                                    .child(bar(4., s.ansi[2]))
                                                    .child(bar(26., s.fg)),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap(fs(3.))
                                                    .child(bar(10., s.ansi[4]))
                                                    .child(bar(16., s.dim)),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap(fs(3.))
                                                    .child(bar(6., s.ansi[3]))
                                                    .child(bar(20., s.dim)),
                                            )
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(if on { tk.fg } else { tk.k5 })
                                    .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                                    .child(label),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_appearance_theme_mode(m, window, cx);
                            }))
                    }))
                    .into_any_element();
                theme_rows.push(pref_row(
                    t(L10nKey::SettingsSyncWithSystem),
                    mode_desc,
                    mode_cards,
                    cx,
                ));
            }

            let slots: Vec<bool> = match mode {
                ThemeModeChoice::System => vec![false, true],
                ThemeModeChoice::Light => vec![false],
                ThemeModeChoice::Dark => vec![true],
            };
            for dark_slot in slots {
                let desc = match (mode, dark_slot) {
                    (ThemeModeChoice::System, false) => t(L10nKey::SettingsThemeSlotLightDesc),
                    (ThemeModeChoice::System, true) => t(L10nKey::SettingsThemeSlotDarkDesc),
                    _ => t(L10nKey::SettingsThemeSlotDesc),
                };
                let label = if dark_slot {
                    t(L10nKey::SettingsDarkThemeLabel)
                } else {
                    t(L10nKey::SettingsLightThemeLabel)
                };
                let modified = if dark_slot {
                    cfg.theme_preset_dark != defaults.theme_preset_dark
                        || (!cfg.theme_follow_system && cfg.theme_preset != defaults.theme_preset)
                } else {
                    cfg.theme_preset_light != defaults.theme_preset_light
                        || (!cfg.theme_follow_system && cfg.theme_preset != defaults.theme_preset)
                };
                if show_row(label, desc, modified) {
                    let control = self.render_theme_slot_dropdown(dark_slot, cfg, window, cx);
                    theme_rows.push(pref_row(label, desc, control, cx));
                }
            }

            if show_row(
                t(L10nKey::SettingsLegiblePalette),
                t(L10nKey::SettingsLegiblePaletteDesc),
                cfg.theme_legible_palette != defaults.theme_legible_palette,
            ) {
                theme_rows.push(pref_row(
                    t(L10nKey::SettingsLegiblePalette),
                    t(L10nKey::SettingsLegiblePaletteDesc),
                    toggle_cfg(
                        "settings-legible-palette",
                        cfg.theme_legible_palette,
                        |c, v| c.theme_legible_palette = v,
                        cx,
                    ),
                    cx,
                ));
            }

            if show_row(
                t(L10nKey::SettingsImportTheme),
                t(L10nKey::SettingsImportThemeDesc),
                false,
            ) {
                let import_override = self.page_appearance.import_classification;
                let import_label = match import_override {
                    None => t(L10nKey::SettingsImportThemeAuto),
                    Some(false) => t(L10nKey::SettingsLight),
                    Some(true) => t(L10nKey::SettingsDark),
                };
                let import_items = [
                    (None, t(L10nKey::SettingsImportThemeAuto)),
                    (Some(false), t(L10nKey::SettingsLight)),
                    (Some(true), t(L10nKey::SettingsDark)),
                ]
                .into_iter()
                .map(|(opt, label)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(label, import_override == opt, move |_, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.page_appearance.import_classification = opt;
                            cx.notify();
                        });
                    })
                })
                .collect();
                let import_cls = self.dropdown(
                    "theme-import-classification",
                    import_label,
                    import_items,
                    cx,
                );
                let import_control = h_flex()
                    .gap(fs(8.))
                    .items_center()
                    .child(import_cls)
                    .child(
                        kit::button(
                            "theme-import-file",
                            t(L10nKey::SettingsImportThemeAction),
                            BtnKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pick_appearance_import_theme(cx);
                        })),
                    )
                    .into_any_element();
                theme_rows.push(pref_row(
                    t(L10nKey::SettingsImportTheme),
                    t(L10nKey::SettingsImportThemeDesc),
                    import_control,
                    cx,
                ));
            }

            if unfiltered {
                theme_rows.push(self.render_palette_cards(cfg, cx));
            }

            if !theme_rows.is_empty() {
                groups.push(appearance_group(
                    Some(t(L10nKey::SettingsThemeIntroTitle)),
                    None,
                    theme_rows,
                    cx,
                ));
            }
        }

        // ── 1b. 自定义主题编辑器（仅可编辑主题显示） ───────────────────────────
        if unfiltered && let Some(editor_group) = self.render_theme_editor_group(window, cx) {
            groups.push(editor_group);
        }

        // ── 2. 动态效果分组 ────────────────────────────────────────────────────
        if show_row(
            t(L10nKey::SettingsMotionPreference),
            t(L10nKey::SettingsMotionPreferenceDesc),
            cfg.motion_preference != defaults.motion_preference,
        ) {
            let motion_label = match cfg.motion_preference {
                MotionPreference::System => t(L10nKey::SettingsMotionFollowSystem),
                MotionPreference::Reduce => t(L10nKey::SettingsMotionReduce),
                MotionPreference::Snappy => t(L10nKey::SettingsMotionSnappy),
                MotionPreference::Fast => t(L10nKey::SettingsMotionFast),
                MotionPreference::Allow => t(L10nKey::SettingsMotionAllow),
            };
            let motion_items = [
                (
                    MotionPreference::System,
                    L10nKey::SettingsMotionFollowSystem,
                ),
                (MotionPreference::Reduce, L10nKey::SettingsMotionReduce),
                (MotionPreference::Snappy, L10nKey::SettingsMotionSnappy),
                (MotionPreference::Fast, L10nKey::SettingsMotionFast),
                (MotionPreference::Allow, L10nKey::SettingsMotionAllow),
            ]
            .into_iter()
            .map(|(pref, key)| {
                let weak = entity_weak.clone();
                DropdownItem::new(t(key), cfg.motion_preference == pref, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.motion_preference = pref);
                    });
                })
            })
            .collect();
            let motion_control = self.dropdown("settings-motion", motion_label, motion_items, cx);
            groups.push(appearance_group(
                Some(t(L10nKey::SettingsMotionGroup)),
                None,
                [pref_row(
                    t(L10nKey::SettingsMotionPreference),
                    t(L10nKey::SettingsMotionPreferenceDesc),
                    motion_control,
                    cx,
                )],
                cx,
            ));
        }

        // ── 3. 终端文字分组 ────────────────────────────────────────────────────
        let font_names = self.ensure_appearance_font_names(cfg, cx);
        {
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            let ligatures_on = has_ligatures(cfg);
            let default_ligatures = has_ligatures(defaults);

            if unfiltered {
                rows.push(self.render_terminal_live_preview(cfg, cx));
            }
            if show_row(
                t(L10nKey::SettingsFontFamily),
                t(L10nKey::SettingsFontFamilyDesc),
                cfg.font_family != defaults.font_family,
            ) {
                let control = self.appearance_font_dropdown(
                    "app-font-family",
                    Some(&cfg.font_family),
                    None,
                    &font_names,
                    window,
                    cx,
                    |this, name, window, cx| {
                        this.mutate_config(window, cx, |c| c.font_family = name);
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsFontFamily),
                    t(L10nKey::SettingsFontFamilyDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsFontSize),
                t(L10nKey::SettingsFontSizeDesc),
                (cfg.font_size - defaults.font_size).abs() > f32::EPSILON,
            ) {
                let control = self.appearance_stepper(
                    "app-font-size",
                    format!("{:.0}", cfg.font_size),
                    " pt",
                    (cfg.font_size > FONT_SIZE_MIN, cfg.font_size < FONT_SIZE_MAX),
                    cx,
                    |this, dir, window, cx| {
                        this.mutate_config(window, cx, |c| {
                            c.font_size = (c.font_size + dir * FONT_SIZE_STEP)
                                .clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                        });
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsFontSize),
                    t(L10nKey::SettingsFontSizeDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsLineHeight),
                t(L10nKey::SettingsLineHeightDesc),
                (cfg.line_height - defaults.line_height).abs() > 0.001,
            ) {
                let control = self.appearance_stepper(
                    "app-line-height",
                    format!("{:.2}", cfg.line_height),
                    "",
                    (
                        cfg.line_height > LINE_HEIGHT_MIN,
                        cfg.line_height < LINE_HEIGHT_MAX,
                    ),
                    cx,
                    |this, dir, window, cx| {
                        this.mutate_config(window, cx, |c| {
                            let next =
                                ((c.line_height + dir * LINE_HEIGHT_STEP) * 100.).round() / 100.;
                            c.line_height = next.clamp(LINE_HEIGHT_MIN, LINE_HEIGHT_MAX);
                        });
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsLineHeight),
                    t(L10nKey::SettingsLineHeightDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsBoldFont),
                t(L10nKey::SettingsBoldFontDesc),
                cfg.font_family_bold != defaults.font_family_bold,
            ) {
                let control = self.appearance_font_dropdown(
                    "font-family-bold",
                    cfg.font_family_bold.as_deref(),
                    Some(font_default_label()),
                    &font_names,
                    window,
                    cx,
                    |this, name, window, cx| {
                        let value = (name != font_default_label()).then_some(name);
                        this.mutate_config(window, cx, |c| c.font_family_bold = value);
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsBoldFont),
                    t(L10nKey::SettingsBoldFontDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsItalicFont),
                t(L10nKey::SettingsItalicFontDesc),
                cfg.font_family_italic != defaults.font_family_italic,
            ) {
                let control = self.appearance_font_dropdown(
                    "font-family-italic",
                    cfg.font_family_italic.as_deref(),
                    Some(font_default_label()),
                    &font_names,
                    window,
                    cx,
                    |this, name, window, cx| {
                        let value = (name != font_default_label()).then_some(name);
                        this.mutate_config(window, cx, |c| c.font_family_italic = value);
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsItalicFont),
                    t(L10nKey::SettingsItalicFontDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsFontLigatures),
                t(L10nKey::SettingsFontLigaturesDesc),
                ligatures_on != default_ligatures,
            ) {
                let weak = entity_weak.clone();
                let control = ink_switch("font-ligatures", ligatures_on, cx, move |window, cx| {
                    let next = !ligatures_on;
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| {
                            c.font_features = next.then(|| {
                                FontFeatures(Arc::new(vec![
                                    ("calt".to_string(), 1),
                                    ("liga".to_string(), 1),
                                ]))
                            });
                        });
                    });
                });
                rows.push(pref_row(
                    t(L10nKey::SettingsFontLigatures),
                    t(L10nKey::SettingsFontLigaturesDesc),
                    control,
                    cx,
                ));
            }
            if cfg!(target_os = "macos")
                && show_row(
                    t(L10nKey::SettingsFontThicken),
                    t(L10nKey::SettingsFontThickenDesc),
                    cfg.font_thicken != defaults.font_thicken,
                )
            {
                rows.push(pref_row(
                    t(L10nKey::SettingsFontThicken),
                    t(L10nKey::SettingsFontThickenDesc),
                    toggle_cfg(
                        "font-thicken",
                        cfg.font_thicken,
                        |c, v| c.font_thicken = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if !rows.is_empty() {
                groups.push(appearance_group(
                    Some(t(L10nKey::SettingsTerminalFontGroup)),
                    None,
                    rows,
                    cx,
                ));
            }
        }

        // ── 4. 界面与编辑器文字分组 ────────────────────────────────────────────
        {
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            if show_row(
                t(L10nKey::SettingsUiFontFamily),
                t(L10nKey::SettingsUiFontFamilyDesc),
                cfg.ui_font_family != defaults.ui_font_family,
            ) {
                let control = self.appearance_font_dropdown(
                    "ui-font-family",
                    cfg.ui_font_family.as_deref(),
                    Some(ui_font_default_label()),
                    &font_names,
                    window,
                    cx,
                    |this, name, window, cx| {
                        let value = (name != ui_font_default_label()).then_some(name);
                        this.mutate_config(window, cx, |c| c.ui_font_family = value);
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsUiFontFamily),
                    t(L10nKey::SettingsUiFontFamilyDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsUiFontSize),
                t(L10nKey::SettingsUiFontSizeDesc),
                (cfg.ui_font_size - defaults.ui_font_size).abs() > f32::EPSILON,
            ) {
                let control = self.appearance_stepper(
                    "settings-ui-font-size",
                    format!("{:.0}", cfg.ui_font_size),
                    " pt",
                    (
                        cfg.ui_font_size > UI_FONT_SIZE_MIN,
                        cfg.ui_font_size < UI_FONT_SIZE_MAX,
                    ),
                    cx,
                    |this, dir, window, cx| {
                        this.mutate_config(window, cx, |c| {
                            c.ui_font_size = (c.ui_font_size + dir * UI_FONT_SIZE_STEP)
                                .clamp(UI_FONT_SIZE_MIN, UI_FONT_SIZE_MAX);
                        });
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsUiFontSize),
                    t(L10nKey::SettingsUiFontSizeDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsEditorFontFamily),
                t(L10nKey::SettingsEditorFontFamilyDesc),
                cfg.editor_font_family != defaults.editor_font_family,
            ) {
                let control = self.appearance_font_dropdown(
                    "editor-font-family",
                    cfg.editor_font_family.as_deref(),
                    Some(ui_font_default_label()),
                    &font_names,
                    window,
                    cx,
                    |this, name, window, cx| {
                        let value = (name != ui_font_default_label()).then_some(name);
                        this.mutate_config(window, cx, |c| c.editor_font_family = value);
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsEditorFontFamily),
                    t(L10nKey::SettingsEditorFontFamilyDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsEditorFontSize),
                t(L10nKey::SettingsEditorFontSizeDesc),
                (cfg.editor_font_size - defaults.editor_font_size).abs() > f32::EPSILON,
            ) {
                let control = self.appearance_stepper(
                    "app-editor-font-size",
                    format!("{:.0}", cfg.editor_font_size),
                    " pt",
                    (
                        cfg.editor_font_size > EDITOR_FONT_SIZE_MIN,
                        cfg.editor_font_size < EDITOR_FONT_SIZE_MAX,
                    ),
                    cx,
                    |this, dir, window, cx| {
                        this.mutate_config(window, cx, |c| {
                            c.editor_font_size = (c.editor_font_size + dir * EDITOR_FONT_SIZE_STEP)
                                .clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX);
                        });
                    },
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsEditorFontSize),
                    t(L10nKey::SettingsEditorFontSizeDesc),
                    control,
                    cx,
                ));
            }
            if !rows.is_empty() {
                groups.push(appearance_group(
                    Some(t(L10nKey::SettingsInterfaceFontGroup)),
                    None,
                    rows,
                    cx,
                ));
            }
        }

        // ── 5. 光标分组 ────────────────────────────────────────────────────────
        {
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            if show_row(
                t(L10nKey::SettingsCursorShape),
                t(L10nKey::SettingsCursorShapeDesc),
                cfg.cursor_style != defaults.cursor_style,
            ) {
                let cursor_label = match cfg.cursor_style {
                    CursorStyle::Block => t(L10nKey::CursorShapeBlock),
                    CursorStyle::Bar => t(L10nKey::CursorShapeBar),
                    CursorStyle::Underline => t(L10nKey::CursorShapeUnderline),
                };
                let cursor_items = [
                    (CursorStyle::Block, L10nKey::CursorShapeBlock),
                    (CursorStyle::Bar, L10nKey::CursorShapeBar),
                    (CursorStyle::Underline, L10nKey::CursorShapeUnderline),
                ]
                .into_iter()
                .map(|(style, key)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(t(key), cfg.cursor_style == style, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.cursor_style = style);
                        });
                    })
                })
                .collect();
                let control = self.dropdown("app-cursor-style", cursor_label, cursor_items, cx);
                rows.push(pref_row(
                    t(L10nKey::SettingsCursorShape),
                    t(L10nKey::SettingsCursorShapeDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsPromptCursorShape),
                t(L10nKey::SettingsPromptCursorShapeDesc),
                cfg.prompt_cursor_style != defaults.prompt_cursor_style,
            ) {
                let prompt_items = PROMPT_CURSOR_SHAPES
                    .into_iter()
                    .map(|style| {
                        let weak = entity_weak.clone();
                        DropdownItem::new(
                            prompt_cursor_label(style),
                            cfg.prompt_cursor_style == style,
                            move |window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.prompt_cursor_style = style;
                                    });
                                });
                            },
                        )
                    })
                    .collect();
                let control = self.dropdown(
                    "prompt-cursor-style",
                    prompt_cursor_label(cfg.prompt_cursor_style),
                    prompt_items,
                    cx,
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsPromptCursorShape),
                    t(L10nKey::SettingsPromptCursorShapeDesc),
                    control,
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsCursorBlink),
                t(L10nKey::SettingsCursorBlinkDesc),
                cfg.cursor_blink != defaults.cursor_blink,
            ) {
                rows.push(pref_row(
                    t(L10nKey::SettingsCursorBlink),
                    t(L10nKey::SettingsCursorBlinkDesc),
                    toggle_cfg(
                        "app-cursor-blink",
                        cfg.cursor_blink,
                        |c, v| c.cursor_blink = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if show_row(
                t(L10nKey::SettingsForceCursorStyle),
                t(L10nKey::SettingsForceCursorStyleDesc),
                cfg.terminal_force_cursor_style != defaults.terminal_force_cursor_style,
            ) {
                rows.push(pref_row(
                    t(L10nKey::SettingsForceCursorStyle),
                    t(L10nKey::SettingsForceCursorStyleDesc),
                    toggle_cfg(
                        "app-force-cursor",
                        cfg.terminal_force_cursor_style,
                        |c, v| c.terminal_force_cursor_style = v,
                        cx,
                    ),
                    cx,
                ));
            }
            if !rows.is_empty() {
                groups.push(appearance_group(
                    Some(t(L10nKey::SettingsCursor)),
                    None,
                    rows,
                    cx,
                ));
            }
        }

        // ── 6. 终端显示分组 ────────────────────────────────────────────────────
        {
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            let preset = presets::by_id(cx, &lyrel_ui_base::presentation::effective_preset_id(cx));
            let active_palette = preset.active_palette(cfg.theme_legible_palette);
            let ansi16 = active_palette.ansi16();
            let preview_bg = rgb(preset.background_color());
            let default_fg = rgb(preset.foreground);

            if show_row(
                t(L10nKey::SettingsForceThemePalette),
                t(L10nKey::SettingsForceThemePaletteDesc),
                cfg.terminal_force_theme_palette != defaults.terminal_force_theme_palette,
            ) {
                rows.push(pref_row(
                    t(L10nKey::SettingsForceThemePalette),
                    t(L10nKey::SettingsForceThemePaletteDesc),
                    toggle_cfg(
                        "force-theme-palette",
                        cfg.terminal_force_theme_palette,
                        |c, v| c.terminal_force_theme_palette = v,
                        cx,
                    ),
                    cx,
                ));
                if unfiltered {
                    let samples: [(&str, [u8; 3]); 5] = [
                        ("ERR", [255, 59, 48]),
                        ("OK", [52, 199, 89]),
                        ("INFO", [10, 132, 255]),
                        ("WARN", [255, 159, 10]),
                        ("NOTE", [142, 142, 147]),
                    ];
                    rows.push(
                        h_flex()
                            .id("force-theme-palette-preview")
                            .test_support()
                            .mt(fs(4.))
                            .mb(fs(8.))
                            .px(fs(12.))
                            .py(fs(8.))
                            .rounded(fs(6.))
                            .bg(preview_bg)
                            .border_1()
                            .border_color(tk.k15)
                            .items_center()
                            .justify_between()
                            .gap(fs(12.))
                            .child(div().text_size(fs(11.5)).text_color(tk.k6).child(t(
                                if cfg.terminal_force_theme_palette {
                                    L10nKey::SettingsForceThemePalettePreviewMapped
                                } else {
                                    L10nKey::SettingsForceThemePalettePreviewOriginal
                                },
                            )))
                            .child(
                                h_flex()
                                    .gap(fs(10.))
                                    .font_family(cfg.font_family.clone())
                                    .text_size(fs(12.))
                                    .children(samples.into_iter().map(|(label, raw)| {
                                        let shown = if cfg.terminal_force_theme_palette {
                                            closest_ansi_color(raw, ansi16)
                                        } else {
                                            raw
                                        };
                                        div().text_color(rgb_of(shown)).child(label)
                                    })),
                            )
                            .into_any_element(),
                    );
                }
            }

            if show_row(
                t(L10nKey::SettingsTerminalAnchor),
                t(L10nKey::SettingsTerminalAnchorDesc),
                cfg.terminal_anchor != defaults.terminal_anchor,
            ) {
                let anchor_label = match cfg.terminal_anchor {
                    TerminalAnchor::Top => t(L10nKey::SettingsTerminalAnchorTop),
                    TerminalAnchor::Bottom => t(L10nKey::SettingsTerminalAnchorBottom),
                };
                let anchor_items = [
                    (TerminalAnchor::Top, L10nKey::SettingsTerminalAnchorTop),
                    (
                        TerminalAnchor::Bottom,
                        L10nKey::SettingsTerminalAnchorBottom,
                    ),
                ]
                .into_iter()
                .map(|(mode, key)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(t(key), cfg.terminal_anchor == mode, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.terminal_anchor = mode);
                        });
                    })
                })
                .collect();
                let control = self.dropdown("terminal-anchor", anchor_label, anchor_items, cx);
                rows.push(pref_row(
                    t(L10nKey::SettingsTerminalAnchor),
                    t(L10nKey::SettingsTerminalAnchorDesc),
                    control,
                    cx,
                ));
                if unfiltered {
                    rows.push(
                        v_flex()
                            .id("terminal-anchor-preview")
                            .test_support()
                            .mt(fs(4.))
                            .mb(fs(8.))
                            .h(fs(44.))
                            .px(fs(12.))
                            .py(fs(6.))
                            .rounded(fs(6.))
                            .bg(preview_bg)
                            .border_1()
                            .border_color(tk.k15)
                            .when(cfg.terminal_anchor == TerminalAnchor::Top, |d| {
                                d.justify_start()
                            })
                            .when(cfg.terminal_anchor == TerminalAnchor::Bottom, |d| {
                                d.justify_end()
                            })
                            .child(
                                div()
                                    .font_family(cfg.font_family.clone())
                                    .text_size(fs(12.))
                                    .text_color(default_fg)
                                    .child("$ ls -la"),
                            )
                            .into_any_element(),
                    );
                }
            }

            if show_row(
                t(L10nKey::SettingsActivePaneEdgeHighlight),
                t(L10nKey::SettingsActivePaneEdgeHighlightDesc),
                cfg.active_pane_edge_highlight != defaults.active_pane_edge_highlight,
            ) {
                rows.push(pref_row(
                    t(L10nKey::SettingsActivePaneEdgeHighlight),
                    t(L10nKey::SettingsActivePaneEdgeHighlightDesc),
                    toggle_cfg(
                        "app-pane-edge",
                        cfg.active_pane_edge_highlight,
                        |c, v| c.active_pane_edge_highlight = v,
                        cx,
                    ),
                    cx,
                ));
            }

            if cfg.active_pane_edge_highlight {
                if show_row(
                    t(L10nKey::SettingsActivePaneEdgeColor),
                    t(L10nKey::SettingsActivePaneEdgeColorDesc),
                    cfg.active_pane_edge_color != defaults.active_pane_edge_color,
                ) {
                    let picker = self.ensure_edge_color_picker(cfg, window, cx);
                    let custom_color = cfg.active_pane_edge_color.is_some();
                    let color_control = h_flex()
                        .items_center()
                        .gap(fs(8.))
                        .when(custom_color, |d| {
                            d.child(
                                kit::button(
                                    "active-pane-edge-follow-theme",
                                    t(L10nKey::FollowTheme),
                                    BtnKind::Link,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.page_appearance.edge_color_synced = None;
                                        this.mutate_config(window, cx, |c| {
                                            c.active_pane_edge_color = None;
                                        });
                                    },
                                )),
                            )
                        })
                        .child(ColorPicker::new(&picker).small())
                        .into_any_element();
                    rows.push(pref_row(
                        t(L10nKey::SettingsActivePaneEdgeColor),
                        t(L10nKey::SettingsActivePaneEdgeColorDesc),
                        color_control,
                        cx,
                    ));
                }

                let edge_opacity = cfg
                    .active_pane_edge_opacity
                    .clamp(ACTIVE_PANE_EDGE_OPACITY_MIN, ACTIVE_PANE_EDGE_OPACITY_MAX);
                if show_row(
                    t(L10nKey::SettingsActivePaneEdgeOpacity),
                    t(L10nKey::SettingsActivePaneEdgeOpacityDesc),
                    (cfg.active_pane_edge_opacity - defaults.active_pane_edge_opacity).abs()
                        > 0.001,
                ) {
                    let weak_set = entity_weak.clone();
                    let weak_rel = entity_weak.clone();
                    let opacity_control = kit::slider(
                        "active-pane-edge-opacity",
                        (edge_opacity - ACTIVE_PANE_EDGE_OPACITY_MIN)
                            / (ACTIVE_PANE_EDGE_OPACITY_MAX - ACTIVE_PANE_EDGE_OPACITY_MIN),
                        format!("{:.0}%", edge_opacity * 100.),
                        &tk,
                        Rc::new(move |f, _window, cx| {
                            let v = ((ACTIVE_PANE_EDGE_OPACITY_MIN
                                + f * (ACTIVE_PANE_EDGE_OPACITY_MAX
                                    - ACTIVE_PANE_EDGE_OPACITY_MIN))
                                * 100.)
                                .round()
                                / 100.;
                            if cx.has_global::<Config>() {
                                cx.update_global::<Config, _>(|c, _| {
                                    c.active_pane_edge_opacity = v.clamp(
                                        ACTIVE_PANE_EDGE_OPACITY_MIN,
                                        ACTIVE_PANE_EDGE_OPACITY_MAX,
                                    );
                                });
                            }
                            let _ = weak_set.update(cx, |_, cx| cx.notify());
                        }),
                        Rc::new(move |window, cx| {
                            let _ = weak_rel.update(cx, |this, cx| {
                                this.mutate_config(window, cx, |_| {});
                            });
                        }),
                    );
                    rows.push(pref_row(
                        t(L10nKey::SettingsActivePaneEdgeOpacity),
                        t(L10nKey::SettingsActivePaneEdgeOpacityDesc),
                        opacity_control,
                        cx,
                    ));
                }

                if unfiltered {
                    let border_color = cfg
                        .active_pane_edge_color
                        .as_deref()
                        .and_then(parse_hex_rgb)
                        .map(|(r, g, b)| {
                            Hsla::from(Rgba {
                                r: f32::from(r) / 255.,
                                g: f32::from(g) / 255.,
                                b: f32::from(b) / 255.,
                                a: 1.,
                            })
                        })
                        .unwrap_or(cx.theme().ring)
                        .opacity(edge_opacity);
                    rows.push(
                        h_flex()
                            .id("active-pane-edge-preview")
                            .test_support()
                            .mt(fs(4.))
                            .mb(fs(8.))
                            .px(fs(12.))
                            .py(fs(8.))
                            .rounded(fs(6.))
                            .bg(preview_bg)
                            .border_2()
                            .border_color(border_color)
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(cfg.font_family.clone())
                                    .text_size(fs(12.))
                                    .text_color(default_fg)
                                    .child(t(L10nKey::SettingsActivePaneEdgePreview)),
                            )
                            .into_any_element(),
                    );
                }
            }

            if !rows.is_empty() {
                groups.push(appearance_group(
                    Some(t(L10nKey::SettingsTerminalPresentation)),
                    None,
                    rows,
                    cx,
                ));
            }
        }

        // ── 7. 窗口与透明度分组 ────────────────────────────────────────────────
        {
            let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
            let opacity = effective_window_opacity(cfg, cx);
            const OPACITY_MIN: f32 = 0.2;
            const OPACITY_MAX: f32 = 1.0;

            if show_row(
                t(L10nKey::SettingsOpacity),
                t(L10nKey::SettingsOpacityDesc),
                cfg.window_opacity != defaults.window_opacity,
            ) {
                let weak_set = entity_weak.clone();
                let weak_rel = entity_weak.clone();
                let opacity_control = kit::slider(
                    "window-opacity",
                    (opacity - OPACITY_MIN) / (OPACITY_MAX - OPACITY_MIN),
                    format!("{:.0}%", opacity * 100.),
                    &tk,
                    Rc::new(move |f, window, cx| {
                        let v =
                            ((OPACITY_MIN + f * (OPACITY_MAX - OPACITY_MIN)) * 100.).round() / 100.;
                        if cx.has_global::<Config>() {
                            cx.update_global::<Config, _>(|c, _| {
                                c.window_opacity = Some(v.clamp(OPACITY_MIN, OPACITY_MAX));
                            });
                            crate::ui::theme::apply_theme(Some(window), cx);
                        }
                        let _ = weak_set.update(cx, |_, cx| cx.notify());
                    }),
                    Rc::new(move |window, cx| {
                        let _ = weak_rel.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |_| {});
                        });
                    }),
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsOpacity),
                    t(L10nKey::SettingsOpacityDesc),
                    opacity_control,
                    cx,
                ));
            }

            #[cfg(target_os = "windows")]
            if show_row(
                t(L10nKey::SettingsBackdrop),
                t(L10nKey::SettingsBackdropDesc),
                cfg.window_backdrop != defaults.window_backdrop,
            ) {
                let current = cfg.window_backdrop;
                let items = backdrop_options(current)
                    .into_iter()
                    .map(|backdrop| {
                        let weak = entity_weak.clone();
                        DropdownItem::new(
                            t(window_backdrop_label_key(backdrop)),
                            backdrop == current,
                            move |window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.window_backdrop = backdrop;
                                    });
                                });
                            },
                        )
                    })
                    .collect();
                let control = self.dropdown(
                    "settings-backdrop",
                    t(window_backdrop_label_key(current)),
                    items,
                    cx,
                );
                rows.push(pref_row(
                    t(L10nKey::SettingsBackdrop),
                    t(L10nKey::SettingsBackdropDesc),
                    control,
                    cx,
                ));
            }

            #[cfg(target_os = "windows")]
            if cfg.window_backdrop == WindowBackdrop::Auto
                && show_row(
                    t(L10nKey::SettingsBlur),
                    t(L10nKey::SettingsBlurAutoDesc),
                    cfg.window_blur != defaults.window_blur,
                )
            {
                let theme =
                    presets::by_id(cx, &lyrel_ui_base::presentation::effective_preset_id(cx));
                let blur = cfg.window_blur.unwrap_or(theme.blur);
                let weak = entity_weak.clone();
                let control = ink_switch("window-blur", blur, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.window_blur = Some(!blur));
                    });
                });
                rows.push(pref_row(
                    t(L10nKey::SettingsBlur),
                    t(L10nKey::SettingsBlurAutoDesc),
                    control,
                    cx,
                ));
            }

            #[cfg(not(target_os = "windows"))]
            if show_row(
                t(L10nKey::SettingsBlur),
                t(L10nKey::SettingsBlurDesc),
                cfg.window_blur != defaults.window_blur,
            ) {
                let theme =
                    presets::by_id(cx, &lyrel_ui_base::presentation::effective_preset_id(cx));
                let blur = cfg.window_blur.unwrap_or(theme.blur);
                let weak = entity_weak.clone();
                let control = ink_switch("window-blur", blur, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| c.window_blur = Some(!blur));
                    });
                });
                rows.push(pref_row(
                    t(L10nKey::SettingsBlur),
                    t(L10nKey::SettingsBlurDesc),
                    control,
                    cx,
                ));
            }

            if unfiltered && window_overrides_active(cfg) {
                rows.push(
                    h_flex()
                        .pt(fs(4.))
                        .pb(fs(8.))
                        .child(
                            kit::button(
                                "follow-theme-window",
                                t(L10nKey::FollowTheme),
                                BtnKind::Link,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.mutate_config(window, cx, |c| {
                                        c.window_opacity = None;
                                        c.window_blur = None;
                                        if cfg!(target_os = "windows") {
                                            c.window_backdrop = WindowBackdrop::Auto;
                                        }
                                    });
                                },
                            )),
                        )
                        .into_any_element(),
                );
            }

            if show_row(
                t(L10nKey::SettingsDimInactivePanes),
                t(L10nKey::SettingsDimInactivePanesDesc),
                cfg.dim_inactive_panes != defaults.dim_inactive_panes,
            ) {
                rows.push(pref_row(
                    t(L10nKey::SettingsDimInactivePanes),
                    t(L10nKey::SettingsDimInactivePanesDesc),
                    toggle_cfg(
                        "settings-dim-inactive",
                        cfg.dim_inactive_panes,
                        |c, v| c.dim_inactive_panes = v,
                        cx,
                    ),
                    cx,
                ));
            }

            if show_row(
                t(L10nKey::SettingsPaneDensity),
                t(L10nKey::SettingsPaneDensityDesc),
                cfg.pane_density != defaults.pane_density,
            ) {
                let density_label = match cfg.pane_density {
                    PaneDensity::Comfortable => t(L10nKey::SettingsPaneDensityComfortable),
                    PaneDensity::Compact => t(L10nKey::SettingsPaneDensityCompact),
                };
                let density_items = [
                    (
                        PaneDensity::Comfortable,
                        L10nKey::SettingsPaneDensityComfortable,
                    ),
                    (PaneDensity::Compact, L10nKey::SettingsPaneDensityCompact),
                ]
                .into_iter()
                .map(|(density, key)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(t(key), cfg.pane_density == density, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_config(window, cx, |c| c.pane_density = density);
                        });
                    })
                })
                .collect();
                let control = self.dropdown("app-pane-density", density_label, density_items, cx);
                rows.push(pref_row(
                    t(L10nKey::SettingsPaneDensity),
                    t(L10nKey::SettingsPaneDensityDesc),
                    control,
                    cx,
                ));
            }

            if show_row(
                t(L10nKey::SettingsPaneHeaderVisibility),
                t(L10nKey::SettingsPaneHeaderVisibilityDesc),
                cfg.pane_header_visibility != defaults.pane_header_visibility,
            ) {
                let header_label = match cfg.pane_header_visibility {
                    PaneHeaderVisibility::Always => t(L10nKey::SettingsPaneHeaderAlways),
                    PaneHeaderVisibility::ShowOnHover => t(L10nKey::SettingsPaneHeaderShowOnHover),
                    PaneHeaderVisibility::Hidden => t(L10nKey::SettingsPaneHeaderHidden),
                };
                let header_items = [
                    (
                        PaneHeaderVisibility::Always,
                        L10nKey::SettingsPaneHeaderAlways,
                    ),
                    (
                        PaneHeaderVisibility::ShowOnHover,
                        L10nKey::SettingsPaneHeaderShowOnHover,
                    ),
                    (
                        PaneHeaderVisibility::Hidden,
                        L10nKey::SettingsPaneHeaderHidden,
                    ),
                ]
                .into_iter()
                .map(|(vis, key)| {
                    let weak = entity_weak.clone();
                    DropdownItem::new(
                        t(key),
                        cfg.pane_header_visibility == vis,
                        move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.mutate_config(window, cx, |c| {
                                    c.pane_header_visibility = vis;
                                });
                            });
                        },
                    )
                })
                .collect();
                let control = self.dropdown("app-pane-header", header_label, header_items, cx);
                rows.push(pref_row(
                    t(L10nKey::SettingsPaneHeaderVisibility),
                    t(L10nKey::SettingsPaneHeaderVisibilityDesc),
                    control,
                    cx,
                ));
            }

            if show_row(
                t(L10nKey::SettingsFillPaddingWithProgramColors),
                t(L10nKey::SettingsFillPaddingWithProgramColorsDesc),
                cfg.fill_padding_with_program_colors != defaults.fill_padding_with_program_colors,
            ) {
                rows.push(pref_row(
                    t(L10nKey::SettingsFillPaddingWithProgramColors),
                    t(L10nKey::SettingsFillPaddingWithProgramColorsDesc),
                    toggle_cfg(
                        "fill-padding-with-program-colors",
                        cfg.fill_padding_with_program_colors,
                        |c, v| c.fill_padding_with_program_colors = v,
                        cx,
                    ),
                    cx,
                ));
            }

            if !rows.is_empty() {
                groups.push(appearance_group(
                    Some(t(L10nKey::SettingsTransparency)),
                    None,
                    rows,
                    cx,
                ));
            }
        }

        v_flex()
            .w_full()
            .gap(fs(40.))
            .children(groups)
            .into_any_element()
    }
}
