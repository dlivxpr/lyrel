use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::ui::settings::sections::editor::LspServerOverrideScope;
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

struct MockRemoteLspHost {
    inner: lyrel_core::host::SharedHost,
    id: HostId,
    executables: std::collections::HashMap<String, std::path::PathBuf>,
    probed: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl MockRemoteLspHost {
    fn new(
        id: HostId,
        executables: std::collections::HashMap<String, std::path::PathBuf>,
        probed: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) -> lyrel_core::host::SharedHost {
        std::sync::Arc::new(Self {
            inner: lyrel_core::host::local::LocalHost::new(),
            id,
            executables,
            probed,
        })
    }
}

impl lyrel_core::host::Host for MockRemoteLspHost {
    fn id(&self) -> HostId {
        self.id
    }
    fn separator(&self) -> char {
        '/'
    }
    fn is_absolute(&self, p: &std::path::Path) -> bool {
        p.to_string_lossy().starts_with('/')
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn read_dir(
        &self,
        p: &std::path::Path,
        root: Option<&std::path::Path>,
    ) -> std::io::Result<Vec<lyrel_core::host::Entry>> {
        self.inner.read_dir(p, root)
    }
    fn stat(&self, p: &std::path::Path) -> std::io::Result<lyrel_core::host::Meta> {
        self.inner.stat(p)
    }
    fn read_file(&self, p: &std::path::Path, max: u64) -> std::io::Result<Vec<u8>> {
        self.inner.read_file(p, max)
    }
    fn canonicalize(&self, p: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        self.inner.canonicalize(p)
    }
    fn search(
        &self,
        roots: &[std::path::PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        hidden: bool,
    ) -> std::io::Result<Vec<lyrel_core::host::SearchHit>> {
        self.inner.search(roots, query, limit, max_dirs, hidden)
    }
    fn search_content(
        &self,
        roots: &[std::path::PathBuf],
        query: &lyrel_core::host::ContentQuery,
        limits: &lyrel_core::host::ContentLimits,
    ) -> std::io::Result<lyrel_core::host::ContentResults> {
        self.inner.search_content(roots, query, limits)
    }
    fn write_file(
        &self,
        p: &std::path::Path,
        bytes: &[u8],
    ) -> std::io::Result<lyrel_core::host::Meta> {
        self.inner.write_file(p, bytes)
    }
    fn create_file_new(&self, p: &std::path::Path) -> std::io::Result<()> {
        self.inner.create_file_new(p)
    }
    fn create_dir(&self, p: &std::path::Path, recursive: bool) -> std::io::Result<()> {
        self.inner.create_dir(p, recursive)
    }
    fn rename(&self, from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        self.inner.rename(from, to)
    }
    fn remove(&self, p: &std::path::Path, recursive: bool) -> std::io::Result<()> {
        self.inner.remove(p, recursive)
    }
    fn repo_root(&self, p: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
        self.inner.repo_root(p)
    }
    fn git(&self, p: &std::path::Path, args: &[&str]) -> std::io::Result<lyrel_core::host::Output> {
        self.inner.git(p, args)
    }
    fn shells(&self) -> std::io::Result<lyrel_core::core::shells::ShellInventory> {
        self.inner.shells()
    }
    fn watch(&self, p: &[std::path::PathBuf]) -> std::io::Result<lyrel_core::host::WatchSub> {
        self.inner.watch(p)
    }
    fn supports_lsp_process(&self) -> bool {
        true
    }
    fn resolve_executable(&self, program: &str) -> std::io::Result<Option<std::path::PathBuf>> {
        self.probed.lock().unwrap().push(program.to_string());
        Ok(self.executables.get(program).cloned())
    }
}

fn pump_until_editor(
    vcx: &mut gpui_kit::VisualTestContext,
    mut cond: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        if cond(vcx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for editor settings condition"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn editor_settings_selecting_remote_host_probes_resolve_executable_independently_of_local_path(
    cx: &mut TestAppContext,
) {
    use lyrel_ui_base::host_registry::HostRegistry;

    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    let remote_id = HostId(88);
    let probed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let remote_host = MockRemoteLspHost::new(
        remote_id,
        std::collections::HashMap::from([(
            "rust-analyzer".to_string(),
            std::path::PathBuf::from("/remote/bin/rust-analyzer"),
        )]),
        probed.clone(),
    );

    app.update_in(&mut vcx, |app, window, cx| {
        HostRegistry::insert(cx, remote_host.clone());
        app.open_settings_section(SettingsSection::Editor, window, cx);
        app.select_editor_lsp_host(remote_id, cx);
    });

    pump_until_editor(&mut vcx, |vcx| {
        app.read_with(vcx, |app, _| {
            app.active_settings()
                .is_some_and(|s| s.editor.binary_status.contains_key("rust-analyzer"))
        })
    });

    app.read_with(&vcx, |app, _| {
        let editor = &app.active_settings().unwrap().editor;
        assert_eq!(editor.host, remote_id);
        assert_eq!(editor.binary_status.get("rust-analyzer"), Some(&true));
        assert_eq!(editor.binary_status.get("pyright-langserver"), Some(&false));
    });
    assert!(
        probed.lock().unwrap().iter().any(|p| p == "rust-analyzer"),
        "expected remote Host::resolve_executable to be probed for rust-analyzer"
    );

    vcx.simulate_resize(size(px(800.), px(640.)));
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn editor_settings_dialog_saves_local_remote_and_per_host_overrides(cx: &mut TestAppContext) {
    use lyrel_core::core::config::lsp_host_key;
    use lyrel_ui_base::host_registry::HostRegistry;

    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx) = harness(cx);
    let remote_id = HostId(88);
    let probed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let remote_host = MockRemoteLspHost::new(
        remote_id,
        std::collections::HashMap::from([(
            "/opt/rust/bin/rust-analyzer".to_string(),
            std::path::PathBuf::from("/opt/rust/bin/rust-analyzer"),
        )]),
        probed.clone(),
    );

    app.update_in(&mut vcx, |app, window, cx| {
        HostRegistry::insert(cx, remote_host.clone());
        app.open_settings_section(SettingsSection::Editor, window, cx);
        app.open_edit_lsp_server_dialog("rust-analyzer", window, cx);

        // Configure a local-only Windows override.
        assert!(app.set_editor_server_dialog_scope(LspServerOverrideScope::Local, window, cx));
        {
            let dlg = app
                .active_settings()
                .unwrap()
                .editor
                .server_dialog
                .as_ref()
                .unwrap();
            let cmd_in = dlg.command_input.clone();
            let args_in = dlg.args_input.clone();
            let env_in = dlg.env_input.clone();
            cmd_in.update(cx, |s, cx| {
                s.set_value(r"C:\tools\rust-analyzer.exe", window, cx)
            });
            args_in.update(cx, |s, cx| s.set_value("--local-flag", window, cx));
            env_in.update(cx, |s, cx| s.set_value("LOCAL_ENV=1", window, cx));
        }

        // In the same dialog session, switch to Remote scope and configure a Linux remote override.
        assert!(app.set_editor_server_dialog_scope(LspServerOverrideScope::Remote, window, cx));
        {
            let dlg = app
                .active_settings()
                .unwrap()
                .editor
                .server_dialog
                .as_ref()
                .unwrap();
            let cmd_in = dlg.command_input.clone();
            let args_in = dlg.args_input.clone();
            let env_in = dlg.env_input.clone();
            cmd_in.update(cx, |s, cx| {
                s.set_value("/opt/rust/bin/rust-analyzer", window, cx)
            });
            args_in.update(cx, |s, cx| s.set_value("--remote-flag", window, cx));
            env_in.update(cx, |s, cx| s.set_value("REMOTE_ENV=2", window, cx));
        }

        assert!(app.save_editor_server_dialog(window, cx));

        let ra = cx
            .global::<Config>()
            .lsp_servers
            .get("rust-analyzer")
            .expect("rust-analyzer overrides should be saved");
        assert_eq!(
            ra.effective_command(HostId::LOCAL),
            Some(r"C:\tools\rust-analyzer.exe")
        );
        assert_eq!(
            ra.effective_command(remote_id),
            Some("/opt/rust/bin/rust-analyzer")
        );
        assert_eq!(
            ra.effective_env(HostId::LOCAL)
                .get("LOCAL_ENV")
                .map(String::as_str),
            Some("1")
        );
        assert!(!ra.effective_env(remote_id).contains_key("LOCAL_ENV"));
        assert_eq!(
            ra.effective_env(remote_id)
                .get("REMOTE_ENV")
                .map(String::as_str),
            Some("2")
        );

        // Selecting the remote host probes the remote override binary, not the local Windows path.
        app.select_editor_lsp_host(remote_id, cx);
    });

    pump_until_editor(&mut vcx, |vcx| {
        app.read_with(vcx, |app, _| {
            app.active_settings().is_some_and(|s| {
                s.editor
                    .binary_status
                    .contains_key("/opt/rust/bin/rust-analyzer")
            })
        })
    });

    app.read_with(&vcx, |app, _| {
        let editor = &app.active_settings().unwrap().editor;
        assert_eq!(
            editor.binary_status.get("/opt/rust/bin/rust-analyzer"),
            Some(&true)
        );
    });
    assert!(
        !probed
            .lock()
            .unwrap()
            .iter()
            .any(|p| p == r"C:\tools\rust-analyzer.exe"),
        "local Windows command must not be probed on the remote host"
    );

    // Editing while the remote host is selected allows configuring a per-host override.
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_edit_lsp_server_dialog("rust-analyzer", window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .editor
                .server_dialog
                .as_ref()
                .unwrap()
                .scope,
            LspServerOverrideScope::Remote
        );
        assert!(app.set_editor_server_dialog_scope(
            LspServerOverrideScope::Host {
                host_id: remote_id,
                label: "Remote machine".to_string(),
            },
            window,
            cx,
        ));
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
            cmd_in.update(cx, |s, cx| {
                s.set_value("/srv/box88/rust-analyzer", window, cx)
            });
        }
        assert!(app.save_editor_server_dialog(window, cx));

        let ra = &cx.global::<Config>().lsp_servers["rust-analyzer"];
        assert_eq!(
            ra.hosts
                .get(&lsp_host_key(remote_id))
                .and_then(|ov| ov.command.as_deref()),
            Some("/srv/box88/rust-analyzer")
        );
        assert_eq!(
            ra.effective_command(remote_id),
            Some("/srv/box88/rust-analyzer")
        );
    });
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn editor_settings_initializes_host_from_settings_context_initial_host(cx: &mut TestAppContext) {
    use crate::core::keychain::InMemoryCredentialStore;
    use crate::ui::settings_window::SettingsContext;
    use gpui_kit::{AppContext as _, VisualTestContext, point};
    use lyrel_insights::usage::accounts::SecretVault;
    use lyrel_ui_base::host_registry::HostRegistry;

    lyrel_ui_base::config::pin_test_config_dir();
    cx.executor().allow_parking();
    let remote_id = HostId(91);
    let probed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let remote_host = MockRemoteLspHost::new(
        remote_id,
        std::collections::HashMap::from([(
            "rust-analyzer".to_string(),
            std::path::PathBuf::from("/remote/bin/rust-analyzer"),
        )]),
        probed.clone(),
    );
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        lyrel_workbench_editor::code_editor::drawio_document::test_support::mark_automated(cx);
        cx.set_global(lyrel_ui_base::config::Config::default());
        cx.set_global(lyrel_ui_base::presentation::SystemAppearance { dark: false });
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::theme::apply_theme(None, cx);
        HostRegistry::insert(cx, lyrel_core::host::local::shared());
        HostRegistry::insert(cx, remote_host.clone());
        crate::ui::keymap::init(cx);
        crate::ui::windows::WindowRegistry::init(cx);
        crate::ui::notification_history::install_source_resolver(cx);
        crate::ui::scm_snapshot::install_scm_snapshot_source(cx);
    });
    let credentials = std::sync::Arc::new(InMemoryCredentialStore::new());
    let usage_vault: std::sync::Arc<dyn SecretVault> = credentials.clone();
    let window = cx.add_window(|window, cx| {
        let context = SettingsContext {
            owner: window.window_handle(),
            initial_host: remote_id,
            shells: Rc::new(|_| Vec::new()),
            live_profiles: Rc::new(|_| std::collections::HashSet::new()),
            session_sources: Rc::new(|_, _| Vec::new()),
            live_sessions: Rc::new(|_| Vec::new()),
            session_scan: Rc::new(|_, _| None),
            credentials: credentials.clone(),
            usage_vault: usage_vault.clone(),
        };
        let location = (SettingsSection::Editor, point(px(0.), px(0.)));
        let view = cx.new(|cx| SettingsWindow::new(context, location, window, cx));
        gpui_kit::component::Root::new(view, window, cx)
    });
    let app = window
        .update(cx, |root, _, _| {
            root.view()
                .clone()
                .downcast::<SettingsWindow>()
                .expect("settings window")
        })
        .unwrap();
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    pump_until_editor(&mut vcx, |vcx| {
        app.read_with(vcx, |app, _| {
            app.active_settings()
                .is_some_and(|s| s.editor.binary_status.contains_key("rust-analyzer"))
        })
    });
    app.read_with(&vcx, |app, _| {
        let editor = &app.active_settings().unwrap().editor;
        assert_eq!(editor.host, remote_id);
        assert_eq!(editor.binary_status.get("rust-analyzer"), Some(&true));
    });
}
