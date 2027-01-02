//! `PiProvider` configuration, prompt preparation, discovery, and `ProviderClient` impl.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::extensions::*;
use super::history_import::*;
use super::session::*;
use super::stream_events::*;
use crate::agents::ImportedSessionHistory;
use crate::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentProviderError, AgentSession, AgentSessionConfig, AgentSlashCommand, BinaryFingerprint,
    BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, ProviderCatalog,
    ProviderClient, ProviderInstallationHooks, resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::jsonl_rpc::{
    DEFAULT_CONTROL_TIMEOUT, DEFAULT_FORCE_SHUTDOWN_TIMEOUT, DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
    GracefulSignalScope, JsonlRpcConfig, JsonlRpcProcess, LedgerRegistration,
};
use crate::providers::omp::merge_session_custom_env_and_args;

/// Canonical provider identifier for Pi.
pub const PI_PROVIDER_ID: &str = "pi";

/// Default CLI executable name for Pi.
pub const PI_DEFAULT_COMMAND: &str = "pi";

/// Number of canonical Pi extensions registered in [`PiExtensionRegistry::default_registry`].
pub const PI_EXTENSION_ADAPTER_COUNT: usize = 11;

/// Configuration for [`PiProvider`].
#[derive(Clone)]
pub struct PiConfig {
    /// Executable path or command name (`shell: false`).
    pub command: String,
    /// Additional CLI flags appended after `--mode rpc`.
    pub extra_args: Vec<String>,
    /// Extra environment variables passed to spawned `pi` processes.
    pub env: BTreeMap<String, String>,
    /// Control-plane timeout (`30s`–`60s` recommended; long turns have NO timeout).
    pub control_timeout: Duration,
    /// Graceful shutdown timeout before force escalation.
    pub graceful_shutdown_timeout: Duration,
    /// Force shutdown timeout after escalation.
    pub force_shutdown_timeout: Duration,
    /// Graceful signal scope for spawned `pi` processes.
    pub graceful_signal_scope: GracefulSignalScope,
    /// Directory storing generated `before_agent_start` system-prompt extensions.
    pub extensions_dir: Option<PathBuf>,
    /// Directory storing persisted images for text-only models.
    pub images_dir: Option<PathBuf>,
    /// Optional managed helper process ledger.
    pub ledger: Option<Arc<ManagedProcessLedger>>,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
    /// Optional custom extension adapter registry.
    pub extension_registry: PiExtensionRegistry,
}

impl Default for PiConfig {
    fn default() -> Self {
        Self {
            command: PI_DEFAULT_COMMAND.to_owned(),
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            control_timeout: DEFAULT_CONTROL_TIMEOUT,
            graceful_shutdown_timeout: DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
            force_shutdown_timeout: DEFAULT_FORCE_SHUTDOWN_TIMEOUT,
            graceful_signal_scope: GracefulSignalScope::ProcessGroup,
            extensions_dir: None,
            images_dir: None,
            ledger: None,
            launch_wrap: None,
            extension_registry: PiExtensionRegistry::default_registry(),
        }
    }
}

/// Command entry returned by Pi's `get_commands` RPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiCommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

/// Checks whether a Pi model definition advertises image input capability.
pub fn model_supports_images(model: &AgentModelDefinition) -> bool {
    if let Some(flag) = model
        .metadata
        .get("supportsImages")
        .or_else(|| model.metadata.get("imageInput"))
        .and_then(Value::as_bool)
    {
        return flag;
    }
    if let Some(inputs) = model.metadata.get("input").and_then(Value::as_array) {
        return inputs
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.eq_ignore_ascii_case("image"));
    }
    false
}

/// Outcome of preparing prompt text and attachments for a Pi model.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedPiPrompt {
    pub message: String,
    pub images: Vec<Value>,
    pub persisted_image_paths: Vec<PathBuf>,
}

