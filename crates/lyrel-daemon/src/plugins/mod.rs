//! Lyrel native server-side **Plugin** runtime service (`pluginsEnabled` gate, controlled
//! subprocess supervision, `plugin:<id>` service-account isolation, `required: true` fail-closed
//! startup/crash semantics, atomic `reload`, data-preserving `remove`, and bounded redacted logs).

pub mod access_authenticators;
pub mod auth_sources;
pub mod hooks;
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
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use lyrel_plugin_sdk::protocol::{HostInfo, IpcControlMessage, PluginSettingsState};
use lyrel_protocol::binary::plugin::PluginFrame;
use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PluginManifest, PluginManifestErrorCode, SemVer,
    parse_plugin_manifest, validate_build_argv, validate_plugin_id,
};
use lyrel_protocol::session::plugins::{
    PluginCatalogEntry, PluginClientBundleRef, PluginLifecycleState, PluginLogEntry,
    PluginLogLevel, PluginSourceKind, PluginSummary, PluginWireError,
};
use serde_json::json;
use thiserror::Error;
use tokio::process::Command;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::access::{ActiveSessionRegistry, plugin_service_account};
use crate::atomic_fs::ensure_private_dir;
use crate::daemon_config::DaemonConfigStore;
use crate::managed_processes::{GRACEFUL_SHUTDOWN_TIMEOUT, ManagedProcessLedger};
use crate::paths::{plugin_data_dir, plugins_dir};
use crate::revocation::{RevocationBus, RevocationEvent};
use crate::schedules::ScheduleService;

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

