//! Protocol v1 third-party `AgentProvider` registry & `ProviderClient` adapter.
//!
//! Bridges plugin-registered `AgentProviderDescriptor`s into `ProviderSnapshotManager` and
//! `AgentManager` over existing `IpcControlMessage::RpcInvokeRequest` / `RpcInvokeResponse`
//! (`__lyrel.provider.*`) and streaming `RpcEvent` (`__lyrel.provider.event:<sessionId>`).
//!
//! Guarantees:
//! - Rejects any `protocolVersion != 1` (`unsupported_provider_protocol`).
//! - Rejects all 21 protected built-in module IDs and colliding built-in provider IDs.
//! - Supports all 21 standard capabilities verbatim (`AgentProviderCapability::ALL`),
//!   accurately mapping `session.launch_wrap` -> `AgentCapabilityFlags::supports_launch_wrap`
//!   so Ticket 04's `launch_wrap_unsupported` fail-closed guard applies seamlessly.
//! - Enforces metadata-only tool descriptors across IPC (zero executable code/closures).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use lyrel_plugin_sdk::extensions::{
    AgentProviderCapability, AgentProviderDescriptor, PLUGIN_PROVIDER_PROTOCOL_VERSION,
    ProviderCatalogRefreshPolicy,
};
use lyrel_plugin_sdk::protocol::{IpcControlMessage, RpcCaller};
use lyrel_protocol::plugin_manifest::is_protected_builtin_plugin_id;
use lyrel_protocol::session::plugins::PluginLogLevel;
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};
use tokio_util::sync::CancellationToken;

use crate::access::plugin_service_account;
use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, BoxFuture, CatalogRefreshPolicy, LaunchWrap,
    OutOfBandCommandResult, PermissionResponse, ProviderCatalog, ProviderClient,
    ProviderInstallationHooks, ProviderInstallationInfo, ProviderUpdateCheckResult,
    ProviderUpdateOutcome, ProviderUpdateOutputChunk, RewindResult, RewindScope, SteerOptions,
    SteerResult,
};
use crate::plugins::PluginRuntimeService;
use crate::plugins::process::{PluginExitStatus, PluginProcessHandle};
use crate::provider_snapshots::ProviderSnapshotManager;

/// Default timeout for plugin provider RPC operations (`60s`).
pub const DEFAULT_PROVIDER_RPC_TIMEOUT: Duration = Duration::from_secs(60);

/// Reserved IPC RPC method prefix for plugin-provided `AgentProvider` adapters.
pub const PROVIDER_RPC_PREFIX: &str = "__lyrel.provider.";

/// Reserved `RpcEvent.subscription_id` prefix for streaming `AgentStreamEvent` payloads.
pub const PROVIDER_EVENT_SUB_PREFIX: &str = "__lyrel.provider.event:";

/// Stable error code when a plugin advertises a provider protocol version other than `1`.
pub const ERR_UNSUPPORTED_PROVIDER_PROTOCOL: &str = "unsupported_provider_protocol";

/// Stable error code when a plugin provider ID collides with a protected built-in ID.
pub const ERR_PROTECTED_PROVIDER_ID: &str = "protected_builtin_id";

/// Stable error code when a plugin returns executable tool code/closure fields across IPC.
pub const ERR_TOOL_EXECUTABLE_FORBIDDEN: &str = "tool_executable_forbidden";

/// Stable error code when a provider session requires configuration before starting.
pub const ERR_PROVIDER_REQUIRES_CONFIGURATION: &str = "provider_requires_configuration";

/// Built-in provider IDs (including short IDs corresponding to the 7 protected built-in provider
/// modules and built-in daemon providers) forbidden from third-party preemption.
pub const COLLIDING_BUILTIN_PROVIDER_IDS: &[&str] = &[
    "antigravity",
    "fx",
    "goose",
    "hermes",
    "hoplite",
    "mistral-vibe",
    "muse",
    "muse-code",
    "claude",
    "codex",
    "opencode",
    "omp",
    "pi",
    "copilot",
    "cursor",
    "kimi",
    "kiro",
    "trae",
    "mock",
    "mock-slow",
];

/// Tool descriptor metadata keys rejected across IPC because executables stay inside plugins.
const FORBIDDEN_TOOL_CODE_KEYS: &[&str] = &[
    "execute",
    "handler",
    "fn",
    "callback",
    "code",
    "script",
    "eval",
    "function",
    "implementation",
];

/// Returns `true` when `provider_id` collides with any of the 21 protected built-in module IDs
/// or any built-in daemon provider ID.
pub fn is_protected_or_builtin_provider_id(provider_id: &str) -> bool {
    is_protected_builtin_plugin_id(provider_id)
        || COLLIDING_BUILTIN_PROVIDER_IDS.contains(&provider_id)
}

