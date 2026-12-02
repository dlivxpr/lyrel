use super::*;
use crate::ui::settings::test_window::harness;
use gpui_kit::TestAppContext;

fn install_editable_theme(cx: &mut App, path: &std::path::Path) -> presets::Theme {
    let mut theme = presets::all(cx).remove(0);
    theme.id = "settings-test-theme".into();
    theme.path = Some(path.to_path_buf());
    theme.image = None;
    presets::write_theme_file(&theme).unwrap();
    let mut themes = presets::all(cx);
    themes.retain(|candidate| candidate.id != theme.id);
    themes.push(theme.clone());
    cx.set_global(presets::Themes(themes));
    cx.global_mut::<Config>().theme_follow_system = false;
    cx.global_mut::<Config>().theme_preset = theme.id.clone();
    theme
}

#[gpui_kit::test]
fn theme_edits_preview_without_writing_and_cancel_restores_original(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("draft.yaml");
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        let theme = install_editable_theme(cx, &path);
        let original_file = std::fs::read(&path).unwrap();
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        app.edit_active_theme(
            &theme.id,
            ThemeEdit::Accent,
            rgb(0x123456).into(),
            window,
            cx,
        );
        assert!(app.theme_draft_dirty());
        assert_eq!(presets::by_id(cx, &theme.id).accent, 0x123456);
        assert_eq!(std::fs::read(&path).unwrap(), original_file);
        app.cancel_theme_draft(window, cx);
        assert!(!app.theme_draft_dirty());
        assert_eq!(presets::by_id(cx, &theme.id).accent, theme.accent);
        app.edit_active_theme(
            &theme.id,
            ThemeEdit::Accent,
            rgb(0x654321).into(),
            window,
            cx,
        );
        assert!(app.save_theme_draft(window, cx));
        let saved_file = std::fs::read(&path).unwrap();
        assert_ne!(saved_file, original_file);
        assert!(!app.theme_draft_dirty());
        app.edit_active_theme(
            &theme.id,
            ThemeEdit::Accent,
            rgb(0x102030).into(),
            window,
            cx,
        );
        // A real filesystem failure, without exposing the owner's draft.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(!app.save_theme_draft(window, cx));
        assert!(app.theme_draft_dirty());
        assert!(app.active_settings().unwrap().theme.error().is_some());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, saved_file).unwrap();
        assert!(app.save_theme_draft(window, cx));
        assert!(!app.theme_draft_dirty());
        assert!(app.active_settings().unwrap().theme.error().is_none());
        assert!(
            String::from_utf8(std::fs::read(&path).unwrap())
                .unwrap()
                .contains("#102030")
        );
    });
}

#[gpui_kit::test]
fn reverting_theme_edits_clears_dirty_and_image_edits_keep_their_opacity(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let dir = tempfile::tempdir().unwrap();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        let path = dir.path().join("draft.yaml");
        let theme = install_editable_theme(cx, &path);
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        app.edit_active_theme(
            &theme.id,
            ThemeEdit::Accent,
            rgb(0x123456).into(),
            window,
            cx,
        );
        app.edit_active_theme(
            &theme.id,
            ThemeEdit::Accent,
            rgb(theme.accent).into(),
            window,
            cx,
        );
        assert!(!app.theme_draft_dirty());
        let selection = app
            .active_settings_mut()
            .unwrap()
            .theme
            .begin_image_selection(&theme.id);
        app.apply_theme_image_selection(selection, dir.path().join("first.png"), window, cx);
        assert_eq!(presets::by_id(cx, &theme.id).image.unwrap().opacity, 0.3);
        app.set_theme_image_opacity(0.67, window, cx);
        let selection = app
            .active_settings_mut()
            .unwrap()
            .theme
            .begin_image_selection(&theme.id);
        app.apply_theme_image_selection(selection, dir.path().join("second.png"), window, cx);
        let image = presets::by_id(cx, &theme.id).image.unwrap();
        assert_eq!(image.path, dir.path().join("second.png"));
        assert_eq!(image.opacity, 0.67);
        app.set_theme_image_opacity(2.0, window, cx);
        assert_eq!(presets::by_id(cx, &theme.id).image.unwrap().opacity, 1.0);
        app.remove_theme_image(window, cx);
        assert!(!app.theme_draft_dirty());
        assert!(presets::by_id(cx, &theme.id).image.is_none());
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            presets::to_yaml(&theme)
        );
    });
}

