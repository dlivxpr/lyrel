//! Desktop (`lyrel-app`) Window-half Luau plugin runtime (`window.luau`),
//! `--safe-mode` bypass, `Ctrl+Alt+Shift+Esc` `EscapeHatchHook` teardown, and
//! auto-generated read-only `~/.config/lyrel/runtime-api/`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui_kit::{App, Global};
use lyrel_luau::manifest::PLUGINS_DIR_NAME;
use lyrel_luau::window::{
    FrameBudget, WindowPanelRender, WindowPluginHost, WindowPluginStatus, WindowRpcHandler,
};
use serde_json::{Value, json};

use crate::ui::shell_layout::ShellLayoutRuntime;

/// Process-wide window-half Luau plugin runtime stored as a GPUI Global.
pub struct WindowPluginRuntime {
    host: Arc<Mutex<WindowPluginHost>>,
}

impl Global for WindowPluginRuntime {}

impl WindowPluginRuntime {
    /// Install into GPUI `App` after `ShellLayoutRuntime::install`.
    ///
    /// - Always regenerates read-only `<config_dir>/runtime-api/` without
    ///   touching user files.
    /// - Skips loading `<config_dir>/plugins/` completely when `--safe-mode` is
    ///   active.
    /// - Registers an `EscapeHatchHook` on `ShellLayoutRuntime` so pressing
    ///   `Ctrl+Alt+Shift+Esc` immediately cancels all in-flight window-half
    ///   tasks and unloads every window VM.
    pub fn install(cx: &mut App) {
        let (config_dir, allow_plugins) = if cx.has_global::<ShellLayoutRuntime>() {
            let rt = cx.global::<ShellLayoutRuntime>();
            (rt.config_dir().to_path_buf(), rt.allow_user_plugins())
        } else {
            let dir = lyrel_core::core::config::config_dir_path()
                .unwrap_or_else(|| PathBuf::from("."));
            (dir, true)
        };

        let rpc: WindowRpcHandler = Arc::new(|plugin_id, method, params| {
            Ok(json!({
                "ok": true,
                "plugin": plugin_id,
                "method": method,
                "params": params,
            }))
        });

        Self::install_with_options(cx, config_dir, allow_plugins, Some(rpc));
    }

