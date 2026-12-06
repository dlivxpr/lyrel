//! Sandboxed `window.luau` host for `lyrel-app`.
//!
//! Enforces ADR-0011 window-half invariants:
//! - Zero direct file / network / process I/O (`io`, `os`, `lyrel.fs`,
//!   `lyrel.net`, `lyrel.process` are completely absent)
//! - Message-passing RPC only (`lyrel.rpc.call(method, params)`), fail-closed
//!   against `plugin.toml` `capabilities.rpc_methods`
//! - 2 ms per-callback timeout / 4 ms total UI frame budget across all plugins
//! - 16 MiB per-plugin memory cap / 64 MiB global memory cap
//! - `<= 1 KiB` formatter text input cap + pattern-backtracking guards
//! - Individual single-plugin quarantine on error or quota breach
//! - Immediate `cancel_and_unload_all()` wired to `Ctrl+Alt+Shift+Esc`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use mlua::{Error as LuaError, Function, Lua, LuaSerdeExt, RegistryKey, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::manifest::{DiscoveredPlugin, PluginManifest, discover_plugins};
use crate::sandbox::{ExecutionGuard, create_sandboxed_vm, validate_formatter_input};
use crate::{
    WINDOW_CALLBACK_TIMEOUT, WINDOW_FRAME_BUDGET, WINDOW_GLOBAL_MEMORY_BYTES,
    WINDOW_PLUGIN_MEMORY_BYTES,
};

/// Message-passing RPC handler injected by `lyrel-app` for `window.luau`.
pub type WindowRpcHandler =
    Arc<dyn Fn(&str, &str, JsonValue) -> Result<JsonValue, String> + Send + Sync>;

/// Rendered output of a declarative window plugin panel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPanelRender {
    pub plugin_id: String,
    pub title: String,
    pub body: String,
}

/// Lifecycle status of a single window-half plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WindowPluginStatus {
    Active,
    Quarantined { reason: String },
    Unloaded,
}

/// Shared per-UI-frame time budget across ALL window plugins (default 4 ms).
#[derive(Clone, Debug)]
pub struct FrameBudget {
    limit: Duration,
    callback_limit: Duration,
    spent: Duration,
}

impl Default for FrameBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameBudget {
    pub fn new() -> Self {
        Self::with_budgets(WINDOW_FRAME_BUDGET, WINDOW_CALLBACK_TIMEOUT)
    }

    pub fn with_limit(limit: Duration) -> Self {
        Self::with_budgets(limit, WINDOW_CALLBACK_TIMEOUT)
    }

    /// Construct a frame budget with explicit per-frame and per-callback caps.
    ///
    /// Production callers should use [`Self::new`] (`4 ms` frame / `2 ms`
    /// callback per ADR-0011). Integration tests running under heavy parallel
    /// CI load may widen both bounds when testing non-quota behavior.
    pub fn with_budgets(limit: Duration, callback_limit: Duration) -> Self {
        Self {
            limit,
            callback_limit,
            spent: Duration::ZERO,
        }
    }

    pub fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.spent)
    }

    pub fn spent(&self) -> Duration {
        self.spent
    }

    pub fn record_spent(&mut self, elapsed: Duration) {
        self.spent = self.spent.saturating_add(elapsed);
    }

    pub fn effective_callback_budget(&self) -> Option<Duration> {
        let rem = self.remaining();
        if rem.is_zero() {
            None
        } else {
            Some(rem.min(self.callback_limit))
        }
    }
}

struct LoadedWindowPlugin {
    manifest: PluginManifest,
    status: WindowPluginStatus,
    guard: Arc<ExecutionGuard>,
    vm: Option<(Lua, RegistryKey)>,
}

impl LoadedWindowPlugin {
    fn quarantine(&mut self, reason: String) {
        self.guard.cancel();
        self.vm = None;
        self.status = WindowPluginStatus::Quarantined { reason };
    }

    fn unload(&mut self) {
        self.guard.cancel();
        self.vm = None;
        if matches!(self.status, WindowPluginStatus::Active) {
            self.status = WindowPluginStatus::Unloaded;
        }
    }

    fn used_memory(&self) -> usize {
        self.vm
            .as_ref()
            .map(|(lua, _)| lua.used_memory())
            .unwrap_or(0)
    }
}

/// Window-half Luau plugin host owned by `lyrel-app`.
pub struct WindowPluginHost {
    plugins: HashMap<String, LoadedWindowPlugin>,
    rpc_handler: Option<WindowRpcHandler>,
    global_cancel: Arc<AtomicBool>,
    global_memory_cap: usize,
}

impl Default for WindowPluginHost {
    fn default() -> Self {
        Self::new(None)
    }
}

impl WindowPluginHost {
    pub fn new(rpc_handler: Option<WindowRpcHandler>) -> Self {
        Self::with_global_memory_cap(rpc_handler, WINDOW_GLOBAL_MEMORY_BYTES)
    }