#[gpui_kit::test]
fn late_theme_image_results_cannot_edit_an_abandoned_context(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let dir = tempfile::tempdir().unwrap();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        let path = dir.path().join("draft.yaml");
        let theme = install_editable_theme(cx, &path);
        let original_file = std::fs::read(&path).unwrap();
        for retirement in 0..4 {
            app.open_settings_section(SettingsSection::Appearance, window, cx);
            let selection = app
                .active_settings_mut()
                .unwrap()
                .theme
                .begin_image_selection(&theme.id);
            match retirement {
                0 => app.navigate_settings(SettingsSection::General, None, window, cx),
                1 => app.cancel_theme_draft(window, cx),
                2 => {
                    app.set_preset("dark", window, cx);
                    app.set_preset(&theme.id, window, cx);
                }
                _ => app.build_settings_state(window, cx),
            }
            app.apply_theme_image_selection(
                selection,
                dir.path().join("abandoned.png"),
                window,
                cx,
            );
            assert!(!app.theme_draft_dirty(), "retirement {retirement}");
            assert!(presets::by_id(cx, &theme.id).image.is_none());
            assert_eq!(std::fs::read(&path).unwrap(), original_file);
        }
        let first = app
            .active_settings_mut()
            .unwrap()
            .theme
            .begin_image_selection(&theme.id);
        let current = app
            .active_settings_mut()
            .unwrap()
            .theme
            .begin_image_selection(&theme.id);
        app.apply_theme_image_selection(first, dir.path().join("old.png"), window, cx);
        assert!(!app.theme_draft_dirty());
        app.apply_theme_image_selection(current, dir.path().join("current.png"), window, cx);
        assert_eq!(
            presets::by_id(cx, &theme.id).image.unwrap().path,
            dir.path().join("current.png")
        );
        app.cancel_theme_draft(window, cx);
    });
}

#[gpui_kit::test]
fn closed_theme_session_rejects_picker_results_after_reopen(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let dir = tempfile::tempdir().unwrap();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        let path = dir.path().join("draft.yaml");
        let theme = install_editable_theme(cx, &path);
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        let selection = app
            .active_settings_mut()
            .unwrap()
            .theme
            .begin_image_selection(&theme.id);
        app.close_settings(window, cx);
        app.edit_active_theme(
            &theme.id,
            ThemeEdit::Accent,
            rgb(0x123456).into(),
            window,
            cx,
        );
        assert_eq!(presets::by_id(cx, &theme.id).accent, theme.accent);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            presets::to_yaml(&theme)
        );
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        app.apply_theme_image_selection(selection, dir.path().join("closed.png"), window, cx);
        assert!(!app.theme_draft_dirty());
        assert!(presets::by_id(cx, &theme.id).image.is_none());
    });
}

#[gpui_kit::test]
fn replaced_color_controls_cannot_edit_the_current_theme(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let dir = tempfile::tempdir().unwrap();
    let (app, mut vcx) = harness(cx);
    let original = app.update_in(&mut vcx, |app, window, cx| {
        let theme = install_editable_theme(cx, &dir.path().join("draft.yaml"));
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        app.set_preset(&theme.id, window, cx);
        let picker = app.active_settings().unwrap().theme.seed().unwrap()[2]
            .1
            .clone();
        app.rebuild_theme_editor(window, cx);
        picker.update(cx, |_, cx| {
            cx.emit(ColorPickerEvent::Change(Some(rgb(0x123456).into())));
        });
        theme
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, _, cx| {
        assert!(!app.theme_draft_dirty());
        assert_eq!(presets::by_id(cx, &original.id).accent, original.accent);
        let picker = app.active_settings().unwrap().theme.seed().unwrap()[2]
            .1
            .clone();
        picker.update(cx, |_, cx| {
            cx.emit(ColorPickerEvent::Change(Some(rgb(0x654321).into())));
        });
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.theme_draft_dirty());
        assert_eq!(presets::by_id(cx, &original.id).accent, 0x654321);
        app.cancel_theme_draft(window, cx);
    });
}

