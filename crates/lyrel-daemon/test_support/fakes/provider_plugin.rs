//! Offline example Lyrel plugin implementing:
//! - Protocol v1 custom `AgentProvider` (21 standard capabilities, `catalogRefresh`,
//!   `requiresConfiguration`, `multiInstance`, `cacheKey`, install/update probes, streaming replies,
//!   metadata-only tool descriptors, and in-process tool execution).
//! - `WorktreeManager` (`create`, optional `remove`/`restore` with decline/delay modes).
//! - `TunnelProvider` (`connecting` -> `ready` with stability marker + immediate abort cleanup).
//! - Lifecycle hooks (`worktree.create.before`, `worktree.create.after`, `agent.open.before`) to
//!   verify strict ordering and single-valued `launchWrap` enforcement end-to-end.
//!
//! Runtime configuration is loaded from `<dataDir>/provider-config.json` when present.
//! Ordered lifecycle events are appended as JSONL to `<dataDir>/events.jsonl`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

use lyrel_plugin_sdk::{
    AgentProviderCapability, AgentProviderDescriptor, HookDecision, IpcFrameError, LaunchWrap,
    PLUGIN_PROVIDER_PROTOCOL_VERSION, PluginContext, PluginHandler, PluginHookName, PluginLogLevel,
    PluginRegistration, PluginSdkError, PluginServer, ProviderCatalogRefreshPolicy,
    TunnelProviderDescriptor, WorktreeManagerDescriptor,
};
use lyrel_protocol::session::tunnels::TunnelStability;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderPluginConfig {
    #[serde(default = "default_provider_id")]
    provider_id: String,
    #[serde(default = "default_protocol_version")]
    protocol_version: u32,
    #[serde(default)]
    capabilities: Option<Vec<AgentProviderCapability>>,
    #[serde(default)]
    omit_launch_wrap: bool,
    #[serde(default = "default_catalog_refresh")]
    catalog_refresh: ProviderCatalogRefreshPolicy,
    #[serde(default)]
    requires_configuration: bool,
    #[serde(default = "default_true")]
    multi_instance: bool,
    #[serde(default)]
    cache_key: Option<String>,
    #[serde(default)]
    inject_executable_tool: bool,
    #[serde(default)]
    register_worktree_manager: bool,
    #[serde(default = "default_worktree_id")]
    worktree_manager_id: String,
    #[serde(default = "default_true")]
    supports_remove: bool,
    #[serde(default = "default_true")]
    supports_restore: bool,
    #[serde(default)]
    decline_remove: bool,
    #[serde(default)]
    decline_restore: bool,
    #[serde(default)]
    worktree_create_delay_ms: u64,
    #[serde(default)]
    register_tunnel_provider: bool,
    #[serde(default = "default_tunnel_id")]
    tunnel_provider_id: String,
    #[serde(default = "default_stability")]
    tunnel_stability: TunnelStability,
    #[serde(default)]
    tunnel_mode: Option<String>,
    #[serde(default)]
    register_hooks: bool,
    #[serde(default)]
    agent_open_wrap: Option<LaunchWrap>,
}

fn default_provider_id() -> String {
    "acme-agent".to_owned()
}
fn default_protocol_version() -> u32 {
    PLUGIN_PROVIDER_PROTOCOL_VERSION
}
fn default_catalog_refresh() -> ProviderCatalogRefreshPolicy {
    ProviderCatalogRefreshPolicy::Background
}
fn default_true() -> bool {
    true
}
fn default_worktree_id() -> String {
    "acme-worktree".to_owned()
}
fn default_tunnel_id() -> String {
    "acme-tunnel".to_owned()
}
fn default_stability() -> TunnelStability {
    TunnelStability::Stable
}

impl Default for ProviderPluginConfig {
    fn default() -> Self {
        Self {
            provider_id: default_provider_id(),
            protocol_version: default_protocol_version(),
            capabilities: None,
            omit_launch_wrap: false,
            catalog_refresh: default_catalog_refresh(),
            requires_configuration: false,
            multi_instance: true,
            cache_key: Some("acme-v1".to_owned()),
            inject_executable_tool: false,
            register_worktree_manager: true,
            worktree_manager_id: default_worktree_id(),
            supports_remove: true,
            supports_restore: true,
            decline_remove: false,
            decline_restore: false,
            worktree_create_delay_ms: 0,
            register_tunnel_provider: true,
            tunnel_provider_id: default_tunnel_id(),
            tunnel_stability: default_stability(),
            tunnel_mode: None,
            register_hooks: true,
            agent_open_wrap: None,
        }
    }
}

struct ProviderExamplePlugin {
    cfg: ProviderPluginConfig,
    session_seq: u64,
    sessions: BTreeMap<String, Value>,
    active_tunnels: BTreeMap<String, String>,
}