    pub fn with_global_memory_cap(
        rpc_handler: Option<WindowRpcHandler>,
        global_memory_cap: usize,
    ) -> Self {
        Self {
            plugins: HashMap::new(),
            rpc_handler,
            global_cancel: Arc::new(AtomicBool::new(false)),
            global_memory_cap,
        }
    }

    /// Discover and load all `window.luau` plugins from `plugins_dir` (skipped
    /// completely when `--safe-mode` is active).
    pub fn load_from_dir(plugins_dir: &Path, rpc_handler: Option<WindowRpcHandler>) -> Self {
        let mut host = Self::new(rpc_handler);
        let (discovered, _errors) = discover_plugins(plugins_dir);
        for plugin in discovered {
            if plugin.window_script.is_some() {
                host.load_plugin(plugin);
            }
        }
        host
    }

    pub fn load_plugin(&mut self, plugin: DiscoveredPlugin) {
        let Some(script_path) = plugin.window_script.clone() else {
            return;
        };
        let plugin_id = plugin.manifest.id.clone();
        let source = match std::fs::read_to_string(&script_path) {
            Ok(src) => src,
            Err(err) => {
                self.insert_quarantined(
                    plugin.manifest,
                    format!("failed to read window script: {err}"),
                );
                return;
            }
        };

        let guard = ExecutionGuard::new(Arc::new(AtomicBool::new(false)));
        let lua = match create_sandboxed_vm(WINDOW_PLUGIN_MEMORY_BYTES, Arc::clone(&guard), true) {
            Ok(lua) => lua,
            Err(err) => {
                self.insert_quarantined(plugin.manifest, format!("failed to create VM: {err}"));
                return;
            }
        };

        if let Err(err) = install_window_api(&lua, &plugin.manifest, self.rpc_handler.clone()) {
            self.insert_quarantined(
                plugin.manifest,
                format!("failed to install window API: {err}"),
            );
            return;
        }

        // Load module under initial 2 ms budget (allow 10 ms for initial module chunk parse/eval).
        guard.arm(Duration::from_millis(10));
        let loaded: Result<RegistryKey> = (|| {
            let val: Value = lua
                .load(&source)
                .set_name(plugin.manifest.window_script_name())
                .eval()
                .map_err(|e| anyhow!("{e}"))?;
            let tbl = match val {
                Value::Table(t) => t,
                _ => bail!("window.luau must return a module table"),
            };
            lua.create_registry_value(tbl).map_err(|e| anyhow!("{e}"))
        })();
        guard.disarm();

        match loaded {
            Ok(key) => {
                self.plugins.insert(
                    plugin_id.clone(),
                    LoadedWindowPlugin {
                        manifest: plugin.manifest,
                        status: WindowPluginStatus::Active,
                        guard,
                        vm: Some((lua, key)),
                    },
                );
                self.enforce_global_memory_cap(&plugin_id);
            }
            Err(err) => {
                self.insert_quarantined(plugin.manifest, err.to_string());
            }
        }
    }

    fn insert_quarantined(&mut self, manifest: PluginManifest, reason: String) {
        let id = manifest.id.clone();
        self.plugins.insert(
            id,
            LoadedWindowPlugin {
                manifest,
                status: WindowPluginStatus::Quarantined { reason },
                guard: ExecutionGuard::new(Arc::new(AtomicBool::new(true))),
                vm: None,
            },
        );
    }

    pub fn status(&self, plugin_id: &str) -> Option<WindowPluginStatus> {
        self.plugins.get(plugin_id).map(|p| p.status.clone())
    }

    pub fn active_count(&self) -> usize {
        self.plugins
            .values()
            .filter(|p| matches!(p.status, WindowPluginStatus::Active))
            .count()
    }

    pub fn total_memory_bytes(&self) -> usize {
        self.plugins.values().map(|p| p.used_memory()).sum()
    }

    pub fn plugin_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.plugins.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Invoke an exported function on `plugin_id` bounded by `min(2 ms, remaining frame budget)`.
    pub fn call_json(
        &mut self,
        plugin_id: &str,
        fn_name: &str,
        arg: JsonValue,
        frame_budget: &mut FrameBudget,
    ) -> Result<JsonValue> {
        if self.global_cancel.load(Ordering::Acquire) {
            bail!("window plugins cancelled by escape hatch");
        }
        let Some(call_budget) = frame_budget.effective_callback_budget() else {
            bail!(
                "UI frame budget exhausted ({:?} / {:?})",
                frame_budget.spent(),
                frame_budget.limit
            );
        };

        let entry = self
            .plugins
            .get_mut(plugin_id)
            .ok_or_else(|| anyhow!("unknown window plugin {plugin_id:?}"))?;
        if !matches!(entry.status, WindowPluginStatus::Active) {
            bail!(
                "window plugin {plugin_id:?} is not active ({:?})",
                entry.status
            );
        }

        let start = Instant::now();
        let result: Result<JsonValue> = {
            let Some((lua, key)) = entry.vm.as_ref() else {
                bail!("window plugin {plugin_id:?} VM unloaded");
            };
            entry.guard.arm(call_budget);
            let res = (|| {
                let tbl: Table = lua.registry_value(key).map_err(|e| anyhow!("{e}"))?;
                let func: Function = tbl
                    .get(fn_name)
                    .map_err(|e| anyhow!("missing function {fn_name:?}: {e}"))?;
                let lua_arg = lua.to_value(&arg).map_err(|e| anyhow!("{e}"))?;
                let ret: Value = func.call(lua_arg).map_err(|e| anyhow!("{e}"))?;
                let json = serde_json::to_value(&ret).map_err(|e| anyhow!("{e}"))?;
                Ok(json)
            })();
            entry.guard.disarm();
            res
        };
        let elapsed = start.elapsed();
        frame_budget.record_spent(elapsed);

        if let Err(ref err) = result {
            if should_quarantine_window_error(err) {
                entry.quarantine(err.to_string());
            }
        } else {
            self.enforce_global_memory_cap(plugin_id);
        }
        result
    }