/// Converts a plugin provider's declared capability list into [`AgentCapabilityFlags`].
pub fn capabilities_to_flags(caps: &[AgentProviderCapability]) -> AgentCapabilityFlags {
    let has = |c: AgentProviderCapability| caps.contains(&c);
    AgentCapabilityFlags {
        supports_streaming: has(AgentProviderCapability::PromptMessage),
        supports_session_persistence: has(AgentProviderCapability::SessionPersistence),
        supports_session_listing: has(AgentProviderCapability::SessionList),
        supports_dynamic_modes: has(AgentProviderCapability::SessionConfigure),
        supports_mcp_servers: has(AgentProviderCapability::PermissionToolPolicy),
        supports_reasoning_stream: has(AgentProviderCapability::TimelinePlugin),
        supports_tool_invocations: has(AgentProviderCapability::Permission)
            || has(AgentProviderCapability::PermissionToolPolicy),
        supports_rewind_conversation: has(AgentProviderCapability::SessionRevertConversation)
            || has(AgentProviderCapability::SessionRevertBoth),
        supports_rewind_files: has(AgentProviderCapability::SessionRevertFiles)
            || has(AgentProviderCapability::SessionRevertBoth),
        supports_rewind_both: has(AgentProviderCapability::SessionRevertBoth),
        supports_steer: has(AgentProviderCapability::PromptSteer),
        per_task_stop_affordance: has(AgentProviderCapability::RequestCancel),
        supports_launch_wrap: has(AgentProviderCapability::SessionLaunchWrap),
    }
}

/// Validates that a plugin-supplied tool descriptor list contains metadata only and carries no
/// executable code or handler fields across the IPC boundary.
pub fn validate_metadata_only_tools(tools: &[Value]) -> Result<(), String> {
    for (idx, tool) in tools.iter().enumerate() {
        let Some(obj) = tool.as_object() else {
            return Err(format!("tools[{idx}] must be a metadata object"));
        };
        for key in FORBIDDEN_TOOL_CODE_KEYS {
            if obj.contains_key(*key) {
                return Err(format!(
                    "tools[{idx}] contains forbidden executable field '{key}'; tool execution must stay inside the plugin subprocess"
                ));
            }
        }
    }
    Ok(())
}

/// Snapshot metadata for a validated plugin-registered `AgentProvider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPluginProviderInfo {
    /// Owning plugin identifier.
    pub plugin_id: String,
    /// Active plugin subprocess instance identifier.
    pub instance_id: u64,
    /// Validated protocol v1 descriptor.
    pub descriptor: AgentProviderDescriptor,
}

/// Rejected provider registration diagnostic returned when validation fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedProviderDescriptor {
    /// Owning plugin identifier.
    pub plugin_id: String,
    /// Rejected provider identifier.
    pub provider_id: String,
    /// Stable error code.
    pub code: &'static str,
    /// Human-readable reason.
    pub message: String,
}

type PendingProviderWaiter = (
    String,
    u64,
    oneshot::Sender<Result<Value, AgentProviderError>>,
);

struct ProviderEntry {
    plugin_id: String,
    instance_id: u64,
    descriptor: AgentProviderDescriptor,
    handle: Arc<PluginProcessHandle>,
}

/// Validates and bridges plugin-registered protocol v1 `AgentProvider`s into
/// [`ProviderSnapshotManager`] and `AgentManager`.
pub struct PluginProviderRegistry {
    runtime: RwLock<Weak<PluginRuntimeService>>,
    snapshots: RwLock<Option<Arc<ProviderSnapshotManager>>>,
    providers: Mutex<HashMap<String, ProviderEntry>>,
    pending: Mutex<HashMap<String, PendingProviderWaiter>>,
    session_events: Mutex<HashMap<(String, u64, String), broadcast::Sender<AgentStreamEvent>>>,
    next_request_id: AtomicU64,
    next_turn_id: AtomicU64,
    rpc_timeout: Duration,
}

impl Default for PluginProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginProviderRegistry {
    /// Creates an unbound registry with default RPC timeout (`60s`).
    pub fn new() -> Self {
        Self {
            runtime: RwLock::new(Weak::new()),
            snapshots: RwLock::new(None),
            providers: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            session_events: Mutex::new(HashMap::new()),
            next_request_id: AtomicU64::new(1),
            next_turn_id: AtomicU64::new(1),
            rpc_timeout: DEFAULT_PROVIDER_RPC_TIMEOUT,
        }
    }

    /// Binds this registry to its owning [`PluginRuntimeService`].
    pub(crate) fn bind_runtime(&self, runtime: &Arc<PluginRuntimeService>) {
        *self.runtime.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(runtime);
    }

