//! Desktop (`lyrel-app`) Window-half Luau plugin runtime (`window.luau`),
//! `--safe-mode` bypass, `Ctrl+Alt+Shift+Esc` `EscapeHatchHook` teardown, and
//! auto-generated read-only `~/.config/lyrel/runtime-api/`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::{App, Global};
use lyrel_luau::manifest::PLUGINS_DIR_NAME;
use lyrel_luau::window::{
    FrameBudget, WindowPanelRender, WindowPluginHost, WindowPluginStatus, WindowRpcHandler,
};
use lyrel_wire::layout::ShellLayout;
use serde_json::{Value, json};

use crate::ui::shell_layout::ShellLayoutRuntime;

/// Live shell state snapshot exposed to read-only `window.luau` RPC queries.
#[derive(Clone, Debug)]
pub struct ShellRpcSnapshot {
    pub active_layout: ShellLayout,
    pub safe_mode: bool,
}

impl Default for ShellRpcSnapshot {
    fn default() -> Self {
        Self {
            active_layout: ShellLayout::builtin_default(),
            safe_mode: false,
        }
    }
}

/// Rendered state of a declared `plugin:<plugin_id>:<panel_id>` layout slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginSlotContent {
    Rendered(WindowPanelRender),
    Quarantined(String),
    Unavailable(String),
}

/// Process-wide window-half Luau plugin runtime stored as a GPUI Global.
pub struct WindowPluginRuntime {
    host: Arc<Mutex<WindowPluginHost>>,
    shell_snapshot: Arc<Mutex<ShellRpcSnapshot>>,
}

impl Global for WindowPluginRuntime {}

