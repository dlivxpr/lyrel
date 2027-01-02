//! Lyrel native server-side **Plugin** runtime service (`pluginsEnabled` gate, controlled
//! subprocess supervision, `plugin:<id>` service-account isolation, `required: true` fail-closed
//! startup/crash semantics, atomic `reload`, data-preserving `remove`, and bounded redacted logs).

pub mod access_authenticators;
pub mod auth_sources;
pub mod cargo_manifest_rewriter;
pub mod git_source_installer;
pub mod hooks;
mod lifecycle;
pub mod logs;
pub mod markdown;
pub mod notifications;
pub mod process;
pub mod provider_ext;
pub mod registry;
pub mod rpc;
pub mod settings;
pub mod sources;
pub mod store;
pub mod tunnel_providers;
pub mod usage_sources;
pub mod worktree_managers;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use lyrel_plugin_sdk::protocol::{HostInfo, IpcControlMessage, PluginSettingsState};
use lyrel_protocol::binary::plugin::PluginFrame;
use lyrel_protocol::plugin_manifest::{PluginManifest, SemVer};
use lyrel_protocol::session::plugins::{
    PluginCatalogEntry, PluginClientBundleRef, PluginLifecycleState, PluginLogEntry,
    PluginLogLevel, PluginSourceKind, PluginSummary, PluginWireError,
};
use thiserror::Error;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::access::{ActiveSessionRegistry, plugin_service_account};
use crate::daemon_config::DaemonConfigStore;
use crate::managed_processes::ManagedProcessLedger;
use crate::paths::plugin_data_dir;
use crate::revocation::RevocationBus;

pub use access_authenticators::{
    AccessAuthenticatorBackend, IPC_ACCESS_AUTHENTICATE_METHOD, PluginAccessAuthenticatorRegistry,
};
pub use auth_sources::{
    AuthFuture, AuthSourceError, AuthenticationSourceBackend, IPC_AUTH_CANCEL_METHOD,
    IPC_AUTH_DISCONNECT_METHOD, IPC_AUTH_INPUT_METHOD, IPC_AUTH_REVOKE_METHOD,
    IPC_AUTH_START_METHOD, PluginAuthSourceRegistry,
};
pub use hooks::{
    ERR_HOOK_IPC_ERROR, ERR_HOOK_TIMEOUT, ERR_INVALID_LAUNCH_WRAP, ERR_LAUNCH_WRAP_CONFLICT,
    ERR_LAUNCH_WRAP_UNSUPPORTED, HookOutcome, LaunchWrapAccumulator, PluginHookDispatcher,
    PluginHookError,
};
pub use logs::{
    DEFAULT_PLUGIN_LOG_CAPACITY, PluginLogStore, redact_json_value, redact_sensitive_text,
};
pub use notifications::{
    NOTIFICATION_DEDUPE_WINDOW, NotificationClock, NotificationDropReason, PLUGIN_BUCKET_CAPACITY,
    PLUGIN_BUCKET_REFILL_INTERVAL, PluginNotificationDispatcher, SCOPE_BUCKET_CAPACITY,
    SCOPE_BUCKET_REFILL_INTERVAL, SystemClock,
};
pub use process::{PluginExitStatus, PluginProcessHandle, ProcessCallbacks, SpawnErrorKind};
pub use provider_ext::{
    COLLIDING_BUILTIN_PROVIDER_IDS, DEFAULT_PROVIDER_RPC_TIMEOUT, ERR_PROTECTED_PROVIDER_ID,
    ERR_PROVIDER_REQUIRES_CONFIGURATION, ERR_TOOL_EXECUTABLE_FORBIDDEN,
    ERR_UNSUPPORTED_PROVIDER_PROTOCOL, PROVIDER_EVENT_SUB_PREFIX, PROVIDER_RPC_PREFIX,
    PluginProviderAdapter, PluginProviderRegistry, RegisteredPluginProviderInfo,
    RejectedProviderDescriptor, capabilities_to_flags, is_protected_or_builtin_provider_id,
    validate_metadata_only_tools,
};
pub use rpc::{
    ERR_INVALID_BINARY_FRAME, ERR_NESTED_BYTES_FORBIDDEN, ERR_PLUGIN_NOT_RUNNING,
    ERR_PLUGIN_STOPPED, NestedBytesError, PluginRpcRouter, RpcInvocation,
    validate_json_no_nested_bytes,
};
pub use settings::{PLUGIN_SETTINGS_FILENAME, PluginSettingsStore, validate_against_schema};
pub use store::{InstalledPluginRecord, PluginRegistryStore, now_rfc3339};
pub use tunnel_providers::{PluginTunnelProviderRegistry, TUNNEL_EVENT_SUB_PREFIX};
pub use usage_sources::{
    DynamicUsageSource, DynamicUsageSourceProvider, IPC_USAGE_DISCOVER_METHOD,
    IPC_USAGE_FETCH_METHOD, PluginUsageSourceRegistry, is_protected_usage_source_id,
    redact_login_error_report, redact_usage_report,
};
pub use worktree_managers::{
    DEFAULT_WORKTREE_MANAGER_TIMEOUT, ERR_WORKTREE_MANAGER_ERROR, ERR_WORKTREE_MANAGER_TIMEOUT,
    PluginWorktreeArchiveResult, PluginWorktreeCreateRequest, PluginWorktreeManagerRegistry,
    PluginWorktreeRestoreResult, RegisteredWorktreeManagerInfo, WorktreeManagerError,
};

