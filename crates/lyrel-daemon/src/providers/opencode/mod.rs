//! Direct pure-Rust **OpenCode** provider (`v1` & `v2 >= 2.0.10`) with strict service selection
//! priority, managed `opencode serve` ledger registration, v2 `plugin.list` warmup, SSE + message
//! log reconciliation, cumulative cross-stop cancel settlement gate, `/_internal/opencode` loopback
//! tool bridge, and static ESM bridge package deployment.

pub mod bridge;
pub mod esm_assets;
pub mod history_import;
pub mod http_client;
pub mod service;
pub mod session;
pub mod version;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{SecondsFormat, TimeZone, Utc};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentProviderError, AgentSession, AgentSessionConfig, AgentSlashCommand, AgentThinkingOption,
    BinaryFingerprint, BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap,
    ProviderCatalog, ProviderClient, ProviderControlDefinition, ProviderInstallationHooks,
    resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_tools::{LyrelToolCatalog, ToolFilter};
use crate::provider_installation::CliProviderInstallationHooks;

use crate::providers::omp::merge_session_custom_env_and_args;
pub use bridge::{
    OPENCODE_BRIDGE_MAX_BODY_BYTES, OPENCODE_BRIDGE_PREFIX, OPENCODE_BRIDGE_TOKEN_BYTES,
    OpenCodeLoopbackBridge,
};
pub use esm_assets::{
    BRIDGE_INDEX_JS, BRIDGE_PACKAGE_JSON, DeployedEsmBridge, OPENCODE_BRIDGE_DIR_NAME,
    deploy_esm_bridge_package,
};
use service::encode_directory_query;
pub use service::{
    ExternalOpenCodeServiceEntry, MANAGED_IDLE_GRACE, MANAGED_SSE_READY_TIMEOUT,
    MANAGED_START_TIMEOUT, OpenCodeServiceConfig, OpenCodeServiceManager, OpenCodeServiceSource,
    PLUGIN_WARMUP_PER_CALL_TIMEOUT, PLUGIN_WARMUP_POLL_INTERVAL, PLUGIN_WARMUP_TOTAL_TIMEOUT,
    ResolvedOpenCodeService, probe_http_version, read_external_service_registry,
    wait_for_plugin_warmup, wait_for_sse_ready,
};
pub use session::{CancelSettlementGate, OpenCodeSession};
pub use version::{
    ERR_OPENCODE_PERMISSION_ASSERT_UNSUPPORTED, ERR_OPENCODE_VERSION_UNSUPPORTED,
    MIN_OPENCODE_PERMISSION_ASSERT_VERSION, MIN_OPENCODE_V2_VERSION, OpenCodeRuntimeKind,
    OpenCodeVersion, OpenCodeVersionPolicy, evaluate_opencode_version, parse_opencode_version,
    require_permission_assert,
};

/// Canonical provider identifier for OpenCode.
pub const OPENCODE_PROVIDER_ID: &str = "opencode";

/// Configuration for [`OpenCodeProviderClient`].
#[derive(Debug, Clone, Default)]
pub struct OpenCodeConfig {
    pub service: OpenCodeServiceConfig,
    /// Optional OpenCode plugin config directory where the static ESM bridge package is deployed.
    pub plugin_config_dir: Option<PathBuf>,
    /// Whether to request scoped `session-mcp` tool creation (gated on v2 `>= 2.0.29`).
    pub enable_mcp_tools: bool,
    /// Default tool visibility filter for `/_internal/opencode` bridge sessions.
    pub tool_filter: ToolFilter,
}

/// Pure-Rust OpenCode provider implementing [`ProviderClient`] with
/// [`CatalogRefreshPolicy::Background`].
pub struct OpenCodeProviderClient {
    config: OpenCodeConfig,
    service_manager: Arc<OpenCodeServiceManager>,
    tool_catalog: Arc<LyrelToolCatalog>,
    bridge: AsyncMutex<Option<Arc<OpenCodeLoopbackBridge>>>,
}

