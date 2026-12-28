//! Pure-Rust **OMP** (`oh-my-pi`) provider adapter driving `omp --mode rpc-ui` over shared
//! [`JsonlRpcProcess`].
//!
//! Features:
//! - Default-disabled first-class built-in (`OMP_DEFAULT_ENABLED = false`).
//! - Zero Node.js host dependency (talks directly to `omp --mode rpc-ui` stdio JSONL).
//! - Declares `supports_native_paseo_tools() == true` so `/_internal/mcp/agents` and per-agent
//!   MCP token issuance are skipped; injects host tools from [`LyrelToolCatalog`] with explicit
//!   `"loadMode": "essential"`.
//! - Conversation Rewind via `parentSession` branching into a new JSONL session file.
//! - Projects `child_session` events as [`AgentStreamEvent::SubagentTimelineItem`].
//! - Tracks background async jobs and enforces `is_settled && pending_jobs.is_empty()` in
//!   `can_stop_runtime()`.
//! - Forces `graceful_signal_scope = SingleProcess` whenever unwrapped to avoid killing a shared
//!   per-user OMP daemon.
//! - Imports session history from a session directory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, BinaryFingerprint, BoxFuture,
    CatalogRefreshPolicy, LaunchWrap, OutOfBandCommandResult, PermissionOption,
    PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog, ProviderClient,
    RewindResult, RewindScope, SteerOptions, SteerResult, resolve_binary_on_path,
    stat_binary_fingerprint,
};
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};
use crate::managed_processes::ManagedProcessLedger;
use crate::providers::jsonl_rpc::{
    DEFAULT_CONTROL_TIMEOUT, DEFAULT_FORCE_SHUTDOWN_TIMEOUT, DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
    GracefulSignalScope, JsonlRpcConfig, JsonlRpcError, JsonlRpcEvent, JsonlRpcProcess,
    LedgerRegistration,
};
use crate::tool_catalog::{AgentMcpBinding, LyrelToolCatalog, ToolCallError, ToolFilter};

/// Canonical provider identifier for OMP.
pub const OMP_PROVIDER_ID: &str = "omp";

/// Default CLI executable name for OMP.
pub const OMP_DEFAULT_COMMAND: &str = "omp";

/// OMP is registered as a default-disabled first-class built-in (opt-in).
pub const OMP_DEFAULT_ENABLED: bool = false;

/// Explicit loader mode stamped on every host tool injected into OMP.
pub const OMP_HOST_TOOL_LOAD_MODE: &str = "essential";

/// Configuration for [`OmpProvider`].
#[derive(Clone)]
pub struct OmpConfig {
    /// Opt-in flag (defaults to `false`).
    pub enabled: bool,
    /// Executable path or command name (`shell: false`).
    pub command: String,
    /// Additional CLI flags appended after `--mode rpc-ui`.
    pub extra_args: Vec<String>,
    /// Extra environment variables passed to spawned `omp` processes.
    pub env: BTreeMap<String, String>,
    /// Control-plane timeout (`30s`–`60s` recommended; long turns have NO timeout).
    pub control_timeout: Duration,
    /// Graceful shutdown timeout before force escalation.
    pub graceful_shutdown_timeout: Duration,
    /// Force shutdown timeout after escalation.
    pub force_shutdown_timeout: Duration,
    /// Signal scope used **only** when `launch_wrap` is `Some(_)`.
    /// When unwrapped, [`effective_signal_scope`] ALWAYS forces [`GracefulSignalScope::SingleProcess`].
    pub wrapped_signal_scope: GracefulSignalScope,
    /// Directory where branched `parentSession` rewind files are stored.
    pub sessions_dir: Option<PathBuf>,
    /// Single-source-of-truth host tool catalog injected natively with `loadMode: "essential"`.
    pub tool_catalog: Arc<LyrelToolCatalog>,
    /// Optional managed helper process ledger.
    pub ledger: Option<Arc<ManagedProcessLedger>>,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
}

impl Default for OmpConfig {
    fn default() -> Self {
        Self {
            enabled: OMP_DEFAULT_ENABLED,
            command: OMP_DEFAULT_COMMAND.to_owned(),
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            control_timeout: DEFAULT_CONTROL_TIMEOUT,
            graceful_shutdown_timeout: DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
            force_shutdown_timeout: DEFAULT_FORCE_SHUTDOWN_TIMEOUT,
            wrapped_signal_scope: GracefulSignalScope::ProcessGroup,
            sessions_dir: None,
            tool_catalog: Arc::new(LyrelToolCatalog::default_catalog()),
            ledger: None,
            launch_wrap: None,
        }
    }
}

