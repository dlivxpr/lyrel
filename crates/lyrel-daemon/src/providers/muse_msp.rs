//! Pure-Rust **Muse Code** MSP (Muse Server Protocol) JSON-RPC 2.0 adapter (`muse serve`).
//!
//! Guarantees:
//! - Zero Node.js and `shell: false` on every platform.
//! - Schema fingerprint verification on initialization (`code: "muse_schema_mismatch"` on drift).
//! - Time-ordered UUIDv7 `commandId` attached to every mutating MSP command.
//! - `sessionMcp` injection scoped to the session (never mutates global MCP configuration).
//! - Multi-stage approval support preserving ordered options verbatim (**multiple `allow`
//!   options MUST NEVER auto-approve**).
//! - Subagent event projection into [`AgentStreamEvent::SubagentTimelineItem`].
//! - `session.list` support and immediate [`ManagedProcessLedger`] registration.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, BinaryFingerprint, BoxFuture,
    CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, OutOfBandCommandResult,
    PermissionRequest, PermissionResponse, ProviderCatalog, ProviderClient,
    ProviderInstallationHooks, RewindResult, RewindScope, SteerOptions, SteerResult,
    resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::acp::{
    AcpPermissionDecision, DEFAULT_ACP_MAX_LINE_BYTES, DEFAULT_ACP_REQUEST_TIMEOUT,
    IncomingRpcMessage, NdjsonRpcTransport, evaluate_acp_permission, parse_permission_options,
};
use crate::providers::omp::merge_session_custom_env_and_args;

/// Canonical provider identifier for **Muse Code**.
pub const MUSE_CODE_PROVIDER_ID: &str = "muse-code";

/// Default pinned MSP schema fingerprint verified during handshake.
pub const DEFAULT_MUSE_SCHEMA_FINGERPRINT: &str = "msp-v1-sha256:0000000000000000";

/// Configuration for [`MuseMspProvider`].
#[derive(Debug, Clone)]
pub struct MuseMspConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub expected_schema_fingerprint: Option<String>,
    pub credentials_dir_env: Option<String>,
    pub max_line_bytes: usize,
    pub request_timeout: Duration,
    pub catalog_refresh: CatalogRefreshPolicy,
    pub launch_wrap: Option<LaunchWrap>,
}

impl Default for MuseMspConfig {
    fn default() -> Self {
        Self {
            command: "muse".to_owned(),
            args: vec!["serve".to_owned()],
            env: BTreeMap::new(),
            expected_schema_fingerprint: None,
            credentials_dir_env: None,
            max_line_bytes: DEFAULT_ACP_MAX_LINE_BYTES,
            request_timeout: DEFAULT_ACP_REQUEST_TIMEOUT,
            catalog_refresh: CatalogRefreshPolicy::OnDemand,
            launch_wrap: None,
        }
    }
}

/// Summary row returned by MSP `session.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MuseSessionSummary {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

fn new_command_id() -> String {
    Uuid::now_v7().to_string()
}

fn muse_capabilities() -> AgentCapabilityFlags {
    AgentCapabilityFlags {
        supports_streaming: true,
        supports_session_persistence: true,
        supports_session_listing: true,
        supports_dynamic_modes: true,
        supports_mcp_servers: true,
        supports_reasoning_stream: true,
        supports_tool_invocations: true,
        supports_rewind_conversation: false,
        supports_rewind_files: false,
        supports_rewind_both: false,
        supports_steer: false,
        per_task_stop_affordance: false,
        supports_launch_wrap: true,
    }
}

/// Pure-Rust **Muse Code** MSP provider (`muse serve`).
pub struct MuseMspProvider {
    config: MuseMspConfig,
    ledger: Option<Arc<ManagedProcessLedger>>,
}

impl MuseMspProvider {
    pub fn new(config: MuseMspConfig, ledger: Option<Arc<ManagedProcessLedger>>) -> Self {
        Self { config, ledger }
    }

    pub fn config(&self) -> &MuseMspConfig {
        &self.config
    }

