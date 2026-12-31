//! Direct pure-Rust **OpenCode** provider (`v1` & `v2 >= 2.0.10`) with strict service selection
//! priority, managed `opencode serve` ledger registration, v2 `plugin.list` warmup, SSE + message
//! log reconciliation, cumulative cross-stop cancel settlement gate, `/_internal/opencode` loopback
//! tool bridge, and static ESM bridge package deployment.

pub mod bridge;
pub mod esm_assets;
pub mod http_client;
pub mod service;
pub mod session;
pub mod version;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentProviderError, AgentSession, AgentSessionConfig, BinaryFingerprint, BoxFuture,
    CatalogRefreshPolicy, LaunchWrap, ProviderCatalog, ProviderClient, resolve_binary_on_path,
    stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::tool_catalog::{LyrelToolCatalog, ToolFilter};

pub use bridge::{
    OPENCODE_BRIDGE_MAX_BODY_BYTES, OPENCODE_BRIDGE_PREFIX, OPENCODE_BRIDGE_TOKEN_BYTES,
    OpenCodeLoopbackBridge,
};
pub use esm_assets::{
    BRIDGE_INDEX_JS, BRIDGE_PACKAGE_JSON, DeployedEsmBridge, OPENCODE_BRIDGE_DIR_NAME,
    deploy_esm_bridge_package,
};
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
        let service = self
            .service_manager
            .acquire_service(bridge_env, &cancel)
            .await?;

        // Enforce 2.0.29+ permission.assert gate before creating scoped session-mcp tools.
        // Older v2 versions MUST reject MCP tool creation cleanly (never write global mcp.add).
        if enable_mcp && let Err(err) = require_permission_assert(&service.policy) {
            self.service_manager.release_service().await;
            return Err(err);
        }

        let session_id = match existing_session_id {
            Some(sid) => sid,
            None => {
                let create_url = http_client::join_url(service.source.url(), "/session");
                let mut payload = json!({
                    "directory": config.cwd,
                });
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
                let resp = http_client::post_json(
                    &create_url,
                    &payload,
                    &[],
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
                        v.get("id")
                            .or_else(|| v.get("sessionID"))
                            .or_else(|| v.get("sessionId"))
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

        Ok(Arc::new(OpenCodeSession::new(
            config.agent_id,
            session_id,
            service,
            Arc::clone(&self.service_manager),
            bridge,
            config.model,
            config.mode,
            config.thinking,
            config.provider_options,
        )))
    }
}

impl ProviderClient for OpenCodeProviderClient {
    fn provider_id(&self) -> &str {
        OPENCODE_PROVIDER_ID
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
        _cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        Box::pin(async move {
            let candidate = self.service_manager.probe_candidate(&cancel).await?;
            let (available, models, modes) = match candidate {
                Some(svc) => {
                    let fetched_models = fetch_models_from_service(svc.source.url(), &cancel).await;
                    let fetched_modes = vec![
                        AgentModeDefinition {
                            id: "build".to_owned(),
                            label: "Build".to_owned(),
                            description: Some("Default read/write coding agent mode".to_owned()),
                        },
                        AgentModeDefinition {
                            id: "plan".to_owned(),
                            label: "Plan".to_owned(),
                            description: Some("Read-only planning mode".to_owned()),
                        },
                    ];
                    (true, fetched_models, fetched_modes)
                }
                None => {
                    let has_binary = self.effective_binary().is_some();
                    (has_binary, Vec::new(), Vec::new())
                }
            };
            Ok(ProviderCatalog {
                provider: OPENCODE_PROVIDER_ID.to_owned(),
                available,
                capabilities: self.capabilities(),
                models,
                modes,
                slash_commands: Vec::new(),
                controls: Vec::new(),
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
    cancel: &CancellationToken,
) -> Vec<AgentModelDefinition> {
    let url = http_client::join_url(base_url, "/config/providers");
    let Ok(resp) = http_client::get_http(&url, &[], Duration::from_secs(5), cancel).await else {
        return Vec::new();
    };
    if !resp.is_success() {
        return Vec::new();
    }
    let Ok(body) = resp.json() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(providers) = body.get("providers").and_then(Value::as_array) {
        for p in providers {
            let pid = p.get("id").and_then(Value::as_str).unwrap_or("opencode");
            if let Some(models) = p.get("models").and_then(Value::as_object) {
                for (mid, mval) in models {
                    let label = mval
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(mid)
                        .to_owned();
                    out.push(AgentModelDefinition {
                        provider: OPENCODE_PROVIDER_ID.to_owned(),
                        id: format!("{pid}/{mid}"),
                        aliases: Vec::new(),
                        label,
                        description: None,
                        is_default: None,
                        is_selectable: Some(true),
                        thinking_options: Vec::new(),
                        default_thinking_option_id: None,
                        metadata: BTreeMap::new(),
                    });
                }
            }
        }
    }
    out
}