#[gpui_kit::test]
fn theme_modes_remember_slots_without_changing_fonts_or_language(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        {
            let config = cx.global_mut::<Config>();
            config.theme_follow_system = false;
            config.theme_preset = "dracula".into();
            config.theme_preset_light = "one_light".into();
            config.theme_preset_dark = "dark".into();
        }
        let before = cx.global::<Config>().clone();
        app.set_theme_follow_system(true, window, cx);
        assert!(cx.global::<Config>().theme_follow_system);
        assert_eq!(cx.global::<Config>().theme_preset_dark, "dracula");
        app.set_theme_mode(ThemeMode::Light, window, cx);
        assert!(!cx.global::<Config>().theme_follow_system);
        assert_eq!(cx.global::<Config>().theme_preset, "one_light");
        app.pick_slot_theme(false, "catppuccin_latte", window, cx);
        assert_eq!(cx.global::<Config>().theme_preset, "catppuccin_latte");
        assert_eq!(cx.global::<Config>().theme_preset_light, "catppuccin_latte");
        app.set_theme_mode(ThemeMode::System, window, cx);
        app.set_theme_mode(ThemeMode::Dark, window, cx);
        let config = cx.global::<Config>();
        assert!(!config.theme_follow_system);
        assert_eq!(config.theme_preset, "dracula");
        assert_eq!(config.theme_preset_light, "catppuccin_latte");
        assert_eq!(config.font_family, before.font_family);
        assert_eq!(config.ui_font_family, before.ui_font_family);
        assert_eq!(config.gui_language, before.gui_language);
    });
}

fn sample_ghostty_theme(bg: &str, fg: &str) -> String {
    format!(
        r#"# Sample Ghostty theme
palette = 0=#1e1e2e
palette = 1=#f38ba8
palette = 2=#a6e3a1
palette = 3=#f9e2af
palette = 4=#89b4fa
palette = 5=#f5c2e7
palette = 6=#94e2d5
palette = 7=#bac2de
palette = 8=#242424
palette = 9=#f38ba8
palette = 10=#a6e3a1
palette = 11=#f9e2af
palette = 12=#89b4fa
palette = 13=#f5c2e7
palette = 14=#94e2d5
palette = 15=#a6adc8
background = {bg}
foreground = {fg}
cursor-color = #f5e0dc
selection-background = #585b70
"#
    )
}

fn sample_iterm_theme_xml(bg_r: f32, bg_g: f32, bg_b: f32) -> String {
    let entry = |key: &str, r: f32, g: f32, b: f32| {
        format!(
            "<key>{key}</key><dict>\
             <key>Red Component</key><real>{r}</real>\
             <key>Green Component</key><real>{g}</real>\
             <key>Blue Component</key><real>{b}</real>\
             </dict>"
        )
    };
    let mut body = String::new();
    for i in 0..16 {
        body.push_str(&entry(&format!("Ansi {i} Color"), 0.5, 0.5, 0.5));
    }
    body.push_str(&entry("Background Color", bg_r, bg_g, bg_b));
    body.push_str(&entry("Foreground Color", 0.9, 0.9, 0.9));
    body.push_str(&entry("Cursor Color", 0.2, 0.6, 1.0));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <plist version=\"1.0\"><dict>{body}</dict></plist>"
    )
}