    fn effective_env(&self, credentials_dir: Option<&str>) -> BTreeMap<String, String> {
        let mut env = self.config.env.clone();
        if let (Some(key), Some(dir)) = (
            self.config.credentials_dir_env.as_deref(),
            credentials_dir.filter(|s| !s.trim().is_empty()),
        ) {
            env.insert(key.to_owned(), dir.to_owned());
        }
        env
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_and_initialize_with_custom(
        &self,
        role_kind: &str,
        cwd: Option<&str>,
        credentials_dir: Option<&str>,
        launch_wrap: Option<&LaunchWrap>,
        custom_env: &BTreeMap<String, String>,
        custom_args: &[String],
        cancel: CancellationToken,
    ) -> Result<
        (
            Arc<NdjsonRpcTransport>,
            Value,
            mpsc::UnboundedReceiver<IncomingRpcMessage>,
        ),
        AgentProviderError,
    > {
        if resolve_binary_on_path(&self.config.command).is_none() {
            return Err(AgentProviderError::Unavailable(format!(
                "{MUSE_CODE_PROVIDER_ID} binary '{}' not found on PATH",
                self.config.command
            )));
        }

        let mut env = self.effective_env(credentials_dir);
        env.extend(custom_env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let mut args = self.config.args.clone();
        args.extend(custom_args.iter().cloned());
        let wrap = launch_wrap.or(self.config.launch_wrap.as_ref());
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
        let transport = NdjsonRpcTransport::spawn(
            MUSE_CODE_PROVIDER_ID,
            role_kind,
            &self.config.command,
            &args,
            cwd,
            &env,
            wrap,
            self.ledger.clone(),
            self.config.max_line_bytes,
            incoming_tx,
        )
        .await?;

        let init_res = match transport
            .request(
                "initialize",
                json!({
                    "protocol": "msp",
                    "clientInfo": {
                        "name": "lyrel-daemon",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": {
                        "sessionMcp": true,
                        "multiStageApprovals": true,
                        "subagents": true,
                    }
                }),
                Some(self.config.request_timeout),
                cancel,
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                transport.close().await;
                return Err(err);
            }
        };

        if let Some(ref expected) = self.config.expected_schema_fingerprint {
            let actual = init_res
                .get("schemaFingerprint")
                .or_else(|| init_res.get("schema_fingerprint"))
                .and_then(Value::as_str);
            if actual != Some(expected.as_str()) {
                transport.close().await;
                return Err(AgentProviderError::Other {
                    code: "muse_schema_mismatch",
                    message: format!(
                        "Muse Code schema fingerprint mismatch: expected '{expected}', got '{}'",
                        actual.unwrap_or("<missing>")
                    ),
                });
            }
        }

        Ok((transport, init_res, incoming_rx))
    }

    /// Calls MSP `session.list` to enumerate persisted Muse Code sessions.
    pub async fn list_sessions(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<Vec<MuseSessionSummary>, AgentProviderError> {
        let (transport, _init, _rx) = self
            .spawn_and_initialize("msp-list", cwd, None, None, cancel.clone())
            .await?;

        let params = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(dir) => json!({ "cwd": dir }),
            None => json!({}),
        };
        let res = transport
            .request(
                "session.list",
                params,
                Some(self.config.request_timeout),
                cancel,
            )
            .await;
        transport.close().await;
        let payload = res?;

        let arr = payload
            .get("sessions")
            .and_then(Value::as_array)
            .or_else(|| payload.as_array());
        let mut sessions = Vec::new();
        if let Some(items) = arr {
            for item in items {
                let Some(sid) = item
                    .get("sessionId")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                sessions.push(MuseSessionSummary {
                    session_id: sid.to_owned(),
                    title: item
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    cwd: item
                        .get("cwd")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    model: item
                        .get("model")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    status: item
                        .get("status")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    updated_at: item
                        .get("updatedAt")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                });
            }
        }
        Ok(sessions)
    }

    async fn spawn_and_initialize(
        &self,
        role_kind: &str,
        cwd: Option<&str>,
        credentials_dir: Option<&str>,
        launch_wrap: Option<&LaunchWrap>,
        cancel: CancellationToken,
    ) -> Result<
        (
            Arc<NdjsonRpcTransport>,
            Value,
            mpsc::UnboundedReceiver<IncomingRpcMessage>,
        ),
        AgentProviderError,
    > {
        let empty_env = BTreeMap::new();
        self.spawn_and_initialize_with_custom(
            role_kind,
            cwd,
            credentials_dir,
            launch_wrap,
            &empty_env,
            &[],
            cancel,
        )
        .await
    }

    async fn open_session(
        &self,
        resume_handle: Option<AgentPersistenceHandle>,
        config: AgentSessionConfig,
    ) -> Result<Arc<MuseMspSession>, AgentProviderError> {
        let cancel = CancellationToken::new();
        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        let (transport, _init, incoming_rx) = self
            .spawn_and_initialize_with_custom(
                "msp",
                Some(&config.cwd),
                config.credentials_dir.as_deref(),
                config.launch_wrap.as_ref(),
                &custom_env,
                &custom_args,
                cancel.clone(),
            )
            .await?;

        let session_mcp = config.mcp_endpoint.as_ref().map(|ep| {
            json!({
                "servers": [
                    {
                        "name": "lyrel",
                        "transport": "http",
                        "url": ep.url,
                        "headers": {
                            "Authorization": format!("Bearer {}", ep.token),
                        }
                    }
                ]
            })
        });

        let (method, mut params) = if let Some(handle) = resume_handle {
            (
                "session.resume",
                json!({
                    "commandId": new_command_id(),
                    "sessionId": handle.session_id,
                    "cwd": config.cwd,
                }),
            )
        } else {
            let mut p = json!({
                "commandId": new_command_id(),
                "cwd": config.cwd,
            });
            if let Some(ref model) = config.model {
                p["model"] = Value::String(model.clone());
            }
            if let Some(ref mode) = config.mode {
                p["mode"] = Value::String(mode.clone());
            }
            ("session.create", p)
        };

        if let Some(mcp_val) = session_mcp {
            params["sessionMcp"] = mcp_val;
        }

        let open_resp = match transport
            .request(method, params, Some(self.config.request_timeout), cancel)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                transport.close().await;
                return Err(err);
            }
        };