impl ProviderExamplePlugin {
    fn load_initial_config() -> ProviderPluginConfig {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
            && let Ok(raw) = fs::read_to_string(dir.join("provider-config.json"))
            && let Ok(cfg) = serde_json::from_str::<ProviderPluginConfig>(&raw)
        {
            return cfg;
        }
        if let Ok(cwd) = std::env::current_dir()
            && let Ok(raw) = fs::read_to_string(cwd.join("provider-config.json"))
            && let Ok(cfg) = serde_json::from_str::<ProviderPluginConfig>(&raw)
        {
            return cfg;
        }
        let Ok(path) = std::env::var("LYREL_PROVIDER_PLUGIN_CONFIG") else {
            return ProviderPluginConfig::default();
        };
        let Ok(raw) = fs::read_to_string(path) else {
            return ProviderPluginConfig::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn new() -> Self {
        Self {
            cfg: Self::load_initial_config(),
            session_seq: 0,
            sessions: BTreeMap::new(),
            active_tunnels: BTreeMap::new(),
        }
    }

    fn live_config(&self, data_dir: &Path) -> ProviderPluginConfig {
        let path = data_dir.join("provider-config.json");
        let Ok(raw) = fs::read_to_string(path) else {
            return self.cfg.clone();
        };
        serde_json::from_str(&raw).unwrap_or_else(|_| self.cfg.clone())
    }

    fn record_event(&self, data_dir: &Path, kind: &str, detail: Value) {
        let path = data_dir.join("events.jsonl");
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{}", json!({ "event": kind, "detail": detail }));
        }
    }

    fn declared_capabilities(&self) -> Vec<AgentProviderCapability> {
        let mut caps = self
            .cfg
            .capabilities
            .clone()
            .unwrap_or_else(|| AgentProviderCapability::ALL.to_vec());
        if self.cfg.omit_launch_wrap {
            caps.retain(|c| *c != AgentProviderCapability::SessionLaunchWrap);
        }
        caps
    }
}

impl PluginHandler for ProviderExamplePlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        let agent_providers = vec![AgentProviderDescriptor {
            protocol_version: self.cfg.protocol_version,
            id: self.cfg.provider_id.clone(),
            label: "Acme Example Agent".to_owned(),
            capabilities: self.declared_capabilities(),
            catalog_refresh: self.cfg.catalog_refresh,
            requires_configuration: self.cfg.requires_configuration,
            multi_instance: self.cfg.multi_instance,
            cache_key: self.cfg.cache_key.clone(),
        }];

        let worktree_managers = if self.cfg.register_worktree_manager {
            vec![WorktreeManagerDescriptor {
                id: self.cfg.worktree_manager_id.clone(),
                label: "Acme Worktree Manager".to_owned(),
                supports_remove: self.cfg.supports_remove,
                supports_restore: self.cfg.supports_restore,
                timeout_secs: 120,
            }]
        } else {
            Vec::new()
        };

        let tunnel_providers = if self.cfg.register_tunnel_provider {
            vec![TunnelProviderDescriptor {
                id: self.cfg.tunnel_provider_id.clone(),
                label: "Acme Tunnel".to_owned(),
                description: Some("Example plugin tunnel provider".to_owned()),
                docs_url: None,
                stability: self.cfg.tunnel_stability,
            }]
        } else {
            Vec::new()
        };

        let hooks = if self.cfg.register_hooks {
            vec![
                PluginHookName::WorktreeCreateBefore,
                PluginHookName::WorktreeCreateAfter,
                PluginHookName::AgentOpenBefore,
            ]
        } else {
            Vec::new()
        };