    /// Attaches the shared [`ProviderSnapshotManager`] so plugin providers are exposed
    /// identically to built-in providers inside `AgentManager` and snapshot RPCs.
    pub fn bind_snapshots(self: &Arc<Self>, snapshots: Arc<ProviderSnapshotManager>) {
        *self.snapshots.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&snapshots));
        let existing: Vec<Arc<PluginProviderAdapter>> = {
            let guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .map(|entry| {
                    Arc::new(PluginProviderAdapter {
                        registry: Arc::clone(self),
                        plugin_id: entry.plugin_id.clone(),
                        instance_id: entry.instance_id,
                        descriptor: entry.descriptor.clone(),
                        handle: Arc::clone(&entry.handle),
                    })
                })
                .collect()
        };
        for adapter in existing {
            snapshots.upsert_provider(adapter);
        }
    }

    /// Lists all currently active plugin-registered `AgentProvider` descriptors.
    pub fn list(&self) -> Vec<RegisteredPluginProviderInfo> {
        let mut items: Vec<RegisteredPluginProviderInfo> = self
            .providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|e| RegisteredPluginProviderInfo {
                plugin_id: e.plugin_id.clone(),
                instance_id: e.instance_id,
                descriptor: e.descriptor.clone(),
            })
            .collect();
        items.sort_by(|a, b| a.descriptor.id.cmp(&b.descriptor.id));
        items
    }

    /// Looks up one registered plugin provider descriptor by provider ID.
    pub fn get(&self, provider_id: &str) -> Option<RegisteredPluginProviderInfo> {
        self.providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(provider_id)
            .map(|e| RegisteredPluginProviderInfo {
                plugin_id: e.plugin_id.clone(),
                instance_id: e.instance_id,
                descriptor: e.descriptor.clone(),
            })
    }

    /// Validates an [`AgentProviderDescriptor`] against protocol v1 and protected built-in ID rules.
    pub fn validate_descriptor(
        plugin_id: &str,
        descriptor: &AgentProviderDescriptor,
    ) -> Result<(), RejectedProviderDescriptor> {
        let id = descriptor.id.trim();
        if descriptor.protocol_version != PLUGIN_PROVIDER_PROTOCOL_VERSION {
            return Err(RejectedProviderDescriptor {
                plugin_id: plugin_id.to_owned(),
                provider_id: descriptor.id.clone(),
                code: ERR_UNSUPPORTED_PROVIDER_PROTOCOL,
                message: format!(
                    "plugin '{plugin_id}' provider '{}' declares protocolVersion={}, expected {PLUGIN_PROVIDER_PROTOCOL_VERSION}",
                    descriptor.id, descriptor.protocol_version
                ),
            });
        }
        if id.is_empty()
            || id != descriptor.id
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(RejectedProviderDescriptor {
                plugin_id: plugin_id.to_owned(),
                provider_id: descriptor.id.clone(),
                code: "invalid_provider_id",
                message: format!(
                    "plugin '{plugin_id}' provider id '{}' is invalid",
                    descriptor.id
                ),
            });
        }
        if is_protected_or_builtin_provider_id(id) {
            return Err(RejectedProviderDescriptor {
                plugin_id: plugin_id.to_owned(),
                provider_id: descriptor.id.clone(),
                code: ERR_PROTECTED_PROVIDER_ID,
                message: format!(
                    "plugin '{plugin_id}' cannot register protected built-in provider id '{id}'"
                ),
            });
        }
        Ok(())
    }

    /// Registers all valid `AgentProvider` descriptors declared by a started plugin instance.
    ///
    /// Invalid descriptors (wrong protocol version, protected/colliding built-in ID, or ID owned
    /// by another plugin) are rejected and logged without crashing the daemon.
    pub fn handle_plugin_started(
        self: &Arc<Self>,
        plugin_id: &str,
        handle: Arc<PluginProcessHandle>,
    ) -> Vec<RejectedProviderDescriptor> {
        let mut rejected = Vec::new();
        let mut accepted = Vec::new();
        let snapshots = self
            .snapshots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        for descriptor in &handle.registration.agent_providers {
            if let Err(err) = Self::validate_descriptor(plugin_id, descriptor) {
                self.log_rejection(&err);
                rejected.push(err);
                continue;
            }
            let conflict = {
                let mut guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = guard.get(&descriptor.id)
                    && existing.plugin_id != plugin_id
                {
                    true
                } else {
                    guard.insert(
                        descriptor.id.clone(),
                        ProviderEntry {
                            plugin_id: plugin_id.to_owned(),
                            instance_id: handle.instance_id,
                            descriptor: descriptor.clone(),
                            handle: Arc::clone(&handle),
                        },
                    );
                    false
                }
            };
            if conflict {
                let err = RejectedProviderDescriptor {
                    plugin_id: plugin_id.to_owned(),
                    provider_id: descriptor.id.clone(),
                    code: "provider_already_registered",
                    message: format!(
                        "plugin '{plugin_id}' cannot register provider '{}': already owned by another plugin",
                        descriptor.id
                    ),
                };
                self.log_rejection(&err);
                rejected.push(err);
                continue;
            }
            accepted.push(Arc::new(PluginProviderAdapter {
                registry: Arc::clone(self),
                plugin_id: plugin_id.to_owned(),
                instance_id: handle.instance_id,
                descriptor: descriptor.clone(),
                handle: Arc::clone(&handle),
            }));
        }

        if let Some(snaps) = snapshots {
            for adapter in accepted {
                snaps.upsert_provider(adapter);
            }
        }
        rejected
    }

    /// Removes providers, fails pending RPCs, and drops session event senders owned by a stopped
    /// or replaced plugin instance.
    pub fn handle_plugin_stopped(
        &self,
        plugin_id: &str,
        instance_id: u64,
        status: &PluginExitStatus,
    ) {
        let removed_ids: Vec<String> = {
            let mut guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, e)| e.plugin_id == plugin_id && e.instance_id == instance_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                guard.remove(id);
            }
            ids
        };

        if let Some(snaps) = self
            .snapshots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            for id in removed_ids {
                snaps.remove_provider(&id);
            }
        }

        let drained: Vec<oneshot::Sender<Result<Value, AgentProviderError>>> = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, (pid, iid, _))| pid == plugin_id && *iid == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|(_, _, tx)| tx))
                .collect()
        };
        for tx in drained {
            let _ = tx.send(Err(AgentProviderError::Other {
                code: "plugin_provider_stopped",
                message: format!("plugin '{plugin_id}' stopped: {}", status.detail),
            }));
        }

        self.session_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(pid, iid, _), _| !(pid == plugin_id && *iid == instance_id));
    }

    /// Handles `RpcInvokeResponse` and `RpcEvent` frames routed to plugin providers.
    /// Returns `true` when consumed.
    pub fn handle_control_message(
        &self,
        plugin_id: &str,
        instance_id: u64,
        msg: &IpcControlMessage,
    ) -> bool {
        match msg {
            IpcControlMessage::RpcInvokeResponse {
                request_id,
                result,
                error,
                ..
            } => {
                if !request_id.starts_with("pprov_") {
                    return false;
                }
                let waiter = {
                    let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if guard
                        .get(request_id)
                        .is_some_and(|(pid, iid, _)| pid == plugin_id && *iid == instance_id)
                    {
                        guard.remove(request_id)
                    } else {
                        None
                    }
                };
                if let Some((_, _, tx)) = waiter {
                    let outcome = if let Some(sdk_err) = error {
                        Err(map_sdk_provider_error(&sdk_err.code, &sdk_err.message))
                    } else {
                        Ok(result.clone().unwrap_or(Value::Null))
                    };
                    let _ = tx.send(outcome);
                }
                true
            }
            IpcControlMessage::RpcEvent {
                subscription_id,
                data,
                ..
            } => {
                let Some(session_id) = subscription_id.strip_prefix(PROVIDER_EVENT_SUB_PREFIX)
                else {
                    return false;
                };
                let tx = self
                    .session_events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(plugin_id.to_owned(), instance_id, session_id.to_owned()))
                    .cloned();
                if let Some(tx) = tx
                    && let Ok(event) = serde_json::from_value::<AgentStreamEvent>(data.clone())
                {
                    let _ = tx.send(event);
                }
                true
            }
            _ => false,
        }
    }

    /// Invokes a custom tool hosted strictly inside the owning plugin subprocess.
    ///
    /// Tool executables never leave the plugin process; only JSON arguments and results cross IPC.
    pub async fn invoke_provider_tool(
        &self,
        provider_id: &str,
        session_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, AgentProviderError> {
        let handle = {
            let guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .get(provider_id)
                .map(|e| Arc::clone(&e.handle))
                .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?
        };
        self.invoke_rpc(
            &handle,
            "__lyrel.provider.tool.invoke",
            json!({
                "providerId": provider_id,
                "sessionId": session_id,
                "toolName": tool_name,
                "arguments": arguments,
            }),
            CancellationToken::new(),
        )
        .await
    }

    async fn invoke_rpc(
        &self,
        handle: &Arc<PluginProcessHandle>,
        method: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<Value, AgentProviderError> {
        let request_id = format!(
            "pprov_{}",
            self.next_request_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                request_id.clone(),
                (handle.plugin_id.clone(), handle.instance_id, tx),
            );

        let msg = IpcControlMessage::RpcInvokeRequest {
            request_id: request_id.clone(),
            method: method.to_owned(),
            input: Some(input),
            caller: RpcCaller {
                account_id: plugin_service_account(&handle.plugin_id),
                client_id: Some("daemon:provider".to_owned()),
                is_local: true,
            },
        };
        if let Err(err) = handle.send_control(msg).await {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            return Err(AgentProviderError::Other {
                code: "plugin_provider_ipc_error",
                message: err,
            });
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id);
                Err(AgentProviderError::Cancelled)
            }
            res = tokio::time::timeout(self.rpc_timeout, rx) => match res {
                Ok(Ok(val)) => val,
                Ok(Err(_)) => Err(AgentProviderError::Other {
                    code: "plugin_provider_ipc_error",
                    message: format!("plugin '{}' dropped provider RPC channel", handle.plugin_id),
                }),
                Err(_) => {
                    self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id);
                    Err(AgentProviderError::Other {
                        code: "plugin_provider_timeout",
                        message: format!(
                            "plugin '{}' provider RPC '{method}' timed out after {}ms",
                            handle.plugin_id,
                            self.rpc_timeout.as_millis()
                        ),
                    })
                }
            }
        }
    }

    fn alloc_turn_id(&self) -> String {
        format!(
            "pturn_{}",
            self.next_turn_id.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn register_session_events(
        &self,
        plugin_id: &str,
        instance_id: u64,
        session_id: &str,
    ) -> broadcast::Sender<AgentStreamEvent> {
        let (tx, _) = broadcast::channel(128);
        self.session_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (plugin_id.to_owned(), instance_id, session_id.to_owned()),
                tx.clone(),
            );
        tx
    }

    fn unregister_session_events(&self, plugin_id: &str, instance_id: u64, session_id: &str) {
        self.session_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(plugin_id.to_owned(), instance_id, session_id.to_owned()));
    }

    fn log_rejection(&self, err: &RejectedProviderDescriptor) {
        if let Some(rt) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        {
            rt.logs().append_entry(
                rt.lyrel_home(),
                &err.plugin_id,
                PluginLogLevel::Warn,
                &err.message,
                Some(json!({
                    "code": err.code,
                    "providerId": err.provider_id,
                })),
            );
        }
    }
}