/// Build the real message-passing RPC handler for `window.luau` plugins.
///
/// Serves safe read-only runtime/shell queries (`api.list`, `api.describe`,
/// `layout.get`, `shell.status`) from `lyrel_wire::methods` and
/// `ShellLayoutRuntime`, rejecting unknown or unauthorized methods fail-closed.
pub fn build_window_rpc_handler(snapshot: Arc<Mutex<ShellRpcSnapshot>>) -> WindowRpcHandler {
    Arc::new(move |_plugin_id, method, params| match method {
        "api.list" => {
            static API_LIST_CACHE: OnceLock<Value> = OnceLock::new();
            let cached = API_LIST_CACHE.get_or_init(|| {
                let catalog = lyrel_wire::methods::ApiCatalog {
                    protocol_version: lyrel_wire::push::VERSION,
                    capabilities: lyrel_wire::methods::default_capabilities(),
                    methods: lyrel_wire::methods::list(),
                };
                serde_json::to_value(catalog).expect("ApiCatalog serializes to JSON")
            });
            Ok(cached.clone())
        }
        "api.describe" => {
            let target = params
                .get("method")
                .and_then(Value::as_str)
                .ok_or_else(|| "api.describe requires params.method string".to_owned())?;
            let desc = lyrel_wire::methods::describe(target)
                .ok_or_else(|| format!("unknown runtime method '{target}'"))?;
            serde_json::to_value(desc).map_err(|err| err.to_string())
        }
        "layout.get" => {
            let snap = snapshot.lock().unwrap().clone();
            serde_json::to_value(snap.active_layout).map_err(|err| err.to_string())
        }
        "shell.status" => {
            let snap = snapshot.lock().unwrap().clone();
            Ok(json!({
                "layout": snap.active_layout.name,
                "safe_mode": snap.safe_mode,
                "protocol_version": lyrel_wire::push::VERSION,
            }))
        }
        other => Err(format!(
            "unauthorized or unknown window RPC method '{other}'"
        )),
    })
}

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
        let (config_dir, allow_plugins, initial_snap) = if cx.has_global::<ShellLayoutRuntime>() {
            let rt = cx.global::<ShellLayoutRuntime>();
            (
                rt.config_dir().to_path_buf(),
                rt.allow_user_plugins(),
                ShellRpcSnapshot {
                    active_layout: rt.active_layout().clone(),
                    safe_mode: rt.is_safe_mode(),
                },
            )
        } else {
            let dir = lyrel_foundation::core::config::config_dir_path()
                .unwrap_or_else(|| PathBuf::from("."));
            (dir, true, ShellRpcSnapshot::default())
        };

        let snapshot = Arc::new(Mutex::new(initial_snap));
        let rpc = build_window_rpc_handler(Arc::clone(&snapshot));
        Self::install_with_snapshot(cx, config_dir, allow_plugins, Some(rpc), snapshot);
    }

    #[cfg(test)]
    pub fn install_with_options(
        cx: &mut App,
        config_dir: PathBuf,
        allow_plugins: bool,
        rpc: Option<WindowRpcHandler>,
    ) {
        let initial_snap = if cx.has_global::<ShellLayoutRuntime>() {
            let rt = cx.global::<ShellLayoutRuntime>();
            ShellRpcSnapshot {
                active_layout: rt.active_layout().clone(),
                safe_mode: rt.is_safe_mode(),
            }
        } else {
            ShellRpcSnapshot::default()
        };
        let snapshot = Arc::new(Mutex::new(initial_snap));
        let rpc = rpc.or_else(|| Some(build_window_rpc_handler(Arc::clone(&snapshot))));
        Self::install_with_snapshot(cx, config_dir, allow_plugins, rpc, snapshot);
    }

    fn install_with_snapshot(
        cx: &mut App,
        config_dir: PathBuf,
        allow_plugins: bool,
        rpc: Option<WindowRpcHandler>,
        shell_snapshot: Arc<Mutex<ShellRpcSnapshot>>,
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
        cx.set_global(Self {
            host: shared,
            shell_snapshot,
        });
    }

    /// Keep the read-only shell RPC snapshot synchronized with `ShellLayoutRuntime`.
    pub fn sync_shell_snapshot(&self, layout: &ShellLayout, safe_mode: bool) {
        if let Ok(mut guard) = self.shell_snapshot.lock() {
            guard.active_layout = layout.clone();
            guard.safe_mode = safe_mode;
        }
    }

    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.host.lock().unwrap().active_count()
    }

    pub fn status(&self, plugin_id: &str) -> Option<WindowPluginStatus> {
        self.host.lock().unwrap().status(plugin_id)
    }

    pub fn render_panel(
        &self,
        plugin_id: &str,
        _panel_id: &str,
        budget: &mut FrameBudget,
    ) -> anyhow::Result<WindowPanelRender> {
        self.host.lock().unwrap().render_panel(plugin_id, budget)
    }

    /// Resolve a declared `plugin:<plugin_id>:<panel_id>` layout slot for rendering,
    /// returning a clear quarantined or unavailable notice when the plugin cannot render.
    pub fn render_slot_content(
        &self,
        plugin_id: &str,
        panel_id: &str,
        budget: &mut FrameBudget,
    ) -> PluginSlotContent {
        match self.status(plugin_id) {
            Some(WindowPluginStatus::Quarantined { reason }) => {
                return PluginSlotContent::Quarantined(reason);
            }
            Some(WindowPluginStatus::Unloaded) => {
                return PluginSlotContent::Unavailable("unloaded".to_owned());
            }
            None => {
                return PluginSlotContent::Unavailable("not loaded".to_owned());
            }
            Some(WindowPluginStatus::Active) => {}
        }
        match self.render_panel(plugin_id, panel_id, budget) {
            Ok(panel) => PluginSlotContent::Rendered(panel),
            Err(err) => match self.status(plugin_id) {
                Some(WindowPluginStatus::Quarantined { reason }) => {
                    PluginSlotContent::Quarantined(reason)
                }
                _ => PluginSlotContent::Unavailable(err.to_string()),
            },
        }
    }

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

    /// Route an interactive `Plugin` Block TSP button event through `window.luau`
    /// (`on_block_event`) within the 2 ms per-callback / 4 ms per-frame zero-I/O budget.
    pub fn handle_block_event(
        &self,
        plugin_id: &str,
        event: Value,
        budget: &mut FrameBudget,
    ) -> anyhow::Result<Value> {
        self.call_json(plugin_id, "on_block_event", event, budget)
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
            for name in [
                "methods.openrpc.json",
                "layout.schema.json",
                "plugin.d.luau",
            ] {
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
            let mut budget = FrameBudget::with_budgets(
                std::time::Duration::from_millis(500),
                std::time::Duration::from_millis(250),
            );
            let panel = rt
                .render_panel("ui-badge", "main", &mut budget)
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
    fn real_window_rpc_serves_shell_and_api_queries_and_mounts_in_declared_slot(
        cx: &mut TestAppContext,
    ) {
        let cfg = tempfile::tempdir().unwrap();
        let pdir = cfg.path().join("plugins").join("status-panel");
        fs::create_dir_all(&pdir).unwrap();
        fs::write(
            pdir.join("plugin.toml"),
            r#"
id = "status-panel"
name = "Status Panel"
version = "1.0.0"
api_version = 1

[capabilities]
window_panels = true
rpc_methods = ["shell.status", "api.list", "api.describe", "layout.get", "secret.admin"]
"#,
        )
        .unwrap();
        fs::write(
            pdir.join("window.luau"),
            r#"--!strict
local M = {}
function M.render_panel(): { title: string, body: string }
    local st = lyrel.rpc.call("shell.status", {})
    local api = lyrel.rpc.call("api.list", {})
    local desc = lyrel.rpc.call("api.describe", { method = "workspace.list" })
    local layout = lyrel.rpc.call("layout.get", {})
    local denied_ok = pcall(function()
        lyrel.rpc.call("secret.admin", {})
    end)
    return {
        title = "Shell " .. tostring(st.layout),
        body = "proto=" .. tostring(api.protocol_version)
            .. ",desc=" .. tostring(desc.name)
            .. ",layout=" .. tostring(layout.name)
            .. ",denied=" .. tostring(not denied_ok),
    }
end
return M
"#,
        )
        .unwrap();

        cx.update(|cx| {
            ShellLayoutRuntime::install_for_dir(cx, cfg.path().to_path_buf(), false);
            WindowPluginRuntime::install(cx);

            let rt = cx.global::<WindowPluginRuntime>();
            let mut budget = FrameBudget::with_budgets(
                std::time::Duration::from_millis(500),
                std::time::Duration::from_millis(250),
            );
            match rt.render_slot_content("status-panel", "sidebar-status", &mut budget) {
                super::PluginSlotContent::Rendered(panel) => {
                    assert_eq!(panel.title, "Shell default");
                    assert!(
                        panel
                            .body
                            .contains(&format!("proto={}", lyrel_wire::push::VERSION)),
                        "expected real protocol_version={}, got: {}",
                        lyrel_wire::push::VERSION,
                        panel.body
                    );
                    assert!(
                        panel.body.contains("desc=workspace.list"),
                        "expected real api.describe result, got: {}",
                        panel.body
                    );
                    assert!(
                        panel.body.contains("layout=default"),
                        "expected real layout.get result, got: {}",
                        panel.body
                    );
                    assert!(
                        panel.body.contains("denied=true"),
                        "unknown RPC method must be rejected fail-closed, got: {}",
                        panel.body
                    );
                }
                other => panic!("expected rendered panel, got {other:?}"),
            }

            // Missing plugin renders an explicit unavailable notice.
            let mut budget2 = FrameBudget::new();
            assert!(matches!(
                rt.render_slot_content("missing-plugin", "card", &mut budget2),
                super::PluginSlotContent::Unavailable(_)
            ));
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
            WindowPluginRuntime::install_with_options(cx, cfg.path().to_path_buf(), allow, None);
            let rt = cx.global::<WindowPluginRuntime>();
            assert_eq!(rt.active_count(), 0);
            assert_eq!(rt.status("ui-badge"), None);
        });
    }
}
