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
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, AgentThinkingOption, BinaryFingerprint,
    BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, OutOfBandCommandResult,
    PermissionOption, PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog,
    ProviderClient, ProviderControlDefinition, ProviderInstallationHooks, RewindResult,
    RewindScope, SteerOptions, SteerResult, resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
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
                "label": tool.name,
                "description": tool.description,
                "parameters": tool.input_schema,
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
        args: OmpSpawnArgs<'_>,
    ) -> Result<(Arc<JsonlRpcProcess>, GracefulSignalScope), AgentProviderError> {
        let (_, approval_mode) = resolve_omp_approval_mode(args.mode);
        let mut argv = vec![
            "--mode".to_owned(),
            "rpc-ui".to_owned(),
            "--approval-mode".to_owned(),
            approval_mode.to_owned(),
        ];
        if let Some(file) = args.session_file {
            argv.push("--session".to_owned());
            argv.push(file.to_owned());
        }
        if let Some(m) = args.model {
            argv.push("--model".to_owned());
            argv.push(m.to_owned());
        }
        if args.catalog_mode {
            argv.push("--no-skills".to_owned());
            argv.push("--no-session".to_owned());
            argv.push("--no-title".to_owned());
        }
        argv.extend(self.config.extra_args.iter().cloned());
        argv.extend(args.custom_args.iter().cloned());

        let effective_wrap = args.launch_wrap.or_else(|| self.config.launch_wrap.clone());
        let signal_scope =
            effective_signal_scope(effective_wrap.as_ref(), self.config.wrapped_signal_scope);

        let mut env = self.config.env.clone();
        env.extend(
            args.custom_env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );

        let ledger_registration = self
            .config
            .ledger
            .as_ref()
            .map(|ledger| LedgerRegistration {
                ledger: Arc::clone(ledger),
                provider: OMP_PROVIDER_ID.to_owned(),
                kind: args
                    .agent_id
                    .map(|id| format!("omp-rpc-ui:{id}"))
                    .unwrap_or_else(|| "omp-rpc-ui".to_owned()),
            });

        let rpc_config = JsonlRpcConfig {
            program: self.config.command.clone(),
            args: argv,
            cwd: args.cwd.map(PathBuf::from),
            env,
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

        let (custom_env, custom_args) = extract_omp_custom_env_and_args(&config);
        let (resolved_mode, _) = resolve_omp_approval_mode(config.mode.as_deref());
        let (proc, signal_scope) = self
            .spawn_rpc(OmpSpawnArgs {
                cwd: Some(&config.cwd),
                session_file: session_file_arg.as_deref(),
                model: config.model.as_deref(),
                mode: Some(resolved_mode),
                catalog_mode: false,
                launch_wrap: config.launch_wrap.clone(),
                agent_id: Some(&config.agent_id),
                custom_env: &custom_env,
                custom_args: &custom_args,
            })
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

        register_omp_host_tools(&proc, &host_tools).await?;

        let mut session_id = handle
            .as_ref()
            .map(|h| h.session_id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut session_file = session_file_arg;
        let mut parent_session = handle
            .as_ref()
            .and_then(|h| h.metadata.get("parentSession").and_then(Value::as_str))
            .map(ToOwned::to_owned);

        let mut fast_mode_enabled: Option<bool> = None;
        let mut fast_mode_supported = false;
        let mut current_thinking_level: Option<String> = None;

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
            if let Some(level) = data.get("thinkingLevel").and_then(Value::as_str) {
                current_thinking_level = Some(level.to_owned());
            }
            let enabled_opt = data.get("fastModeEnabled").and_then(Value::as_bool);
            let active_opt = data.get("fastModeActive").and_then(Value::as_bool);
            if let (Some(enabled), Some(_active)) = (enabled_opt, active_opt) {
                fast_mode_supported = true;
                fast_mode_enabled = Some(enabled);
            }
        }

        if let Some(ref requested_thinking) = config.thinking
            && current_thinking_level.as_deref() != Some(requested_thinking.as_str())
        {
            let _ = proc
                .request(json!({ "type": "set_thinking_level", "level": requested_thinking }))
                .await;
            current_thinking_level = Some(requested_thinking.clone());
        }

        if let Some(requested_fast) = config
            .provider_options
            .get("fast_mode")
            .and_then(Value::as_bool)
            && fast_mode_supported
            && fast_mode_enabled != Some(requested_fast)
        {
            let _ = proc
                .request(json!({ "type": "set_fast_mode", "enabled": requested_fast }))
                .await;
            fast_mode_enabled = Some(requested_fast);
        }

        let sessions_dir = self
            .config
            .sessions_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-omp-sessions"));

        let session = OmpAgentSession::new(
            session_id,
            config.agent_id,
            config.cwd,
            session_file,
            parent_session,
            config.model,
            Some(resolved_mode.to_owned()),
            current_thinking_level.or(config.thinking),
            fast_mode_enabled,
            fast_mode_supported,
            config.internal,
            config.launch_wrap,
            signal_scope,
            proc,
            self.config.clone(),
            custom_env,
            custom_args,
            Arc::clone(&self.config.tool_catalog),
            binding,
            host_tools,
            sessions_dir,
        );
        Ok(Arc::new(session))
    }
}