fn map_sdk_provider_error(code: &str, message: &str) -> AgentProviderError {
    match code {
        "provider_unavailable" => AgentProviderError::Unavailable(message.to_owned()),
        "provider_unsupported" => AgentProviderError::Unsupported {
            provider: String::new(),
            message: message.to_owned(),
        },
        "cancelled" => AgentProviderError::Cancelled,
        "permission_not_found" => AgentProviderError::PermissionNotFound(message.to_owned()),
        "rewind_not_applied" => AgentProviderError::RewindNotApplied(message.to_owned()),
        ERR_TOOL_EXECUTABLE_FORBIDDEN => AgentProviderError::Other {
            code: ERR_TOOL_EXECUTABLE_FORBIDDEN,
            message: message.to_owned(),
        },
        ERR_PROVIDER_REQUIRES_CONFIGURATION => AgentProviderError::Other {
            code: ERR_PROVIDER_REQUIRES_CONFIGURATION,
            message: message.to_owned(),
        },
        _ => AgentProviderError::Other {
            code: "plugin_provider_error",
            message: format!("{code}: {message}"),
        },
    }
}

/// [`ProviderClient`] adapter delegating to a protocol v1 plugin subprocess.
pub struct PluginProviderAdapter {
    registry: Arc<PluginProviderRegistry>,
    plugin_id: String,
    instance_id: u64,
    descriptor: AgentProviderDescriptor,
    handle: Arc<PluginProcessHandle>,
}