/// Prepares prompt attachments for Pi:
/// - If `supports_images == true`, forwards image payloads inline.
/// - If `supports_images == false` (text-only model), persists inline image bytes to `images_dir`
///   and replaces each attachment with `[Image available at: <path>]`.
pub fn prepare_pi_prompt(
    text: &str,
    attachments: &[Value],
    supports_images: bool,
    images_dir: &Path,
) -> Result<PreparedPiPrompt, AgentProviderError> {
    let mut message = text.to_owned();
    let mut images = Vec::new();
    let mut persisted_image_paths = Vec::new();

    for attachment in attachments {
        if !is_image_attachment(attachment) {
            continue;
        }
        if supports_images {
            images.push(attachment.clone());
            continue;
        }

        // Already a file path on disk? Reference it directly without re-encoding.
        if let Some(path_str) = attachment
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && attachment.get("data").is_none()
            && attachment.get("dataUrl").is_none()
        {
            let marker = format!("[Image available at: {path_str}]");
            append_marker(&mut message, &marker);
            persisted_image_paths.push(PathBuf::from(path_str));
            continue;
        }

        let (bytes, mime_type) = decode_image_attachment(attachment)?;
        let ext = extension_for_mime(&mime_type);
        ensure_private_dir(images_dir).map_err(|err| AgentProviderError::Other {
            code: "pi_image_persist_failed",
            message: format!("failed to create image dir: {err}"),
        })?;
        let file_path = images_dir.join(format!("image-{}.{ext}", Uuid::new_v4()));
        write_file_atomic(&file_path, &bytes).map_err(|err| AgentProviderError::Other {
            code: "pi_image_persist_failed",
            message: format!("failed to persist image attachment: {err}"),
        })?;
        let marker = format!("[Image available at: {}]", file_path.to_string_lossy());
        append_marker(&mut message, &marker);
        persisted_image_paths.push(file_path);
    }

    Ok(PreparedPiPrompt {
        message,
        images,
        persisted_image_paths,
    })
}

/// Pure-Rust **Pi** [`ProviderClient`] driving `pi --mode rpc`.
pub struct PiProvider {
    pub(super) config: PiConfig,
}

impl PiProvider {
    /// Creates a new Pi provider adapter.
    pub fn new(config: PiConfig) -> Self {
        Self { config }
    }

    /// Returns the active extension adapter registry.
    pub fn extension_registry(&self) -> &PiExtensionRegistry {
        &self.config.extension_registry
    }

    /// Returns Pi's capability flags.
    pub fn pi_capabilities() -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_session_persistence: true,
            supports_session_listing: true,
            supports_dynamic_modes: false,
            supports_mcp_servers: true,
            supports_reasoning_stream: true,
            supports_tool_invocations: true,
            supports_rewind_conversation: false,
            supports_rewind_files: false,
            supports_rewind_both: false,
            supports_steer: true,
            per_task_stop_affordance: false,
            supports_launch_wrap: true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_rpc(
        &self,
        cwd: Option<&str>,
        session_file: Option<&str>,
        model: Option<&str>,
        extension_path: Option<&Path>,
        launch_wrap: Option<LaunchWrap>,
        agent_id: Option<&str>,
        custom_env: &BTreeMap<String, String>,
        custom_args: &[String],
    ) -> Result<Arc<JsonlRpcProcess>, AgentProviderError> {
        let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
        if let Some(file) = session_file {
            args.push("--session".to_owned());
            args.push(file.to_owned());
        }
        if let Some(m) = model {
            args.push("--model".to_owned());
            args.push(m.to_owned());
        }
        if let Some(ext) = extension_path {
            args.push("--extension".to_owned());
            args.push(ext.to_string_lossy().into_owned());
        }
        args.extend(self.config.extra_args.iter().cloned());
        args.extend(custom_args.iter().cloned());

        let mut env = self.config.env.clone();
        env.extend(custom_env.iter().map(|(k, v)| (k.clone(), v.clone())));

        let ledger_registration = self
            .config
            .ledger
            .as_ref()
            .map(|ledger| LedgerRegistration {
                ledger: Arc::clone(ledger),
                provider: PI_PROVIDER_ID.to_owned(),
                kind: agent_id
                    .map(|id| format!("pi-rpc:{id}"))
                    .unwrap_or_else(|| "pi-rpc".to_owned()),
            });

        let rpc_config = JsonlRpcConfig {
            program: self.config.command.clone(),
            args,
            cwd: cwd.map(PathBuf::from),
            env,
            remove_env: Vec::new(),
            launch_wrap: launch_wrap.or_else(|| self.config.launch_wrap.clone()),
            control_timeout: self.config.control_timeout,
            graceful_shutdown_timeout: self.config.graceful_shutdown_timeout,
            force_shutdown_timeout: self.config.force_shutdown_timeout,
            graceful_signal_scope: self.config.graceful_signal_scope,
            max_line_bytes: 16 * 1024 * 1024,
            ledger_registration,
        };

        let proc = JsonlRpcProcess::spawn(rpc_config)
            .await
            .map_err(map_rpc_error)?;
        Ok(Arc::new(proc))
    }