/// Timeout enforced on pure argv `build` execution during atomic `reload`.
pub const PLUGIN_BUILD_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum UTF-8 byte size permitted for declarative `client.contributionsPath` JSON files.
pub const MAX_CLIENT_CONTRIBUTIONS_BYTES: usize = 512 * 1024;

/// Stable machine-readable error codes emitted by [`PluginRuntimeService`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginRuntimeErrorCode {
    /// Host `pluginsEnabled` trust gate is `false`.
    PluginsDisabled,
    /// Target plugin ID is not installed.
    NotFound,
    /// Plugin ID is already installed.
    AlreadyExists,
    /// Plugin ID attempted to preempt one of the 21 protected built-in module IDs.
    ProtectedBuiltinId,
    /// `lyrel-plugin.json` failed parsing or static validation.
    InvalidManifest,
    /// Manifest `lyrel` range does not match this daemon's version.
    IncompatibleVersion,
    /// Declared pure argv `build` step failed or timed out.
    BuildFailed,
    /// Subprocess spawn or `ManagedProcessLedger` registration failed.
    SpawnFailed,
    /// `HostHello -> PluginHello -> HostReady` handshake failed or timed out.
    HandshakeFailed,
    /// Plugin path or entry escaped containment or was missing.
    InvalidPath,
    /// Managed source locator, git ref, or subdirectory failed validation.
    InvalidSource,
    /// Managed git operation failed or timed out.
    GitFailed,
    /// Open Registry configuration or HTTP fetch failed.
    RegistryError,
    /// Outbound Open Registry request was blocked by SSRF policy.
    SsrfBlocked,
    /// Update apply proposal was malformed or did not match the installed plugin.
    InvalidProposal,
    /// Registry persistence failure.
    StorageError,
    /// Unexpected internal error.
    Internal,
}

impl PluginRuntimeErrorCode {
    /// Returns the stable `snake_case` wire error code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PluginsDisabled => "plugins_disabled",
            Self::NotFound => "plugin_not_found",
            Self::AlreadyExists => "plugin_already_exists",
            Self::ProtectedBuiltinId => "protected_builtin_id",
            Self::InvalidManifest => "invalid_manifest",
            Self::IncompatibleVersion => "incompatible_version",
            Self::BuildFailed => "plugin_build_failed",
            Self::SpawnFailed => "plugin_spawn_failed",
            Self::HandshakeFailed => "plugin_handshake_failed",
            Self::InvalidPath => "invalid_path",
            Self::InvalidSource => "invalid_source",
            Self::GitFailed => "git_failed",
            Self::RegistryError => "registry_error",
            Self::SsrfBlocked => "ssrf_blocked",
            Self::InvalidProposal => "invalid_proposal",
            Self::StorageError => "plugin_storage_error",
            Self::Internal => "internal_error",
        }
    }

    /// Indicates whether retrying the operation may succeed once preconditions change.
    pub const fn retryable(self) -> bool {
        matches!(
            self,
            Self::PluginsDisabled | Self::SpawnFailed | Self::HandshakeFailed | Self::BuildFailed
        )
    }
}

