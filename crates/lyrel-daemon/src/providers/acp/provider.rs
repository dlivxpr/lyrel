//! `AcpProvider` discovery, launch, catalog probing, and `ProviderClient` implementation.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::history_import::reduce_acp_initial_replay_items;
use crate::agents::ImportedSessionHistory;
use crate::agents::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentProviderError, AgentSession,
    AgentSessionConfig, AgentSlashCommand, AgentThinkingOption, BinaryFingerprint, BoxFuture,
    CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, ProviderCatalog, ProviderClient,
    ProviderInstallationHooks, resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::omp::merge_session_custom_env_and_args;

use super::ndjson_transport::*;
use super::session::*;
use super::vendor_quirks::*;
use super::vendor_specs::*;

/// Shared pure-Rust ACP provider implementation backing core ACP providers, vendor-specialized
/// providers, built-in former plugin providers, and **Custom command providers** (`extends: "acp"`).
pub struct AcpProvider {
    pub(super) spec: AcpProviderSpec,
    pub(super) ledger: Option<Arc<ManagedProcessLedger>>,
}

impl AcpProvider {
    pub fn new(spec: AcpProviderSpec, ledger: Option<Arc<ManagedProcessLedger>>) -> Self {
        Self { spec, ledger }
    }

    pub fn spec(&self) -> &AcpProviderSpec {
        &self.spec
    }

    /// Returns true if an opt-in provider has been configured (or if it doesn't require config).
    pub fn is_configured(&self) -> bool {
        !self.spec.requires_configuration || self.spec.configured
    }

    fn effective_env(&self, credentials_dir: Option<&str>) -> BTreeMap<String, String> {
        let mut env = self.spec.env.clone();
        if let (Some(key), Some(dir)) = (
            self.spec.credentials_dir_env.as_deref(),
            credentials_dir.filter(|s| !s.trim().is_empty()),
        ) {
            env.insert(key.to_owned(), dir.to_owned());
        }
        env
    }

    fn is_binary_present(&self) -> bool {
        self.is_configured() && resolve_binary_on_path(&self.spec.command).is_some()
    }

    async fn fetch_catalog_inner(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderCatalog, AgentProviderError> {
        if !self.is_configured() {
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: false,
                capabilities: self.spec.default_capabilities.clone(),
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            });
        }