/// Optional event sink wired by higher-layer slices (Tickets 03, 04, 06, 07) to observe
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

    /// Registers an optional event sink used by Wave 3 RPC, hook, and notification layers.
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

    /// Returns the active subprocess handle for `plugin_id` (used by Wave 3 RPC/hooks).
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

    fn resolve_client_contributions(&self, record: &InstalledPluginRecord) -> Option<serde_json::Value> {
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

    /// Enables and starts `plugin_id`. Rejects with [`PluginRuntimeErrorCode::PluginsDisabled`]
    /// when host `pluginsEnabled` is `false`.
    pub async fn enable_plugin(
        self: &Arc<Self>,
        plugin_id: &str,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        if !self.plugins_enabled() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::PluginsDisabled,
                "third-party server plugins are disabled (set pluginsEnabled: true after reviewing trust notice)",
            ));
        }
        let mut record = self.require_record(plugin_id)?;
        if !record.manifest.is_compatible_with(&self.host_semver) {
            self.set_state(
                plugin_id,
                PluginLifecycleState::Incompatible,
                Some(format!(
                    "requires Lyrel '{}', host is '{}'",
                    record.manifest.lyrel, self.host_semver
                )),
                None,
            );
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::IncompatibleVersion,
                format!(
                    "plugin '{plugin_id}' requires Lyrel '{}', host is '{}'",
                    record.manifest.lyrel, self.host_semver
                ),
            ));
        }

        // If already running, just ensure `enabled: true` is persisted.
        if self.get_running_handle(plugin_id).is_some() {
            record.enabled = true;
            self.save_record(record.clone())?;
            return Ok(self.build_summary(&record));
        }

        // If `server` binary is not yet built on disk and pure argv `build` is declared,
        // run the build step before spawning.
        if let Some(build_argv) = &record.manifest.build
            && process::resolve_contained_plugin_path(
                &record.install_dir,
                &record.manifest.server,
                "server",
            )
            .is_err()
        {
            self.set_state(plugin_id, PluginLifecycleState::Starting, None, None);
            if let Err(err) = self
                .run_build_argv(&record.install_dir, build_argv, plugin_id)
                .await
            {
                self.set_state(
                    plugin_id,
                    PluginLifecycleState::Failed,
                    Some(err.message.clone()),
                    None,
                );
                return Err(err);
            }
        }

        self.set_state(plugin_id, PluginLifecycleState::Starting, None, None);
        match self.spawn_and_handshake(&record).await {
            Ok(handle) => {
                record.enabled = true;
                self.save_record(record.clone())?;
                self.activate_handle(&record.id, handle);
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Info,
                    "plugin enabled and started",
                    None,
                );
                Ok(self.build_summary(&record))
            }
            Err(err) => {
                self.set_state(
                    plugin_id,
                    PluginLifecycleState::Failed,
                    Some(err.message.clone()),
                    None,
                );
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Error,
                    &format!("failed to start plugin: {}", err.message),
                    None,
                );
                Err(err)
            }
        }
    }

    /// Stops `plugin_id` gracefully, revokes its reserved `plugin:<id>` session, and persists
    /// `enabled: false`. Preserves `<LYREL_HOME>/plugin-data/<pluginId>`.
    pub async fn disable_plugin(
        &self,
        plugin_id: &str,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let mut record = self.require_record(plugin_id)?;
        record.enabled = false;
        self.save_record(record.clone())?;

        let old_handle = self.take_active_handle(plugin_id, PluginLifecycleState::Stopping);
        if let Some(handle) = old_handle {
            self.rpc
                .cleanup_plugin_instance(plugin_id, handle.instance_id, "plugin_disabled");
            handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "plugin_disabled",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            self.revoke_plugin_session(plugin_id, Some(handle.instance_id), "plugin_disabled");
            self.notify_stopped(
                plugin_id,
                handle.instance_id,
                &PluginExitStatus {
                    code: Some(0),
                    intentional: true,
                    detail: "plugin disabled".to_owned(),
                },
            );
        } else {
            self.revoke_plugin_session(plugin_id, None, "plugin_disabled");
        }
        self.set_state(plugin_id, PluginLifecycleState::Disabled, None, None);
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            "plugin disabled",
            None,
        );
        Ok(self.build_summary(&record))
    }

    /// Updates the persisted `required` flag for `plugin_id`.
    pub async fn set_required(
        &self,
        plugin_id: &str,
        required: bool,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let mut record = self.require_record(plugin_id)?;
        record.required = required;
        self.save_record(record.clone())?;
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            &format!("set required={required}"),
            None,
        );
        Ok(self.build_summary(&record))
    }

    /// Performs atomic `reload`:
    /// 1. Executes declared pure argv `build` with `shell: false` (never shell wrappers).
    /// 2. Re-parses & statically validates `lyrel-plugin.json` and Lyrel SemVer compatibility.
    /// 3. Spawns candidate subprocess and completes handshake.
    /// 4. Atomically swaps active handle, service token, and persisted manifest snapshot.
    /// 5. Gracefully stops the previous instance.
    ///
    /// Any failure in steps 1–3 preserves the old healthy instance untouched.
    pub async fn reload_plugin(
        self: &Arc<Self>,
        plugin_id: &str,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let existing = self.require_record(plugin_id)?;
        self.reload_plugin_from_dir(plugin_id, &existing.install_dir, None)
            .await
    }

    /// Atomically builds, validates, handshakes, and swaps `plugin_id` using files in
    /// `candidate_dir` (never mutating the previous healthy directory on failure, and safe
    /// under Windows executable locks).
    pub(crate) async fn reload_plugin_from_dir(
        self: &Arc<Self>,
        plugin_id: &str,
        candidate_dir: &Path,
        new_source_ref: Option<String>,
    ) -> Result<PluginSummary, PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        if !self.plugins_enabled() {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::PluginsDisabled,
                "third-party server plugins are disabled",
            ));
        }
        let existing = self.require_record(plugin_id)?;
        let canonical_dir = std::fs::canonicalize(candidate_dir).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidPath,
                format!(
                    "cannot resolve candidate plugin directory '{}': {e}",
                    candidate_dir.display()
                ),
            )
        })?;

        // Step 1: Parse current manifest for optional pure argv `build` and execute with shell: false.
        let pre_manifest = self.load_and_validate_manifest(&canonical_dir)?;
        if pre_manifest.id != plugin_id {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!(
                    "manifest id '{}' does not match installed plugin '{plugin_id}'",
                    pre_manifest.id
                ),
            ));
        }
        if let Some(build_argv) = &pre_manifest.build {
            self.run_build_argv(&canonical_dir, build_argv, plugin_id)
                .await?;
        }

        // Step 2: Re-read & validate manifest after build (a build step may update version/bundle).
        let candidate_manifest = self.load_and_validate_manifest(&canonical_dir)?;
        if candidate_manifest.id != plugin_id {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!(
                    "post-build manifest id '{}' does not match installed plugin '{plugin_id}'",
                    candidate_manifest.id
                ),
            ));
        }
        if !candidate_manifest.is_compatible_with(&self.host_semver) {
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::IncompatibleVersion,
                format!(
                    "plugin '{plugin_id}' requires Lyrel '{}', host is '{}'",
                    candidate_manifest.lyrel, self.host_semver
                ),
            ));
        }

        let mut candidate_record = existing.clone();
        candidate_record.install_dir = canonical_dir;
        if let Some(sr) = new_source_ref {
            candidate_record.source_ref = Some(sr);
        }
        candidate_record.manifest = candidate_manifest;
        candidate_record.enabled = true;

        // Step 3: Spawn candidate instance and complete handshake BEFORE touching active handle.
        let candidate_handle = self.spawn_and_handshake(&candidate_record).await?;

        // Step 4: Atomically swap active handle + service token + persisted manifest snapshot.
        if let Err(err) = self.save_record(candidate_record.clone()) {
            // Roll back candidate cleanly so old healthy instance stays active.
            candidate_handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "reload_save_failed",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            return Err(err);
        }
        let previous_handle = self.swap_active_handle(plugin_id, candidate_handle);

        // Step 5: Gracefully shut down old instance (its stopping flag prevents false crash alerts).
        if let Some(old) = previous_handle {
            self.rpc
                .cleanup_plugin_instance(plugin_id, old.instance_id, "plugin_reloaded");
            old.shutdown_graceful(
                &self.managed_processes,
                "plugin_reloaded",
                GRACEFUL_SHUTDOWN_TIMEOUT,
            )
            .await;
            self.notify_stopped(
                plugin_id,
                old.instance_id,
                &PluginExitStatus {
                    code: Some(0),
                    intentional: true,
                    detail: "replaced by reload".to_owned(),
                },
            );
        }

        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            &format!(
                "plugin reloaded atomically to v{}",
                candidate_record.manifest.version
            ),
            None,
        );
        Ok(self.build_summary(&candidate_record))
    }

    /// Returns IDs of enabled `required: true` plugins that do not currently have a running handle.
    pub fn enabled_required_not_running(&self) -> Vec<String> {
        let required_ids: Vec<String> = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
            .into_iter()
            .filter(|r| r.enabled && r.required)
            .map(|r| r.id)
            .collect();
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        required_ids
            .into_iter()
            .filter(|id| rt.get(id).and_then(|e| e.handle.as_ref()).is_none())
            .collect()
    }

    /// Stops, revokes session, and unregisters `plugin_id`.
    ///
    /// Removes the managed plugin code directory when (and only when) it lives strictly inside
    /// `<LYREL_HOME>/plugins/`, never deleting external dev directories installed by reference.
    /// ALWAYS preserves `<LYREL_HOME>/plugin-data/<pluginId>`.
    pub async fn remove_plugin(&self, plugin_id: &str) -> Result<(), PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let existing = self.require_record(plugin_id)?;

        let old_handle = self.take_active_handle(plugin_id, PluginLifecycleState::Stopping);
        if let Some(handle) = old_handle {
            self.rpc
                .cleanup_plugin_instance(plugin_id, handle.instance_id, "plugin_removed");
            handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "plugin_removed",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            self.revoke_plugin_session(plugin_id, Some(handle.instance_id), "plugin_removed");
            self.notify_stopped(
                plugin_id,
                handle.instance_id,
                &PluginExitStatus {
                    code: Some(0),
                    intentional: true,
                    detail: "plugin removed".to_owned(),
                },
            );
        } else {
            self.revoke_plugin_session(plugin_id, None, "plugin_removed");
        }

        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id)
            .map_err(|e| {
                PluginRuntimeError::new(PluginRuntimeErrorCode::StorageError, e.to_string())
            })?;
        self.runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id);
        self.notifications.clear_plugin(plugin_id);

        // Delete managed plugin code directory ONLY if strictly inside `<LYREL_HOME>/plugins/`.
        // Never remove external dev directories installed by reference or `plugins/` itself.
        let managed_root = plugins_dir(&self.lyrel_home);
        let data_dir = plugin_data_dir(&self.lyrel_home, plugin_id);
        let mut removed_managed_dir = false;
        if let (Ok(canon_root), Ok(canon_install)) = (
            std::fs::canonicalize(&managed_root),
            std::fs::canonicalize(&existing.install_dir),
        ) {
            let inside_managed_root =
                canon_install.starts_with(&canon_root) && canon_install != canon_root;
            let touches_data_dir = std::fs::canonicalize(&data_dir)
                .map(|canon_data| {
                    canon_install == canon_data || canon_install.starts_with(&canon_data)
                })
                .unwrap_or(false);
            if inside_managed_root && !touches_data_dir {
                match std::fs::remove_dir_all(&canon_install) {
                    Ok(()) => {
                        removed_managed_dir = true;
                    }
                    Err(err) => {
                        self.logs.append_entry(
                            &self.lyrel_home,
                            plugin_id,
                            PluginLogLevel::Warn,
                            &format!(
                                "failed to remove managed plugin directory '{}': {err}",
                                canon_install.display()
                            ),
                            None,
                        );
                    }
                }
            }
        }

        // Intentionally DO NOT delete `<LYREL_HOME>/plugin-data/<pluginId>`.
        process::remove_plugin_run_dir(&self.lyrel_home, plugin_id);
        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Info,
            if removed_managed_dir {
                "plugin removed (managed code dir deleted, plugin-data preserved)"
            } else {
                "plugin removed (plugin-data preserved)"
            },
            None,
        );
        Ok(())
    }

    /// Starts all enabled `required: true` plugins before releasing `PluginsReadyGate` and
    /// accepting client traffic. Triggers fail-closed fatal shutdown on any failure.
    pub async fn start_enabled_required_plugins(
        self: &Arc<Self>,
    ) -> Result<(), PluginRuntimeError> {
        let _guard = self.lifecycle_lock.lock().await;
        let required: Vec<InstalledPluginRecord> = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
            .into_iter()
            .filter(|r| r.enabled && r.required)
            .collect();

        if required.is_empty() {
            return Ok(());
        }

        if !self.plugins_enabled() {
            let ids: Vec<String> = required.iter().map(|r| r.id.clone()).collect();
            let err = PluginRuntimeError::new(
                PluginRuntimeErrorCode::PluginsDisabled,
                format!(
                    "required plugins [{}] are enabled, but pluginsEnabled is false",
                    ids.join(", ")
                ),
            );
            self.trigger_fatal_shutdown(&ids[0], err.message.clone());
            return Err(err);
        }

        for record in required {
            if self.get_running_handle(&record.id).is_some() {
                continue;
            }
            self.set_state(&record.id, PluginLifecycleState::Starting, None, None);
            match self.spawn_and_handshake(&record).await {
                Ok(handle) => {
                    self.activate_handle(&record.id, handle);
                    self.logs.append_entry(
                        &self.lyrel_home,
                        &record.id,
                        PluginLogLevel::Info,
                        "required plugin started before PluginsReadyGate release",
                        None,
                    );
                }
                Err(err) => {
                    let reason = format!(
                        "required plugin '{}' failed to start: {}",
                        record.id, err.message
                    );
                    self.set_state(
                        &record.id,
                        PluginLifecycleState::Failed,
                        Some(reason.clone()),
                        None,
                    );
                    self.logs.append_entry(
                        &self.lyrel_home,
                        &record.id,
                        PluginLogLevel::Error,
                        &reason,
                        None,
                    );
                    self.trigger_fatal_shutdown(&record.id, reason.clone());
                    return Err(PluginRuntimeError::new(err.code, reason));
                }
            }
        }
        Ok(())
    }

    /// Starts all enabled non-required plugins; failures remain strictly isolated per plugin.
    pub async fn start_enabled_optional_plugins(self: &Arc<Self>) {
        if !self.plugins_enabled() {
            return;
        }
        let optional: Vec<InstalledPluginRecord> = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list()
            .into_iter()
            .filter(|r| r.enabled && !r.required)
            .collect();

        for record in optional {
            let _guard = self.lifecycle_lock.lock().await;
            if self.get_running_handle(&record.id).is_some() {
                continue;
            }
            self.set_state(&record.id, PluginLifecycleState::Starting, None, None);
            match self.spawn_and_handshake(&record).await {
                Ok(handle) => {
                    self.activate_handle(&record.id, handle);
                }
                Err(err) => {
                    self.set_state(
                        &record.id,
                        PluginLifecycleState::Failed,
                        Some(err.message.clone()),
                        None,
                    );
                    self.logs.append_entry(
                        &self.lyrel_home,
                        &record.id,
                        PluginLogLevel::Error,
                        &format!(
                            "optional plugin failed to start (daemon stays healthy): {}",
                            err.message
                        ),
                        None,
                    );
                }
            }
        }
    }

    /// Runs fail-closed required plugin startup, releases `Schedules::PluginsReadyGate` ONLY
    /// after all required plugins finish handshake (respecting externally deferred gates), and
    /// then starts optional enabled plugins.
    pub async fn startup_plugins_and_release_gate(
        self: &Arc<Self>,
        schedules: &ScheduleService,
    ) -> Result<(), PluginRuntimeError> {
        self.start_enabled_required_plugins().await?;
        schedules.release_plugins_ready_if_not_deferred();
        self.start_enabled_optional_plugins().await;
        Ok(())
    }

    /// Gracefully shuts down every running plugin subprocess and revokes its service session.
    pub async fn shutdown_all(&self) {
        let handles: Vec<(String, Arc<PluginProcessHandle>)> = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (id, entry) in rt.iter_mut() {
                if let Some(h) = entry.handle.take() {
                    entry.state = PluginLifecycleState::Stopping;
                    out.push((id.clone(), h));
                }
            }
            out
        };
        for (plugin_id, handle) in handles {
            self.rpc
                .cleanup_plugin_instance(&plugin_id, handle.instance_id, "daemon_shutdown");
            handle
                .shutdown_graceful(
                    &self.managed_processes,
                    "daemon_shutdown",
                    GRACEFUL_SHUTDOWN_TIMEOUT,
                )
                .await;
            self.revoke_plugin_session(&plugin_id, Some(handle.instance_id), "daemon_shutdown");
            self.set_state(&plugin_id, PluginLifecycleState::Disabled, None, None);
        }
    }

    fn load_and_validate_manifest(
        &self,
        install_dir: &Path,
    ) -> Result<PluginManifest, PluginRuntimeError> {
        let manifest_path = install_dir.join(PLUGIN_MANIFEST_FILENAME);
        let raw = std::fs::read_to_string(&manifest_path).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::InvalidManifest,
                format!("failed to read '{}': {e}", manifest_path.display()),
            )
        })?;
        let manifest = parse_plugin_manifest(&raw).map_err(|e| {
            let code = match e.code {
                PluginManifestErrorCode::ProtectedBuiltinId => {
                    PluginRuntimeErrorCode::ProtectedBuiltinId
                }
                _ => PluginRuntimeErrorCode::InvalidManifest,
            };
            PluginRuntimeError::new(code, e.to_string())
        })?;
        validate_plugin_id(&manifest.id).map_err(|e| {
            let code = match e.code {
                PluginManifestErrorCode::ProtectedBuiltinId => {
                    PluginRuntimeErrorCode::ProtectedBuiltinId
                }
                _ => PluginRuntimeErrorCode::InvalidManifest,
            };
            PluginRuntimeError::new(code, e.to_string())
        })?;
        Ok(manifest)
    }

    async fn run_build_argv(
        &self,
        install_dir: &Path,
        argv: &[String],
        plugin_id: &str,
    ) -> Result<(), PluginRuntimeError> {
        validate_build_argv(argv).map_err(|e| {
            PluginRuntimeError::new(PluginRuntimeErrorCode::BuildFailed, e.to_string())
        })?;
        let program_owned: String = {
            let raw_program = &argv[0];
            #[cfg(windows)]
            {
                if (raw_program.contains('/') || raw_program.contains('\\'))
                    && !raw_program.to_ascii_lowercase().ends_with(".exe")
                    && process::resolve_contained_plugin_path(
                        install_dir,
                        raw_program,
                        "build[0]",
                    )
                    .is_err()
                    && let Ok(resolved_exe) = process::resolve_contained_plugin_path(
                        install_dir,
                        &format!("{raw_program}.exe"),
                        "build[0]",
                    )
                {
                    resolved_exe.to_string_lossy().into_owned()
                } else {
                    raw_program.clone()
                }
            }
            #[cfg(not(windows))]
            {
                raw_program.clone()
            }
        };
        let args = &argv[1..];
        let std_cmd = self.managed_processes.build_command(&program_owned, args);
        let mut cmd = Command::from(std_cmd);
        cmd.current_dir(install_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        let output = tokio::time::timeout(PLUGIN_BUILD_TIMEOUT, cmd.output())
            .await
            .map_err(|_| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::BuildFailed,
                    format!(
                        "plugin '{plugin_id}' build timed out after {}s",
                        PLUGIN_BUILD_TIMEOUT.as_secs()
                    ),
                )
            })?
            .map_err(|e| {
                PluginRuntimeError::new(
                    PluginRuntimeErrorCode::BuildFailed,
                    format!("failed to execute plugin '{plugin_id}' build command: {e}"),
                )
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let msg = format!(
                "plugin '{plugin_id}' build exited with {:?}: {}",
                output.status.code(),
                stderr.trim()
            );
            self.logs.append_entry(
                &self.lyrel_home,
                plugin_id,
                PluginLogLevel::Error,
                &msg,
                None,
            );
            return Err(PluginRuntimeError::new(
                PluginRuntimeErrorCode::BuildFailed,
                msg,
            ));
        }
        Ok(())
    }

    async fn spawn_and_handshake(
        self: &Arc<Self>,
        record: &InstalledPluginRecord,
    ) -> Result<Arc<PluginProcessHandle>, PluginRuntimeError> {
        let data_dir = self.data_dir_for(&record.id);
        ensure_private_dir(&data_dir).map_err(|e| {
            PluginRuntimeError::new(
                PluginRuntimeErrorCode::StorageError,
                format!(
                    "failed to ensure plugin data dir '{}': {e}",
                    data_dir.display()
                ),
            )
        })?;

        let weak_self = Arc::downgrade(self);
        let callbacks = ProcessCallbacks {
            on_control: Arc::new({
                let weak = weak_self.clone();
                move |plugin_id, instance_id, msg| {
                    if let Some(svc) = weak.upgrade() {
                        if svc
                            .hooks
                            .handle_control_message(plugin_id, instance_id, &msg)
                        {
                            return;
                        }
                        svc.handle_plugin_control(plugin_id, instance_id, msg);
                    }
                }
            }),
            on_binary: Arc::new({
                let weak = weak_self.clone();
                move |plugin_id, instance_id, frame| {
                    if let Some(svc) = weak.upgrade() {
                        let sink = svc
                            .event_sink
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        if let Some(s) = sink {
                            svc.rpc
                                .handle_plugin_binary(plugin_id, instance_id, frame.clone());
                            s.on_binary_frame(plugin_id, instance_id, frame);
                        } else {
                            svc.rpc.handle_plugin_binary(plugin_id, instance_id, frame);
                        }
                    }
                }
            }),
            on_exit: Arc::new(move |plugin_id, instance_id, status| {
                if let Some(svc) = weak_self.upgrade() {
                    svc.handle_process_exit(&plugin_id, instance_id, status);
                }
            }),
        };

        let settings = self
            .settings
            .register_schema(&record.id, record.manifest.settings_schema.clone());

        process::spawn_plugin_process(process::SpawnPluginRequest {
            lyrel_home: &self.lyrel_home,
            install_dir: &record.install_dir,
            manifest: &record.manifest,
            host_info: &self.host_info,
            data_dir: &data_dir,
            settings,
            ledger: Arc::clone(&self.managed_processes),
            logs: Arc::clone(&self.logs),
            callbacks,
        })
        .await
        .map_err(|err| {
            let code = match err.kind {
                SpawnErrorKind::InvalidPath => PluginRuntimeErrorCode::InvalidPath,
                SpawnErrorKind::SpawnFailed => PluginRuntimeErrorCode::SpawnFailed,
                SpawnErrorKind::HandshakeFailed => PluginRuntimeErrorCode::HandshakeFailed,
            };
            PluginRuntimeError::new(code, err.message)
        })
    }

    fn activate_handle(&self, plugin_id: &str, handle: Arc<PluginProcessHandle>) {
        let principal = plugin_service_account(plugin_id);
        {
            let mut tokens = self
                .service_tokens
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tokens.insert(
                principal,
                (handle.instance_id, handle.service_token.clone()),
            );
        }
        self.set_state(
            plugin_id,
            PluginLifecycleState::Running,
            None,
            Some(Arc::clone(&handle)),
        );
        self.providers
            .handle_plugin_started(plugin_id, Arc::clone(&handle));
        self.worktree_managers
            .handle_plugin_started(plugin_id, Arc::clone(&handle));
        self.tunnel_providers
            .handle_plugin_started(plugin_id, Arc::clone(&handle));
        self.auth_sources
            .on_plugin_started(plugin_id, Arc::clone(&handle));
        self.access_authenticators
            .on_plugin_started(plugin_id, Arc::clone(&handle));
        self.usage_sources
            .on_plugin_started(plugin_id, Arc::clone(&handle));
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_plugin_started(plugin_id, handle);
        }
    }

    fn swap_active_handle(
        &self,
        plugin_id: &str,
        new_handle: Arc<PluginProcessHandle>,
    ) -> Option<Arc<PluginProcessHandle>> {
        let principal = plugin_service_account(plugin_id);
        {
            let mut tokens = self
                .service_tokens
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tokens.insert(
                principal,
                (new_handle.instance_id, new_handle.service_token.clone()),
            );
        }
        let previous = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let entry = rt.entry(plugin_id.to_owned()).or_default();
            entry.state = PluginLifecycleState::Running;
            entry.last_error = None;
            entry.handle.replace(Arc::clone(&new_handle))
        };
        self.providers
            .handle_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.worktree_managers
            .handle_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.tunnel_providers
            .handle_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.auth_sources
            .on_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.access_authenticators
            .on_plugin_started(plugin_id, Arc::clone(&new_handle));
        self.usage_sources
            .on_plugin_started(plugin_id, Arc::clone(&new_handle));
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_plugin_started(plugin_id, new_handle);
        }
        previous
    }

    fn take_active_handle(
        &self,
        plugin_id: &str,
        next_state: PluginLifecycleState,
    ) -> Option<Arc<PluginProcessHandle>> {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let entry = rt.entry(plugin_id.to_owned()).or_default();
        entry.state = next_state;
        entry.handle.take()
    }

    fn handle_process_exit(&self, plugin_id: &str, instance_id: u64, status: PluginExitStatus) {
        let is_active_instance = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = rt.get_mut(plugin_id)
                && entry
                    .handle
                    .as_ref()
                    .is_some_and(|h| h.instance_id == instance_id)
            {
                entry.handle = None;
                if !status.intentional {
                    entry.state = PluginLifecycleState::Failed;
                    entry.last_error = Some(status.detail.clone());
                }
                true
            } else {
                false
            }
        };

        // Ignore exits belonging to an old instance already swapped out during `reload`.
        if !is_active_instance {
            return;
        }

        self.rpc
            .cleanup_plugin_instance(plugin_id, instance_id, &status.detail);
        self.revoke_plugin_session(plugin_id, Some(instance_id), &status.detail);
        self.notify_stopped(plugin_id, instance_id, &status);

        if status.intentional {
            return;
        }

        let is_required = self
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .is_some_and(|r| r.required && r.enabled);

        self.logs.append_entry(
            &self.lyrel_home,
            plugin_id,
            PluginLogLevel::Error,
            &status.detail,
            Some(json!({
                "required": is_required,
                "exitCode": status.code,
            })),
        );

        if is_required {
            let reason = format!(
                "required plugin '{}' exited unexpectedly: {}",
                plugin_id, status.detail
            );
            self.trigger_fatal_shutdown(plugin_id, reason);
        }
    }

    fn revoke_plugin_session(&self, plugin_id: &str, instance_id: Option<u64>, reason: &str) {
        let principal = plugin_service_account(plugin_id);
        {
            let mut tokens = self
                .service_tokens
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let should_remove = match (tokens.get(&principal), instance_id) {
                (Some((active_id, _)), Some(expected)) => *active_id == expected,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if should_remove {
                tokens.remove(&principal);
            }
        }
        self.active_sessions.evict_by_account(&principal);
        self.revocation.publish(RevocationEvent::PrincipalRevoked {
            principal_id: principal,
            reason: reason.to_owned(),
        });
    }

    fn trigger_fatal_shutdown(&self, plugin_id: &str, reason: String) {
        let _ = self.fatal_tx.send(Some(PluginFatalShutdown {
            plugin_id: plugin_id.to_owned(),
            reason,
        }));
        self.daemon_shutdown.cancel();
    }

    fn handle_plugin_control(&self, plugin_id: &str, instance_id: u64, msg: IpcControlMessage) {
        if self
            .providers
            .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .worktree_managers
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .tunnel_providers
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .auth_sources
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .access_authenticators
                .handle_control_message(plugin_id, instance_id, &msg)
            || self
                .usage_sources
                .handle_control_message(plugin_id, instance_id, &msg)
            || self.rpc.handle_plugin_control(plugin_id, instance_id, &msg)
        {
            return;
        }
        if let IpcControlMessage::Notify { notification } = msg {
            let allowed = self
                .runtime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(plugin_id)
                .and_then(|e| e.handle.as_ref())
                .is_some_and(|h| h.instance_id == instance_id && h.registration.notifications);
            if !allowed {
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Warn,
                    "dropped plugin notification: capability not declared",
                    Some(json!({ "code": "notifications_disabled" })),
                );
                return;
            }
            if let Err(err) = self.notifications.dispatch(plugin_id, notification) {
                self.logs.append_entry(
                    &self.lyrel_home,
                    plugin_id,
                    PluginLogLevel::Warn,
                    &format!("dropped plugin notification ({})", err.code()),
                    Some(json!({ "code": err.code() })),
                );
            }
            return;
        }
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_control_message(plugin_id, instance_id, msg);
        }
    }

    fn notify_stopped(&self, plugin_id: &str, instance_id: u64, status: &PluginExitStatus) {
        self.providers
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.worktree_managers
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.tunnel_providers
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.hooks
            .handle_plugin_stopped(plugin_id, instance_id, status);
        self.auth_sources.on_plugin_stopped(plugin_id, instance_id);
        self.access_authenticators
            .on_plugin_stopped(plugin_id, instance_id);
        self.usage_sources.on_plugin_stopped(plugin_id, instance_id);
        if let Some(sink) = self
            .event_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            sink.on_plugin_stopped(plugin_id, instance_id, status);
        }
    }

    fn set_state(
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

    fn require_record(&self, plugin_id: &str) -> Result<InstalledPluginRecord, PluginRuntimeError> {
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

    fn save_record(&self, record: InstalledPluginRecord) -> Result<(), PluginRuntimeError> {
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upsert(record)
            .map_err(|e| {
                PluginRuntimeError::new(PluginRuntimeErrorCode::StorageError, e.to_string())
            })
    }

    fn build_summary(&self, record: &InstalledPluginRecord) -> PluginSummary {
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
