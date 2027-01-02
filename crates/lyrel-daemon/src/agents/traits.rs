//! Narrow `ProviderClient`, `AgentSession`, and `ProviderInstallationHooks` trait contracts.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::model::{
    AgentCapabilityFlags, AgentModeDefinition, AgentPersistenceHandle, AgentPromptInput,
    AgentProviderError, AgentRunResult, AgentSessionConfig, AgentStatus, AgentStreamEvent,
    BinaryFingerprint, CatalogRefreshPolicy, ImportableProviderSession, ImportedSessionHistory,
    LaunchWrap, OutOfBandCommandResult, PermissionResponse, ProviderCatalog,
    ProviderInstallationInfo, ProviderUpdateCheckResult, ProviderUpdateOutcome,
    ProviderUpdateOutputChunk, RewindResult, RewindScope, SteerOptions, SteerResult,
};

/// Boxed future helper keeping traits object-safe (`dyn ProviderClient`, `dyn AgentSession`).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Lifecycle hooks for inspecting, checking updates, and updating a provider CLI (`shell: false`).
pub trait ProviderInstallationHooks: Send + Sync {
    /// Inspects local CLI installation state (`20s` timeout / `30s` cache enforced by caller).
    fn inspect(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderInstallationInfo, AgentProviderError>>;

    /// Checks whether a newer CLI version is available (`25s` timeout / `1h` cache).
    fn check_for_updates(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderUpdateCheckResult, AgentProviderError>>;

    /// Runs the provider CLI update with per-provider mutual exclusion and `64 KiB` output cap.
    fn update(
        &self,
        on_output: Arc<dyn Fn(ProviderUpdateOutputChunk) + Send + Sync>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderUpdateOutcome, AgentProviderError>>;
}

/// Narrow provider adapter trait implemented by `mock`, `mock-slow`, and native providers.
pub trait ProviderClient: Send + Sync {
    /// Stable provider identifier (e.g. `"mock"`, `"mock-slow"`, or an instance ID).
    fn provider_id(&self) -> &str;

    /// Human-readable display label (defaults to `provider_id()`).
    fn label(&self) -> &str {
        self.provider_id()
    }

    /// Short human-readable description of this provider.
    fn description(&self) -> &str {
        ""
    }

    /// Optional setup/troubleshooting documentation URL.
    fn docs_url(&self) -> Option<&str> {
        None
    }

    /// Default mode ID for new sessions, if any.
    fn default_mode_id(&self) -> Option<&str> {
        None
    }

    /// Whether this provider is enabled by default (`!requires_opt_in()`).
    fn enabled_by_default(&self) -> bool {
        !self.requires_opt_in()
    }

    /// Optional mode visual metadata override (`icon`, `color_tier`, `permission_tier`, `is_unattended`).
    fn mode_visuals(&self, _mode_id: &str) -> Option<AgentModeDefinition> {
        None
    }

    /// Lists native importable sessions stored by this provider outside Lyrel.
    fn list_importable_sessions(
        &self,
        _cwd: Option<&str>,
        _query: Option<&str>,
        _limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Reads and reduces external native session history into normalized timeline entries.
    ///
    /// `credentials_dir` optionally overrides the provider's default credentials directory (e.g.
    /// for derived multi-instance providers).
    fn import_session_history(
        &self,
        _requested_handle: &str,
        _canonical: Option<&AgentPersistenceHandle>,
        _credentials_dir: Option<&Path>,
    ) -> ImportedSessionHistory {
        ImportedSessionHistory::default()
    }

    /// Reduces live `AgentSession::initial_replay_items()` into normalized timeline entries.
    fn reduce_initial_replay_items(&self, raw_items: &[Value]) -> ImportedSessionHistory {
        crate::providers::history_common::reduce_session_initial_replay_items(raw_items)
    }

    /// Capability flags advertised by this provider.
    fn capabilities(&self) -> AgentCapabilityFlags;

    /// Refresh scheduling policy (`Background` for Direct, `OnDemand` for ACP).
    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        CatalogRefreshPolicy::Background
    }

    /// True when the provider injects Lyrel tools natively and MUST skip `/_internal/mcp/agents`
    /// injection and per-agent MCP token issuance.
    fn supports_native_paseo_tools(&self) -> bool {
        false
    }

    /// Metadata-only (`stat`) binary fingerprint used to invalidate cached snapshots without
    /// spawning external CLI processes.
    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        None
    }

    /// Optional executable launch wrapper (`shell: false`).
    fn launch_wrap(&self) -> Option<LaunchWrap> {
        None
    }

    /// Optional CLI installation/update lifecycle hooks.
    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        None
    }

    /// Parent provider ID when this adapter is a derived provider instance (`extends`).
    fn parent_provider_id(&self) -> Option<&str> {
        None
    }

    /// Isolated credentials directory bound to this provider instance, if any.
    fn credentials_dir(&self) -> Option<&str> {
        None
    }

    /// Exact declared standard capability wire names (e.g. the 21 plugin `AgentProvider` strings).
    fn declared_capabilities(&self) -> Vec<String> {
        Vec::new()
    }

    /// Whether explicit user configuration is required before sessions can start.
    fn requires_configuration(&self) -> bool {
        false
    }

    /// Whether this built-in provider is disabled by default and requires explicit user opt-in.
    fn requires_opt_in(&self) -> bool {
        false
    }

    /// Whether this provider is currently enabled in configuration (defaults to `true`).
    fn is_enabled(&self) -> bool {
        true
    }

    /// Updates the runtime opt-in enablement state for providers that support toggling.
    fn set_enabled(&self, _enabled: bool) -> Result<(), String> {
        Err("provider does not support runtime enablement toggling".to_owned())
    }

    /// Whether the provider's CLI binary/runtime is installed on this host, independent of opt-in.
    fn is_binary_installed(&self) -> BoxFuture<'_, bool> {
        self.is_available()
    }