        // Workspace-only catalogs (e.g. Hoplite) MUST NOT probe globally without a workspace cwd.
        let workspace_cwd = cwd.map(str::trim).filter(|s| !s.is_empty());
        if self.spec.workspace_only_catalog && workspace_cwd.is_none() {
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: self.is_binary_present(),
                capabilities: self.spec.default_capabilities.clone(),
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            });
        }

        if !self.is_binary_present() {
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: false,
                capabilities: self.spec.default_capabilities.clone(),
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            });
        }

        let spawn_cwd = workspace_cwd.filter(|p| std::path::Path::new(p).is_dir());
        let (incoming_tx, mut incoming_rx) = mpsc::unbounded_channel();
        let transport = NdjsonRpcTransport::spawn(
            &self.spec.provider_id,
            "acp-probe",
            &self.spec.command,
            &self.spec.args,
            spawn_cwd,
            &self.spec.env,
            self.spec.launch_wrap.as_ref(),
            self.ledger.clone(),
            self.spec.max_line_bytes,
            incoming_tx,
        )
        .await?;

        let commands_store: Arc<Mutex<Vec<AgentSlashCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let commands_notify = Arc::new(Notify::new());
        let config_options_store: Arc<Mutex<Vec<AcpConfigOption>>> =
            Arc::new(Mutex::new(Vec::new()));
        let extra_notif = self.spec.extra_commands_notification.clone();
        let cmds_task = Arc::clone(&commands_store);
        let notify_task = Arc::clone(&commands_notify);
        let cfg_task = Arc::clone(&config_options_store);
        let pump_handle = tokio::spawn(async move {
            while let Some(msg) = incoming_rx.recv().await {
                match msg {
                    IncomingRpcMessage::Notification { method, params } => {
                        if method == "session/update" {
                            let update = params.get("update").unwrap_or(&params);
                            let kind = update
                                .get("sessionUpdate")
                                .or_else(|| update.get("type"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            match kind {
                                "available_commands_update" => {
                                    if let Some(arr) = update.get("availableCommands") {
                                        let parsed = parse_slash_commands(arr);
                                        *cmds_task.lock().unwrap_or_else(|e| e.into_inner()) =
                                            parsed;
                                        notify_task.notify_waiters();
                                    }
                                }
                                "config_option_update" => {
                                    if let Some(arr) = update.get("configOptions") {
                                        let parsed = parse_config_options(arr);
                                        *cfg_task.lock().unwrap_or_else(|e| e.into_inner()) =
                                            parsed;
                                    }
                                }
                                _ => {}
                            }
                        } else if extra_notif.as_deref() == Some(method.as_str()) {
                            let raw_cmds = params.get("commands").unwrap_or(&params);
                            let parsed = parse_slash_commands(raw_cmds);
                            *cmds_task.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
                            notify_task.notify_waiters();
                        }
                    }
                    IncomingRpcMessage::Closed => break,
                    IncomingRpcMessage::Request { .. }
                    | IncomingRpcMessage::LineOverflow { .. } => {}
                }
            }
        });

        let result = self
            .run_discovery(
                &transport,
                workspace_cwd,
                &commands_store,
                &commands_notify,
                &config_options_store,
                cancel,
            )
            .await;

        transport.close().await;
        pump_handle.abort();
        result
    }

    async fn run_discovery(
        &self,
        transport: &Arc<NdjsonRpcTransport>,
        workspace_cwd: Option<&str>,
        commands_store: &Arc<Mutex<Vec<AgentSlashCommand>>>,
        commands_notify: &Arc<Notify>,
        config_options_store: &Arc<Mutex<Vec<AcpConfigOption>>>,
        cancel: CancellationToken,
    ) -> Result<ProviderCatalog, AgentProviderError> {
        let mut client_caps = json!({
            "terminal": true,
            "fs": {
                "readTextFile": false,
                "writeTextFile": false
            }
        });
        if let Some(ref meta) = self.spec.client_capability_meta {
            client_caps["_meta"] = meta.clone();
        }
        let init_res = transport
            .request(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    "clientCapabilities": client_caps,
                    "clientInfo": {
                        "name": "lyrel-daemon",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                Some(self.spec.request_timeout),
                cancel.clone(),
            )
            .await?;

        if let Some(min_ver) = self.spec.min_version {
            check_acp_agent_min_version(&self.spec.provider_id, &init_res, min_ver)?;
        }

        let capabilities = merge_agent_capabilities(&self.spec.default_capabilities, &init_res);

        // Cursor specialization: call cursor/list_available_models without calling session/new!
        if self.spec.model_discovery_mode == AcpModelDiscoveryMode::CursorListAvailableModels {
            let resp = transport
                .request(
                    "cursor/list_available_models",
                    json!({}),
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await?;
            let models = parse_models_from_cursor_response(&self.spec.provider_id, &resp);
            let modes = self.decorate_modes(parse_modes_from_value(&resp));
            if let Some(wait) = self.spec.initial_commands_wait {
                wait_for_initial_commands(commands_store, commands_notify, wait, &cancel).await;
            }
            let slash_commands = commands_store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: true,
                capabilities,
                models,
                modes,
                slash_commands,
                controls: Vec::new(),
            });
        }

        let probe_cwd = workspace_cwd.unwrap_or(".");
        let session_resp = transport
            .request(
                "session/new",
                json!({
                    "cwd": probe_cwd,
                    "mcpServers": [],
                }),
                Some(self.spec.request_timeout),
                cancel.clone(),
            )
            .await?;

        let probe_session_id = session_resp
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let initial_config_options = session_resp
            .get("configOptions")
            .map(parse_config_options)
            .unwrap_or_default();
        if !initial_config_options.is_empty() {
            *config_options_store
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = initial_config_options.clone();
        }

        let mut models = parse_models_from_session(
            &self.spec.provider_id,
            &session_resp,
            &initial_config_options,
        );
        let modes = self.decorate_modes(parse_modes_from_session(
            &session_resp,
            &initial_config_options,
        ));

        // Probe per-model thinking levels (Kimi and Antigravity).
        if (self.spec.model_discovery_mode == AcpModelDiscoveryMode::KimiProbeThoughtLevels
            || self.spec.per_model_thinking_options)
            && !probe_session_id.is_empty()
        {
            let model_cfg_id = initial_config_options
                .iter()
                .find(|o| o.is_model())
                .map(|o| o.id.as_str())
                .unwrap_or("model")
                .to_owned();
            for model in &mut models {
                let set_res = if initial_config_options.iter().any(|o| o.is_model()) {
                    transport
                        .request(
                            "session/set_config_option",
                            json!({
                                "sessionId": probe_session_id,
                                "configId": model_cfg_id,
                                "value": model.id,
                            }),
                            Some(self.spec.request_timeout),
                            cancel.clone(),
                        )
                        .await
                } else {
                    transport
                        .request(
                            "session/set_model",
                            json!({
                                "sessionId": probe_session_id,
                                "modelId": model.id,
                            }),
                            Some(self.spec.request_timeout),
                            cancel.clone(),
                        )
                        .await
                };
                let opts = match set_res {
                    Ok(resp) => {
                        let parsed = resp
                            .get("configOptions")
                            .map(parse_config_options)
                            .unwrap_or_else(|| {
                                config_options_store
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone()
                            });
                        if !parsed.is_empty() {
                            *config_options_store
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = parsed.clone();
                        }
                        parsed
                    }
                    Err(_) => config_options_store
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone(),
                };
                if let Some(thought) = opts.iter().find(|o| o.is_thought_level()) {
                    model.default_thinking_option_id = thought.current_value.clone();
                    model.thinking_options = thought
                        .options
                        .iter()
                        .map(|opt| AgentThinkingOption {
                            id: opt.value.clone(),
                            label: opt.name.clone(),
                            is_default: thought
                                .current_value
                                .as_deref()
                                .map(|cur| cur == opt.value),
                        })
                        .collect();
                }
            }
        }

        // Trae specialization (and any spec declaring initial_commands_wait): wait up to the
        // configured duration for initial slash commands notification.
        if let Some(wait) = self.spec.initial_commands_wait {
            wait_for_initial_commands(commands_store, commands_notify, wait, &cancel).await;
        }

        let slash_commands = commands_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        Ok(ProviderCatalog {
            provider: self.spec.provider_id.clone(),
            available: true,
            capabilities,
            models,
            modes,
            slash_commands,
            controls: Vec::new(),
        })
    }

    async fn open_session(
        &self,
        resume_handle: Option<AgentPersistenceHandle>,
        config: AgentSessionConfig,
    ) -> Result<Arc<AcpSession>, AgentProviderError> {
        if !self.is_configured() {
            return Err(AgentProviderError::Unavailable(format!(
                "{} requires explicit configuration before use",
                self.spec.provider_id
            )));
        }
        if !self.is_binary_present() {
            return Err(AgentProviderError::Unavailable(format!(
                "{} binary '{}' not found on PATH",
                self.spec.provider_id, self.spec.command
            )));
        }

        let mut env = self.effective_env(config.credentials_dir.as_deref());
        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        env.extend(custom_env);
        let mut spawn_args = self.spec.args.clone();
        spawn_args.extend(custom_args);
        let launch_wrap = config
            .launch_wrap
            .as_ref()
            .or(self.spec.launch_wrap.as_ref());
        let (incoming_tx, mut incoming_rx) = mpsc::unbounded_channel();
        let transport = NdjsonRpcTransport::spawn(
            &self.spec.provider_id,
            "acp",
            &self.spec.command,
            &spawn_args,
            Some(&config.cwd),
            &env,
            launch_wrap,
            self.ledger.clone(),
            self.spec.max_line_bytes,
            incoming_tx,
        )
        .await?;

        let cancel = CancellationToken::new();
        let mut client_caps = json!({
            "terminal": true,
            "fs": {
                "readTextFile": false,
                "writeTextFile": false
            }
        });
        if let Some(ref meta) = self.spec.client_capability_meta {
            client_caps["_meta"] = meta.clone();
        }
        let init_res = match transport
            .request(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    "clientCapabilities": client_caps,
                    "clientInfo": {
                        "name": "lyrel-daemon",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                Some(self.spec.request_timeout),
                cancel.clone(),
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                transport.close().await;
                return Err(err);
            }
        };

        if let Some(min_ver) = self.spec.min_version
            && let Err(err) =
                check_acp_agent_min_version(&self.spec.provider_id, &init_res, min_ver)
        {
            transport.close().await;
            return Err(err);
        }

        let caps = merge_agent_capabilities(&self.spec.default_capabilities, &init_res);
        let agent_caps = init_res.get("agentCapabilities").unwrap_or(&Value::Null);
        let supports_load = agent_caps
            .get("loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let supports_resume = agent_caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));

        let mcp_servers = build_acp_mcp_servers(&config);
        let append_system_prompt = config
            .open_patch
            .as_ref()
            .and_then(|p| p.append_system_prompt.clone())
            .or_else(|| {
                config
                    .provider_options
                    .get("systemPrompt")
                    .or_else(|| config.provider_options.get("system_prompt"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .filter(|s| !s.trim().is_empty());
        let supports_antigravity_append = self.spec.inject_antigravity_system_prompt_meta
            && init_res
                .get("_meta")
                .and_then(|m| m.get("antigravity"))
                .and_then(|a| a.get("systemPrompt"))
                .and_then(|s| s.get("append"))
                .and_then(Value::as_bool)
                .unwrap_or(self.spec.inject_antigravity_system_prompt_meta);
        let session_meta =
            if supports_antigravity_append && let Some(ref prompt) = append_system_prompt {
                Some(json!({
                    "antigravity": {
                        "systemPrompt": {
                            "append": prompt,
                        }
                    }
                }))
            } else {
                None
            };

        let (session_id, open_resp, open_method) = if let Some(handle) = resume_handle {
            let sid = handle.session_id.clone();
            let method = if supports_resume {
                "session/resume"
            } else if supports_load {
                "session/load"
            } else {
                transport.close().await;
                return Err(AgentProviderError::Unsupported {
                    provider: self.spec.provider_id.clone(),
                    message: "ACP agent advertises neither session/resume nor loadSession"
                        .to_owned(),
                });
            };
            let mut open_params = json!({
                "sessionId": sid,
                "cwd": config.cwd,
                "mcpServers": mcp_servers,
            });
            if method == "session/load"
                && let Some(ref meta) = session_meta
            {
                open_params["_meta"] = meta.clone();
            }
            let resp = match transport
                .request(
                    method,
                    open_params,
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    transport.close().await;
                    return Err(err);
                }
            };
            let returned_sid = resp
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or(&sid)
                .to_owned();
            (returned_sid, resp, method)
        } else {
            let mut new_params = json!({
                "cwd": config.cwd,
                "mcpServers": mcp_servers,
            });
            if let Some(ref meta) = session_meta {
                new_params["_meta"] = meta.clone();
            }
            let resp = match transport
                .request(
                    "session/new",
                    new_params,
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    transport.close().await;
                    return Err(err);
                }
            };
            let sid = resp
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("acp_{}", Uuid::new_v4().simple()));
            (sid, resp, "session/new")
        };

        let initial_config_options = open_resp
            .get("configOptions")
            .map(parse_config_options)
            .unwrap_or_default();
        let known_model_ids: Vec<String> =
            parse_models_from_session(&self.spec.provider_id, &open_resp, &initial_config_options)
                .into_iter()
                .map(|m| m.id)
                .collect();
        let initial_model = config.model.clone().or_else(|| {
            open_resp
                .get("models")
                .and_then(|m| m.get("currentModelId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    initial_config_options
                        .iter()
                        .find(|o| o.is_model())
                        .and_then(|o| o.current_value.clone())
                })
        });
        let initial_mode = config.mode.clone().or_else(|| {
            open_resp
                .get("modes")
                .and_then(|m| m.get("currentModeId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    initial_config_options
                        .iter()
                        .find(|o| o.is_mode())
                        .and_then(|o| o.current_value.clone())
                })
        });

        let mut buffered_replay = Vec::new();
        if open_method == "session/load" || open_method == "session/resume" {
            while let Ok(msg) = incoming_rx.try_recv() {
                buffered_replay.push(msg);
            }
        }

        let session = AcpSession::new(
            self.spec.clone(),
            session_id,
            open_method.to_owned(),
            config,
            caps,
            transport,
            initial_config_options,
            known_model_ids,
            initial_model,
            initial_mode,
            buffered_replay,
            incoming_rx,
        );

        // Copilot specialization: explicitly select the initial model even if it equals default.
        if self.spec.select_initial_model_explicitly
            && let Some(model_id) = session.current_model()
        {
            let _ = session.set_model(model_id).await;
        } else if let Some(ref requested_model) = session.config.model {
            let _ = session.set_model(requested_model.clone()).await;
        }

        if let Some(ref requested_mode) = session.config.mode {
            let _ = session.set_mode(requested_mode.clone()).await;
        }

        if let Some(ref thinking) = session.config.thinking {
            let _ = session.set_thinking(Some(thinking.clone())).await;
        }

        if !session.config.provider_options.is_empty() {
            let _ = session
                .apply_options(session.config.provider_options.clone())
                .await;
        }

        Ok(session)
    }
}

impl ProviderClient for AcpProvider {
    fn provider_id(&self) -> &str {
        &self.spec.provider_id
    }

    fn label(&self) -> &str {
        &self.spec.display_name
    }

    fn description(&self) -> &str {
        &self.spec.description
    }

    fn docs_url(&self) -> Option<&str> {
        self.spec.docs_url.as_deref()
    }

    fn default_mode_id(&self) -> Option<&str> {
        self.spec.default_mode_id.as_deref()
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            if !self.is_binary_present() {
                return Ok(Vec::new());
            }
            let spawn_cwd = cwd_filter
                .as_deref()
                .filter(|p| std::path::Path::new(p).is_dir());
            let (incoming_tx, _incoming_rx) = mpsc::unbounded_channel();
            let transport = match NdjsonRpcTransport::spawn(
                &self.spec.provider_id,
                "acp-list",
                &self.spec.command,
                &self.spec.args,
                spawn_cwd,
                &self.spec.env,
                self.spec.launch_wrap.as_ref(),
                self.ledger.clone(),
                self.spec.max_line_bytes,
                incoming_tx,
            )
            .await
            {
                Ok(t) => t,
                Err(_) => return Ok(Vec::new()),
            };
            let cancel = CancellationToken::new();
            let init_res = transport
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": ACP_PROTOCOL_VERSION,
                        "clientCapabilities": { "terminal": false, "fs": { "readTextFile": false, "writeTextFile": false } },
                        "clientInfo": { "name": "lyrel-daemon", "version": env!("CARGO_PKG_VERSION") }
                    }),
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await;
            let mut out = Vec::new();
            if let Ok(init) = init_res {
                let supports_list = init
                    .get("agentCapabilities")
                    .and_then(|a| a.get("sessionCapabilities"))
                    .and_then(|s| s.get("list"))
                    .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
                if supports_list {
                    let params = match cwd_filter.as_deref() {
                        Some(c) if !c.trim().is_empty() => json!({ "cwd": c }),
                        _ => json!({}),
                    };
                    if let Ok(resp) = transport
                        .request(
                            "session/list",
                            params,
                            Some(self.spec.request_timeout),
                            cancel,
                        )
                        .await
                        && let Some(items) = resp.get("sessions").and_then(Value::as_array)
                    {
                        for item in items {
                            let Some(sid) = item
                                .get("sessionId")
                                .or_else(|| item.get("id"))
                                .and_then(Value::as_str)
                            else {
                                continue;
                            };
                            let item_cwd = item
                                .get("cwd")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let title = item
                                .get("title")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let last_activity_at = item
                                .get("updatedAt")
                                .or_else(|| item.get("lastActivityAt"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            if let Some(ref q) = query_filter
                                && !q.is_empty()
                            {
                                let hay = format!(
                                    "{sid} {} {item_cwd}",
                                    title.as_deref().unwrap_or_default()
                                )
                                .to_ascii_lowercase();
                                if !hay.contains(q) {
                                    continue;
                                }
                            }
                            out.push(ImportableProviderSession {
                                provider_handle_id: sid.to_owned(),
                                cwd: item_cwd,
                                title,
                                first_prompt_preview: None,
                                last_prompt_preview: None,
                                last_activity_at,
                            });
                            if limit > 0 && out.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
            transport.close().await;
            Ok(out)
        })
    }

    fn reduce_initial_replay_items(&self, raw_items: &[Value]) -> ImportedSessionHistory {
        reduce_acp_initial_replay_items(raw_items)
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        self.spec.default_capabilities.clone()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        self.spec.catalog_refresh
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        let path = resolve_binary_on_path(&self.spec.command)?;
        stat_binary_fingerprint(&path)
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.spec.launch_wrap.clone()
    }

    fn parent_provider_id(&self) -> Option<&str> {
        self.spec.parent_provider_id.as_deref()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        if self.spec.is_custom_command {
            return None;
        }
        Some(Arc::new(CliProviderInstallationHooks {
            provider: self.spec.provider_id.clone(),
            binary: self.spec.command.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let configured = self.is_configured();
        let command = self.spec.command.clone();
        let min_version = self.spec.min_version;
        Box::pin(async move {
            if !configured {
                return false;
            }
            let Some(path) = resolve_binary_on_path(&command) else {
                return false;
            };
            let Some(min_ver) = min_version else {
                return true;
            };
            check_cached_binary_min_version(&path, min_ver).await
        })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move { self.fetch_catalog_inner(cwd_owned.as_deref(), cancel).await })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let id = self.spec.provider_id.clone();
        let cmd = self.spec.command.clone();
        let configured = self.is_configured();
        let present = resolve_binary_on_path(&cmd);
        let refresh = self.spec.catalog_refresh;
        let workspace_only = self.spec.workspace_only_catalog;
        let custom = self.spec.is_custom_command;
        Box::pin(async move {
            let ssh_note = if self.spec.ssh_auth_hint && is_ssh_session() {
                " sshHint=Antigravity auth in SSH sessions requires signing in via a local browser or forwarded auth"
            } else {
                ""
            };
            format!(
                "provider={id} transport=acp command={cmd} configured={configured} \
                 binary={} refresh={refresh:?} workspaceOnlyCatalog={workspace_only} \
                 customCommand={custom}{ssh_note}",
                present
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<missing>".to_owned())
            )
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move {
            let sess = self.open_session(None, config).await?;
            Ok(sess as Arc<dyn AgentSession>)
        })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move {
            let sess = self.open_session(Some(handle), config).await?;
            Ok(sess as Arc<dyn AgentSession>)
        })
    }
}

// ── Live ACP Session ─────────────────────────────────────────────────────────