/// Structured recoverable error returned by [`PluginRuntimeService`] operations.
#[derive(Debug, Clone, Error)]
#[error("{code_str}: {message}", code_str = self.code.as_str())]
pub struct PluginRuntimeError {
    /// Stable error code.
    pub code: PluginRuntimeErrorCode,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl PluginRuntimeError {
    /// Creates a new structured error.
    pub fn new(code: PluginRuntimeErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Converts to the wire DTO used in `Plugins` RPC responses.
    pub fn to_wire(&self) -> PluginWireError {
        PluginWireError {
            code: self.code.as_str().to_owned(),
            message: self.message.clone(),
            retryable: Some(self.code.retryable()),
        }
    }
}

/// Diagnostic payload emitted when a `required: true` plugin fails to start or crashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFatalShutdown {
    /// Identifier of the required plugin that caused fail-closed shutdown.
    pub plugin_id: String,
    /// Human-readable diagnostic reason.
    pub reason: String,
}

/// Optional event sink wired by higher-layer plugin subsystems to observe
/// plugin lifecycle transitions, control messages, and raw binary frames without modifying `mod.rs`.
pub trait PluginEventSink: Send + Sync {
    /// Called after a plugin instance finishes handshake and becomes active.
    fn on_plugin_started(&self, _plugin_id: &str, _handle: Arc<PluginProcessHandle>) {}

    /// Called after a plugin instance stops or crashes (and its service account has been revoked).
    fn on_plugin_stopped(&self, _plugin_id: &str, _instance_id: u64, _status: &PluginExitStatus) {}

    /// Called for every non-`Log`, non-`ShutdownAck` JSON control message from a running instance.
    fn on_control_message(&self, _plugin_id: &str, _instance_id: u64, _msg: IpcControlMessage) {}