    /// Whether derived multi-instance providers (`extends`) are allowed for this provider.
    fn supports_multi_instance(&self) -> bool {
        true
    }

    /// Optional custom cache key declared by a plugin provider to scope snapshot entries.
    fn custom_cache_key(&self) -> Option<&str> {
        None
    }

    /// Owning plugin ID when this provider was registered by a third-party plugin.
    fn plugin_owner_id(&self) -> Option<&str> {
        None
    }

    /// Whether this provider is currently enabled/available.
    fn is_available(&self) -> BoxFuture<'_, bool>;

    /// Fetches catalog metadata respecting cancellation.
    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>>;

    /// Returns diagnostic text for troubleshooting.
    fn diagnostic(&self) -> BoxFuture<'_, String>;

    /// Creates a new live runtime session.
    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>>;

    /// Resumes an existing persisted session handle.
    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>>;
}

/// Narrow live agent session trait managed by `AgentManager`.
pub trait AgentSession: Send + Sync {
    /// Provider-assigned session identifier.
    fn session_id(&self) -> &str;

    /// Current lifecycle state.
    fn status(&self) -> AgentStatus;

    /// Optional active turn identifier while `status() == Running`.
    fn active_turn_id(&self) -> Option<String>;

    /// Attempts to handle an out-of-band slash command without starting a turn.
    fn try_handle_out_of_band(&self, text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>>;

    /// Starts a foreground turn and resolves once the turn finishes or is interrupted.
    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>>;

    /// Injects steering input into the currently executing turn.
    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult>;

    /// Requests immediate interruption/stop of the active turn.
    /// Returns any unread steer texts retracted for composer refill.
    fn interrupt(&self) -> BoxFuture<'_, Vec<String>>;

    /// Replies to a pending permission or question prompt.
    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>>;

    /// Applies provider-specific options (already normalized via [`convert_legacy_options`]).
    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>>;

    /// Switches the active model.
    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>>;

    /// Switches the active mode.
    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>>;

    /// Switches the active thinking/effort option.
    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>>;

    /// Rewinds conversation/files to `target_seq`.
    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>>;

    /// Returns the provider persistence handle, if resumable.
    fn describe_persistence(&self) -> Option<AgentPersistenceHandle>;

    /// Whether the 1-hour idle runtime reaper is allowed to stop this runtime.
    fn can_stop_runtime(&self) -> bool;

    /// Subscribes to live [`AgentStreamEvent`] notifications.
    fn events(&self) -> broadcast::Receiver<AgentStreamEvent>;

    /// Optional launch wrapper active for this session.
    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        None
    }

    /// Whether this session uses native Lyrel tool injection (skipping HTTP MCP bridge).
    fn supports_native_paseo_tools(&self) -> bool {
        false
    }

    /// Optional initial timeline replay items supplied when importing or resuming a session.
    fn initial_replay_items(&self) -> Vec<Value> {
        Vec::new()
    }

    /// Closes the runtime session cleanly.
    fn close(&self) -> BoxFuture<'_, ()>;
}