    async fn create_or_resume_session(
        &self,
        handle: Option<AgentPersistenceHandle>,
        config: AgentSessionConfig,
    ) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
        let system_prompt = config
            .provider_options
            .get("systemPrompt")
            .or_else(|| config.provider_options.get("system_prompt"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        let generated_extension = if let Some(prompt) = system_prompt {
            let base = self
                .config
                .extensions_dir
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("lyrel-pi-extensions"));
            Some(write_system_prompt_extension(
                &base,
                &config.agent_id,
                prompt,
            )?)
        } else {
            None
        };

        let session_file_arg = handle.as_ref().and_then(|h| {
            h.metadata
                .get("sessionFile")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| Some(h.session_id.clone()))
        });

        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        let proc = self
            .spawn_rpc(
                Some(&config.cwd),
                session_file_arg.as_deref(),
                config.model.as_deref(),
                generated_extension.as_deref(),
                config.launch_wrap.clone(),
                Some(&config.agent_id),
                &custom_env,
                &custom_args,
            )
            .await?;

        let mut detected_mcp = PiMcpDetection {
            mcp_kind: PiMcpKind::None,
            detected_extensions: Vec::new(),
            has_builtin_mcp: false,
            has_pi_mcp_adapter: false,
        };
        if let Ok(resp) = proc.request(json!({ "type": "get_commands" })).await {
            let cmds = parse_pi_commands(&resp);
            detected_mcp = self
                .config
                .extension_registry
                .detect_mcp_from_commands(&cmds);
        }

        let mut model_caps = HashMap::new();
        let mut model_providers = HashMap::new();
        if let Ok(resp) = proc
            .request(json!({ "type": "get_available_models" }))
            .await
        {
            for model in parse_pi_models(&resp) {
                let supports_img = model_supports_images(&model);
                model_caps.insert(model.id.clone(), supports_img);
                if let Some(raw_id) = model.metadata.get("modelId").and_then(Value::as_str) {
                    model_caps.insert(raw_id.to_owned(), supports_img);
                }
                if let Some(p) = model
                    .metadata
                    .get("upstreamProvider")
                    .and_then(Value::as_str)
                {
                    model_providers.insert(model.id.clone(), p.to_owned());
                    if let Some(raw_id) = model.metadata.get("modelId").and_then(Value::as_str) {
                        model_providers.insert(raw_id.to_owned(), p.to_owned());
                    }
                }
            }
        }

        if let Some(ref level) = config.thinking
            && !level.trim().is_empty()
        {
            let _ = proc
                .request(json!({ "type": "set_thinking_level", "level": level }))
                .await;
        }

        let mut session_id = handle
            .as_ref()
            .map(|h| h.session_id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut session_file = handle
            .as_ref()
            .and_then(|h| h.metadata.get("sessionFile").and_then(Value::as_str))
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
        }

        let images_dir = self
            .config
            .images_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-pi-images"))
            .join(&config.agent_id);

        let session = PiAgentSession::new(
            session_id,
            session_file,
            config.model,
            config.thinking,
            config.launch_wrap,
            proc,
            self.config.extension_registry.clone(),
            detected_mcp,
            model_caps,
            model_providers,
            generated_extension,
            images_dir,
        );
        Ok(Arc::new(session))
    }
}