    /// Invoke `M.render_panel()` on a window plugin that declares `window_panels = true`.
    pub fn render_panel(
        &mut self,
        plugin_id: &str,
        frame_budget: &mut FrameBudget,
    ) -> Result<WindowPanelRender> {
        let allowed = self
            .plugins
            .get(plugin_id)
            .map(|p| p.manifest.capabilities.window_panels)
            .ok_or_else(|| anyhow!("unknown window plugin {plugin_id:?}"))?;
        if !allowed {
            bail!("capability denied: capabilities.window_panels is false in plugin.toml");
        }
        let val = self.call_json(plugin_id, "render_panel", JsonValue::Null, frame_budget)?;
        let title = val
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or(plugin_id)
            .to_owned();
        let body = val
            .get("body")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        Ok(WindowPanelRender {
            plugin_id: plugin_id.to_owned(),
            title,
            body,
        })
    }

    /// Invoke `M.format(text)` enforcing the `<= 1 KiB` text input cap BEFORE
    /// crossing into Luau/C++ builtins.
    pub fn format_text(
        &mut self,
        plugin_id: &str,
        text: &str,
        frame_budget: &mut FrameBudget,
    ) -> Result<String> {
        if let Err(msg) = validate_formatter_input(text) {
            bail!("{msg}");
        }
        let val = self.call_json(
            plugin_id,
            "format",
            JsonValue::String(text.to_owned()),
            frame_budget,
        )?;
        val.as_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| anyhow!("window plugin formatter must return a string"))
    }

    /// Immediately cancel all in-flight window-half tasks and unload every
    /// window VM (wired to `Ctrl+Alt+Shift+Esc` EscapeHatchHook).
    pub fn cancel_and_unload_all(&mut self) {
        self.global_cancel.store(true, Ordering::Release);
        for plugin in self.plugins.values_mut() {
            plugin.unload();
        }
    }

    fn enforce_global_memory_cap(&mut self, offender_id: &str) {
        let total = self.total_memory_bytes();
        if total > self.global_memory_cap {
            if let Some(offender) = self.plugins.get_mut(offender_id) {
                offender.quarantine(format!(
                    "global window plugin memory cap exceeded ({total} > {} bytes)",
                    self.global_memory_cap
                ));
            }
        }
    }
}

fn should_quarantine_window_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_lowercase();
    // Capability denials and pre-flight formatter length rejections return errors
    // cleanly; timeouts, OOM, and backtracking breaches quarantine the plugin.
    msg.contains("quota")
        || msg.contains("timeout")
        || msg.contains("memory")
        || msg.contains("backtracking")
}

fn install_window_api(
    lua: &Lua,
    manifest: &PluginManifest,
    rpc_handler: Option<WindowRpcHandler>,
) -> mlua::Result<()> {
    let lyrel_tbl = lua.create_table()?;
    let rpc_tbl = lua.create_table()?;
    let plugin_id = manifest.id.clone();
    let allowed_methods = manifest.capabilities.rpc_methods.clone();

    let rpc_call = lua.create_function(move |lua, (method, params): (String, Value)| {
        if !allowed_methods.iter().any(|m| m == &method) {
            return Err(LuaError::RuntimeError(format!(
                "capability denied: RPC method {method:?} is not listed in capabilities.rpc_methods"
            )));
        }
        let params_json = serde_json::to_value(&params).unwrap_or(JsonValue::Null);
        let Some(handler) = rpc_handler.as_ref() else {
            return Err(LuaError::RuntimeError(
                "window RPC channel is not connected".to_owned(),
            ));
        };
        let reply = handler(&plugin_id, &method, params_json).map_err(LuaError::RuntimeError)?;
        lua.to_value(&reply)
    })?;

    rpc_tbl.set("call", rpc_call)?;
    lyrel_tbl.set("rpc", rpc_tbl)?;
    // Explicitly no `fs`, `net`, `process` fields on `lyrel` in window-half.
    lua.globals().set("lyrel", lyrel_tbl)?;
    Ok(())
}