/// Computes the effective shutdown signal scope for an OMP subprocess.
///
/// Unwrapped OMP processes MUST stay [`GracefulSignalScope::SingleProcess`] to prevent killing
/// a shared per-user OMP daemon.
pub const fn effective_signal_scope(
    launch_wrap: Option<&LaunchWrap>,
    wrapped_scope: GracefulSignalScope,
) -> GracefulSignalScope {
    match launch_wrap {
        None => GracefulSignalScope::SingleProcess,
        Some(_) => wrapped_scope,
    }
}

/// Projects filtered [`LyrelToolCatalog`] definitions into OMP native host-tool payloads,
/// stamping **every** tool with explicit `"loadMode": "essential"`.
pub fn build_omp_native_tools(catalog: &LyrelToolCatalog, filter: &ToolFilter) -> Vec<Value> {
    catalog
        .list_filtered(filter)
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "group": tool.group.as_str(),
                "loadMode": OMP_HOST_TOOL_LOAD_MODE,
            })
        })
        .collect()
}

/// Imported OMP session record produced by [`import_omp_session_dir`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmpImportedSession {
    pub session_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub child_sessions: Vec<String>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub entries: Vec<Value>,
}

/// Imports all `*.jsonl` OMP session files from `dir`, preserving `parentSession` lineage links.
pub fn import_omp_session_dir(dir: &Path) -> Result<Vec<OmpImportedSession>, AgentProviderError> {
    let meta = std::fs::metadata(dir).map_err(|err| AgentProviderError::Other {
        code: "omp_history_import_failed",
        message: format!(
            "failed to access OMP session dir '{}': {err}",
            dir.display()
        ),
    })?;
    if !meta.is_dir() {
        return Err(AgentProviderError::Other {
            code: "omp_history_import_failed",
            message: format!("OMP session path '{}' is not a directory", dir.display()),
        });
    }

    let read_dir = std::fs::read_dir(dir).map_err(|err| AgentProviderError::Other {
        code: "omp_history_import_failed",
        message: format!("failed to read OMP session dir '{}': {err}", dir.display()),
    })?;

    let mut sessions = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|err| AgentProviderError::Other {
            code: "omp_history_import_failed",
            message: format!("failed to read dir entry in '{}': {err}", dir.display()),
        })?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        sessions.push(parse_omp_session_file(&path)?);
    }

    sessions.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(sessions)
}