    /// Called for every zero-copy raw binary frame (`0x20`–`0x22`) from a running instance.
    ///
    /// Implementations must never stringify raw binary payloads into logs.
    fn on_binary_frame(&self, _plugin_id: &str, _instance_id: u64, _frame: PluginFrame) {}
}

struct PluginRuntimeEntry {
    state: PluginLifecycleState,
    last_error: Option<String>,
    handle: Option<Arc<PluginProcessHandle>>,
}

impl Default for PluginRuntimeEntry {
    fn default() -> Self {
        Self {
            state: PluginLifecycleState::Disabled,
            last_error: None,
            handle: None,
        }
    }
}

/// Configuration metadata passed when creating [`PluginRuntimeService`].
#[derive(Debug, Clone)]
pub struct PluginRuntimeConfig {
    /// Daemon `$LYREL_HOME` directory.
    pub lyrel_home: PathBuf,
    /// Stable host identifier exposed as `ctx.host.id`.
    pub host_id: String,
    /// Display host name exposed as `ctx.host.name`.
    pub host_name: String,
    /// Host Lyrel SemVer string checked against `manifest.lyrel`.
    pub lyrel_version: String,
}

impl PluginRuntimeConfig {
    /// Constructs default config for the running host platform and daemon version.
    pub fn new(lyrel_home: PathBuf, host_id: String, host_name: String) -> Self {
        Self {
            lyrel_home,
            host_id,
            host_name,
            lyrel_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    fn host_info(&self) -> HostInfo {
        HostInfo {
            id: self.host_id.clone(),
            name: self.host_name.clone(),
            lyrel_version: self.lyrel_version.clone(),
            platform: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
        }
    }
}

/// Central daemon service owning server-side plugin lifecycle, isolation, and logs.
pub struct PluginRuntimeService {
    lyrel_home: PathBuf,
    host_info: HostInfo,
    host_semver: SemVer,
    daemon_config: Arc<DaemonConfigStore>,
    managed_processes: Arc<ManagedProcessLedger>,
    revocation: Arc<RevocationBus>,
    active_sessions: Arc<ActiveSessionRegistry>,
    logs: Arc<PluginLogStore>,
    rpc: Arc<PluginRpcRouter>,
    settings: Arc<PluginSettingsStore>,
    notifications: Arc<PluginNotificationDispatcher>,
    store: Mutex<PluginRegistryStore>,
    runtime: Mutex<HashMap<String, PluginRuntimeEntry>>,
    /// Active exclusive service tokens keyed by reserved principal `plugin:<id>`.
    service_tokens: Mutex<HashMap<String, (u64, String)>>,
    fatal_tx: watch::Sender<Option<PluginFatalShutdown>>,
    fatal_rx: watch::Receiver<Option<PluginFatalShutdown>>,
    daemon_shutdown: CancellationToken,
    lifecycle_lock: tokio::sync::Mutex<()>,
    event_sink: RwLock<Option<Arc<dyn PluginEventSink>>>,
    registry_policy: RwLock<registry::RegistryPolicy>,
    hooks: Arc<PluginHookDispatcher>,
    providers: Arc<PluginProviderRegistry>,
    worktree_managers: Arc<PluginWorktreeManagerRegistry>,
    tunnel_providers: Arc<PluginTunnelProviderRegistry>,
    auth_sources: Arc<PluginAuthSourceRegistry>,
    access_authenticators: Arc<PluginAccessAuthenticatorRegistry>,
    usage_sources: Arc<PluginUsageSourceRegistry>,
}

impl PluginRuntimeService {
    /// Constructs a new [`PluginRuntimeService`], loading the persisted registry from
    /// `$LYREL_HOME/plugins/registry.json`.
    pub fn new(
        config: PluginRuntimeConfig,
        daemon_config: Arc<DaemonConfigStore>,
        managed_processes: Arc<ManagedProcessLedger>,
        revocation: Arc<RevocationBus>,
        active_sessions: Arc<ActiveSessionRegistry>,
        daemon_shutdown: CancellationToken,
    ) -> Arc<Self> {
        let host_semver = SemVer::parse(&config.lyrel_version).unwrap_or(SemVer {
            major: 0,
            minor: 1,
            patch: 0,
            prerelease: Vec::new(),
            build: Vec::new(),
        });
        let store = PluginRegistryStore::load(&config.lyrel_home);
        let mut runtime = HashMap::new();
        for rec in store.list() {
            let state = if !rec.manifest.is_compatible_with(&host_semver) {
                PluginLifecycleState::Incompatible
            } else {
                PluginLifecycleState::Disabled
            };
            runtime.insert(
                rec.id,
                PluginRuntimeEntry {
                    state,
                    last_error: None,
                    handle: None,
                },
            );
        }
        let host_info = config.host_info();
        let settings = Arc::new(PluginSettingsStore::new(config.lyrel_home.clone()));
        for rec in store.list() {
            settings.register_schema(&rec.id, rec.manifest.settings_schema.clone());
        }
        let (fatal_tx, fatal_rx) = watch::channel(None);
        let hooks = Arc::new(PluginHookDispatcher::new());
        let providers = Arc::new(PluginProviderRegistry::new());
        let worktree_managers = Arc::new(PluginWorktreeManagerRegistry::new());
        let tunnel_providers = Arc::new(PluginTunnelProviderRegistry::new());
        let access_authenticators = Arc::new(PluginAccessAuthenticatorRegistry::new());
        let service = Arc::new(Self {
            lyrel_home: config.lyrel_home,
            host_info,
            host_semver,
            daemon_config,
            managed_processes,
            revocation,
            active_sessions,
            logs: Arc::new(PluginLogStore::default()),
            rpc: Arc::new(PluginRpcRouter::new()),
            settings,
            notifications: Arc::new(PluginNotificationDispatcher::default()),
            store: Mutex::new(store),
            runtime: Mutex::new(runtime),
            service_tokens: Mutex::new(HashMap::new()),
            fatal_tx,
            fatal_rx,
            daemon_shutdown,
            lifecycle_lock: tokio::sync::Mutex::new(()),
            event_sink: RwLock::new(None),
            registry_policy: RwLock::new(registry::RegistryPolicy::default()),
            hooks: Arc::clone(&hooks),
            providers: Arc::clone(&providers),
            worktree_managers: Arc::clone(&worktree_managers),
            tunnel_providers: Arc::clone(&tunnel_providers),
            auth_sources: Arc::new(PluginAuthSourceRegistry::new()),
            access_authenticators: Arc::clone(&access_authenticators),
            usage_sources: Arc::new(PluginUsageSourceRegistry::new()),
        });
        hooks.bind_runtime(&service);
        providers.bind_runtime(&service);
        worktree_managers.bind_runtime(&service);
        tunnel_providers.bind_runtime(&service);
        access_authenticators.bind_runtime(&service);
        process::prune_stale_plugin_run_dirs(&service.lyrel_home, &service.managed_processes);
        service
    }

    /// Returns the shared [`PluginHookDispatcher`] covering all 27 lifecycle hooks.
    pub fn hooks(&self) -> &Arc<PluginHookDispatcher> {
        &self.hooks
    }

    /// Returns the shared protocol v1 [`PluginProviderRegistry`].
    pub fn providers(&self) -> &Arc<PluginProviderRegistry> {
        &self.providers
    }

    /// Returns the shared [`PluginWorktreeManagerRegistry`].
    pub fn worktree_managers(&self) -> &Arc<PluginWorktreeManagerRegistry> {
        &self.worktree_managers
    }

    /// Returns the shared [`PluginTunnelProviderRegistry`].
    pub fn tunnel_providers(&self) -> &Arc<PluginTunnelProviderRegistry> {
        &self.tunnel_providers
    }

    /// Returns the configured `$LYREL_HOME` directory path.
    pub fn lyrel_home(&self) -> &Path {
        &self.lyrel_home
    }

    /// Returns all currently running plugin subprocess handles sorted deterministically by plugin ID.
    pub fn list_running_handles(&self) -> Vec<Arc<PluginProcessHandle>> {
        let mut handles: Vec<(String, Arc<PluginProcessHandle>)> = self
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(id, entry)| entry.handle.as_ref().map(|h| (id.clone(), Arc::clone(h))))
            .collect();
        handles.sort_by(|a, b| a.0.cmp(&b.0));
        handles.into_iter().map(|(_, h)| h).collect()
    }

    /// Overrides the Open Registry outbound policy (production default always blocks loopback
    /// and private networks; tests may explicitly opt into loopback mock registries).
    pub fn set_registry_policy(&self, policy: registry::RegistryPolicy) {
        *self
            .registry_policy
            .write()
            .unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// Returns a snapshot of the active Open Registry outbound policy.
    pub fn registry_policy(&self) -> registry::RegistryPolicy {
        self.registry_policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn host_semver(&self) -> &SemVer {
        &self.host_semver
    }

    pub(crate) fn get_installed_record(&self, plugin_id: &str) -> Option<InstalledPluginRecord> {
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
    }

    pub(crate) fn list_installed_records(&self) -> Vec<InstalledPluginRecord> {
        self.store.lock().unwrap_or_else(|e| e.into_inner()).list()
    }

    pub(crate) fn insert_new_record(
        &self,
        record: InstalledPluginRecord,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let plugin_id = record.id.clone();
        {
            let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            if store.get(&plugin_id).is_some() {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::AlreadyExists,
                    format!("plugin '{plugin_id}' is already registered"),
                ));
            }
            store.upsert(record.clone()).map_err(|e| {
                PluginRuntimeError::new(PluginRuntimeErrorCode::StorageError, e.to_string())
            })?;
        }
        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.insert(
                plugin_id,
                PluginRuntimeEntry {
                    state: PluginLifecycleState::Disabled,
                    last_error: None,
                    handle: None,
                },
            );
        }
        Ok(self.build_summary(&record))
    }