impl ProviderClient for OmpProvider {
    fn provider_id(&self) -> &str {
        OMP_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "oh-my-pi"
    }

    fn description(&self) -> &str {
        "Interactive coding agent harness with native tools and thinking controls"
    }

    fn docs_url(&self) -> Option<&str> {
        Some("https://github.com/can1357/oh-my-pi")
    }

    fn default_mode_id(&self) -> Option<&str> {
        Some("full")
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let configured_dir = self.config.sessions_dir.clone();
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            let roots = resolve_omp_session_roots(configured_dir);
            let mut imported = Vec::new();
            for root in roots {
                if !root.is_dir() {
                    continue;
                }
                collect_omp_sessions_recursive(&root, &mut imported);
            }
            imported.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| a.path.cmp(&b.path)));
            let mut out = Vec::new();
            for sess in imported {
                if let Some(ref target_cwd) = cwd_filter {
                    let matches_cwd = sess
                        .cwd
                        .as_deref()
                        .is_some_and(|c| c == target_cwd || normalize_cwd_eq(c, target_cwd));
                    if !matches_cwd {
                        continue;
                    }
                }
                let (title, first_prompt, last_prompt) = extract_omp_session_previews(&sess.entries);
                if let Some(ref q) = query_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {} {}",
                        sess.session_id,
                        title.as_deref().unwrap_or_default(),
                        first_prompt.as_deref().unwrap_or_default(),
                        sess.cwd.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                out.push(ImportableProviderSession {
                    provider_handle_id: sess.path.clone(),
                    cwd: sess.cwd.unwrap_or_default(),
                    title,
                    first_prompt_preview: first_prompt,
                    last_prompt_preview: last_prompt,
                    last_activity_at: sess.timestamp.unwrap_or_default(),
                });
                if limit > 0 && out.len() >= limit {
                    break;
                }
            }
            Ok(out)
        })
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
        if !self.is_enabled() {
            return None;
        }
        resolve_binary_on_path(&self.config.command).and_then(|p| stat_binary_fingerprint(&p))
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.launch_wrap.clone()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        Some(Arc::new(CliProviderInstallationHooks {
            provider: OMP_PROVIDER_ID.to_owned(),
            binary: self.config.command.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn requires_configuration(&self) -> bool {
        false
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
                    controls: Vec::new(),
                });
            }
            if cancel.is_cancelled() {
                return Err(AgentProviderError::Cancelled);
            }
            let empty_env = BTreeMap::new();
            let empty_args = Vec::new();
            let (proc, _) = tokio::select! {
                _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
                res = self.spawn_rpc(OmpSpawnArgs {
                    cwd: cwd_owned.as_deref(),
                    session_file: None,
                    model: None,
                    mode: Some("full"),
                    catalog_mode: true,
                    launch_wrap: None,
                    agent_id: Some("catalog"),
                    custom_env: &empty_env,
                    custom_args: &empty_args,
                }) => res?,
            };
            let models_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_available_models" })) => res,
            };
            let mut cmds_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_available_commands" })) => res,
            };
            let mut slash_commands = cmds_res
                .as_ref()
                .ok()
                .map(parse_omp_commands)
                .unwrap_or_default();
            if cmds_res.is_err() || slash_commands.is_empty() {
                cmds_res = tokio::select! {
                    _ = cancel.cancelled() => {
                        proc.shutdown().await;
                        return Err(AgentProviderError::Cancelled);
                    }
                    res = proc.request(json!({ "type": "get_commands" })) => res,
                };
                let legacy = cmds_res.map(|r| parse_omp_commands(&r)).unwrap_or_default();
                if !legacy.is_empty() {
                    slash_commands = legacy;
                }
            }
            let state_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_state" })) => res,
            };
            proc.shutdown().await;

            let mut models = models_res.map(|r| parse_omp_models(&r)).unwrap_or_default();
            if let Ok(ref state) = state_res {
                let data = state.get("data").unwrap_or(state);
                mark_omp_default_model(&mut models, data);
            }
            let controls = state_res
                .ok()
                .map(|r| parse_omp_controls(&r))
                .unwrap_or_default();

            Ok(ProviderCatalog {
                provider: OMP_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: Self::omp_capabilities(),
                models,
                modes: omp_modes(),
                slash_commands,
                controls,
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let enabled = self.is_enabled();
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

struct OmpSpawnArgs<'a> {
    cwd: Option<&'a str>,
    session_file: Option<&'a str>,
    model: Option<&'a str>,
    mode: Option<&'a str>,
    catalog_mode: bool,
    launch_wrap: Option<LaunchWrap>,
    agent_id: Option<&'a str>,
    custom_env: &'a BTreeMap<String, String>,
    custom_args: &'a [String],
}

struct ActiveOmpTool {
    name: String,
    title: String,
    args: Value,
}

struct OmpSessionState {
    session_id: String,
    session_file: Option<String>,
    parent_session: Option<String>,
    status: AgentStatus,
    active_turn_id: Option<String>,
    active_turn_gen: Option<u64>,
    model: Option<String>,
    mode: Option<String>,
    thinking: Option<String>,
    fast_mode_enabled: Option<bool>,
    fast_mode_supported: bool,
    is_settled: bool,
    pending_jobs: HashSet<String>,
    child_sessions: HashMap<String, Option<String>>,
    pending_permissions: HashSet<String>,
    streaming_thinking: HashMap<u64, String>,
    streaming_text: HashMap<u64, String>,
    active_tools: HashMap<String, ActiveOmpTool>,
}

/// Live OMP agent session backed by [`JsonlRpcProcess`].
pub struct OmpAgentSession {
    initial_session_id: String,
    agent_id: String,
    session_nonce: String,
    cwd: String,
    internal: bool,
    launch_wrap: Option<LaunchWrap>,
    signal_scope: GracefulSignalScope,
    provider_config: OmpConfig,
    custom_env: BTreeMap<String, String>,
    custom_args: Vec<String>,
    tool_catalog: Arc<LyrelToolCatalog>,
    binding: AgentMcpBinding,
    host_tools: Vec<Value>,
    proc: Mutex<Arc<JsonlRpcProcess>>,
    events: broadcast::Sender<AgentStreamEvent>,
    state: Arc<Mutex<OmpSessionState>>,
    sessions_dir: PathBuf,
    turn_seq: AtomicU64,
    turn_gen: AtomicU64,
    turn_abort_notify: Arc<Notify>,
    closed: AtomicBool,
    event_pump: Mutex<Option<JoinHandle<()>>>,
    turn_lock: AsyncMutex<()>,
}

impl OmpAgentSession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        session_id: String,
        agent_id: String,
        cwd: String,
        session_file: Option<String>,
        parent_session: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        thinking: Option<String>,
        fast_mode_enabled: Option<bool>,
        fast_mode_supported: bool,
        internal: bool,
        launch_wrap: Option<LaunchWrap>,
        signal_scope: GracefulSignalScope,
        proc: Arc<JsonlRpcProcess>,
        provider_config: OmpConfig,
        custom_env: BTreeMap<String, String>,
        custom_args: Vec<String>,
        tool_catalog: Arc<LyrelToolCatalog>,
        binding: AgentMcpBinding,
        host_tools: Vec<Value>,
        sessions_dir: PathBuf,
    ) -> Self {
        let (events, _) = broadcast::channel(512);
        let state = Arc::new(Mutex::new(OmpSessionState {
            session_id: session_id.clone(),
            session_file,
            parent_session,
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_gen: None,
            model,
            mode,
            thinking,
            fast_mode_enabled,
            fast_mode_supported,
            is_settled: true,
            pending_jobs: HashSet::new(),
            child_sessions: HashMap::new(),
            pending_permissions: HashSet::new(),
            streaming_thinking: HashMap::new(),
            streaming_text: HashMap::new(),
            active_tools: HashMap::new(),
        }));

        let event_pump = spawn_omp_event_pump(
            &proc,
            Arc::clone(&state),
            events.clone(),
            Arc::clone(&tool_catalog),
            binding.clone(),
        );

        let session_nonce = Uuid::new_v4().simple().to_string()[..8].to_owned();
        Self {
            initial_session_id: session_id,
            agent_id,
            session_nonce,
            cwd,
            internal,
            launch_wrap,
            signal_scope,
            provider_config,
            custom_env,
            custom_args,
            tool_catalog,
            binding,
            host_tools,
            proc: Mutex::new(proc),
            events,
            state,
            sessions_dir,
            turn_seq: AtomicU64::new(1),
            turn_gen: AtomicU64::new(1),
            turn_abort_notify: Arc::new(Notify::new()),
            closed: AtomicBool::new(false),
            event_pump: Mutex::new(Some(event_pump)),
            turn_lock: AsyncMutex::new(()),
        }
    }

    fn current_proc(&self) -> Arc<JsonlRpcProcess> {
        Arc::clone(&self.proc.lock().unwrap_or_else(|e| e.into_inner()))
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
            let proc = self.current_proc();
            if self.closed.load(Ordering::SeqCst) || !proc.is_alive() {
                return Err(AgentProviderError::Other {
                    code: "omp_session_closed",
                    message: "OMP session is closed".to_owned(),
                });
            }

            let turn_id = format!(
                "omp-turn-{}-{}",
                self.session_nonce,
                self.turn_seq.fetch_add(1, Ordering::Relaxed)
            );
            let my_gen = self.turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                st.active_turn_gen = Some(my_gen);
                st.is_settled = false;
                st.streaming_thinking.clear();
                st.streaming_text.clear();
                st.active_tools.clear();
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = self.events.send(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            let _ = self.events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: Some(format!("omp-user:{turn_id}")),
            });

            let mut rx = proc.subscribe();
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

            proc.send_unbounded(payload)
                .await
                .map_err(map_rpc_error)?;

            let mut interrupted = false;
            let error;
            let mut explicitly_settled = true;
            loop {
                if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                    interrupted = true;
                    error = None;
                    break;
                }
                tokio::select! {
                    biased;
                    _ = self.turn_abort_notify.notified() => {
                        if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                            interrupted = true;
                            error = None;
                            break;
                        }
                    }
                    recv = rx.recv() => {
                        match recv {
                            Ok(JsonlRpcEvent::Message(msg)) => {
                                let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
                                if mtype == "agent_end" || mtype == "turn_completed" {
                                    if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                                        // Stale agent_end from an already-interrupted generation.
                                        continue;
                                    }
                                    let (msg_interrupted, msg_error) = extract_omp_agent_end_outcome(&msg);
                                    interrupted = msg
                                        .get("interrupted")
                                        .or_else(|| msg.get("aborted"))
                                        .and_then(Value::as_bool)
                                        .unwrap_or(msg_interrupted);
                                    error = msg
                                        .get("error")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .or(msg_error);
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
                }
            }

            let next_status = if error.is_some() {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.active_turn_gen == Some(my_gen) {
                    st.status = next_status;
                    st.active_turn_id = None;
                    st.active_turn_gen = None;
                    st.is_settled = explicitly_settled && st.pending_jobs.is_empty();
                }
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
                .current_proc()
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
            let proc = self.current_proc();
            let _ = proc.request(json!({ "type": "abort" })).await;
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
                st.active_turn_id = None;
                st.active_turn_gen = None;
                st.is_settled = st.pending_jobs.is_empty();
                st.pending_permissions.clear();
            }
            self.turn_abort_notify.notify_waiters();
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
            self.current_proc()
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
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(raw_fast) = options.get("fast_mode") {
                if raw_fast.is_null() {
                    return Ok(());
                }
                let enabled = raw_fast
                    .as_bool()
                    .ok_or_else(|| AgentProviderError::Other {
                        code: "provider_options_invalid",
                        message: "OMP option 'fast_mode' must be a boolean".to_owned(),
                    })?;
                self.current_proc()
                    .request(json!({ "type": "set_fast_mode", "enabled": enabled }))
                    .await
                    .map_err(map_rpc_error)?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.fast_mode_enabled = Some(enabled);
                st.fast_mode_supported = true;
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let payload = if let Some((provider, model_id)) = model.split_once('/') {
                json!({ "type": "set_model", "provider": provider, "modelId": model_id })
            } else {
                json!({ "type": "set_model", "modelId": model })
            };
            self.current_proc()
                .request(payload)
                .await
                .map_err(map_rpc_error)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model);
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let (canonical_mode, _) = match mode.as_str() {
                "full" | "default" | "write" | "ask" | "plan" => {
                    resolve_omp_approval_mode(Some(mode.as_str()))
                }
                other => {
                    return Err(AgentProviderError::Other {
                        code: "invalid_mode",
                        message: format!("Unsupported OMP mode '{other}'"),
                    });
                }
            };
            let _turn_guard = self.turn_lock.lock().await;
            let (already_active, running, session_file, current_model, current_thinking, fast_mode) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    st.mode.as_deref() == Some(canonical_mode),
                    st.status == AgentStatus::Running || st.active_turn_id.is_some(),
                    if self.internal {
                        None
                    } else {
                        st.session_file.clone()
                    },
                    st.model.clone(),
                    st.thinking.clone(),
                    st.fast_mode_enabled,
                )
            };
            if already_active {
                return Ok(());
            }
            if running {
                return Err(AgentProviderError::Other {
                    code: "omp_turn_active",
                    message: "Change approval mode once the current turn ends".to_owned(),
                });
            }

            let temp_provider = OmpProvider::new(self.provider_config.clone());
            temp_provider.set_enabled(true);
            let (new_proc, _) = temp_provider
                .spawn_rpc(OmpSpawnArgs {
                    cwd: Some(&self.cwd),
                    session_file: session_file.as_deref(),
                    model: current_model.as_deref(),
                    mode: Some(canonical_mode),
                    catalog_mode: false,
                    launch_wrap: self.launch_wrap.clone(),
                    agent_id: Some(&self.agent_id),
                    custom_env: &self.custom_env,
                    custom_args: &self.custom_args,
                })
                .await?;

            if let Err(err) = register_omp_host_tools(&new_proc, &self.host_tools).await {
                new_proc.shutdown().await;
                return Err(err);
            }
            if let Some(ref level) = current_thinking {
                let _ = new_proc
                    .request(json!({ "type": "set_thinking_level", "level": level }))
                    .await;
            }
            if let Some(enabled) = fast_mode {
                let _ = new_proc
                    .request(json!({ "type": "set_fast_mode", "enabled": enabled }))
                    .await;
            }

            let new_pump = spawn_omp_event_pump(
                &new_proc,
                Arc::clone(&self.state),
                self.events.clone(),
                Arc::clone(&self.tool_catalog),
                self.binding.clone(),
            );
            let old_proc = {
                let mut guard = self.proc.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut *guard, new_proc)
            };
            if let Some(old_pump) = self
                .event_pump
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(new_pump)
            {
                old_pump.abort();
            }
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.mode = Some(canonical_mode.to_owned());
                st.active_tools.clear();
                st.streaming_text.clear();
                st.streaming_thinking.clear();
            }
            old_proc.shutdown().await;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                self.current_proc()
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

            self.current_proc()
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
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            self.turn_abort_notify.notify_waiters();
            self.current_proc().shutdown().await;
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
            st.active_turn_gen = None;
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
            let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
            if mtype == "extension_ui_request" {
                match method {
                    "notify" => {
                        if let Some(message) = msg
                            .get("message")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            let turn_id = state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .active_turn_id
                                .clone();
                            let _ = events.send(AgentStreamEvent::TimelineItem {
                                item: json!({
                                    "type": "extension_ui_notice",
                                    "method": "notify",
                                    "title": msg.get("title"),
                                    "message": message,
                                    "notifyType": msg.get("notifyType"),
                                }),
                                turn_id,
                                turn_trigger: false,
                                client_message_id: None,
                                identity: msg
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(|id| format!("omp-ui:{id}")),
                            });
                        }
                        return;
                    }
                    "setStatus" | "cancel" => {
                        return;
                    }
                    "setWidget" | "setTitle" | "setEditorText" | "set_editor_text" => {
                        if let Some(req_id) = msg.get("id").and_then(Value::as_str) {
                            let _ = proc
                                .send_notification(json!({
                                    "type": "extension_ui_response",
                                    "id": req_id,
                                    "cancelled": true,
                                }))
                                .await;
                        }
                        return;
                    }
                    _ => {}
                }
            }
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
        "message_update" => {
            let Some(ev) = msg
                .get("assistantMessageEvent")
                .or_else(|| msg.get("event"))
            else {
                return;
            };
            let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or_default();
            let content_idx = ev.get("contentIndex").and_then(Value::as_u64).unwrap_or(0);
            match ev_type {
                "thinking_start" | "thinking_delta" | "thinking_end" => {
                    let (turn_id, full_text) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let tid = st.active_turn_id.clone();
                        let entry = st.streaming_thinking.entry(content_idx).or_default();
                        if ev_type == "thinking_delta" {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                                entry.push_str(delta);
                            }
                        } else if ev_type == "thinking_end"
                            && let Some(content) = ev.get("content").and_then(Value::as_str)
                        {
                            *entry = content.to_owned();
                        }
                        (tid, entry.clone())
                    };
                    if full_text.is_empty() {
                        return;
                    }
                    let turn_key = turn_id.as_deref().unwrap_or("turn");
                    let identity = Some(format!("omp-thinking:{turn_key}:{content_idx}"));
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "reasoning",
                            "text": full_text,
                            "contentIndex": content_idx,
                        }),
                        turn_id,
                        turn_trigger: false,
                        client_message_id: None,
                        identity,
                    });
                }
                "text_start" | "text_delta" | "text_end" => {
                    let (turn_id, full_text) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let tid = st.active_turn_id.clone();
                        let entry = st.streaming_text.entry(content_idx).or_default();
                        if ev_type == "text_delta" {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                                entry.push_str(delta);
                            }
                        } else if ev_type == "text_end"
                            && let Some(content) = ev.get("content").and_then(Value::as_str)
                        {
                            *entry = content.to_owned();
                        }
                        (tid, entry.clone())
                    };
                    if full_text.is_empty() {
                        return;
                    }
                    let turn_key = turn_id.as_deref().unwrap_or("turn");
                    let msg_id = msg
                        .get("message")
                        .and_then(|m| m.get("responseId"))
                        .and_then(Value::as_str)
                        .map(|r| format!("{r}:{content_idx}"))
                        .unwrap_or_else(|| format!("omp-msg:{turn_key}:{content_idx}"));
                    let identity = Some(format!("omp-text:{turn_key}:{content_idx}"));
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "assistant_message",
                            "text": full_text,
                            "messageId": msg_id,
                        }),
                        turn_id,
                        turn_trigger: false,
                        client_message_id: None,
                        identity,
                    });
                }
                _ => {}
            }
        }
        "tool_execution_start" => {
            let tool_name = msg
                .get("toolName")
                .or_else(|| msg.get("tool_name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let tool_call_id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or(tool_name)
                .to_owned();
            let args = msg.get("args").cloned().unwrap_or(Value::Null);
            let title = tool_name.to_owned();
            let turn_id = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_tools.insert(
                    tool_call_id.clone(),
                    ActiveOmpTool {
                        name: tool_name.to_owned(),
                        title: title.clone(),
                        args: args.clone(),
                    },
                );
                st.active_turn_id.clone()
            };
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": tool_call_id,
                    "toolCallId": tool_call_id,
                    "name": tool_name,
                    "toolName": tool_name,
                    "title": title,
                    "status": "running",
                    "input": args,
                }),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("omp-tool:{tool_call_id}")),
            });
        }
        "tool_execution_end" => {
            let tool_call_id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned();
            let is_error = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let result_val = msg.get("result").cloned().unwrap_or(Value::Null);
            let (turn_id, prior) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let prev = st.active_tools.remove(&tool_call_id);
                (st.active_turn_id.clone(), prev)
            };
            let tool_name = prior
                .as_ref()
                .map(|p| p.name.clone())
                .or_else(|| {
                    msg.get("toolName")
                        .or_else(|| msg.get("tool_name"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "tool".to_owned());
            let title = prior
                .as_ref()
                .map(|p| p.title.clone())
                .unwrap_or_else(|| tool_name.clone());
            let args = prior
                .as_ref()
                .map(|p| p.args.clone())
                .unwrap_or(Value::Null);
            let status = if is_error { "failed" } else { "completed" };
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": tool_call_id,
                    "toolCallId": tool_call_id,
                    "name": tool_name,
                    "toolName": tool_name,
                    "title": title,
                    "status": status,
                    "input": args,
                    "output": result_val,
                }),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("omp-tool:{tool_call_id}")),
            });
        }
        "message_end" | "usage" | "turn_completed" => {
            if let Some((input_tokens, output_tokens)) = extract_omp_usage(msg) {
                let _ = events.send(AgentStreamEvent::UsageUpdated {
                    input_tokens,
                    output_tokens,
                });
            }
        }
        "agent_end" => {
            let (_, msg_error) = extract_omp_agent_end_outcome(msg);
            let has_err = msg_error.is_some()
                || msg.get("error").is_some_and(|v| !v.is_null());
            let explicitly_settled = msg
                .get("isSettled")
                .or_else(|| msg.get("is_settled"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if st.active_turn_gen.is_none() {
                st.active_turn_id = None;
                st.status = if has_err {
                    AgentStatus::Error
                } else {
                    AgentStatus::Idle
                };
                st.is_settled = explicitly_settled && st.pending_jobs.is_empty();
            }
            st.active_tools.clear();
            st.streaming_text.clear();
            st.streaming_thinking.clear();
        }
        _ => {}
    }
}