#[gpui_kit::test]
fn import_ghostty_and_itermcolors_themes_with_override_and_palette_cards(cx: &mut TestAppContext) {
    let _lock = Config::lock_config_file();
    lyrel_ui_base::config::pin_test_config_dir();
    let src = tempfile::tempdir().unwrap();
    let ghostty_file = src.path().join("tokyo-night-custom");
    std::fs::write(&ghostty_file, sample_ghostty_theme("#1a1b26", "#202230")).unwrap();
    let iterm_file = src.path().join("obsidian.itermcolors");
    std::fs::write(&iterm_file, sample_iterm_theme_xml(0.08, 0.08, 0.1)).unwrap();

    let (app, mut vcx) = harness(cx);
    let mut cleanup_paths = Vec::new();
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Appearance, window, cx);

        // 1. Auto-classify Ghostty theme (extensionless, low-contrast fg)
        app.set_import_theme_classification(None, cx);
        let imported_ghostty = app
            .import_theme_from_path(&ghostty_file, window, cx)
            .expect("Ghostty theme should import");
        if let Some(p) = &imported_ghostty.path {
            cleanup_paths.push(p.clone());
        }
        assert!(imported_ghostty.dark, "dark bg auto-classifies as Dark");
        assert!(
            presets::all(cx)
                .iter()
                .any(|t| t.id == imported_ghostty.id && t.dark),
            "imported Ghostty theme appears immediately in Dark group"
        );
        // Contrast safeguards rescue the unreadable foreground on the preview
        let snap = SettingsWindow::terminal_preview_snapshot(cx);
        assert_eq!(snap.theme_id, imported_ghostty.id);
        assert!(
            presets::contrast(snap.fg, snap.bg) >= 4.5 - 0.01,
            "low-contrast imported theme foreground must be rescued"
        );
        assert!(
            presets::contrast(snap.dim, snap.bg) >= 4.5 - 0.01,
            "low-contrast imported theme dim text must be rescued"
        );

        // 2. Manual override to Light on a dark .itermcolors theme
        app.set_import_theme_classification(Some(false), cx);
        let imported_iterm = app
            .import_theme_from_path(&iterm_file, window, cx)
            .expect("iTerm2 theme should import");
        if let Some(p) = &imported_iterm.path {
            cleanup_paths.push(p.clone());
        }
        assert!(!imported_iterm.dark, "manual override classifies as Light");
        assert!(
            presets::all(cx)
                .iter()
                .any(|t| t.id == imported_iterm.id && !t.dark),
            "imported iTerm2 theme appears immediately in Light group"
        );

        // 3. Post-import manual classification override via theme editor
        app.set_active_theme_dark(true, window, cx);
        assert!(app.theme_draft_dirty());
        assert!(presets::by_id(cx, &imported_iterm.id).dark);
        assert!(app.save_theme_draft(window, cx));
        presets::load_registry(cx);
        assert!(
            presets::by_id(cx, &imported_iterm.id).dark,
            "saved Light/Dark override persists across registry reload"
        );
    });
    vcx.refresh().unwrap();
    for path in cleanup_paths {
        let _ = std::fs::remove_file(path);
    }
}

#[gpui_kit::test]
fn terminal_live_preview_updates_immediately_as_font_and_cursor_controls_change(
    cx: &mut TestAppContext,
) {
    let _lock = Config::lock_config_file();
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        let initial = SettingsWindow::terminal_preview_snapshot(cx);

        app.commit_font_family("JetBrains Mono".to_string(), cx);
        app.change_font_size(2.0, cx);
        app.commit_font_family_emphasis(true, "JetBrains Mono Bold".to_string(), cx);
        app.change_line_height(0.15, cx);
        app.set_font_ligatures(true, cx);
        app.set_cursor_style(CursorStyle::Bar, cx);
        app.set_cursor_blink(false, cx);

        let updated = SettingsWindow::terminal_preview_snapshot(cx);
        assert_eq!(updated.font_family, "JetBrains Mono");
        assert_eq!(updated.font_size, initial.font_size + 2.0);
        assert_eq!(
            updated.font_family_bold.as_deref(),
            Some("JetBrains Mono Bold")
        );
        assert!((updated.line_height - (initial.line_height + 0.15)).abs() < 0.01);
        assert!(updated.ligatures);
        assert_eq!(updated.cursor_style, CursorStyle::Bar);
        assert!(!updated.cursor_blink);

        app.set_font_ligatures(false, cx);
        app.set_cursor_style(CursorStyle::Underline, cx);
        let toggled = SettingsWindow::terminal_preview_snapshot(cx);
        assert!(!toggled.ligatures);
        assert_eq!(toggled.cursor_style, CursorStyle::Underline);
    });
    vcx.refresh().unwrap();

    // Also render the Terminal settings page with the embedded live preview
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Terminal, window, cx);
    });
    vcx.refresh().unwrap();
}

#[gpui_kit::test]
fn invalid_theme_import_reports_error_without_corrupting_active_theme(cx: &mut TestAppContext) {
    let _lock = Config::lock_config_file();
    lyrel_ui_base::config::pin_test_config_dir();
    let src = tempfile::tempdir().unwrap();
    let broken = src.path().join("broken-theme");
    std::fs::write(&broken, "not a valid theme file").unwrap();

    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Appearance, window, cx);
        let before = crate::ui::theme::effective_preset_id(cx);
        let result = app.import_theme_from_path(&broken, window, cx);
        assert!(result.is_err(), "malformed theme import must fail");
        assert_eq!(
            crate::ui::theme::effective_preset_id(cx),
            before,
            "failed import must not alter active theme"
        );
    });
}
