use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::ui::settings::test_window::harness;
use gpui_kit::{TestAppContext, size};
use lyrel_core::core::config::{LspActivationMode, SemanticTokensMode};

#[gpui_kit::test]
fn editor_settings_persists_all_five_groups_and_resets_individually(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Editor, window, cx);
        app.set_editor_soft_wrap(true, cx);
        app.set_editor_git_gutter(false, cx);
        app.set_editor_auto_save(true, cx);
        app.set_editor_format_on_save(true, cx);
        app.set_editor_semantic_tokens(SemanticTokensMode::Off, cx);
        app.set_editor_diff_syntax_highlight(false, cx);
        app.set_lsp_local_mode(LspActivationMode::Auto, cx);
        app.set_lsp_remote_mode(LspActivationMode::Off, cx);
        app.set_lsp_idle_shutdown_secs(Some(300), cx);

        let cfg = cx.global::<Config>();
        assert!(cfg.editor_soft_wrap);
        assert!(!cfg.editor_git_gutter);
        assert!(cfg.editor_auto_save);
        assert!(cfg.editor_format_on_save);
        assert_eq!(cfg.editor_semantic_tokens, SemanticTokensMode::Off);
        assert!(!cfg.editor_diff_syntax_highlight);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::Off);
        assert_eq!(cfg.lsp_idle_shutdown_secs, Some(300));

        // Resetting one key leaves the rest intact.
        app.reset_settings_value(L10nKey::SettingsEditorAutoSave, window, cx);
        assert!(!cx.global::<Config>().editor_auto_save);
        assert!(cx.global::<Config>().editor_format_on_save);
    });
    vcx.simulate_resize(size(px(800.), px(640.)));
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn editor_settings_per_language_selectors_update_primary_additional_and_formatter(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Editor, window, cx);
        app.set_lsp_language_primary("python", Some("basedpyright".to_string()), cx);
        app.toggle_lsp_language_additional("python", "ruff", cx);
        app.set_lsp_language_formatter("python", Some("ruff".to_string()), cx);

        let py = cx
            .global::<Config>()
            .lsp_languages
            .get("python")
            .expect("python override should exist");
        assert_eq!(py.primary.as_deref(), Some("basedpyright"));
        assert_eq!(py.additional, vec!["ruff".to_string()]);
        assert_eq!(py.formatter.as_deref(), Some("ruff"));

        // Toggling ruff again removes it; clearing primary & formatter removes the empty entry.
        app.toggle_lsp_language_additional("python", "ruff", cx);
        app.set_lsp_language_primary("python", Some("pyright".to_string()), cx);
        app.set_lsp_language_formatter("python", None, cx);
        assert!(!cx.global::<Config>().lsp_languages.contains_key("python"));
    });
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn editor_settings_custom_server_dialog_validates_adds_edits_and_deletes(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Editor, window, cx);
        app.open_add_lsp_server_dialog(window, cx);

        // Missing server ID is rejected with an inline error.
        assert!(!app.save_editor_server_dialog(window, cx));
        assert!(
            app.active_settings()
                .unwrap()
                .editor
                .server_dialog
                .as_ref()
                .unwrap()
                .error
                .is_some()
        );

        // Populate valid custom server fields and save.
        {
            let dlg = app
                .active_settings()
                .unwrap()
                .editor
                .server_dialog
                .as_ref()
                .unwrap();
            let id_in = dlg.id_input.clone();
            let langs_in = dlg.languages_input.clone();
            let cmd_in = dlg.command_input.clone();
            let args_in = dlg.args_input.clone();
            let env_in = dlg.env_input.clone();
            let settings_in = dlg.settings_input.clone();
            id_in.update(cx, |s, cx| s.set_value("custom-zig", window, cx));
            langs_in.update(cx, |s, cx| s.set_value("zig", window, cx));
            cmd_in.update(cx, |s, cx| s.set_value("my-zls", window, cx));
            args_in.update(cx, |s, cx| s.set_value("--stdio", window, cx));
            env_in.update(cx, |s, cx| s.set_value("ZLS_LOG=debug", window, cx));
            settings_in.update(cx, |s, cx| {
                s.set_value(r#"{"enable_autofix":true}"#, window, cx)
            });
        }
        assert!(app.save_editor_server_dialog(window, cx));
        assert!(
            app.active_settings()
                .unwrap()
                .editor
                .server_dialog
                .is_none()
        );

        let saved = cx
            .global::<Config>()
            .lsp_servers
            .get("custom-zig")
            .expect("custom-zig should be persisted");
        assert!(saved.enabled);
        assert_eq!(saved.languages, vec!["zig".to_string()]);
        assert_eq!(saved.command.as_deref(), Some("my-zls"));
        assert_eq!(saved.args, Some(vec!["--stdio".to_string()]));
        assert_eq!(saved.env.get("ZLS_LOG").map(String::as_str), Some("debug"));
        assert_eq!(
            saved.settings,
            Some(serde_json::json!({"enable_autofix": true}))
        );

        // Disable, then edit, then delete.
        app.set_lsp_server_enabled("custom-zig", false, cx);
        assert!(!cx.global::<Config>().lsp_servers["custom-zig"].enabled);

        app.open_edit_lsp_server_dialog("custom-zig", window, cx);
        {
            let cmd_in = app
                .active_settings()
                .unwrap()
                .editor
                .server_dialog
                .as_ref()
                .unwrap()
                .command_input
                .clone();
            cmd_in.update(cx, |s, cx| s.set_value("my-zls-v2", window, cx));
        }
        assert!(app.save_editor_server_dialog(window, cx));
        assert_eq!(
            cx.global::<Config>().lsp_servers["custom-zig"]
                .command
                .as_deref(),
            Some("my-zls-v2")
        );

        app.delete_custom_lsp_server("custom-zig", cx);
        assert!(!cx.global::<Config>().lsp_servers.contains_key("custom-zig"));
    });
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn editor_settings_open_config_json_emits_open_file_event(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    let opened: Rc<RefCell<Option<std::path::PathBuf>>> = Rc::new(RefCell::new(None));
    let opened_cb = opened.clone();
    app.update_in(&mut vcx, |app, window, cx| {
        cx.subscribe(&cx.entity(), move |_this, _emitter, event, _cx| {
            if let SettingsEvent::OpenFile(_host, path) = event {
                *opened_cb.borrow_mut() = Some(path.clone());
            }
        })
        .detach();
        app.open_settings_section(SettingsSection::Editor, window, cx);
        app.open_editor_config_json(window, cx);
    });
    vcx.run_until_parked();
    let path = opened
        .borrow()
        .clone()
        .expect("OpenFile event should be emitted for config.json");
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("config.json")
    );
}