impl PluginProviderAdapter {
    /// Returns the original validated protocol v1 descriptor.
    pub fn descriptor(&self) -> &AgentProviderDescriptor {
        &self.descriptor
    }
}

impl ProviderClient for PluginProviderAdapter {
    fn provider_id(&self) -> &str {
        &self.descriptor.id
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        capabilities_to_flags(&self.descriptor.capabilities)
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        match self.descriptor.catalog_refresh {
            ProviderCatalogRefreshPolicy::Background => CatalogRefreshPolicy::Background,
            ProviderCatalogRefreshPolicy::OnDemand => CatalogRefreshPolicy::OnDemand,
        }
    }

    fn supports_native_paseo_tools(&self) -> bool {
        false
    }

    fn declared_capabilities(&self) -> Vec<String> {
        self.descriptor
            .capabilities
            .iter()
            .map(|c| c.wire_name().to_owned())
            .collect()
    }

    fn requires_configuration(&self) -> bool {
        self.descriptor.requires_configuration
    }

    fn supports_multi_instance(&self) -> bool {
        self.descriptor.multi_instance
    }

    fn custom_cache_key(&self) -> Option<&str> {
        self.descriptor.cache_key.as_deref()
    }

    fn plugin_owner_id(&self) -> Option<&str> {
        Some(&self.plugin_id)
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        Some(Arc::new(PluginProviderInstallationHooks {
            registry: Arc::clone(&self.registry),
            provider_id: self.descriptor.id.clone(),
            handle: Arc::clone(&self.handle),
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let alive = self.handle.is_alive();
        Box::pin(async move { alive })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let descriptor = self.descriptor.clone();
        let cwd = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.catalog",
                    json!({
                        "providerId": descriptor.id,
                        "cwd": cwd,
                        "cacheKey": descriptor.cache_key,
                        "requiresConfiguration": descriptor.requires_configuration,
                    }),
                    cancel,
                )
                .await?;

            // Enforce metadata-only tool descriptors across IPC.
            if let Some(tools) = val.get("tools").and_then(Value::as_array) {
                validate_metadata_only_tools(tools).map_err(|msg| AgentProviderError::Other {
                    code: ERR_TOOL_EXECUTABLE_FORBIDDEN,
                    message: msg,
                })?;
            }

            let available = val
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let models: Vec<AgentModelDefinition> = val
                .get("models")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| AgentProviderError::Other {
                    code: "invalid_provider_catalog",
                    message: format!("invalid models in catalog: {e}"),
                })?
                .unwrap_or_default();
            let modes: Vec<AgentModeDefinition> = val
                .get("modes")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| AgentProviderError::Other {
                    code: "invalid_provider_catalog",
                    message: format!("invalid modes in catalog: {e}"),
                })?
                .unwrap_or_default();
            let slash_commands: Vec<AgentSlashCommand> = val
                .get("slashCommands")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| AgentProviderError::Other {
                    code: "invalid_provider_catalog",
                    message: format!("invalid slashCommands in catalog: {e}"),
                })?
                .unwrap_or_default();
            let controls: Vec<crate::agent_types::ProviderControlDefinition> = val
                .get("controls")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| AgentProviderError::Other {
                    code: "invalid_provider_catalog",
                    message: format!("invalid controls in catalog: {e}"),
                })?
                .unwrap_or_default();

            Ok(ProviderCatalog {
                provider: descriptor.id,
                available,
                capabilities: capabilities_to_flags(&descriptor.capabilities),
                models,
                modes,
                slash_commands,
                controls,
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.descriptor.id.clone();
        Box::pin(async move {
            match registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.diagnostic",
                    json!({ "providerId": provider_id }),
                    CancellationToken::new(),
                )
                .await
            {
                Ok(v) => v
                    .get("text")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| v.to_string()),
                Err(err) => format!("plugin provider '{provider_id}' diagnostic error: {err}"),
            }
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let plugin_id = self.plugin_id.clone();
        let instance_id = self.instance_id;
        let descriptor = self.descriptor.clone();
        Box::pin(async move {
            if let Some(ref patch) = config.open_patch {
                validate_metadata_only_tools(&patch.tools).map_err(|msg| {
                    AgentProviderError::Other {
                        code: ERR_TOOL_EXECUTABLE_FORBIDDEN,
                        message: msg,
                    }
                })?;
            }
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.create",
                    json!({
                        "providerId": descriptor.id,
                        "agentId": config.agent_id,
                        "cwd": config.cwd,
                        "model": config.model,
                        "mode": config.mode,
                        "thinking": config.thinking,
                        "providerOptions": config.provider_options,
                        "toolPolicy": config.tool_policy,
                        "launchWrap": config.launch_wrap,
                        "openPatch": config.open_patch,
                        "credentialsDir": config.credentials_dir,
                    }),
                    CancellationToken::new(),
                )
                .await?;
            build_plugin_session(
                registry,
                plugin_id,
                instance_id,
                descriptor,
                handle,
                config.launch_wrap,
                val,
            )
        })
    }

    fn resume_session(
        &self,
        persistence: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let plugin_id = self.plugin_id.clone();
        let instance_id = self.instance_id;
        let descriptor = self.descriptor.clone();
        Box::pin(async move {
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.resume",
                    json!({
                        "providerId": descriptor.id,
                        "handle": persistence,
                        "agentId": config.agent_id,
                        "cwd": config.cwd,
                        "model": config.model,
                        "mode": config.mode,
                        "thinking": config.thinking,
                        "providerOptions": config.provider_options,
                        "toolPolicy": config.tool_policy,
                        "launchWrap": config.launch_wrap,
                        "openPatch": config.open_patch,
                        "credentialsDir": config.credentials_dir,
                    }),
                    CancellationToken::new(),
                )
                .await?;
            build_plugin_session(
                registry,
                plugin_id,
                instance_id,
                descriptor,
                handle,
                config.launch_wrap,
                val,
            )
        })
    }
}