    pub(crate) fn update_installed_record(
        &self,
        record: InstalledPluginRecord,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        self.save_record(record.clone())?;
        Ok(self.build_summary(&record))
    }

    pub(crate) fn load_and_validate_manifest_pub(
        &self,
        install_dir: &Path,
    ) -> Result<PluginManifest, PluginRuntimeError> {
        self.load_and_validate_manifest(install_dir)
    }

    /// Registers an optional event sink used by RPC, hook, and notification layers.
    pub fn set_event_sink(&self, sink: Arc<dyn PluginEventSink>) {
        *self.event_sink.write().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    /// Returns the plugin-backed **Authentication** source registry.
    pub fn auth_sources(&self) -> &Arc<PluginAuthSourceRegistry> {
        &self.auth_sources
    }

    /// Returns the plugin-backed Step ② `AccessAuthenticator` registry.
    pub fn access_authenticators(&self) -> &Arc<PluginAccessAuthenticatorRegistry> {
        &self.access_authenticators
    }

    /// Returns the read-only plugin-backed **Usage source** registry.
    pub fn usage_sources(&self) -> &Arc<PluginUsageSourceRegistry> {
        &self.usage_sources
    }

    /// Returns a watch receiver notified if a `required: true` plugin fails closed.
    pub fn fatal_rx(&self) -> watch::Receiver<Option<PluginFatalShutdown>> {
        self.fatal_rx.clone()
    }

    /// Returns the fatal shutdown diagnostic if one has been triggered.
    pub fn fatal_reason(&self) -> Option<PluginFatalShutdown> {
        self.fatal_rx.borrow().clone()
    }

    /// Returns whether host `pluginsEnabled` currently allows third-party server plugins.
    pub fn plugins_enabled(&self) -> bool {
        self.daemon_config.plugins_enabled()
    }

    /// Returns the shared bounded redacted log store.
    pub fn logs(&self) -> &Arc<PluginLogStore> {
        &self.logs
    }

    /// Returns the exclusive per-subscriber RPC & binary frame router.
    pub fn rpc(&self) -> &Arc<PluginRpcRouter> {
        &self.rpc
    }

    /// Returns the plugin settings validation & persistence store.
    pub fn settings(&self) -> &Arc<PluginSettingsStore> {
        &self.settings
    }

    /// Returns the rate-limited plugin notification dispatcher.
    pub fn notifications(&self) -> &Arc<PluginNotificationDispatcher> {
        &self.notifications
    }

    /// Validates and updates settings for `plugin_id`, pushing live `SettingsUpdated` over IPC
    /// when the plugin subprocess is currently running.
    pub async fn update_plugin_settings(
        &self,
        plugin_id: &str,
        values: serde_json::Value,
    ) -> PluginSettingsState {
        let next_state = self.settings.update_settings(plugin_id, values);
        if let Some(handle) = self.get_running_handle(plugin_id) {
            let _ = handle
                .send_control(IpcControlMessage::SettingsUpdated {
                    state: next_state.clone(),
                })
                .await;
        }
        let status = match &next_state {
            PluginSettingsState::Ready { revision, .. } => format!("ready:{revision}"),
            PluginSettingsState::Invalid { revision, .. } => format!("invalid:{revision}"),
        };
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            &format!("settings updated ({status})"),
            None,
        );
        next_state
    }