impl ProviderClient for PiProvider {
    fn provider_id(&self) -> &str {
        PI_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "Pi"
    }

    fn description(&self) -> &str {
        "Pi coding agent CLI via RPC mode"
    }

    fn docs_url(&self) -> Option<&str> {
        Some("https://github.com/badlogic/pi-mono")
    }

    fn default_mode_id(&self) -> Option<&str> {
        Some("default")
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let env_map = self.config.env.clone();
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            let roots = resolve_pi_session_roots(&env_map);
            let mut imported = Vec::new();
            for root in roots {
                if !root.is_dir() {
                    continue;
                }
                collect_pi_sessions_recursive(&root, &mut imported);
            }
            imported.sort_by(|a, b| {
                b.timestamp
                    .cmp(&a.timestamp)
                    .then_with(|| a.path.cmp(&b.path))
            });
            let mut out = Vec::new();
            for sess in imported {
                if let Some(ref target_cwd) = cwd_filter {
                    let matches_cwd = sess.cwd.as_deref().is_some_and(|c| {
                        c.trim_end_matches('/') == target_cwd.trim_end_matches('/')
                    });
                    if !matches_cwd {
                        continue;
                    }
                }
                if let Some(ref q) = query_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {} {}",
                        sess.session_id,
                        sess.title.as_deref().unwrap_or_default(),
                        sess.first_prompt_preview.as_deref().unwrap_or_default(),
                        sess.cwd.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                out.push(ImportableProviderSession {
                    provider_handle_id: sess.path,
                    cwd: sess.cwd.unwrap_or_default(),
                    title: sess.title,
                    first_prompt_preview: sess.first_prompt_preview,
                    last_prompt_preview: sess.last_prompt_preview,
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
        import_pi_session_history(requested_handle, canonical)
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        Self::pi_capabilities()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        CatalogRefreshPolicy::Background
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        resolve_binary_on_path(&self.config.command).and_then(|p| stat_binary_fingerprint(&p))
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.launch_wrap.clone()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        Some(Arc::new(CliProviderInstallationHooks {
            provider: PI_PROVIDER_ID.to_owned(),
            binary: self.config.command.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let cmd = self.config.command.clone();
        Box::pin(async move { resolve_binary_on_path(&cmd).is_some() })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AgentProviderError::Cancelled);
            }
            let empty_env = BTreeMap::new();
            let proc = tokio::select! {
                _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
                res = self.spawn_rpc(cwd_owned.as_deref(), None, None, None, None, Some("catalog"), &empty_env, &[]) => res?,
            };
            let models_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_available_models" })) => res,
            };
            let cmds_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_commands" })) => res,
            };
            let state_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_state" })) => res,
            };
            proc.shutdown().await;

            let mut models = models_res.map(|r| parse_pi_models(&r)).unwrap_or_default();
            if let Ok(ref state) = state_res {
                let data = state.get("data").unwrap_or(state);
                mark_pi_default_model(&mut models, data);
            }
            let cmds = cmds_res.map(|r| parse_pi_commands(&r)).unwrap_or_default();
            let slash_commands = cmds
                .into_iter()
                .map(|c| AgentSlashCommand {
                    name: c.name,
                    description: c.description,
                    argument_hint: None,
                    kind: c.source.unwrap_or_else(|| "extension".to_owned()),
                })
                .collect();

            Ok(ProviderCatalog {
                provider: PI_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: Self::pi_capabilities(),
                models,
                modes: vec![AgentModeDefinition {
                    id: "default".to_owned(),
                    label: "Default".to_owned(),
                    description: Some("Standard Pi RPC execution mode.".to_owned()),
                    ..Default::default()
                }],
                slash_commands,
                controls: Vec::new(),
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let cmd = self.config.command.clone();
        let ext_count = self.config.extension_registry.len();
        Box::pin(async move {
            match resolve_binary_on_path(&cmd) {
                Some(path) => format!(
                    "provider=pi command={} extensions={ext_count} available=true",
                    path.display()
                ),
                None => format!(
                    "provider=pi command={cmd} extensions={ext_count} available=false (binary not found on PATH)"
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