        let session_id = open_resp
            .get("sessionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("muse_{}", Uuid::now_v7().simple()));

        Ok(MuseMspSession::new(
            self.config.clone(),
            session_id,
            config,
            transport,
            incoming_rx,
        ))
    }
}

impl ProviderClient for MuseMspProvider {
    fn provider_id(&self) -> &str {
        MUSE_CODE_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "Muse Code"
    }

    fn description(&self) -> &str {
        "Muse coding agent via Muse Server Protocol (MSP)"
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
            if resolve_binary_on_path(&self.config.command).is_none() {
                return Ok(Vec::new());
            }
            let sessions = self
                .list_sessions(cwd_filter.as_deref(), CancellationToken::new())
                .await
                .unwrap_or_default();
            let mut out = Vec::new();
            for s in sessions {
                let s_cwd = s.cwd.unwrap_or_default();
                if let Some(ref q) = query_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {s_cwd}",
                        s.session_id,
                        s.title.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                out.push(ImportableProviderSession {
                    provider_handle_id: s.session_id,
                    cwd: s_cwd,
                    title: s.title,
                    first_prompt_preview: None,
                    last_prompt_preview: None,
                    last_activity_at: s.updated_at.unwrap_or_default(),
                });
                if limit > 0 && out.len() >= limit {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        muse_capabilities()
    }

    fn import_session_history(
        &self,
        _requested_handle: &str,
        _canonical: Option<&AgentPersistenceHandle>,
        _credentials_dir: Option<&std::path::Path>,
    ) -> crate::agents::ImportedSessionHistory {
        crate::agents::ImportedSessionHistory::default()
    }

    fn reduce_initial_replay_items(
        &self,
        raw_items: &[Value],
    ) -> crate::agents::ImportedSessionHistory {
        crate::providers::history_common::reduce_session_initial_replay_items(raw_items)
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        self.config.catalog_refresh
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        let path = resolve_binary_on_path(&self.config.command)?;
        stat_binary_fingerprint(&path)
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.launch_wrap.clone()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        Some(Arc::new(CliProviderInstallationHooks {
            provider: MUSE_CODE_PROVIDER_ID.to_owned(),
            binary: self.config.command.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let available = resolve_binary_on_path(&self.config.command).is_some();
        Box::pin(async move { available })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            if resolve_binary_on_path(&self.config.command).is_none() {
                return Ok(ProviderCatalog {
                    provider: MUSE_CODE_PROVIDER_ID.to_owned(),
                    available: false,
                    capabilities: muse_capabilities(),
                    models: Vec::new(),
                    modes: Vec::new(),
                    slash_commands: Vec::new(),
                    controls: Vec::new(),
                });
            }

            let (transport, init_res, _rx) = self
                .spawn_and_initialize("msp-probe", cwd_owned.as_deref(), None, None, cancel)
                .await?;
            transport.close().await;

            let models = init_res
                .get("models")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            let id = m.get("id").and_then(Value::as_str)?;
                            let label = m
                                .get("label")
                                .or_else(|| m.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or(id)
                                .to_owned();
                            Some(AgentModelDefinition {
                                provider: MUSE_CODE_PROVIDER_ID.to_owned(),
                                id: id.to_owned(),
                                aliases: Vec::new(),
                                label,
                                description: m
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                                is_default: m.get("isDefault").and_then(Value::as_bool),
                                is_selectable: Some(true),
                                thinking_options: Vec::new(),
                                default_thinking_option_id: None,
                                metadata: BTreeMap::new(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let modes = init_res
                .get("modes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            let id = m.get("id").and_then(Value::as_str)?;
                            let label = m
                                .get("label")
                                .or_else(|| m.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or(id)
                                .to_owned();
                            Some(AgentModeDefinition {
                                id: id.to_owned(),
                                label,
                                description: m
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                                ..Default::default()
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let slash_commands = init_res
                .get("commands")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| {
                            let name = c.get("name").and_then(Value::as_str)?.to_owned();
                            Some(AgentSlashCommand {
                                name,
                                description: c
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                argument_hint: None,
                                kind: "provider".to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            Ok(ProviderCatalog {
                provider: MUSE_CODE_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: muse_capabilities(),
                models,
                modes,
                slash_commands,
                controls: Vec::new(),
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let cmd = self.config.command.clone();
        let expected = self.config.expected_schema_fingerprint.clone();
        let present = resolve_binary_on_path(&cmd);
        Box::pin(async move {
            format!(
                "provider={MUSE_CODE_PROVIDER_ID} transport=msp command={cmd} binary={} expectedSchema={}",
                present
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<missing>".to_owned()),
                expected.as_deref().unwrap_or("<any>")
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

// ── Live Muse Code MSP Session ───────────────────────────────────────────────

struct PendingMuseApproval {
    approval_id: String,
    stage: u32,
    rpc_id: Option<Value>,
}

struct MuseSessionInner {
    status: AgentStatus,
    active_turn_id: Option<String>,
    active_turn_cancel: Option<CancellationToken>,
    current_model: Option<String>,
    current_mode: Option<String>,
    pending_approvals: HashMap<String, PendingMuseApproval>,
    assistant_buffer: String,
    current_message_id: Option<String>,
    closed: bool,
}

/// Live **Muse Code** MSP session managing UUIDv7 commands, multi-stage approvals, and
/// subagent event projection.
pub struct MuseMspSession {
    config_msp: MuseMspConfig,
    session_id: String,
    session_config: AgentSessionConfig,
    transport: Arc<NdjsonRpcTransport>,
    inner: Arc<Mutex<MuseSessionInner>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    pump_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl MuseMspSession {
    fn new(
        config_msp: MuseMspConfig,
        session_id: String,
        session_config: AgentSessionConfig,
        transport: Arc<NdjsonRpcTransport>,
        mut incoming_rx: mpsc::UnboundedReceiver<IncomingRpcMessage>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(1_024);
        let inner = Arc::new(Mutex::new(MuseSessionInner {
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_cancel: None,
            current_model: session_config.model.clone(),
            current_mode: session_config.mode.clone(),
            pending_approvals: HashMap::new(),
            assistant_buffer: String::new(),
            current_message_id: None,
            closed: false,
        }));

        let session = Arc::new(Self {
            config_msp,
            session_id,
            session_config,
            transport,
            inner,
            events_tx,
            pump_handle: Mutex::new(None),
        });

        let weak = Arc::downgrade(&session);
        let handle = tokio::spawn(async move {
            while let Some(msg) = incoming_rx.recv().await {
                let Some(sess) = weak.upgrade() else {
                    break;
                };
                match msg {
                    IncomingRpcMessage::Notification { method, params } => {
                        sess.handle_notification(&method, params).await;
                    }
                    IncomingRpcMessage::Request { id, method, params } => {
                        sess.handle_request(id, &method, params).await;
                    }
                    IncomingRpcMessage::LineOverflow { extracted_id } => {
                        sess.emit(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "error",
                                "code": "rpc_line_too_large",
                                "message": format!("MSP stream line exceeded byte limit (id={extracted_id:?})"),
                            }),
                            turn_id: sess.active_turn_id(),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                    IncomingRpcMessage::Closed => {
                        let mut guard = sess.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if !guard.closed {
                            guard.closed = true;
                            guard.status = AgentStatus::Closed;
                            drop(guard);
                            sess.emit(AgentStreamEvent::StatusChanged {
                                status: AgentStatus::Closed,
                            });
                        }
                        break;
                    }
                }
            }
        });
        *session
            .pump_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handle);
        session
    }

    /// Returns the OS PID of the backing `muse serve` process.
    pub fn pid(&self) -> Option<u32> {
        self.transport.pid()
    }

    /// Returns the `ManagedProcessLedger` record ID registered for this session process.
    pub fn ledger_record_id(&self) -> Option<String> {
        self.transport.ledger_record_id()
    }

    fn emit(&self, event: AgentStreamEvent) {
        let _ = self.events_tx.send(event);
    }

    async fn handle_notification(&self, method: &str, params: Value) {
        match method {
            "session.delta" | "assistant.delta" => {
                let text = params
                    .get("text")
                    .or_else(|| params.get("delta"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                let (msg_id, turn_id, accumulated) = {
                    let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    guard.assistant_buffer.push_str(text);
                    let mid = guard
                        .current_message_id
                        .get_or_insert_with(|| format!("mmsg_{}", Uuid::now_v7().simple()))
                        .clone();
                    (
                        mid,
                        guard.active_turn_id.clone(),
                        guard.assistant_buffer.clone(),
                    )
                };
                self.emit(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "assistant_message",
                        "messageId": msg_id,
                        "text": accumulated,
                        "delta": text,
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(msg_id),
                });
            }
            "approval.requested" => {
                self.process_approval(None, params).await;
            }
            "subagent.started" => {
                let subagent_id = params
                    .get("subagentId")
                    .or_else(|| params.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("subagent")
                    .to_owned();
                let title = params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                self.emit(AgentStreamEvent::SubagentTimelineItem {
                    subagent_id: subagent_id.clone(),
                    title: title.clone(),
                    item: json!({
                        "type": "subagent_status",
                        "subagentId": subagent_id,
                        "title": title,
                        "status": "running",
                    }),
                    turn_id: self.active_turn_id(),
                    retired: false,
                });
            }
            "subagent.item" | "subagent.delta" => {
                let subagent_id = params
                    .get("subagentId")
                    .or_else(|| params.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("subagent")
                    .to_owned();
                let title = params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let item = params.get("item").cloned().unwrap_or_else(|| {
                    json!({
                        "type": "assistant_message",
                        "text": params.get("text").or_else(|| params.get("delta")).and_then(Value::as_str).unwrap_or_default(),
                    })
                });
                self.emit(AgentStreamEvent::SubagentTimelineItem {
                    subagent_id,
                    title,
                    item,
                    turn_id: self.active_turn_id(),
                    retired: false,
                });
            }
            "subagent.completed" | "subagent.retired" => {
                let subagent_id = params
                    .get("subagentId")
                    .or_else(|| params.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("subagent")
                    .to_owned();
                let title = params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let summary = params
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("Subagent completed");
                self.emit(AgentStreamEvent::SubagentTimelineItem {
                    subagent_id: subagent_id.clone(),
                    title,
                    item: json!({
                        "type": "subagent_status",
                        "subagentId": subagent_id,
                        "status": "completed",
                        "text": summary,
                    }),
                    turn_id: self.active_turn_id(),
                    retired: true,
                });
            }
            "usage.updated" => {
                self.emit(AgentStreamEvent::UsageUpdated {
                    input_tokens: params
                        .get("inputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    output_tokens: params
                        .get("outputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                });
            }
            _ => {}
        }
    }

    async fn handle_request(&self, id: Value, method: &str, params: Value) {
        match method {
            "approval.requested" | "session/approval_request" => {
                self.process_approval(Some(id), params).await;
            }
            other => {
                let _ = self
                    .transport
                    .respond_error(
                        id,
                        -32601,
                        &format!("unsupported MSP client method: {other}"),
                    )
                    .await;
            }
        }
    }

    async fn process_approval(&self, rpc_id: Option<Value>, params: Value) {
        let approval_id = params
            .get("approvalId")
            .or_else(|| params.get("id"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("appr_{}", Uuid::now_v7().simple()));
        let stage = params.get("stage").and_then(Value::as_u64).unwrap_or(1) as u32;
        let total_stages = params
            .get("totalStages")
            .and_then(Value::as_u64)
            .unwrap_or(stage as u64) as u32;
        let tool_name = params
            .get("toolName")
            .or_else(|| params.get("tool"))
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_owned();
        let raw_options = params
            .get("options")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let options = parse_permission_options(raw_options);
        let permission_id = format!("{approval_id}:stage:{stage}");

        match evaluate_acp_permission(&self.session_config.tool_policy, &tool_name, &options) {
            AcpPermissionDecision::AutoAllow { option_id } => {
                self.send_approval_reply(
                    rpc_id,
                    &approval_id,
                    stage,
                    Some(&option_id),
                    false,
                    None,
                )
                .await;
            }
            AcpPermissionDecision::AutoReject { option_id, message } => {
                self.send_approval_reply(
                    rpc_id,
                    &approval_id,
                    stage,
                    option_id.as_deref(),
                    true,
                    Some(&message),
                )
                .await;
            }
            AcpPermissionDecision::PromptUser => {
                self.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_approvals
                    .insert(
                        permission_id.clone(),
                        PendingMuseApproval {
                            approval_id: approval_id.clone(),
                            stage,
                            rpc_id,
                        },
                    );
                let title = params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|t| format!("{t} (stage {stage}/{total_stages})"))
                    .unwrap_or_else(|| format!("Approval stage {stage}/{total_stages}"));
                let mut input = params.get("input").cloned().unwrap_or_else(|| json!({}));
                if let Some(obj) = input.as_object_mut() {
                    obj.insert("approvalId".to_owned(), Value::String(approval_id));
                    obj.insert("stage".to_owned(), Value::Number(stage.into()));
                    obj.insert("totalStages".to_owned(), Value::Number(total_stages.into()));
                }
                let req = PermissionRequest {
                    permission_id,
                    agent_id: self.session_config.agent_id.clone(),
                    turn_id: self.active_turn_id(),
                    tool_name,
                    title: Some(title),
                    description: params
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    input,
                    options,
                    is_question: false,
                    questions: Vec::new(),
                };
                self.emit(AgentStreamEvent::PermissionRequested { request: req });
            }
        }
    }

    async fn send_approval_reply(
        &self,
        rpc_id: Option<Value>,
        approval_id: &str,
        stage: u32,
        option_id: Option<&str>,
        cancelled: bool,
        message: Option<&str>,
    ) {
        let payload = json!({
            "commandId": new_command_id(),
            "sessionId": self.session_id,
            "approvalId": approval_id,
            "stage": stage,
            "optionId": option_id,
            "cancelled": cancelled,
            "message": message,
        });
        if let Some(id) = rpc_id {
            let _ = self.transport.respond_result(id, payload).await;
        } else {
            let _ = self
                .transport
                .notify("session.approval.respond", payload)
                .await;
        }
    }
}

impl AgentSession for MuseMspSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn status(&self) -> AgentStatus {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_turn_id
            .clone()
    }

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let turn_id = format!("turn_{}", Uuid::now_v7().simple());
            let cancel = CancellationToken::new();
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.closed {
                    return Err(AgentProviderError::Other {
                        code: "session_closed",
                        message: "Muse Code session is closed".to_owned(),
                    });
                }
                guard.status = AgentStatus::Running;
                guard.active_turn_id = Some(turn_id.clone());
                guard.active_turn_cancel = Some(cancel.clone());
                guard.assistant_buffer.clear();
                guard.current_message_id = None;
            }

            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            self.emit(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                    "clientMessageId": prompt.client_message_id,
                    "author": prompt.author,
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: None,
            });

            let rpc_res = self
                .transport
                .request(
                    "session.prompt",
                    json!({
                        "commandId": new_command_id(),
                        "sessionId": self.session_id,
                        "text": prompt.text,
                        "attachments": prompt.attachments,
                    }),
                    None,
                    cancel,
                )
                .await;

            let (status, interrupted, error_msg) = match rpc_res {
                Ok(resp) => {
                    let was_cancelled = resp
                        .get("interrupted")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        || resp.get("stopReason").and_then(Value::as_str) == Some("cancelled");
                    (AgentStatus::Idle, was_cancelled, None)
                }
                Err(AgentProviderError::Cancelled) => (AgentStatus::Idle, true, None),
                Err(err) => (AgentStatus::Error, false, Some(err.to_string())),
            };

            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !guard.closed {
                    guard.status = status;
                }
                guard.active_turn_id = None;
                guard.active_turn_cancel = None;
            }
            self.emit(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error_msg.clone(),
            });
            self.emit(AgentStreamEvent::StatusChanged { status });

            Ok(AgentRunResult {
                turn_id,
                status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error_msg,
            })
        })
    }

    fn steer_active_turn(
        &self,
        _prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async {
            SteerResult::Unavailable {
                reason: "Muse Code MSP does not support mid-turn steer".to_owned(),
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let _ = self
                .transport
                .request(
                    "session.interrupt",
                    json!({
                        "commandId": new_command_id(),
                        "sessionId": self.session_id,
                    }),
                    Some(Duration::from_secs(5)),
                    CancellationToken::new(),
                )
                .await;
            let cancel = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.status == AgentStatus::Running {
                    guard.status = AgentStatus::Idle;
                }
                guard.active_turn_cancel.take()
            };
            if let Some(cancel) = cancel {
                cancel.cancel();
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let pending = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_approvals
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            self.send_approval_reply(
                pending.rpc_id,
                &pending.approval_id,
                pending.stage,
                response.option_id.as_deref(),
                response.cancelled,
                response.message.as_deref(),
            )
            .await;

            self.emit(AgentStreamEvent::PermissionResolved {
                permission_id: response.permission_id,
                option_id: response.option_id,
                cancelled: response.cancelled,
                auto_denied_for_steer: false,
                message: response.message,
            });
            Ok(())
        })
    }

    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.transport
                .request(
                    "session.configure",
                    json!({
                        "commandId": new_command_id(),
                        "sessionId": self.session_id,
                        "options": options,
                    }),
                    Some(self.config_msp.request_timeout),
                    CancellationToken::new(),
                )
                .await?;
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.transport
                .request(
                    "session.set_model",
                    json!({
                        "commandId": new_command_id(),
                        "sessionId": self.session_id,
                        "model": model,
                    }),
                    Some(self.config_msp.request_timeout),
                    CancellationToken::new(),
                )
                .await?;
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_model = Some(model);
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.transport
                .request(
                    "session.set_mode",
                    json!({
                        "commandId": new_command_id(),
                        "sessionId": self.session_id,
                        "mode": mode,
                    }),
                    Some(self.config_msp.request_timeout),
                    CancellationToken::new(),
                )
                .await?;
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_mode = Some(mode);
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.transport
                .request(
                    "session.configure",
                    json!({
                        "commandId": new_command_id(),
                        "sessionId": self.session_id,
                        "options": { "thinking": thinking },
                    }),
                    Some(self.config_msp.request_timeout),
                    CancellationToken::new(),
                )
                .await?;
            Ok(())
        })
    }

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async {
            Ok(RewindResult::NotApplied {
                reason: "Muse Code MSP does not support rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        Some(AgentPersistenceHandle {
            provider: MUSE_CODE_PROVIDER_ID.to_owned(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        self.status() != AgentStatus::Running
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.session_config
            .launch_wrap
            .as_ref()
            .or(self.config_msp.launch_wrap.as_ref())
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.closed = true;
                guard.status = AgentStatus::Closed;
                if let Some(c) = guard.active_turn_cancel.take() {
                    c.cancel();
                }
            }
            self.transport.close().await;
            if let Some(handle) = self
                .pump_handle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}