fn parse_omp_session_file(path: &Path) -> Result<OmpImportedSession, AgentProviderError> {
    let raw = std::fs::read_to_string(path).map_err(|err| AgentProviderError::Other {
        code: "omp_history_import_failed",
        message: format!("failed to read OMP session '{}': {err}", path.display()),
    })?;
    let mut session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut cwd = None;
    let mut parent_session = None;
    let mut timestamp = None;
    let mut child_sessions = Vec::new();
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut entries = Vec::new();

    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value =
            serde_json::from_str(trimmed).map_err(|err| AgentProviderError::Other {
                code: "omp_history_import_failed",
                message: format!("invalid JSON at {}:{}: {err}", path.display(), line_no + 1),
            })?;
        match val.get("type").and_then(Value::as_str).unwrap_or_default() {
            "session" => {
                if let Some(id) = val.get("id").and_then(Value::as_str) {
                    session_id = id.to_owned();
                }
                if let Some(c) = val.get("cwd").and_then(Value::as_str) {
                    cwd = Some(c.to_owned());
                }
                if let Some(p) = val
                    .get("parentSession")
                    .or_else(|| val.get("parent_session"))
                    .and_then(Value::as_str)
                {
                    parent_session = Some(p.to_owned());
                }
                if let Some(ts) = val.get("timestamp").and_then(Value::as_str) {
                    timestamp = Some(ts.to_owned());
                }
            }
            "child_session" => {
                if let Some(cid) = val
                    .get("childSessionId")
                    .or_else(|| val.get("subagentId"))
                    .or_else(|| val.get("id"))
                    .and_then(Value::as_str)
                    && !child_sessions.iter().any(|existing| existing == cid)
                {
                    child_sessions.push(cid.to_owned());
                }
                entries.push(val);
            }
            "message" => {
                let msg = val.get("message").unwrap_or(&val);
                if let Some(usage) = msg.get("usage") {
                    input_tokens += usage
                        .get("input")
                        .or_else(|| usage.get("inputTokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    output_tokens += usage
                        .get("output")
                        .or_else(|| usage.get("outputTokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                }
                entries.push(val);
            }
            _ => entries.push(val),
        }
    }

    Ok(OmpImportedSession {
        session_id,
        path: path.to_string_lossy().into_owned(),
        cwd,
        parent_session,
        timestamp,
        child_sessions,
        input_tokens,
        output_tokens,
        entries,
    })
}

/// Writes a branched OMP session JSONL file with `"parentSession"` pointing at `parent_ref`,
/// leaving `source_file` completely intact.
pub fn write_branched_session_file(
    sessions_dir: &Path,
    source_file: &Path,
    target_seq: u64,
    cwd: &str,
) -> Result<(String, PathBuf), AgentProviderError> {
    let raw = std::fs::read_to_string(source_file).map_err(|err| AgentProviderError::Other {
        code: "omp_rewind_failed",
        message: format!(
            "failed to read source session '{}': {err}",
            source_file.display()
        ),
    })?;

    ensure_private_dir(sessions_dir).map_err(|err| AgentProviderError::Other {
        code: "omp_rewind_failed",
        message: format!("failed to create OMP sessions dir: {err}"),
    })?;

    let new_session_id = format!("omp-{}", Uuid::new_v4());
    let new_path = sessions_dir.join(format!("{new_session_id}.jsonl"));
    let parent_ref = source_file.to_string_lossy().into_owned();
    let header = json!({
        "type": "session",
        "id": new_session_id,
        "parentSession": parent_ref,
        "cwd": cwd,
        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "rewindTargetSeq": target_seq,
    });

    let mut lines =
        vec![
            serde_json::to_string(&header).map_err(|err| AgentProviderError::Other {
                code: "omp_rewind_failed",
                message: format!("failed to encode branched session header: {err}"),
            })?,
        ];

    let mut seq = 0u64;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("type").and_then(Value::as_str) == Some("session") {
            continue;
        }
        if seq >= target_seq {
            break;
        }
        lines.push(trimmed.to_owned());
        seq += 1;
    }

    let mut content = lines.join("\n");
    content.push('\n');
    write_file_atomic(&new_path, content.as_bytes()).map_err(|err| AgentProviderError::Other {
        code: "omp_rewind_failed",
        message: format!("failed to write branched session file: {err}"),
    })?;

    Ok((new_session_id, new_path))
}

/// Pure-Rust **OMP** [`ProviderClient`] driving `omp --mode rpc-ui` (default-disabled built-in).
pub struct OmpProvider {
    config: OmpConfig,
    enabled: Arc<AtomicBool>,
}

impl OmpProvider {
    /// Creates a new OMP provider adapter.
    pub fn new(config: OmpConfig) -> Self {
        let enabled = Arc::new(AtomicBool::new(config.enabled));
        Self { config, enabled }
    }

    /// Returns whether OMP is opted in / enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Updates whether OMP is opted in / enabled at runtime.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    /// Returns default built-in metadata declaring OMP as default-disabled opt-in.
    pub fn default_metadata() -> Value {
        json!({
            "enabledByDefault": OMP_DEFAULT_ENABLED,
            "requiresOptIn": true,
            "builtIn": true,
            "supportsNativePaseoTools": true,
            "hostToolLoadMode": OMP_HOST_TOOL_LOAD_MODE,
        })
    }

    /// Returns OMP's capability flags.
    pub fn omp_capabilities() -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_session_persistence: true,
            supports_session_listing: true,
            supports_dynamic_modes: true,
            supports_mcp_servers: false,
            supports_reasoning_stream: true,
            supports_tool_invocations: true,
            supports_rewind_conversation: true,
            supports_rewind_files: false,
            supports_rewind_both: false,
            supports_steer: true,
            per_task_stop_affordance: false,
            supports_launch_wrap: true,
        }
    }

    async fn spawn_rpc(
        &self,
        cwd: Option<&str>,
        session_file: Option<&str>,
        model: Option<&str>,
        launch_wrap: Option<LaunchWrap>,
        agent_id: Option<&str>,
    ) -> Result<(Arc<JsonlRpcProcess>, GracefulSignalScope), AgentProviderError> {
        let mut args = vec!["--mode".to_owned(), "rpc-ui".to_owned()];
        if let Some(file) = session_file {
            args.push("--session".to_owned());
            args.push(file.to_owned());
        }
        if let Some(m) = model {
            args.push("--model".to_owned());
            args.push(m.to_owned());
        }
        args.extend(self.config.extra_args.iter().cloned());

        let effective_wrap = launch_wrap.or_else(|| self.config.launch_wrap.clone());
        let signal_scope =
            effective_signal_scope(effective_wrap.as_ref(), self.config.wrapped_signal_scope);

        let ledger_registration = self
            .config
            .ledger
            .as_ref()
            .map(|ledger| LedgerRegistration {
                ledger: Arc::clone(ledger),
                provider: OMP_PROVIDER_ID.to_owned(),
                kind: agent_id
                    .map(|id| format!("omp-rpc-ui:{id}"))
                    .unwrap_or_else(|| "omp-rpc-ui".to_owned()),
            });

        let rpc_config = JsonlRpcConfig {
            program: self.config.command.clone(),
            args,
            cwd: cwd.map(PathBuf::from),
            env: self.config.env.clone(),
            remove_env: Vec::new(),
            launch_wrap: effective_wrap,
            control_timeout: self.config.control_timeout,
            graceful_shutdown_timeout: self.config.graceful_shutdown_timeout,
            force_shutdown_timeout: self.config.force_shutdown_timeout,
            graceful_signal_scope: signal_scope,
            max_line_bytes: 16 * 1024 * 1024,
            ledger_registration,
        };

        let proc = JsonlRpcProcess::spawn(rpc_config)
            .await
            .map_err(map_rpc_error)?;
        Ok((Arc::new(proc), signal_scope))
    }

    async fn create_or_resume_session(
        &self,
        handle: Option<AgentPersistenceHandle>,
        config: AgentSessionConfig,
    ) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
        if !self.is_enabled() {
            return Err(AgentProviderError::Unavailable(format!(
                "{OMP_PROVIDER_ID} (disabled by default; opt in to enable)"
            )));
        }

        let session_file_arg = handle.as_ref().and_then(|h| {
            h.metadata
                .get("sessionFile")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        });

        let (proc, signal_scope) = self
            .spawn_rpc(
                Some(&config.cwd),
                session_file_arg.as_deref(),
                config.model.as_deref(),
                config.launch_wrap.clone(),
                Some(&config.agent_id),
            )
            .await?;

        let paseo_tools = config
            .provider_options
            .get("paseoTools")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let filter = ToolFilter {
            paseo_tools,
            internal: config.internal,
            allowed_groups: None,
        };
        let host_tools = build_omp_native_tools(&self.config.tool_catalog, &filter);
        let binding = AgentMcpBinding {
            agent_id: config.agent_id.clone(),
            filter,
            tool_policy: config.tool_policy.clone(),
        };

        // Inject native host tools from LyrelToolCatalog with explicit `loadMode: "essential"`.
        let _ = proc
            .request(json!({
                "type": "register_host_tools",
                "tools": host_tools,
            }))
            .await
            .map_err(map_rpc_error)?;

        let mut session_id = handle
            .as_ref()
            .map(|h| h.session_id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut session_file = session_file_arg;
        let mut parent_session = handle
            .as_ref()
            .and_then(|h| h.metadata.get("parentSession").and_then(Value::as_str))
            .map(ToOwned::to_owned);

        if let Ok(state_resp) = proc.request(json!({ "type": "get_state" })).await {
            let data = state_resp.get("data").unwrap_or(&state_resp);
            if let Some(id) = data
                .get("sessionId")
                .or_else(|| data.get("session_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                session_id = id.to_owned();
            }
            if let Some(file) = data
                .get("sessionFile")
                .or_else(|| data.get("session_file"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                session_file = Some(file.to_owned());
            }
            if let Some(p) = data
                .get("parentSession")
                .or_else(|| data.get("parent_session"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                parent_session = Some(p.to_owned());
            }
        }

        let sessions_dir = self
            .config
            .sessions_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-omp-sessions"));

        let session = OmpAgentSession::new(
            session_id,
            config.cwd,
            session_file,
            parent_session,
            config.model,
            config.mode,
            config.thinking,
            config.launch_wrap,
            signal_scope,
            proc,
            Arc::clone(&self.config.tool_catalog),
            binding,
            sessions_dir,
        );
        Ok(Arc::new(session))
    }
}

impl ProviderClient for OmpProvider {
    fn provider_id(&self) -> &str {
        OMP_PROVIDER_ID
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        Self::omp_capabilities()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        CatalogRefreshPolicy::Background
    }

    /// Declares native Lyrel tool injection, skipping `/_internal/mcp/agents` and per-agent token
    /// issuance.
    fn supports_native_paseo_tools(&self) -> bool {
        true
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        if !self.config.enabled {
            return None;
        }
        resolve_binary_on_path(&self.config.command).and_then(|p| stat_binary_fingerprint(&p))
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.launch_wrap.clone()
    }

    fn requires_configuration(&self) -> bool {
        true
    }

    fn requires_opt_in(&self) -> bool {
        true
    }

    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.enabled.store(enabled, Ordering::Release);
        Ok(())
    }

    fn is_binary_installed(&self) -> BoxFuture<'_, bool> {
        let cmd = self.config.command.clone();
        Box::pin(async move { resolve_binary_on_path(&cmd).is_some() })
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let enabled = self.is_enabled();
        let cmd = self.config.command.clone();
        Box::pin(async move { enabled && resolve_binary_on_path(&cmd).is_some() })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            if !self.is_enabled() {
                return Ok(ProviderCatalog {
                    provider: OMP_PROVIDER_ID.to_owned(),
                    available: false,
                    capabilities: Self::omp_capabilities(),
                    models: Vec::new(),
                    modes: Vec::new(),
                    slash_commands: Vec::new(),
                });
            }
            if cancel.is_cancelled() {
                return Err(AgentProviderError::Cancelled);
            }
            let (proc, _) = tokio::select! {
                _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
                res = self.spawn_rpc(cwd_owned.as_deref(), None, None, None, Some("catalog")) => res?,
            };
            let models_res = proc
                .request(json!({ "type": "get_available_models" }))
                .await;
            let cmds_res = proc.request(json!({ "type": "get_commands" })).await;
            proc.shutdown().await;

            let models = models_res.map(|r| parse_omp_models(&r)).unwrap_or_default();
            let slash_commands = cmds_res.map(|r| parse_omp_commands(&r)).unwrap_or_default();

            Ok(ProviderCatalog {
                provider: OMP_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: Self::omp_capabilities(),
                models,
                modes: vec![
                    AgentModeDefinition {
                        id: "default".to_owned(),
                        label: "Default".to_owned(),
                        description: Some("Standard OMP rpc-ui execution mode.".to_owned()),
                    },
                    AgentModeDefinition {
                        id: "plan".to_owned(),
                        label: "Plan".to_owned(),
                        description: Some("Read-only planning mode.".to_owned()),
                    },
                ],
                slash_commands,
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let enabled = self.config.enabled;
        let cmd = self.config.command.clone();
        Box::pin(async move {
            if !enabled {
                return "provider=omp enabledByDefault=false requiresOptIn=true available=false (disabled built-in; enable to activate)".to_owned();
            }
            match resolve_binary_on_path(&cmd) {
                Some(path) => format!(
                    "provider=omp command={} enabled=true supportsNativePaseoTools=true available=true",
                    path.display()
                ),
                None => format!(
                    "provider=omp command={cmd} enabled=true supportsNativePaseoTools=true available=false (binary not found on PATH)"
                ),
            }
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.create_or_resume_session(None, config).await })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.create_or_resume_session(Some(handle), config).await })
    }
}

struct OmpSessionState {
    session_id: String,
    session_file: Option<String>,
    parent_session: Option<String>,
    status: AgentStatus,
    active_turn_id: Option<String>,
    model: Option<String>,
    mode: Option<String>,
    thinking: Option<String>,
    is_settled: bool,
    pending_jobs: HashSet<String>,
    child_sessions: HashMap<String, Option<String>>,
    pending_permissions: HashSet<String>,
}

/// Live OMP agent session backed by [`JsonlRpcProcess`].
pub struct OmpAgentSession {
    initial_session_id: String,
    cwd: String,
    launch_wrap: Option<LaunchWrap>,
    signal_scope: GracefulSignalScope,
    proc: Arc<JsonlRpcProcess>,
    events: broadcast::Sender<AgentStreamEvent>,
    state: Arc<Mutex<OmpSessionState>>,
    sessions_dir: PathBuf,
    turn_seq: AtomicU64,
    closed: AtomicBool,
    event_pump: Mutex<Option<JoinHandle<()>>>,
    turn_lock: AsyncMutex<()>,
}

impl OmpAgentSession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        session_id: String,
        cwd: String,
        session_file: Option<String>,
        parent_session: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        thinking: Option<String>,
        launch_wrap: Option<LaunchWrap>,
        signal_scope: GracefulSignalScope,
        proc: Arc<JsonlRpcProcess>,
        tool_catalog: Arc<LyrelToolCatalog>,
        binding: AgentMcpBinding,
        sessions_dir: PathBuf,
    ) -> Self {
        let (events, _) = broadcast::channel(512);
        let state = Arc::new(Mutex::new(OmpSessionState {
            session_id: session_id.clone(),
            session_file,
            parent_session,
            status: AgentStatus::Idle,
            active_turn_id: None,
            model,
            mode,
            thinking,
            is_settled: true,
            pending_jobs: HashSet::new(),
            child_sessions: HashMap::new(),
            pending_permissions: HashSet::new(),
        }));

        let mut rx = proc.subscribe();
        let pump_events = events.clone();
        let pump_state = Arc::clone(&state);
        let pump_proc = Arc::clone(&proc);

        let event_pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(JsonlRpcEvent::Message(msg)) => {
                        handle_omp_event(
                            &pump_state,
                            &pump_events,
                            &pump_proc,
                            &tool_catalog,
                            &binding,
                            &msg,
                        )
                        .await;
                    }
                    Ok(JsonlRpcEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                        let mut guard = pump_state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.status = AgentStatus::Closed;
                        guard.active_turn_id = None;
                        guard.pending_permissions.clear();
                        drop(guard);
                        let _ = pump_events.send(AgentStreamEvent::StatusChanged {
                            status: AgentStatus::Closed,
                        });
                        break;
                    }
                    Ok(JsonlRpcEvent::ParseError { .. } | JsonlRpcEvent::LineTooLong { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }
        });

        Self {
            initial_session_id: session_id,
            cwd,
            launch_wrap,
            signal_scope,
            proc,
            events,
            state,
            sessions_dir,
            turn_seq: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            event_pump: Mutex::new(Some(event_pump)),
            turn_lock: AsyncMutex::new(()),
        }
    }

    /// Returns the effective graceful signal scope enforced for this session.
    pub const fn graceful_signal_scope(&self) -> GracefulSignalScope {
        self.signal_scope
    }

    /// Returns whether OMP has reported settlement with no pending background async jobs.
    pub fn is_settled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_settled
    }

    /// Returns the count of currently running background async jobs.
    pub fn pending_job_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_jobs
            .len()
    }

    /// Returns the active session ID (updated after `parentSession` branching rewind).
    pub fn current_session_id(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_id
            .clone()
    }
}