/// Canonical OMP permission modes matching Paseo `OMP_MODES`.
fn omp_modes() -> Vec<AgentModeDefinition> {
    vec![
        AgentModeDefinition {
            id: "full".to_owned(),
            label: "Full Access".to_owned(),
            description: Some(
                "Launches OMP with yolo approval mode so tools run without prompts.".to_owned(),
            ),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "write".to_owned(),
            label: "Write Approval".to_owned(),
            description: Some(
                "Launches OMP with write approval mode — reads are free, writes require approval."
                    .to_owned(),
            ),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "ask".to_owned(),
            label: "Always Ask".to_owned(),
            description: Some(
                "Launches OMP with always-ask approval mode for write and exec tools.".to_owned(),
            ),
            ..Default::default()
        },
    ]
}

fn resolve_omp_approval_mode(mode: Option<&str>) -> (&'static str, &'static str) {
    match mode {
        Some("write") => ("write", "write"),
        Some("ask") | Some("plan") => ("ask", "always-ask"),
        _ => ("full", "yolo"),
    }
}

async fn register_omp_host_tools(
    proc: &Arc<JsonlRpcProcess>,
    host_tools: &[Value],
) -> Result<(), AgentProviderError> {
    if let Err(err) = proc
        .request(json!({
            "type": "register_host_tools",
            "tools": host_tools,
        }))
        .await
    {
        let msg = err.to_string();
        if msg.contains("Unknown command") || msg.contains("unknown") {
            proc.request(json!({
                "type": "set_host_tools",
                "tools": host_tools,
            }))
            .await
            .map_err(map_rpc_error)?;
        } else {
            return Err(map_rpc_error(err));
        }
    }
    Ok(())
}