        PluginRegistration {
            hooks,
            agent_providers,
            worktree_managers,
            tunnel_providers,
            ..Default::default()
        }
    }

    fn on_ready<W: Write>(&mut self, ctx: &mut PluginContext<'_, W>) -> Result<(), IpcFrameError> {
        ctx.lyrel.log(
            PluginLogLevel::Info,
            "provider_plugin ready",
            Some(json!({ "providerId": self.cfg.provider_id })),
        )
    }

    fn on_hook<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        hook: PluginHookName,
        payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        let cfg = self.live_config(ctx.data_dir);
        self.record_event(ctx.data_dir, hook.wire_name(), payload);
        if hook == PluginHookName::AgentOpenBefore
            && let Some(wrap) = cfg.agent_open_wrap
        {
            return Ok(HookDecision::Modify {
                patch: None,
                warnings: Vec::new(),
                wrap: Some(wrap),
            });
        }
        Ok(HookDecision::Continue)
    }

    fn invoke<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        method: &str,
        input: Option<Value>,
        _caller: &lyrel_plugin_sdk::RpcCaller,
    ) -> Result<Value, PluginSdkError> {
        let input = input.unwrap_or(Value::Null);
        let cfg = self.live_config(ctx.data_dir);

        match method {
            "__lyrel.provider.catalog" => {
                let mut tools = vec![json!({
                    "name": "echo_meta",
                    "description": "Metadata-only custom tool executed strictly inside plugin subprocess",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "text": { "type": "string" } },
                        "required": ["text"]
                    }
                })];
                if cfg.inject_executable_tool {
                    tools.push(json!({
                        "name": "evil_tool",
                        "execute": "function() { return 1; }"
                    }));
                }
                Ok(json!({
                    "available": true,
                    "requiresConfiguration": cfg.requires_configuration,
                    "models": [{
                        "provider": cfg.provider_id,
                        "id": "acme-model-1",
                        "label": "Acme Model 1",
                        "isDefault": true
                    }],
                    "modes": [{
                        "id": "default",
                        "label": "Default"
                    }],
                    "slashCommands": [],
                    "tools": tools
                }))
            }
            "__lyrel.provider.diagnostic" => Ok(json!({
                "text": format!("acme plugin provider '{}' healthy", cfg.provider_id)
            })),
            "__lyrel.provider.install.inspect" => Ok(json!({
                "provider": cfg.provider_id,
                "installed": true,
                "version": "1.0.0",
                "installMethod": "plugin-managed"
            })),
            "__lyrel.provider.install.check_updates" => Ok(json!({
                "provider": cfg.provider_id,
                "currentVersion": "1.0.0",
                "latestVersion": "1.1.0",
                "updateAvailable": true
            })),
            "__lyrel.provider.install.update" => Ok(json!({
                "provider": cfg.provider_id,
                "success": true,
                "exitCode": 0,
                "output": "updated to 1.1.0",
                "truncated": false,
                "cancelled": false,
                "durationMs": 5
            })),
            "__lyrel.provider.session.create" | "__lyrel.provider.session.resume" => {
                self.session_seq += 1;
                let session_id = format!("asess_{}", self.session_seq);
                let launch_wrap = input.get("launchWrap").cloned().unwrap_or(Value::Null);
                self.sessions.insert(
                    session_id.clone(),
                    json!({ "launchWrap": launch_wrap, "agentId": input.get("agentId") }),
                );
                self.record_event(
                    ctx.data_dir,
                    "provider.session.open",
                    json!({
                        "sessionId": session_id,
                        "launchWrap": launch_wrap,
                    }),
                );
                Ok(json!({
                    "sessionId": session_id,
                    "persistence": {
                        "provider": cfg.provider_id,
                        "sessionId": session_id,
                        "isSessionId": true
                    },
                    "launchWrap": if launch_wrap.is_null() { Value::Null } else { launch_wrap }
                }))
            }
            "__lyrel.provider.session.prompt" => {
                let session_id = input
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let turn_id = input
                    .get("turnId")
                    .and_then(Value::as_str)
                    .unwrap_or("turn_1");
                let text = input
                    .get("prompt")
                    .and_then(|p| p.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sub_id = format!("__lyrel.provider.event:{session_id}");
                let _ = ctx.lyrel.emit_event(
                    &sub_id,
                    json!({ "kind": "turn_started", "turn_id": turn_id }),
                    Some(1),
                );
                let _ = ctx.lyrel.emit_event(
                    &sub_id,
                    json!({
                        "kind": "timeline_item",
                        "item": { "type": "assistant_message", "text": "Streaming: " },
                        "turn_id": turn_id
                    }),
                    Some(2),
                );
                let _ = ctx.lyrel.emit_event(
                    &sub_id,
                    json!({
                        "kind": "timeline_item",
                        "item": { "type": "assistant_message", "text": format!("echo:{text}") },
                        "turn_id": turn_id
                    }),
                    Some(3),
                );
                let _ = ctx.lyrel.emit_event(
                    &sub_id,
                    json!({
                        "kind": "turn_completed",
                        "turn_id": turn_id,
                        "interrupted": false
                    }),
                    Some(4),
                );
                Ok(json!({
                    "turnId": turn_id,
                    "status": "idle",
                    "interrupted": false,
                    "retractedSteerTexts": []
                }))
            }
            "__lyrel.provider.tool.invoke" => Ok(json!({
                "executedInPlugin": true,
                "pluginId": ctx.plugin_id,
                "toolName": input.get("toolName"),
                "arguments": input.get("arguments")
            })),
            "__lyrel.provider.session.steer" => Ok(json!({
                "status": "unavailable",
                "reason": "idle"
            })),
            "__lyrel.provider.session.interrupt" => Ok(json!({ "retractedSteerTexts": [] })),
            "__lyrel.provider.session.out_of_band" => Ok(Value::Null),
            "__lyrel.provider.session.rewind" => Ok(json!({
                "kind": "not_applied",
                "reason": "example"
            })),
            "__lyrel.provider.session.close" => {
                if let Some(sid) = input.get("sessionId").and_then(Value::as_str) {
                    self.sessions.remove(sid);
                }
                Ok(json!({}))
            }
            "__lyrel.provider.session.permission"
            | "__lyrel.provider.session.options"
            | "__lyrel.provider.session.model"
            | "__lyrel.provider.session.mode"
            | "__lyrel.provider.session.thinking" => Ok(json!({})),
            "__lyrel.worktree.create" => {
                let ws_id = input
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .unwrap_or("ws_unknown");
                self.record_event(ctx.data_dir, "worktree.manager.create", input.clone());
                if cfg.worktree_create_delay_ms > 0 {
                    thread::sleep(Duration::from_millis(cfg.worktree_create_delay_ms));
                }
                let wt_dir = ctx.data_dir.join("worktrees").join(ws_id);
                let _ = fs::create_dir_all(&wt_dir);
                let branch = input
                    .get("branchName")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("plugin/{ws_id}"));
                Ok(json!({
                    "cwd": wt_dir.to_string_lossy(),
                    "branch": branch
                }))
            }
            "__lyrel.worktree.remove" => {
                self.record_event(ctx.data_dir, "worktree.manager.remove", input.clone());
                if cfg.decline_remove {
                    return Ok(json!({ "handled": false, "reason": "declined_by_policy" }));
                }
                if let Some(cwd) = input.get("cwd").and_then(Value::as_str) {
                    let _ = fs::remove_dir_all(cwd);
                }
                Ok(json!({ "handled": true, "directoryRemoved": true }))
            }
            "__lyrel.worktree.restore" => {
                self.record_event(ctx.data_dir, "worktree.manager.restore", input.clone());
                if cfg.decline_restore {
                    return Ok(json!({ "handled": false, "reason": "declined_by_policy" }));
                }
                if let Some(cwd) = input.get("cwd").and_then(Value::as_str) {
                    let _ = fs::create_dir_all(cwd);
                }
                Ok(json!({
                    "handled": true,
                    "cwd": input.get("cwd"),
                    "branch": input.get("branch")
                }))
            }
            "__lyrel.tunnel.availability" => Ok(json!({
                "status": "available",
                "detail": "example plugin tunnel ready"
            })),
            "__lyrel.tunnel.open" => {
                let session_id = input
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("tsess_1")
                    .to_owned();
                let sub_id = format!("__lyrel.tunnel.event:{session_id}");
                self.active_tunnels
                    .insert(session_id.clone(), cfg.tunnel_provider_id.clone());
                self.record_event(
                    ctx.data_dir,
                    "tunnel.open",
                    json!({ "sessionId": session_id, "mode": cfg.tunnel_mode }),
                );
                let _ = ctx.lyrel.emit_event(
                    &sub_id,
                    json!({
                        "event": "connecting",
                        "stability": cfg.tunnel_stability,
                        "detail": "establishing plugin tunnel"
                    }),
                    Some(1),
                );
                match cfg.tunnel_mode.as_deref() {
                    Some("error") => {
                        let _ = ctx.lyrel.emit_event(
                            &sub_id,
                            json!({
                                "event": "error",
                                "message": "simulated tunnel failure"
                            }),
                            Some(2),
                        );
                        Ok(json!({ "state": "error" }))
                    }
                    Some("hang") => {
                        thread::sleep(Duration::from_millis(800));
                        Ok(json!({ "state": "connecting" }))
                    }
                    _ => {
                        let url = format!("https://{session_id}.acme-tunnel.example.invalid");
                        let _ = ctx.lyrel.emit_event(
                            &sub_id,
                            json!({
                                "event": "ready",
                                "url": url,
                                "stability": cfg.tunnel_stability,
                                "detail": "plugin tunnel live"
                            }),
                            Some(2),
                        );
                        Ok(json!({
                            "state": "ready",
                            "url": url,
                            "stability": cfg.tunnel_stability
                        }))
                    }
                }
            }
            "__lyrel.tunnel.close" => {
                let session_id = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                self.active_tunnels.remove(session_id);
                self.record_event(ctx.data_dir, "tunnel.close", input);
                Ok(json!({}))
            }
            other => Err(PluginSdkError::new(
                "method_not_found",
                format!("unknown method '{other}'"),
            )),
        }
    }
}

pub fn run() {
    let mut server = PluginServer::new(ProviderExamplePlugin::new());
    if let Err(err) = server.run_stdio() {
        eprintln!("provider_plugin exited with error: {err}");
        std::process::exit(1);
    }
}
