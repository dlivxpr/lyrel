//! `OmpProvider` configuration, native tool descriptors, discovery, and `ProviderClient` impl.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::history_import::*;
use super::session::*;
use super::stream_events::*;
use crate::agents::ImportedSessionHistory;
use crate::agents::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentProviderError, AgentSession,
    AgentSessionConfig, BinaryFingerprint, BoxFuture, CatalogRefreshPolicy,
    ImportableProviderSession, LaunchWrap, ProviderCatalog, ProviderClient,
    ProviderInstallationHooks, resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_tools::{AgentMcpBinding, LyrelToolCatalog, ToolFilter};
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::jsonl_rpc::{
    DEFAULT_CONTROL_TIMEOUT, DEFAULT_FORCE_SHUTDOWN_TIMEOUT, DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
    GracefulSignalScope, JsonlRpcConfig, JsonlRpcProcess, LedgerRegistration,
};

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

/// Pure-Rust **OMP** [`ProviderClient`] driving `omp --mode rpc-ui` (default-disabled built-in).
pub struct OmpProvider {
    pub(super) config: OmpConfig,
    pub(super) enabled: Arc<AtomicBool>,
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

    pub(super) async fn spawn_rpc(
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
        env.extend(args.custom_env.iter().map(|(k, v)| (k.clone(), v.clone())));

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
            imported.sort_by(|a, b| {
                b.timestamp
                    .cmp(&a.timestamp)
                    .then_with(|| a.path.cmp(&b.path))
            });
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
                let (title, first_prompt, last_prompt) =
                    extract_omp_session_previews(&sess.entries);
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

    fn import_session_history(
        &self,
        requested_handle: &str,
        canonical: Option<&AgentPersistenceHandle>,
        _credentials_dir: Option<&Path>,
    ) -> ImportedSessionHistory {
        import_omp_session_history(requested_handle, canonical)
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