fn spawn_omp_event_pump(
    proc: &Arc<JsonlRpcProcess>,
    pump_state: Arc<Mutex<OmpSessionState>>,
    pump_events: broadcast::Sender<AgentStreamEvent>,
    tool_catalog: Arc<LyrelToolCatalog>,
    binding: AgentMcpBinding,
) -> JoinHandle<()> {
    let mut rx = proc.subscribe();
    let pump_proc = Arc::clone(proc);
    tokio::spawn(async move {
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
                    guard.active_turn_gen = None;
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
    })
}

pub(crate) fn extract_custom_env_and_args(
    provider_options: &BTreeMap<String, Value>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut env = BTreeMap::new();
    if let Some(obj) = provider_options
        .get("customEnv")
        .or_else(|| provider_options.get("custom_env"))
        .and_then(Value::as_object)
    {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                env.insert(k.clone(), s.to_owned());
            } else if !v.is_null() {
                env.insert(k.clone(), v.to_string());
            }
        }
    }
    let mut args = Vec::new();
    if let Some(arr) = provider_options
        .get("customArgs")
        .or_else(|| provider_options.get("custom_args"))
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                args.push(s.to_owned());
            }
        }
    }
    (env, args)
}

pub(crate) fn merge_session_custom_env_and_args(
    config: &AgentSessionConfig,
) -> (BTreeMap<String, String>, Vec<String>) {
    let (mut env, mut args) = extract_custom_env_and_args(&config.provider_options);
    env.extend(
        config
            .custom_env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    args.extend(config.custom_args.iter().cloned());
    (env, args)
}

fn extract_omp_custom_env_and_args(
    config: &AgentSessionConfig,
) -> (BTreeMap<String, String>, Vec<String>) {
    merge_session_custom_env_and_args(config)
}

const OMP_THINKING_OPTIONS: [(&str, &str, bool); 9] = [
    ("auto", "Auto", false),
    ("off", "Off", false),
    ("minimal", "Minimal", false),
    ("low", "Low", false),
    ("medium", "Medium", true),
    ("high", "High", false),
    ("xhigh", "XHigh", false),
    ("max", "Max", false),
    ("persistent", "Persistent", false),
];

fn resolve_omp_thinking_options(item: &Value) -> (Vec<AgentThinkingOption>, Option<String>) {
    let reasoning = item
        .get("reasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !reasoning {
        return (Vec::new(), None);
    }
    let efforts: HashSet<String> = item
        .get("thinking")
        .and_then(|t| t.get("efforts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let filtered: Vec<(&str, &str, bool)> = OMP_THINKING_OPTIONS
        .iter()
        .copied()
        .filter(|(id, _, _)| efforts.contains(*id))
        .collect();
    if filtered.is_empty() {
        let fallback = OMP_THINKING_OPTIONS
            .iter()
            .filter(|(id, _, _)| *id != "persistent")
            .map(|(id, label, is_def)| AgentThinkingOption {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
                is_default: is_def.then_some(true),
            })
            .collect();
        return (fallback, Some("medium".to_owned()));
    }
    let reported_default = item
        .get("thinking")
        .and_then(|t| t.get("defaultLevel"))
        .and_then(Value::as_str);
    let default_id = reported_default
        .filter(|d| filtered.iter().any(|(id, _, _)| id == d))
        .unwrap_or(filtered[0].0)
        .to_owned();
    let mut options = Vec::with_capacity(filtered.len() + 1);
    let (auto_id, auto_label, _) = OMP_THINKING_OPTIONS[0];
    options.push(AgentThinkingOption {
        id: auto_id.to_owned(),
        label: auto_label.to_owned(),
        is_default: (default_id == auto_id).then_some(true),
    });
    for (id, label, _) in filtered {
        if id == "auto" {
            continue;
        }
        options.push(AgentThinkingOption {
            id: id.to_owned(),
            label: label.to_owned(),
            is_default: (default_id == id).then_some(true),
        });
    }
    (options, Some(default_id))
}

fn parse_omp_controls(resp: &Value) -> Vec<ProviderControlDefinition> {
    let data = resp.get("data").unwrap_or(resp);
    let enabled = data.get("fastModeEnabled").and_then(Value::as_bool);
    let active = data.get("fastModeActive").and_then(Value::as_bool);
    let (Some(enabled), Some(_active)) = (enabled, active) else {
        return Vec::new();
    };
    vec![ProviderControlDefinition {
        key: "fast_mode".to_owned(),
        label: "Fast".to_owned(),
        control_type: "toggle".to_owned(),
        default_value: Some(Value::Bool(enabled)),
        choices: Vec::new(),
        icon: Some("zap".to_owned()),
        tooltip: None,
        desktop_trigger: Some("icon".to_owned()),
    }]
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
            let raw_id = item.get("id").and_then(Value::as_str)?;
            let upstream = item
                .get("provider")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let full_id = match upstream {
                Some(p) if !raw_id.contains('/') => format!("{p}/{raw_id}"),
                _ => raw_id.to_owned(),
            };
            let label = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(raw_id);
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| upstream.map(|_| full_id.clone()));
            let mut metadata = BTreeMap::new();
            if let Some(p) = upstream {
                metadata.insert("provider".to_owned(), Value::String(p.to_owned()));
                metadata.insert("modelId".to_owned(), Value::String(raw_id.to_owned()));
            }
            if let Some(ctx) = item
                .get("contextWindow")
                .or_else(|| item.get("context_window"))
            {
                metadata.insert("contextWindow".to_owned(), ctx.clone());
            }
            if let Some(max_tok) = item.get("maxTokens").or_else(|| item.get("max_tokens")) {
                metadata.insert("maxTokens".to_owned(), max_tok.clone());
            }
            let (thinking_options, default_thinking_option_id) = resolve_omp_thinking_options(item);
            Some(AgentModelDefinition {
                provider: OMP_PROVIDER_ID.to_owned(),
                id: full_id,
                aliases: Vec::new(),
                label: label.to_owned(),
                description,
                is_default: item.get("isDefault").and_then(Value::as_bool),
                is_selectable: Some(true),
                thinking_options,
                default_thinking_option_id,
                metadata,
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

fn mark_omp_default_model(models: &mut [AgentModelDefinition], state_data: &Value) {
    let Some(active_model) = state_data.get("model") else {
        return;
    };
    let active_id = active_model
        .get("id")
        .or_else(|| active_model.get("modelId"))
        .and_then(Value::as_str);
    let active_provider = active_model.get("provider").and_then(Value::as_str);
    let Some(active_id) = active_id else {
        return;
    };
    let composed = active_provider.map(|p| format!("{p}/{active_id}"));
    for m in models {
        let model_id_meta = m.metadata.get("modelId").and_then(Value::as_str);
        let matches = m.id == active_id
            || composed.as_deref() == Some(m.id.as_str())
            || model_id_meta == Some(active_id);
        if matches {
            m.is_default = Some(true);
        }
    }
}

fn extract_omp_agent_end_outcome(msg: &Value) -> (bool, Option<String>) {
    let Some(messages) = msg.get("messages").and_then(Value::as_array) else {
        return (false, None);
    };
    for m in messages.iter().rev() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or_default();
        if role != "assistant" {
            continue;
        }
        let stop_reason = m
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if stop_reason == "aborted" {
            return (true, None);
        }
        if stop_reason == "error" {
            let err_msg = m
                .get("errorMessage")
                .or_else(|| m.get("error"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| Some("OMP agent error".to_owned()));
            return (false, err_msg);
        }
        return (false, None);
    }
    (false, None)
}

fn extract_omp_usage(msg: &Value) -> Option<(u64, u64)> {
    let usage = msg
        .get("usage")
        .or_else(|| msg.get("message").and_then(|m| m.get("usage")))
        .unwrap_or(msg);
    let input = usage
        .get("input")
        .or_else(|| usage.get("inputTokens"))
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64);
    let output = usage
        .get("output")
        .or_else(|| usage.get("outputTokens"))
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64);
    match (input, output) {
        (Some(i), Some(o)) => Some((i, o)),
        (Some(i), None) => Some((i, 0)),
        (None, Some(o)) => Some((0, o)),
        (None, None) => None,
    }
}

fn resolve_omp_session_roots(configured: Option<PathBuf>) -> Vec<PathBuf> {
    if let Some(dir) = configured {
        return vec![dir];
    }
    let mut roots = Vec::new();
    if let Ok(env_dir) = std::env::var("PI_CODING_AGENT_SESSION_DIR")
        && !env_dir.trim().is_empty()
    {
        roots.push(PathBuf::from(env_dir));
    }
    if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME")
        && !xdg_data.trim().is_empty()
    {
        roots.push(PathBuf::from(xdg_data).join("omp").join("sessions"));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".omp").join("agent").join("sessions"));
        roots.push(home.join(".local").join("share").join("omp").join("sessions"));
    }
    roots
}

fn collect_omp_sessions_recursive(dir: &Path, out: &mut Vec<OmpImportedSession>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_omp_sessions_recursive(&path, out);
        } else if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && let Ok(parsed) = parse_omp_session_file(&path)
        {
            out.push(parsed);
        }
    }
}

fn extract_omp_session_previews(entries: &[Value]) -> (Option<String>, Option<String>, Option<String>) {
    let mut title = None;
    let mut first_prompt = None;
    let mut last_prompt = None;
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) == Some("session_info")
            && let Some(name) = entry.get("name").and_then(Value::as_str)
            && !name.trim().is_empty()
        {
            title = Some(name.trim().to_owned());
        }
        let msg = entry.get("message").unwrap_or(entry);
        if msg.get("role").and_then(Value::as_str) == Some("user")
            && let Some(text) = extract_omp_entry_text(msg)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if first_prompt.is_none() {
                    first_prompt = Some(trimmed.chars().take(160).collect());
                }
                last_prompt = Some(trimmed.chars().take(160).collect());
            }
        }
    }
    if title.is_none() {
        title = first_prompt.clone();
    }
    (title, first_prompt, last_prompt)
}

fn extract_omp_entry_text(msg: &Value) -> Option<String> {
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined.join(" "));
        }
    }
    msg.get("text").and_then(Value::as_str).map(ToOwned::to_owned)
}

fn normalize_cwd_eq(a: &str, b: &str) -> bool {
    let na = a.trim_end_matches('/');
    let nb = b.trim_end_matches('/');
    na == nb
}