impl OpenCodeProviderClient {
    /// Creates an [`OpenCodeProviderClient`] with explicit config, ledger, and tool catalog.
    pub fn new(
        config: OpenCodeConfig,
        ledger: Arc<ManagedProcessLedger>,
        tool_catalog: Arc<LyrelToolCatalog>,
    ) -> Self {
        let service_manager = Arc::new(OpenCodeServiceManager::new(config.service.clone(), ledger));
        Self {
            config,
            service_manager,
            tool_catalog,
            bridge: AsyncMutex::new(None),
        }
    }

    /// Creates a default OpenCode provider rooted at `lyrel_home` without spawning any processes
    /// or touching `~/.paseo` / port `6767`.
    pub fn default_from_home(
        lyrel_home: &Path,
        ledger: Arc<ManagedProcessLedger>,
        tool_catalog: Arc<LyrelToolCatalog>,
    ) -> Self {
        let binary_path = resolve_binary_on_path("opencode");
        let external_registry_path = lyrel_home.join("runtime").join("opencode-external.json");
        let plugin_config_dir = lyrel_home.join("opencode-plugins");
        let config = OpenCodeConfig {
            service: OpenCodeServiceConfig {
                binary_path,
                external_registry_path: Some(external_registry_path),
                ..OpenCodeServiceConfig::default()
            },
            plugin_config_dir: Some(plugin_config_dir),
            enable_mcp_tools: false,
            tool_filter: ToolFilter::default(),
        };
        Self::new(config, ledger, tool_catalog)
    }

    /// Exposes the internal [`OpenCodeServiceManager`].
    pub fn service_manager(&self) -> &Arc<OpenCodeServiceManager> {
        &self.service_manager
    }