    /// Returns the persistent data directory path (`<LYREL_HOME>/plugin-data/<pluginId>`).
    pub fn data_dir_for(&self, plugin_id: &str) -> PathBuf {
        plugin_data_dir(&self.lyrel_home, plugin_id)
    }

    /// Returns the active subprocess handle for `plugin_id` (used by plugin RPC and lifecycle hooks).
    pub fn get_running_handle(&self, plugin_id: &str) -> Option<Arc<PluginProcessHandle>> {
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .and_then(|e| e.handle.clone())
    }

    /// Verifies an internal service token against the currently active instance for `plugin_id`.
    pub fn validate_service_token(&self, plugin_id: &str, candidate: &str) -> bool {
        let principal = plugin_service_account(plugin_id);
        let guard = self
            .service_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .get(&principal)
            .is_some_and(|(_, token)| constant_time_eq(token.as_bytes(), candidate.as_bytes()))
    }

    /// Returns `true` when `plugin:<plugin_id>` currently has an active internal session binding.
    pub fn has_active_service_session(&self, plugin_id: &str) -> bool {
        let principal = plugin_service_account(plugin_id);
        self.service_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&principal)
    }

    /// Registers an already-present local plugin directory into the registry (does not start it
    /// unless the caller subsequently calls [`Self::enable_plugin`] or startup runs).
    pub fn register_local_plugin(
        &self,
        install_dir: &Path,
        source_kind: PluginSourceKind,
        source: Option<String>,
        enabled: bool,
        required: bool,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let manifest = self.load_and_validate_manifest(install_dir)?;
        let plugin_id = manifest.id.clone();

        if !manifest.is_compatible_with(&self.host_semver) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::IncompatibleVersion,
                format!(
                    "plugin '{}' requires Lyrel '{}', host is '{}'",
                    plugin_id, manifest.lyrel, self.host_semver
                ),
            ));
        }

        let canonical_dir = std::fs::canonicalize(install_dir).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!(
                    "cannot resolve plugin directory '{}': {e}",
                    install_dir.display()
                ),
            )
        })?;
        let now = now_rfc3339();
        let record = InstalledPluginRecord {
            id: plugin_id.clone(),
            install_dir: canonical_dir,
            source_kind,
            source,
            source_ref: None,
            enabled,
            required,
            manifest,
            installed_at: now.clone(),
            updated_at: now,
        };

        {
            let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            if store.get(&plugin_id).is_some() {
                return Err(PluginRuntimeError::new(
                    PluginRuntimeErrorCode::AlreadyExists,
                    format!("plugin '{plugin_id}' is already registered"),
                ));
            }
            store.upsert(record.clone()).map_err(|e| {
                PluginRuntimeError::new(PluginRuntimeErrorCode::StorageError, e.to_string())
            })?;
        }
        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.insert(
                plugin_id,
                PluginRuntimeEntry {
                    state: PluginLifecycleState::Disabled,
                    last_error: None,
                    handle: None,
                },
            );
        }
        Ok(self.build_summary(&record))
    }

    /// Returns summaries of all installed plugins ordered deterministically by ID.
    pub fn list_plugins(&self) -> Vec<PluginSummary> {
        let records = self.store.lock().unwrap_or_else(|e| e.into_inner()).list();
        records.iter().map(|r| self.build_summary(r)).collect()
    }

    /// Returns catalog entries for client UI discovery.
    pub fn catalog(&self) -> Vec<PluginCatalogEntry> {
        let records = self.store.lock().unwrap_or_else(|e| e.into_inner()).list();
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        records
            .into_iter()
            .map(|r| {
                let state = rt
                    .get(&r.id)
                    .map(|e| e.state)
                    .unwrap_or(PluginLifecycleState::Disabled);
                let client_contributions = self.resolve_client_contributions(&r);
                let client_bundle = r.manifest.client.as_ref().map(|c| PluginClientBundleRef {
                    entry: c.entry.clone(),
                    sha256: c.sha256.clone(),
                    api_version: c.api_version.clone(),
                    signed: c.signed,
                    cached: None,
                });
                PluginCatalogEntry {
                    id: r.id,
                    name: r.manifest.name,
                    version: Some(r.manifest.version),
                    description: r.manifest.description,
                    enabled: r.enabled,
                    required: r.required,
                    state,
                    icon: r.manifest.icon,
                    client_bundle,
                    settings_schema: r.manifest.settings_schema,
                    actions_schema: r.manifest.actions_schema,
                    client_contributions,
                }
            })
            .collect()
    }

    fn resolve_client_contributions(
        &self,
        record: &InstalledPluginRecord,
    ) -> Option<serde_json::Value> {
        let client = record.manifest.client.as_ref()?;
        if let Some(inline) = client.contributions.as_ref() {
            return Some(inline.clone());
        }
        let rel_path = client.contributions_path.as_deref()?;
        let resolved = match process::resolve_contained_plugin_path(
            &record.install_dir,
            rel_path,
            "client.contributionsPath",
        ) {
            Ok(p) => p,
            Err(err) => {
                self.logs.append_entry(
                    &self.lyrel_home,
                    &record.id,
                    PluginLogLevel::Warn,
                    &format!("ignored invalid client.contributionsPath: {}", err.message),
                    None,
                );
                return None;
            }
        };
        let meta = match std::fs::metadata(&resolved) {
            Ok(m) if m.is_file() => m,
            Ok(_) => {
                self.logs.append_entry(
                    &self.lyrel_home,
                    &record.id,
                    PluginLogLevel::Warn,
                    "ignored client.contributionsPath: target is not a regular file",
                    None,
                );
                return None;
            }
            Err(err) => {
                self.logs.append_entry(
                    &self.lyrel_home,
                    &record.id,
                    PluginLogLevel::Warn,
                    &format!("ignored client.contributionsPath metadata error: {err}"),
                    None,
                );
                return None;
            }
        };
        if meta.len() > MAX_CLIENT_CONTRIBUTIONS_BYTES as u64 {
            self.logs.append_entry(
                &self.lyrel_home,
                &record.id,
                PluginLogLevel::Warn,
                &format!(
                    "ignored client.contributionsPath exceeding {} bytes",
                    MAX_CLIENT_CONTRIBUTIONS_BYTES
                ),
                None,
            );
            return None;
        }
        let raw = match std::fs::read(&resolved) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.logs.append_entry(
                    &self.lyrel_home,
                    &record.id,
                    PluginLogLevel::Warn,
                    &format!("ignored unreadable client.contributionsPath: {err}"),
                    None,
                );
                return None;
            }
        };
        if raw.len() > MAX_CLIENT_CONTRIBUTIONS_BYTES {
            self.logs.append_entry(
                &self.lyrel_home,
                &record.id,
                PluginLogLevel::Warn,
                &format!(
                    "ignored client.contributionsPath exceeding {} bytes",
                    MAX_CLIENT_CONTRIBUTIONS_BYTES
                ),
                None,
            );
            return None;
        }
        match serde_json::from_slice::<serde_json::Value>(&raw) {
            Ok(val) => Some(val),
            Err(err) => {
                self.logs.append_entry(
                    &self.lyrel_home,
                    &record.id,
                    PluginLogLevel::Warn,
                    &format!("ignored invalid JSON in client.contributionsPath: {err}"),
                    None,
                );
                None
            }
        }
    }

    /// Returns the bounded redacted tail log entries for `plugin_id`.
    pub fn get_logs(&self, plugin_id: &str) -> (Vec<PluginLogEntry>, bool) {
        self.logs.get_tail(plugin_id)
    }
    pub(super) fn set_state(
        &self,
        plugin_id: &str,
        state: PluginLifecycleState,
        error: Option<String>,
        handle: Option<Arc<PluginProcessHandle>>,
    ) {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let entry = rt.entry(plugin_id.to_owned()).or_default();
        entry.state = state;
        entry.last_error = error;
        entry.handle = handle;
    }

    pub(super) fn require_record(
        &self,
        plugin_id: &str,
    ) -> Result<InstalledPluginRecord, PluginRuntimeError> {
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .ok_or_else(|| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::NotFound,
                    format!("plugin '{plugin_id}' is not installed"),
                )
            })
    }

    pub(super) fn save_record(
        &self,
        record: InstalledPluginRecord,
    ) -> Result<(), PluginRuntimeError> {
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upsert(record)
            .map_err(|e| {
                PluginRuntimeError::new(PluginRuntimeErrorCode::StorageError, e.to_string())
            })
    }

    pub(super) fn build_summary(&self, record: &InstalledPluginRecord) -> PluginSummary {
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let entry = rt.get(&record.id);
        let state = entry
            .map(|e| e.state)
            .unwrap_or(PluginLifecycleState::Disabled);
        let error = entry.and_then(|e| e.last_error.clone());
        let client_bundle = record
            .manifest
            .client
            .as_ref()
            .map(|c| PluginClientBundleRef {
                entry: c.entry.clone(),
                sha256: c.sha256.clone(),
                api_version: c.api_version.clone(),
                signed: c.signed,
                cached: None,
            });
        PluginSummary {
            id: record.id.clone(),
            version: record.manifest.version.clone(),
            name: record.manifest.name.clone(),
            description: record.manifest.description.clone(),
            enabled: record.enabled,
            required: record.required,
            state,
            source_kind: Some(record.source_kind),
            source: record.source.clone(),
            data_dir: Some(self.data_dir_for(&record.id).to_string_lossy().into_owned()),
            error,
            client_bundle,
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