fn build_plugin_session(
    registry: Arc<PluginProviderRegistry>,
    plugin_id: String,
    instance_id: u64,
    descriptor: AgentProviderDescriptor,
    handle: Arc<PluginProcessHandle>,
    fallback_wrap: Option<LaunchWrap>,
    val: Value,
) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
    if let Some(tools) = val.get("tools").and_then(Value::as_array) {
        validate_metadata_only_tools(tools).map_err(|msg| AgentProviderError::Other {
            code: ERR_TOOL_EXECUTABLE_FORBIDDEN,
            message: msg,
        })?;
    }
    let session_id = val
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentProviderError::Other {
            code: "invalid_provider_session",
            message: "plugin provider session.create response missing sessionId".to_owned(),
        })?
        .to_owned();
    let persistence: Option<AgentPersistenceHandle> = val
        .get("persistence")
        .filter(|v| !v.is_null())
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok());
    let launch_wrap: Option<LaunchWrap> = val
        .get("launchWrap")
        .filter(|v| !v.is_null())
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .or(fallback_wrap);
    let can_stop_runtime = descriptor
        .capabilities
        .contains(&AgentProviderCapability::SessionCanStopRuntime);
    let events_tx = registry.register_session_events(&plugin_id, instance_id, &session_id);
    Ok(Arc::new(PluginAgentSession {
        registry,
        plugin_id,
        instance_id,
        provider_id: descriptor.id,
        session_id,
        handle,
        status: Mutex::new(AgentStatus::Idle),
        active_turn_id: Mutex::new(None),
        persistence: Mutex::new(persistence),
        can_stop_runtime: AtomicBool::new(can_stop_runtime),
        launch_wrap,
        events_tx,
    }))
}