    /// Ensures the `127.0.0.1` loopback tool bridge is running and returns it.
    pub async fn ensure_bridge(&self) -> Result<Arc<OpenCodeLoopbackBridge>, AgentProviderError> {
        let mut guard = self.bridge.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(Arc::clone(existing));
        }
        let started =
            Arc::new(OpenCodeLoopbackBridge::start(Arc::clone(&self.tool_catalog)).await?);
        *guard = Some(Arc::clone(&started));
        Ok(started)
    }

    /// Gracefully shuts down the loopback bridge and any Lyrel-managed `opencode serve`.
    /// External and explicitly configured services are NEVER stopped.
    pub async fn shutdown(&self) {
        self.service_manager.shutdown().await;
        if let Some(bridge) = self.bridge.lock().await.take() {
            match Arc::try_unwrap(bridge) {
                Ok(owned) => owned.shutdown().await,
                Err(shared) => shared.request_shutdown(),
            }
        }
    }

    fn effective_binary(&self) -> Option<PathBuf> {
        self.config
            .service
            .binary_path
            .clone()
            .or_else(|| resolve_binary_on_path("opencode"))
    }

    async fn create_or_resume_session(
        &self,
        existing_session_id: Option<String>,
        config: AgentSessionConfig,
    ) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
        let cancel = CancellationToken::new();
        let enable_mcp = self.config.enable_mcp_tools
            || config
                .provider_options
                .get("enableMcpTools")
                .and_then(Value::as_bool)
                .unwrap_or(false);

        // Prepare loopback tool bridge & static ESM bridge package BEFORE spawning managed serve.
        let bridge = if enable_mcp || self.config.plugin_config_dir.is_some() {
            Some(self.ensure_bridge().await?)
        } else {
            None
        };
        if let Some(ref plugin_dir) = self.config.plugin_config_dir {
            deploy_esm_bridge_package(plugin_dir)?;
        }

        let bridge_env = bridge.as_ref().map(|b| (b.base_url(), b.token()));
        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        let dir_hint = (!config.cwd.trim().is_empty()).then_some(config.cwd.as_str());
        let service = self
            .service_manager
            .acquire_service_with_custom(bridge_env, &custom_env, &custom_args, dir_hint, &cancel)
            .await?;

        // Enforce 2.0.29+ permission.assert gate before creating scoped session-mcp tools.
        // Older v2 versions MUST reject MCP tool creation cleanly (never write global mcp.add).
        if enable_mcp && let Err(err) = require_permission_assert(&service.policy) {
            self.service_manager.release_service().await;
            return Err(err);
        }

        let is_resume = existing_session_id.is_some();
        let auth = self.service_manager.auth_header_for(service.source.url());
        let prefix = self.service_manager.api_prefix_for(service.source.url());
        let session_id = match existing_session_id {
            Some(sid) => sid,
            None => {
                let dir_q = if prefix == "/api" {
                    encode_directory_query(dir_hint)
                } else {
                    String::new()
                };
                let create_url = http_client::join_url(
                    service.source.url(),
                    &format!("{prefix}/session{dir_q}"),
                );
                let mut payload =
                    if prefix == "/api" {
                        let mut p = json!({
                            "directory": config.cwd,
                            "location": { "directory": config.cwd },
                            "agent": config.mode.as_deref().unwrap_or("build"),
                        });
                        if let Some(mref) = config.model.as_deref().and_then(|m| {
                            session::build_v2_model_ref(m, config.thinking.as_deref())
                        }) && let Some(obj) = p.as_object_mut()
                        {
                            obj.insert("model".to_owned(), mref);
                        }
                        p
                    } else {
                        json!({
                            "directory": config.cwd,
                        })
                    };
                if enable_mcp
                    && let Some(ref b) = bridge
                    && let Some(obj) = payload.as_object_mut()
                {
                    obj.insert(
                        "sessionMcp".to_owned(),
                        json!({
                            "enabled": true,
                            "bridgeUrl": b.base_url(),
                            "permissionAssert": true,
                        }),
                    );
                }
                let mut headers = Vec::new();
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let resp = http_client::post_json(
                    &create_url,
                    &payload,
                    &headers,
                    Duration::from_secs(15),
                    &cancel,
                )
                .await
                .map_err(|err| AgentProviderError::Other {
                    code: "opencode_session_create_failed",
                    message: format!("Failed to create OpenCode session: {err}"),
                });
                let resp = match resp {
                    Ok(r) if r.is_success() => r,
                    Ok(r) => {
                        self.service_manager.release_service().await;
                        return Err(AgentProviderError::Other {
                            code: "opencode_session_create_failed",
                            message: format!("OpenCode /session returned HTTP {}", r.status),
                        });
                    }
                    Err(err) => {
                        self.service_manager.release_service().await;
                        return Err(err);
                    }
                };
                resp.json()
                    .ok()
                    .and_then(|v| {
                        let data = v.get("data").unwrap_or(&v);
                        data.get("id")
                            .or_else(|| data.get("sessionID"))
                            .or_else(|| data.get("sessionId"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_else(|| config.agent_id.clone())
            }
        };

        if let Some(ref b) = bridge {
            b.register_session(
                &session_id,
                &config.agent_id,
                self.config.tool_filter.clone(),
                config.tool_policy.clone(),
            );
        }

        let replay_items = if is_resume {
            fetch_opencode_replay_items(
                service.source.url(),
                auth.as_deref(),
                &prefix,
                &session_id,
                &cancel,
            )
            .await
        } else {
            Vec::new()
        };

        let mut session = OpenCodeSession::new(
            config.agent_id,
            session_id,
            config.cwd,
            service,
            Arc::clone(&self.service_manager),
            bridge,
            config.model,
            config.mode,
            config.thinking,
            config.provider_options,
        );
        if !replay_items.is_empty() {
            session.set_initial_replay_items(replay_items);
        }
        Ok(Arc::new(session))
    }
}

impl ProviderClient for OpenCodeProviderClient {
    fn provider_id(&self) -> &str {
        OPENCODE_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "OpenCode"
    }

    fn description(&self) -> &str {
        "OpenCode HTTP/SSE coding agent"
    }

    fn docs_url(&self) -> Option<&str> {
        Some("https://opencode.ai/docs")
    }

    fn default_mode_id(&self) -> Option<&str> {
        Some("build")
    }

    fn reduce_initial_replay_items(
        &self,
        raw_items: &[Value],
    ) -> crate::agents::ImportedSessionHistory {
        history_import::reduce_opencode_initial_replay_items(raw_items)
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
            let cancel = CancellationToken::new();
            let (svc, acquired) = match self.service_manager.probe_candidate(&cancel).await? {
                Some(svc) => (svc, false),
                None => {
                    let has_explicit = self.config.service.explicit_url.is_some();
                    let has_external = !self.config.service.external_services.is_empty()
                        || self
                            .config
                            .service
                            .external_registry_path
                            .as_ref()
                            .is_some_and(|p| !read_external_service_registry(p).is_empty());
                    if !(has_explicit || has_external || self.effective_binary().is_some()) {
                        return Ok(Vec::new());
                    }
                    (
                        self.service_manager.acquire_service(None, &cancel).await?,
                        true,
                    )
                }
            };
            let url = svc.source.url().to_owned();
            let auth = self.service_manager.auth_header_for(&url);
            let prefix = self.service_manager.api_prefix_for(&url);
            let res = fetch_opencode_sessions_list(
                &url,
                auth.as_deref(),
                &prefix,
                cwd_filter.as_deref(),
                query_filter.as_deref(),
                limit,
                &cancel,
            )
            .await;
            if acquired {
                self.service_manager.release_service().await;
            }
            res
        })
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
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
            supports_launch_wrap: false,
        }
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        CatalogRefreshPolicy::Background
    }

    fn supports_native_paseo_tools(&self) -> bool {
        false
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        self.effective_binary()
            .and_then(|path| stat_binary_fingerprint(&path))
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.service.launch_wrap.clone()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        let binary = self
            .effective_binary()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "opencode".to_owned());
        Some(Arc::new(CliProviderInstallationHooks {
            provider: OPENCODE_PROVIDER_ID.to_owned(),
            binary,
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let has_explicit = self.config.service.explicit_url.is_some();
        let has_external = !self.config.service.external_services.is_empty()
            || self
                .config
                .service
                .external_registry_path
                .as_ref()
                .is_some_and(|p| !read_external_service_registry(p).is_empty());
        let has_binary = self.effective_binary().is_some();
        Box::pin(async move { has_explicit || has_external || has_binary })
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
            let has_explicit = self.config.service.explicit_url.is_some();
            let has_external = !self.config.service.external_services.is_empty()
                || self
                    .config
                    .service
                    .external_registry_path
                    .as_ref()
                    .is_some_and(|p| !read_external_service_registry(p).is_empty());
            let has_binary = self.effective_binary().is_some();
            if !(has_explicit || has_external || has_binary) {
                return Ok(ProviderCatalog {
                    provider: OPENCODE_PROVIDER_ID.to_owned(),
                    available: false,
                    capabilities: self.capabilities(),
                    models: Vec::new(),
                    modes: Vec::new(),
                    slash_commands: Vec::new(),
                    controls: Vec::new(),
                });
            }

            let candidate = self.service_manager.probe_candidate(&cancel).await?;
            let empty_env = BTreeMap::new();
            let (svc, acquired) = match candidate {
                Some(svc) => (svc, false),
                None => (
                    self.service_manager
                        .acquire_service_with_custom(
                            None,
                            &empty_env,
                            &[],
                            cwd_owned.as_deref(),
                            &cancel,
                        )
                        .await?,
                    true,
                ),
            };
            let base_url = svc.source.url().to_owned();
            let auth = self.service_manager.auth_header_for(&base_url);
            let prefix = self.service_manager.api_prefix_for(&base_url);

            let fetched = async {
                if cancel.is_cancelled() {
                    return Err(AgentProviderError::Cancelled);
                }
                let fetched_models = fetch_models_from_service(
                    &base_url,
                    auth.as_deref(),
                    &prefix,
                    cwd_owned.as_deref(),
                    &cancel,
                )
                .await;
                if cancel.is_cancelled() {
                    return Err(AgentProviderError::Cancelled);
                }
                let fetched_modes = fetch_modes_from_service(
                    &base_url,
                    auth.as_deref(),
                    &prefix,
                    cwd_owned.as_deref(),
                    &cancel,
                )
                .await;
                if cancel.is_cancelled() {
                    return Err(AgentProviderError::Cancelled);
                }
                let fetched_commands = fetch_commands_from_service(
                    &base_url,
                    auth.as_deref(),
                    &prefix,
                    cwd_owned.as_deref(),
                    &cancel,
                )
                .await;
                Ok((fetched_models, fetched_modes, fetched_commands))
            }
            .await;

            if acquired {
                self.service_manager.release_service().await;
            }

            let (models, modes, slash_commands) = fetched?;
            Ok(ProviderCatalog {
                provider: OPENCODE_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: self.capabilities(),
                models,
                modes,
                slash_commands,
                controls: vec![ProviderControlDefinition {
                    key: "auto_accept".to_owned(),
                    label: "Auto-approve".to_owned(),
                    control_type: "toggle".to_owned(),
                    default_value: Some(Value::Bool(false)),
                    choices: Vec::new(),
                    icon: Some("shield-check".to_owned()),
                    tooltip: Some(
                        "Automatically approve OpenCode tool permission requests".to_owned(),
                    ),
                    desktop_trigger: Some("icon".to_owned()),
                }],
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        Box::pin(async move {
            if let Some(active) = self.service_manager.active_service().await {
                return format!(
                    "opencode active ({:?}, v{}) at {}",
                    active.policy.runtime_kind,
                    active.policy.version.triplet(),
                    active.source.url()
                );
            }
            if let Some(ref explicit) = self.config.service.explicit_url {
                return format!("opencode configured with explicit URL {explicit}");
            }
            match self.effective_binary() {
                Some(path) => format!("opencode binary detected at {}", path.display()),
                None => "opencode binary not found on PATH".to_owned(),
            }
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(self.create_or_resume_session(None, config))
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(self.create_or_resume_session(Some(handle.session_id), config))
    }
}

async fn fetch_models_from_service(
    base_url: &str,
    auth_header: Option<&str>,
    api_prefix: &str,
    cwd: Option<&str>,
    cancel: &CancellationToken,
) -> Vec<AgentModelDefinition> {
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let dir_q = if api_prefix == "/api" {
        encode_directory_query(cwd)
    } else {
        String::new()
    };

    let mut out = Vec::new();
    let cfg_url = http_client::join_url(base_url, &format!("{api_prefix}/config/providers{dir_q}"));
    if let Ok(resp) =
        http_client::get_http(&cfg_url, &headers, Duration::from_secs(5), cancel).await
        && resp.is_success()
        && let Ok(body) = resp.json()
    {
        let root = body.get("data").unwrap_or(&body);
        if let Some(providers) = root.get("providers").and_then(Value::as_array) {
            for p in providers {
                let pid = p.get("id").and_then(Value::as_str).unwrap_or("opencode");
                if let Some(models) = p.get("models").and_then(Value::as_object) {
                    for (mid, mval) in models {
                        out.push(build_opencode_model_def(pid, mid, mval));
                    }
                } else if let Some(models) = p.get("models").and_then(Value::as_array) {
                    for mval in models {
                        if let Some(mid) = mval.get("id").and_then(Value::as_str) {
                            out.push(build_opencode_model_def(pid, mid, mval));
                        }
                    }
                }
            }
        }
    }

    // OpenCode v2.7+ `/api/model` list.
    if out.is_empty() {
        let model_url = http_client::join_url(base_url, &format!("/api/model{dir_q}"));
        if let Ok(resp) =
            http_client::get_http(&model_url, &headers, Duration::from_secs(5), cancel).await
            && resp.is_success()
            && let Ok(body) = resp.json()
        {
            let items = body
                .get("data")
                .and_then(Value::as_array)
                .or_else(|| body.as_array());
            if let Some(arr) = items {
                for mval in arr {
                    let Some(mid) = mval.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let pid = mval
                        .get("providerID")
                        .or_else(|| mval.get("provider"))
                        .and_then(Value::as_str)
                        .unwrap_or("opencode");
                    out.push(build_opencode_model_def(pid, mid, mval));
                }
            }
        }
    }

    if out.is_empty() && api_prefix == "/api" {
        let prov_url = http_client::join_url(base_url, &format!("/api/provider{dir_q}"));
        if let Ok(resp) =
            http_client::get_http(&prov_url, &headers, Duration::from_secs(5), cancel).await
            && resp.is_success()
            && let Ok(body) = resp.json()
        {
            let items = body
                .get("data")
                .and_then(Value::as_array)
                .or_else(|| body.as_array());
            if let Some(providers) = items {
                for p in providers {
                    let pid = p.get("id").and_then(Value::as_str).unwrap_or("opencode");
                    if let Some(models) = p.get("models").and_then(Value::as_object) {
                        for (mid, mval) in models {
                            out.push(build_opencode_model_def(pid, mid, mval));
                        }
                    } else if let Some(models) = p.get("models").and_then(Value::as_array) {
                        for mval in models {
                            if let Some(mid) = mval.get("id").and_then(Value::as_str) {
                                out.push(build_opencode_model_def(pid, mid, mval));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn build_opencode_model_def(pid: &str, mid: &str, mval: &Value) -> AgentModelDefinition {
    let full_id = if mid.contains('/') {
        mid.to_owned()
    } else {
        format!("{pid}/{mid}")
    };
    let label = mval
        .get("name")
        .or_else(|| mval.get("label"))
        .and_then(Value::as_str)
        .unwrap_or(mid)
        .to_owned();
    let mut thinking_options = Vec::new();
    if let Some(variants) = mval.get("variants").and_then(Value::as_object) {
        for key in variants.keys() {
            thinking_options.push(AgentThinkingOption {
                id: key.clone(),
                label: key.clone(),
                is_default: None,
            });
        }
    } else if let Some(variants) = mval.get("variants").and_then(Value::as_array) {
        for v in variants {
            if let Some(vid) = v.as_str().or_else(|| v.get("id").and_then(Value::as_str)) {
                let vlabel = v
                    .get("label")
                    .or_else(|| v.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(vid);
                thinking_options.push(AgentThinkingOption {
                    id: vid.to_owned(),
                    label: vlabel.to_owned(),
                    is_default: None,
                });
            }
        }
    }
    let default_thinking_option_id = mval
        .get("defaultVariant")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if let Some(ref def) = default_thinking_option_id {
        for opt in &mut thinking_options {
            if &opt.id == def {
                opt.is_default = Some(true);
            }
        }
    }
    let mut metadata = BTreeMap::new();
    metadata.insert("providerID".to_owned(), Value::String(pid.to_owned()));
    metadata.insert("modelID".to_owned(), Value::String(mid.to_owned()));
    AgentModelDefinition {
        provider: OPENCODE_PROVIDER_ID.to_owned(),
        id: full_id,
        aliases: Vec::new(),
        label,
        description: None,
        is_default: mval.get("isDefault").and_then(Value::as_bool),
        is_selectable: Some(true),
        thinking_options,
        default_thinking_option_id,
        metadata,
    }
}

async fn fetch_modes_from_service(
    base_url: &str,
    auth_header: Option<&str>,
    api_prefix: &str,
    cwd: Option<&str>,
    cancel: &CancellationToken,
) -> Vec<AgentModeDefinition> {
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let dir_q = if api_prefix == "/api" {
        encode_directory_query(cwd)
    } else {
        String::new()
    };
    let agent_url = http_client::join_url(base_url, &format!("{api_prefix}/agent{dir_q}"));
    if let Ok(resp) =
        http_client::get_http(&agent_url, &headers, Duration::from_secs(5), cancel).await
        && resp.is_success()
        && let Ok(body) = resp.json()
    {
        let items = body
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| body.as_array());
        if let Some(arr) = items {
            let mut parsed = Vec::new();
            for item in arr {
                let hidden = item.get("hidden").and_then(Value::as_bool).unwrap_or(false);
                if hidden {
                    continue;
                }
                let kind = item
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("primary");
                if kind != "primary" && kind != "all" {
                    continue;
                }
                let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let label = item
                    .get("name")
                    .or_else(|| item.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                parsed.push(AgentModeDefinition {
                    id: id.to_owned(),
                    label,
                    description,
                    ..Default::default()
                });
            }
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    vec![
        AgentModeDefinition {
            id: "build".to_owned(),
            label: "Build".to_owned(),
            description: Some("Default read/write coding agent mode".to_owned()),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "plan".to_owned(),
            label: "Plan".to_owned(),
            description: Some("Read-only planning mode".to_owned()),
            ..Default::default()
        },
    ]
}

async fn fetch_commands_from_service(
    base_url: &str,
    auth_header: Option<&str>,
    api_prefix: &str,
    cwd: Option<&str>,
    cancel: &CancellationToken,
) -> Vec<AgentSlashCommand> {
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let dir_q = if api_prefix == "/api" {
        encode_directory_query(cwd)
    } else {
        String::new()
    };
    let cmd_url = http_client::join_url(base_url, &format!("{api_prefix}/command{dir_q}"));
    let Ok(resp) = http_client::get_http(&cmd_url, &headers, Duration::from_secs(5), cancel).await
    else {
        return Vec::new();
    };
    if !resp.is_success() {
        return Vec::new();
    }
    let Ok(body) = resp.json() else {
        return Vec::new();
    };
    let Some(arr) = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.as_array())
    else {
        return Vec::new();
    };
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
}

async fn fetch_opencode_sessions_list(
    base_url: &str,
    auth_header: Option<&str>,
    api_prefix: &str,
    cwd_filter: Option<&str>,
    query_filter: Option<&str>,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<ImportableProviderSession>, AgentProviderError> {
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let list_url = http_client::join_url(base_url, &format!("{api_prefix}/session"));
    let Ok(resp) = http_client::get_http(&list_url, &headers, Duration::from_secs(5), cancel).await
    else {
        return Ok(Vec::new());
    };
    if !resp.is_success() {
        return Ok(Vec::new());
    }
    let Ok(body) = resp.json() else {
        return Ok(Vec::new());
    };
    let Some(arr) = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.as_array())
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(sid) = item
            .get("id")
            .or_else(|| item.get("sessionID"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let dir = item
            .get("directory")
            .or_else(|| item.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(target_cwd) = cwd_filter
            && !dir.is_empty()
            && dir.trim_end_matches('/') != target_cwd.trim_end_matches('/')
        {
            continue;
        }
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned);
        if let Some(q) = query_filter
            && !q.is_empty()
        {
            let hay = format!("{sid} {} {dir}", title.as_deref().unwrap_or_default())
                .to_ascii_lowercase();
            if !hay.contains(q) {
                continue;
            }
        }
        let updated_iso = item
            .pointer("/time/updated")
            .and_then(Value::as_i64)
            .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
            .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
            .or_else(|| {
                item.get("updatedAt")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_default();
        out.push(ImportableProviderSession {
            provider_handle_id: sid.to_owned(),
            cwd: dir,
            title,
            first_prompt_preview: None,
            last_prompt_preview: None,
            last_activity_at: updated_iso,
        });
        if limit > 0 && out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

async fn fetch_opencode_replay_items(
    base_url: &str,
    auth_header: Option<&str>,
    api_prefix: &str,
    session_id: &str,
    cancel: &CancellationToken,
) -> Vec<Value> {
    let mut headers = Vec::new();
    if let Some(auth) = auth_header {
        headers.push(("Authorization", auth));
    }
    let url = http_client::join_url(
        base_url,
        &format!("{api_prefix}/session/{session_id}/message"),
    );
    let Ok(resp) = http_client::get_http(&url, &headers, Duration::from_secs(5), cancel).await
    else {
        return Vec::new();
    };
    if !resp.is_success() {
        return Vec::new();
    }
    let Ok(payload) = resp.json() else {
        return Vec::new();
    };
    session::parse_opencode_replay_items(&payload)
}