    pub fn install_with_options(
        cx: &mut App,
        config_dir: PathBuf,
        allow_plugins: bool,
        rpc: Option<WindowRpcHandler>,
    ) {
        if let Err(err) = lyrel_wire::runtime_api::write_runtime_api_dir(&config_dir) {
            log::warn!(
                "failed to auto-generate runtime-api in {}: {err}",
                config_dir.display()
            );
        }

        let host = if allow_plugins {
            let plugins_dir = config_dir.join(PLUGINS_DIR_NAME);
            if plugins_dir.is_dir() {
                WindowPluginHost::load_from_dir(&plugins_dir, rpc)
            } else {
                WindowPluginHost::new(rpc)
            }
        } else {
            WindowPluginHost::new(rpc)
        };

        let shared = Arc::new(Mutex::new(host));
        if cx.has_global::<ShellLayoutRuntime>() {
            let teardown_host = Arc::clone(&shared);
            cx.global_mut::<ShellLayoutRuntime>()
                .register_escape_hook(Arc::new(move |_trigger| {
                    if let Ok(mut guard) = teardown_host.lock() {
                        guard.cancel_and_unload_all();
                    }
                }));
        }
        cx.set_global(Self { host: shared });
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn active_count(&self) -> usize {
        self.host.lock().unwrap().active_count()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn status(&self, plugin_id: &str) -> Option<WindowPluginStatus> {
        self.host.lock().unwrap().status(plugin_id)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn render_panel(
        &self,
        plugin_id: &str,
        budget: &mut FrameBudget,
    ) -> anyhow::Result<WindowPanelRender> {
        self.host.lock().unwrap().render_panel(plugin_id, budget)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn call_json(
        &self,
        plugin_id: &str,
        fn_name: &str,
        arg: Value,
        budget: &mut FrameBudget,
    ) -> anyhow::Result<Value> {
        self.host
            .lock()
            .unwrap()
            .call_json(plugin_id, fn_name, arg, budget)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use gpui_kit::TestAppContext;
    use lyrel_luau::window::{FrameBudget, WindowPluginStatus, WindowRpcHandler};
    use serde_json::{Value, json};

    use super::WindowPluginRuntime;
    use crate::ui::shell_layout::ShellLayoutRuntime;

    fn write_demo_window_plugin(config_dir: &std::path::Path) {
        let pdir = config_dir.join("plugins").join("ui-badge");
        fs::create_dir_all(&pdir).unwrap();
        fs::write(
            pdir.join("plugin.toml"),
            r#"
id = "ui-badge"
name = "UI Badge"
version = "1.0.0"
api_version = 1

[capabilities]
window_panels = true
rpc_methods = ["shell.info"]
"#,
        )
        .unwrap();
        fs::write(
            pdir.join("window.luau"),
            r#"--!strict
local M = {}
function M.render_panel(): { title: string, body: string }
    local info = lyrel.rpc.call("shell.info", {})
    return { title = "UI Badge", body = "layout=" .. tostring(info.layout) }
end
return M
"#,
        )
        .unwrap();
    }

    #[gpui_kit::test]
    fn window_plugins_load_render_via_rpc_generate_runtime_api_and_unload_on_escape_hatch(
        cx: &mut TestAppContext,
    ) {
        let cfg = tempfile::tempdir().unwrap();
        let user_config = cfg.path().join("config.json");
        fs::write(&user_config, "{\"theme\": \"dark\"}").unwrap();
        write_demo_window_plugin(cfg.path());

        let rpc: WindowRpcHandler = Arc::new(|_plugin, method, _params| {
            assert_eq!(method, "shell.info");
            Ok(json!({ "layout": "default" }))
        });

        cx.update(|cx| {
            ShellLayoutRuntime::install_for_dir(cx, cfg.path().to_path_buf(), false);
            WindowPluginRuntime::install_with_options(
                cx,
                cfg.path().to_path_buf(),
                true,
                Some(rpc),
            );

            // Auto-generated read-only runtime-api/ exists without mutating user config.
            let api_dir = cfg.path().join("runtime-api");
            for name in ["methods.openrpc.json", "layout.schema.json", "plugin.d.luau"] {
                let p = api_dir.join(name);
                assert!(p.is_file(), "expected {}", p.display());
                assert!(fs::metadata(&p).unwrap().permissions().readonly());
            }
            assert_eq!(
                fs::read_to_string(&user_config).unwrap(),
                "{\"theme\": \"dark\"}"
            );

            // Window plugin is active and renders via RPC.
            let rt = cx.global::<WindowPluginRuntime>();
            assert_eq!(rt.active_count(), 1);
            let mut budget = FrameBudget::new();
            let panel = rt
                .render_panel("ui-badge", &mut budget)
                .expect("panel renders");
            assert_eq!(panel.title, "UI Badge");
            assert_eq!(panel.body, "layout=default");

            // Trigger Ctrl+Alt+Shift+Esc escape hatch -> hook immediately unloads all window VMs!
            cx.global_mut::<ShellLayoutRuntime>().trigger_escape_hatch();
            let rt = cx.global::<WindowPluginRuntime>();
            assert_eq!(rt.active_count(), 0);
            assert_eq!(rt.status("ui-badge"), Some(WindowPluginStatus::Unloaded));

            // Subsequent calls fail because VM is unloaded.
            let mut budget2 = FrameBudget::new();
            assert!(
                rt.call_json("ui-badge", "render_panel", Value::Null, &mut budget2)
                    .is_err()
            );
        });
    }

    #[gpui_kit::test]
    fn safe_mode_skips_loading_user_window_plugins(cx: &mut TestAppContext) {
        let cfg = tempfile::tempdir().unwrap();
        write_demo_window_plugin(cfg.path());

        cx.update(|cx| {
            ShellLayoutRuntime::install_for_dir(cx, cfg.path().to_path_buf(), true);
            let allow = cx.global::<ShellLayoutRuntime>().allow_user_plugins();
            assert!(!allow, "--safe-mode must disable user plugins");
            WindowPluginRuntime::install_with_options(
                cx,
                cfg.path().to_path_buf(),
                allow,
                None,
            );
            let rt = cx.global::<WindowPluginRuntime>();
            assert_eq!(rt.active_count(), 0);
            assert_eq!(rt.status("ui-badge"), None);
        });
    }
}