struct PluginProviderInstallationHooks {
    registry: Arc<PluginProviderRegistry>,
    provider_id: String,
    handle: Arc<PluginProcessHandle>,
}

impl ProviderInstallationHooks for PluginProviderInstallationHooks {
    fn inspect(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderInstallationInfo, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        Box::pin(async move {
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.install.inspect",
                    json!({ "providerId": provider_id }),
                    cancel,
                )
                .await?;
            serde_json::from_value(val).map_err(|e| AgentProviderError::Other {
                code: "invalid_install_info",
                message: e.to_string(),
            })
        })
    }

    fn check_for_updates(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderUpdateCheckResult, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        Box::pin(async move {
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.install.check_updates",
                    json!({ "providerId": provider_id }),
                    cancel,
                )
                .await?;
            serde_json::from_value(val).map_err(|e| AgentProviderError::Other {
                code: "invalid_update_check",
                message: e.to_string(),
            })
        })
    }

    fn update(
        &self,
        on_output: Arc<dyn Fn(ProviderUpdateOutputChunk) + Send + Sync>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderUpdateOutcome, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        Box::pin(async move {
            let started = Instant::now();
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.install.update",
                    json!({ "providerId": provider_id }),
                    cancel,
                )
                .await?;
            let outcome: ProviderUpdateOutcome =
                serde_json::from_value(val).map_err(|e| AgentProviderError::Other {
                    code: "invalid_update_outcome",
                    message: e.to_string(),
                })?;
            if !outcome.output.is_empty() {
                on_output(ProviderUpdateOutputChunk {
                    stream: "stdout".to_owned(),
                    text: outcome.output.clone(),
                    bytes_total: outcome.output.len(),
                    truncated: outcome.truncated,
                });
            }
            Ok(ProviderUpdateOutcome {
                duration_ms: if outcome.duration_ms == 0 {
                    started.elapsed().as_millis() as u64
                } else {
                    outcome.duration_ms
                },
                ..outcome
            })
        })
    }
}

struct PluginAgentSession {
    registry: Arc<PluginProviderRegistry>,
    plugin_id: String,
    instance_id: u64,
    provider_id: String,
    session_id: String,
    handle: Arc<PluginProcessHandle>,
    status: Mutex<AgentStatus>,
    active_turn_id: Mutex<Option<String>>,
    persistence: Mutex<Option<AgentPersistenceHandle>>,
    can_stop_runtime: AtomicBool,
    launch_wrap: Option<LaunchWrap>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
}