impl AgentSession for OmpAgentSession {
    fn session_id(&self) -> &str {
        &self.initial_session_id
    }

    fn status(&self) -> AgentStatus {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.state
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
            let _guard = self.turn_lock.lock().await;
            if self.closed.load(Ordering::SeqCst) || !self.proc.is_alive() {
                return Err(AgentProviderError::Other {
                    code: "omp_session_closed",
                    message: "OMP session is closed".to_owned(),
                });
            }

            let turn_id = format!("omp-turn-{}", self.turn_seq.fetch_add(1, Ordering::Relaxed));
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                st.is_settled = false;
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = self.events.send(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });

            let mut rx = self.proc.subscribe();
            let mut payload = json!({
                "type": "prompt",
                "message": prompt.text,
            });
            if !prompt.attachments.is_empty() {
                payload["attachments"] = Value::Array(prompt.attachments);
            }
            if let Some(cid) = prompt.client_message_id {
                payload["clientMessageId"] = Value::String(cid);
            }

            self.proc
                .send_unbounded(payload)
                .await
                .map_err(map_rpc_error)?;

            let mut interrupted = false;
            let error;
            let mut explicitly_settled = true;
            loop {
                match rx.recv().await {
                    Ok(JsonlRpcEvent::Message(msg)) => {
                        let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
                        if mtype == "agent_end" || mtype == "turn_completed" {
                            interrupted = msg
                                .get("interrupted")
                                .or_else(|| msg.get("aborted"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            error = msg
                                .get("error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            if let Some(settled) = msg
                                .get("isSettled")
                                .or_else(|| msg.get("is_settled"))
                                .and_then(Value::as_bool)
                            {
                                explicitly_settled = settled;
                            }
                            break;
                        }
                    }
                    Ok(JsonlRpcEvent::Exited { stderr_tail, .. }) => {
                        error = Some(if !stderr_tail.trim().is_empty() {
                            format!("OMP process exited: {stderr_tail}")
                        } else {
                            "OMP process exited during turn".to_owned()
                        });
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        error = Some("OMP process exited during turn".to_owned());
                        break;
                    }
                    Ok(JsonlRpcEvent::ParseError { .. } | JsonlRpcEvent::LineTooLong { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }

            let next_status = if error.is_some() {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = next_status;
                st.active_turn_id = None;
                st.is_settled = explicitly_settled && st.pending_jobs.is_empty();
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: next_status,
            });
            let _ = self.events.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error.clone(),
            });

            Ok(AgentRunResult {
                turn_id,
                status: next_status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error,
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let Some(turn_id) = self.active_turn_id() else {
                return SteerResult::Unavailable {
                    reason: "no active turn".to_owned(),
                };
            };
            match self
                .proc
                .request(json!({ "type": "steer", "message": prompt.text }))
                .await
            {
                Ok(_) => SteerResult::Accepted {
                    turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => SteerResult::Failed {
                    reason: err.to_string(),
                },
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let _ = self.proc.request(json!({ "type": "abort" })).await;
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let existed = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id);
            if !existed {
                return Err(AgentProviderError::PermissionNotFound(
                    response.permission_id,
                ));
            }
            let wire = if response.cancelled {
                json!({
                    "type": "extension_ui_response",
                    "id": response.permission_id,
                    "cancelled": true,
                })
            } else {
                json!({
                    "type": "extension_ui_response",
                    "id": response.permission_id,
                    "confirmed": response.option_id.as_deref() == Some("allow"),
                    "optionId": response.option_id,
                })
            };
            self.proc
                .send_notification(wire)
                .await
                .map_err(map_rpc_error)?;
            let _ = self.events.send(AgentStreamEvent::PermissionResolved {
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
        _options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.proc
                .request(json!({ "type": "set_model", "modelId": model }))
                .await
                .map_err(map_rpc_error)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model);
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.proc
                .request(json!({ "type": "set_mode", "mode": mode }))
                .await
                .map_err(map_rpc_error)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).mode = Some(mode);
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                self.proc
                    .request(json!({ "type": "set_thinking_level", "level": level }))
                    .await
                    .map_err(map_rpc_error)?;
            }
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .thinking = thinking;
            Ok(())
        })
    }

    /// Rewinds by writing a **new** session JSONL file with `"parentSession"` referencing the
    /// original file, leaving the original untouched, and switching OMP to the branched file.
    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move {
            if scope != RewindScope::Conversation {
                return Ok(RewindResult::NotApplied {
                    reason: "OMP supports conversation-only parentSession branching rewind"
                        .to_owned(),
                });
            }
            let source_file = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_file
                .clone()
                .ok_or_else(|| {
                    AgentProviderError::RewindNotApplied(
                        "OMP session has no persisted sessionFile to branch from".to_owned(),
                    )
                })?;
            let source_path = PathBuf::from(&source_file);
            let (new_session_id, new_path) = write_branched_session_file(
                &self.sessions_dir,
                &source_path,
                target_seq,
                &self.cwd,
            )?;
            let new_path_str = new_path.to_string_lossy().into_owned();

            self.proc
                .request(json!({
                    "type": "switch_session",
                    "sessionId": new_session_id,
                    "sessionFile": new_path_str,
                    "parentSession": source_file,
                }))
                .await
                .map_err(map_rpc_error)?;

            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.parent_session = Some(source_file);
                st.session_id = new_session_id;
                st.session_file = Some(new_path_str);
            }

            Ok(RewindResult::AtTarget { target_seq, scope })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut metadata = BTreeMap::new();
        if let Some(ref file) = st.session_file {
            metadata.insert("sessionFile".to_owned(), Value::String(file.clone()));
        }
        if let Some(ref parent) = st.parent_session {
            metadata.insert("parentSession".to_owned(), Value::String(parent.clone()));
        }
        metadata.insert("supportsNativePaseoTools".to_owned(), Value::Bool(true));
        Some(AgentPersistenceHandle {
            provider: OMP_PROVIDER_ID.to_owned(),
            session_id: st.session_id.clone(),
            is_session_id: true,
            metadata,
        })
    }

    /// Vetoes idle runtime shutdown while running, unsettled, or holding pending async jobs.
    fn can_stop_runtime(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.status != AgentStatus::Running && st.is_settled && st.pending_jobs.is_empty()
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn supports_native_paseo_tools(&self) -> bool {
        true
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return;
            }
            self.proc.shutdown().await;
            if let Some(handle) = self
                .event_pump
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status = AgentStatus::Closed;
            st.active_turn_id = None;
            st.pending_permissions.clear();
            drop(st);
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}

async fn handle_omp_event(
    state: &Arc<Mutex<OmpSessionState>>,
    events: &broadcast::Sender<AgentStreamEvent>,
    proc: &Arc<JsonlRpcProcess>,
    catalog: &Arc<LyrelToolCatalog>,
    binding: &AgentMcpBinding,
    msg: &Value,
) {
    let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
    match mtype {
        "host_tool_call" => {
            let call_id = msg
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(v.to_string()))
                })
                .unwrap_or_default();
            let tool_name = msg
                .get("name")
                .or_else(|| msg.get("toolName"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = msg
                .get("arguments")
                .or_else(|| msg.get("input"))
                .cloned()
                .unwrap_or_else(|| json!({}));

            let reply = match catalog.invoke(binding, tool_name, args) {
                Ok(data) => json!({
                    "type": "host_tool_result",
                    "id": call_id,
                    "ok": true,
                    "result": data,
                }),
                Err(err) => {
                    let code = err.code();
                    let message = err.message();
                    let denied = matches!(err, ToolCallError::Denied { .. });
                    json!({
                        "type": "host_tool_result",
                        "id": call_id,
                        "ok": false,
                        "denied": denied,
                        "error": { "code": code, "message": message },
                    })
                }
            };
            let _ = proc.send_notification(reply).await;
        }
        "child_session"
        | "child_session_started"
        | "child_session_event"
        | "child_session_ended" => {
            let Some(subagent_id) = msg
                .get("childSessionId")
                .or_else(|| msg.get("subagentId"))
                .or_else(|| msg.get("sessionId"))
                .or_else(|| msg.get("id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            else {
                return;
            };
            let title_opt = msg
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let retired = mtype == "child_session_ended"
                || msg
                    .get("retired")
                    .or_else(|| msg.get("completed"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || matches!(
                    msg.get("status").and_then(Value::as_str),
                    Some("completed" | "failed" | "cancelled" | "retired")
                );

            let (title, turn_id) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let entry = st
                    .child_sessions
                    .entry(subagent_id.clone())
                    .or_insert_with(|| title_opt.clone());
                if title_opt.is_some() {
                    *entry = title_opt.clone();
                }
                let t = entry.clone();
                if retired {
                    st.child_sessions.remove(&subagent_id);
                }
                (t, st.active_turn_id.clone())
            };

            let item = msg.get("item").cloned().unwrap_or_else(|| msg.clone());
            let _ = events.send(AgentStreamEvent::SubagentTimelineItem {
                subagent_id,
                title,
                item,
                turn_id,
                retired,
            });
        }
        "async_job_started" | "background_job_started" => {
            if let Some(job_id) = msg
                .get("jobId")
                .or_else(|| msg.get("job_id"))
                .or_else(|| msg.get("id"))
                .and_then(Value::as_str)
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_jobs.insert(job_id.to_owned());
                st.is_settled = false;
            }
        }
        "async_job_completed"
        | "async_job_failed"
        | "async_job_cancelled"
        | "background_job_done" => {
            if let Some(job_id) = msg
                .get("jobId")
                .or_else(|| msg.get("job_id"))
                .or_else(|| msg.get("id"))
                .and_then(Value::as_str)
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_jobs.remove(job_id);
                if st.pending_jobs.is_empty() && st.status != AgentStatus::Running {
                    st.is_settled = true;
                }
            }
        }
        "settled" | "agent_settled" => {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.is_settled = st.pending_jobs.is_empty();
        }
        "extension_ui_request" | "permission_request" => {
            let Some(req_id) = msg.get("id").and_then(Value::as_str) else {
                return;
            };
            let (agent_id, turn_id) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_permissions.insert(req_id.to_owned());
                (st.session_id.clone(), st.active_turn_id.clone())
            };
            let _ = events.send(AgentStreamEvent::PermissionRequested {
                request: PermissionRequest {
                    permission_id: req_id.to_owned(),
                    agent_id,
                    turn_id,
                    tool_name: msg
                        .get("toolName")
                        .and_then(Value::as_str)
                        .unwrap_or("omp:permission")
                        .to_owned(),
                    title: msg
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    description: msg
                        .get("message")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    input: msg.clone(),
                    options: vec![
                        PermissionOption {
                            option_id: "allow".to_owned(),
                            label: "Allow".to_owned(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "deny".to_owned(),
                            label: "Deny".to_owned(),
                            kind: PermissionOptionKind::RejectOnce,
                            description: None,
                        },
                    ],
                    is_question: false,
                    questions: Vec::new(),
                },
            });
        }
        "message_update" | "tool_execution_start" | "tool_execution_end" => {
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item: msg.clone(),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: None,
            });
        }
        _ => {}
    }
}

fn parse_omp_models(resp: &Value) -> Vec<AgentModelDefinition> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?;
            let label = item
                .get("label")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(id);
            Some(AgentModelDefinition {
                provider: OMP_PROVIDER_ID.to_owned(),
                id: id.to_owned(),
                aliases: Vec::new(),
                label: label.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                is_default: item.get("isDefault").and_then(Value::as_bool),
                is_selectable: Some(true),
                thinking_options: Vec::new(),
                default_thinking_option_id: None,
                metadata: BTreeMap::new(),
            })
        })
        .collect()
}

fn parse_omp_commands(resp: &Value) -> Vec<AgentSlashCommand> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("commands")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Value::as_str)?;
            Some(AgentSlashCommand {
                name: name.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                argument_hint: None,
                kind: "extension".to_owned(),
            })
        })
        .collect()
}

fn map_rpc_error(err: JsonlRpcError) -> AgentProviderError {
    AgentProviderError::Other {
        code: err.code(),
        message: err.to_string(),
    }
}