impl AgentSession for PluginAgentSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn status(&self) -> AgentStatus {
        *self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn active_turn_id(&self) -> Option<String> {
        self.active_turn_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn try_handle_out_of_band(&self, text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        let text = text.to_owned();
        Box::pin(async move {
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.out_of_band",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "text": text,
                    }),
                    CancellationToken::new(),
                )
                .await
                .ok()?;
            if val.is_null() {
                None
            } else {
                serde_json::from_value(val).ok()
            }
        })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        let turn_id = self.registry.alloc_turn_id();
        {
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = AgentStatus::Running;
            *self
                .active_turn_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(turn_id.clone());
        }
        let _ = self.events_tx.send(AgentStreamEvent::StatusChanged {
            status: AgentStatus::Running,
        });

        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        let events_tx = self.events_tx.clone();
        Box::pin(async move {
            let res = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.prompt",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "turnId": turn_id,
                        "prompt": prompt,
                    }),
                    CancellationToken::new(),
                )
                .await;
            match res {
                Ok(val) => {
                    let run: AgentRunResult =
                        serde_json::from_value(val).map_err(|e| AgentProviderError::Other {
                            code: "invalid_run_result",
                            message: e.to_string(),
                        })?;
                    *self.status.lock().unwrap_or_else(|e| e.into_inner()) = run.status;
                    *self
                        .active_turn_id
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = None;
                    let _ = events_tx.send(AgentStreamEvent::StatusChanged { status: run.status });
                    Ok(run)
                }
                Err(err) => {
                    *self.status.lock().unwrap_or_else(|e| e.into_inner()) = AgentStatus::Error;
                    *self
                        .active_turn_id
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = None;
                    let _ = events_tx.send(AgentStreamEvent::StatusChanged {
                        status: AgentStatus::Error,
                    });
                    Err(err)
                }
            }
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            match registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.steer",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "prompt": prompt,
                        "options": options,
                    }),
                    CancellationToken::new(),
                )
                .await
            {
                Ok(val) => serde_json::from_value(val).unwrap_or(SteerResult::Failed {
                    reason: "invalid steer response".to_owned(),
                }),
                Err(err) => SteerResult::Failed {
                    reason: err.to_string(),
                },
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.interrupt",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                    }),
                    CancellationToken::new(),
                )
                .await
                .ok()
                .and_then(|v| v.get("retractedSteerTexts").cloned())
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.permission",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "response": response,
                    }),
                    CancellationToken::new(),
                )
                .await
                .map(|_| ())
        })
    }

    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.options",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "options": options,
                    }),
                    CancellationToken::new(),
                )
                .await
                .map(|_| ())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.model",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "model": model,
                    }),
                    CancellationToken::new(),
                )
                .await
                .map(|_| ())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.mode",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "mode": mode,
                    }),
                    CancellationToken::new(),
                )
                .await
                .map(|_| ())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.thinking",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "thinking": thinking,
                    }),
                    CancellationToken::new(),
                )
                .await
                .map(|_| ())
        })
    }

    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        Box::pin(async move {
            let val = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.rewind",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                        "targetSeq": target_seq,
                        "scope": scope,
                    }),
                    CancellationToken::new(),
                )
                .await?;
            serde_json::from_value(val).map_err(|e| AgentProviderError::Other {
                code: "invalid_rewind_result",
                message: e.to_string(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        self.persistence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn can_stop_runtime(&self) -> bool {
        self.can_stop_runtime.load(Ordering::Relaxed)
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let plugin_id = self.plugin_id.clone();
        let instance_id = self.instance_id;
        let provider_id = self.provider_id.clone();
        let session_id = self.session_id.clone();
        let events_tx = self.events_tx.clone();
        Box::pin(async move {
            let _ = registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.provider.session.close",
                    json!({
                        "providerId": provider_id,
                        "sessionId": session_id,
                    }),
                    CancellationToken::new(),
                )
                .await;
            registry.unregister_session_events(&plugin_id, instance_id, &session_id);
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = AgentStatus::Closed;
            let _ = events_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_wrong_protocol_version_and_all_21_protected_builtin_ids() {
        let bad_proto = AgentProviderDescriptor {
            protocol_version: 2,
            id: "acme-agent".to_owned(),
            label: "Acme".to_owned(),
            capabilities: vec![AgentProviderCapability::PromptMessage],
            catalog_refresh: ProviderCatalogRefreshPolicy::Background,
            requires_configuration: false,
            multi_instance: false,
            cache_key: None,
        };
        let err = PluginProviderRegistry::validate_descriptor("acme", &bad_proto).unwrap_err();
        assert_eq!(err.code, ERR_UNSUPPORTED_PROVIDER_PROTOCOL);

        for id in lyrel_protocol::plugin_manifest::PROTECTED_BUILTIN_PLUGIN_IDS {
            let desc = AgentProviderDescriptor {
                protocol_version: 1,
                id: id.to_owned(),
                label: id.to_owned(),
                capabilities: vec![AgentProviderCapability::PromptMessage],
                catalog_refresh: ProviderCatalogRefreshPolicy::OnDemand,
                requires_configuration: false,
                multi_instance: false,
                cache_key: None,
            };
            let err = PluginProviderRegistry::validate_descriptor("acme", &desc).unwrap_err();
            assert_eq!(err.code, ERR_PROTECTED_PROVIDER_ID, "failed for {id}");
        }

        for id in COLLIDING_BUILTIN_PROVIDER_IDS {
            let desc = AgentProviderDescriptor {
                protocol_version: 1,
                id: (*id).to_owned(),
                label: (*id).to_owned(),
                capabilities: vec![AgentProviderCapability::PromptMessage],
                catalog_refresh: ProviderCatalogRefreshPolicy::OnDemand,
                requires_configuration: false,
                multi_instance: false,
                cache_key: None,
            };
            let err = PluginProviderRegistry::validate_descriptor("acme", &desc).unwrap_err();
            assert_eq!(err.code, ERR_PROTECTED_PROVIDER_ID, "failed for {id}");
        }
    }

    #[test]
    fn maps_all_21_capabilities_and_launch_wrap_flag_accurately() {
        let full = capabilities_to_flags(&AgentProviderCapability::ALL);
        assert!(full.supports_streaming);
        assert!(full.supports_session_persistence);
        assert!(full.supports_session_listing);
        assert!(full.supports_dynamic_modes);
        assert!(full.supports_mcp_servers);
        assert!(full.supports_reasoning_stream);
        assert!(full.supports_tool_invocations);
        assert!(full.supports_rewind_conversation);
        assert!(full.supports_rewind_files);
        assert!(full.supports_rewind_both);
        assert!(full.supports_steer);
        assert!(full.per_task_stop_affordance);
        assert!(full.supports_launch_wrap);

        let without_wrap = capabilities_to_flags(&[AgentProviderCapability::PromptMessage]);
        assert!(without_wrap.supports_streaming);
        assert!(!without_wrap.supports_launch_wrap);
        assert!(!without_wrap.supports_steer);
    }

    #[test]
    fn rejects_executable_tool_fields_across_ipc() {
        assert!(
            validate_metadata_only_tools(&[json!({
                "name": "lookup_ticket",
                "description": "Looks up a ticket inside the plugin subprocess",
                "inputSchema": { "type": "object" }
            })])
            .is_ok()
        );
        for key in ["execute", "handler", "fn", "code", "script", "eval"] {
            let err = validate_metadata_only_tools(&[json!({
                "name": "bad",
                key: "return 42"
            })])
            .unwrap_err();
            assert!(err.contains(key), "missing key name in error: {err}");
        }
    }
}
