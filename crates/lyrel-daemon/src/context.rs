//! Standalone daemon composition-root context holding shared runtime services and the
//! subsystem live event broadcast bus.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use lyrel_protocol::envelope::WsOutboundEnvelope;
use lyrel_protocol::invite_links::DirectEndpoint;
use lyrel_protocol::limits::{
    APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS, APPLICATION_SOCKET_LEASE_MS,
    ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES, HELLO_TIMEOUT_MS, MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
    MAX_WEBSOCKET_MESSAGE_BYTES,
};
use lyrel_protocol::session::sync::AgentQueueMeta;
use serde::Serialize;
use serde_json::json;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::access::{AccessService, ActiveSessionRegistry};
use crate::agent_subscriptions::AgentSubscriptionStore;
use crate::agents::AgentManager;
use crate::auto_archive::AutoArchiveCoordinator;
use crate::browser_tools::BrowserHostRegistry;
use crate::connected_hosts::ConnectedHostsService;
use crate::daemon_config::DaemonConfigStore;
use crate::database::DaemonDatabase;
use crate::diff_service::DiffService;
use crate::directory_sync::{DirectorySyncService, SyncCollectionService};
use crate::directory_watch::DirectoryWatchManager;
use crate::file_guard::DaemonStateGuard;
use crate::file_observer::FileObserverService;
use crate::file_transfer::FileTransferStore;
use crate::forge::ForgeRegistry;
use crate::fs_service::FsFileSubscriptionManager;
use crate::git_root_watcher::{GitRootWatcherManager, WorkspaceCheckoutWatcher};
use crate::hub_controller::{HubCliAuthStore, HubExecutionRegistry, HubRelationshipController};
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_server::McpServerService;
use crate::mcp_tools::LyrelToolCatalog;
use crate::network_tunnel::NetworkTunnelService;
use crate::notifications::NotificationService;
use crate::owned_subscriptions::SessionDelivery;
use crate::plugins::PluginRuntimeService;
use crate::projects::{ProjectError, ProjectRegistry};
use crate::provider_installation::ProviderInstallationService;
use crate::provider_instances::ProviderInstanceStore;
use crate::receipts::{CreationReceiptStore, MessageReceiptStore};
use crate::relay_transport::{RelayController, RelayError};
use crate::revocation::RevocationBus;
use crate::schedules::{PluginsReadyGate, ScheduleService};
use crate::speech::SpeechService;
use crate::terminal_service::TerminalService;
use crate::tunnels::TunnelManager;
use crate::usage::service::UsageService;
use crate::workflows_runtime::{WorkflowRuntime, WorkflowRuntimeError};
use crate::workspace_git_runtime::WorkspaceGitRuntimeStore;
use crate::workspace_labels::{WorkspaceLabelError, WorkspaceLabelStore};
use crate::workspace_scripts::WorkspaceScriptManager;
use crate::workspaces::WorkspaceRegistry;

/// Configurable transport timing and watermark limits (defaults match `lyrel_protocol::limits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerTimingConfig {
    /// Maximum time allowed for completing the `hello` handshake.
    pub hello_timeout: Duration,
    /// Physical WebSocket keepalive lease duration (default `45_000ms`).
    pub lease_duration: Duration,
    /// Lease expiration sweep interval (default `10_000ms`).
    pub lease_check_interval: Duration,
    /// Outbound buffered byte ceiling before immediate hard disconnect (default `64 MiB`).
    pub max_outbound_buffered_bytes: usize,
    /// Maximum accepted WebSocket message/frame size (default `100 MiB`).
    pub max_message_bytes: usize,
    /// Payload threshold above which `FrameTransport` (`0x31`) offloads to `spawn_blocking` (`256 KiB`).
    pub async_codec_offload_threshold: usize,
}

impl Default for ServerTimingConfig {
    fn default() -> Self {
        Self {
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            lease_duration: Duration::from_millis(APPLICATION_SOCKET_LEASE_MS),
            lease_check_interval: Duration::from_millis(APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS),
            max_outbound_buffered_bytes: MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
            max_message_bytes: MAX_WEBSOCKET_MESSAGE_BYTES,
            async_codec_offload_threshold: ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES,
        }
    }
}

/// Error returned when an outbound session frame cannot be enqueued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundSendError {
    /// Physical outbound buffer exceeded the high-water mark (`64 MiB` default); socket hard-closed.
    BackpressureOverflow,
    /// Socket writer is already closed.
    Closed,
    /// Envelope serialization failed.
    Encode,
}

/// Transport-agnostic outbound session frame sink implemented by transport adapters
/// (such as WebSocket senders) so domain modules remain free of transport dependencies.
pub trait SessionFrameSink: Send + Sync {
    /// Enqueues a UTF-8 text frame, enforcing transport backpressure.
    fn send_text(&self, text: String) -> Result<(), OutboundSendError>;
    /// Enqueues a binary frame, enforcing transport backpressure.
    fn send_binary(&self, data: Bytes) -> Result<(), OutboundSendError>;
}

/// Serializes `value` as JSON and enqueues it on `sink`.
pub fn send_sink_json<T: Serialize>(
    sink: &dyn SessionFrameSink,
    value: &T,
) -> Result<(), OutboundSendError> {
    let text = serde_json::to_string(value).map_err(|_| OutboundSendError::Encode)?;
    sink.send_text(text)
}

/// Wraps `msg` in [`WsOutboundEnvelope::Session`] and enqueues it on `sink`.
pub fn send_sink_session_json<T: Serialize>(sink: &dyn SessionFrameSink, msg: &T) {
    if let Ok(json_str) = serde_json::to_string(msg)
        && let Ok(raw) = serde_json::value::RawValue::from_string(json_str)
    {
        let env = WsOutboundEnvelope::Session { message: raw };
        let _ = send_sink_json(sink, &env);
    }
}

/// Fatal startup error returned before publishing directories or accepting client connections.
#[derive(Debug, Error)]
pub enum StartupStateError {
    /// Label 2PC recovery failed or encountered corrupt/uncertain transaction state.
    #[error(transparent)]
    Labels(#[from] WorkspaceLabelError),
    /// Project registry failed to load.
    #[error(transparent)]
    Projects(#[from] ProjectError),
    /// Durable workflow runtime failed to initialize from persisted metadata.
    #[error(transparent)]
    Workflows(#[from] WorkflowRuntimeError),
}

impl StartupStateError {
    /// Stable error code for supervisor/worker fatal reporting.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Labels(err) => err.code(),
            Self::Projects(_) => "project_registry_error",
            Self::Workflows(err) => err.code(),
        }
    }
}

/// Shared runtime services passed into HTTP, WebSocket, and MCP handlers.
pub struct SharedDaemonState {
    /// SQLite database handle.
    pub database: Arc<DaemonDatabase>,
    /// Access policy, credentials, invitations, and 5-step admission engine.
    pub access: Arc<AccessService>,
    /// Live session registry for immediate password-change eviction.
    pub active_sessions: Arc<ActiveSessionRegistry>,
    /// In-process real-time revocation event bus shared across sessions, routes, and tunnels.
    pub revocation: Arc<RevocationBus>,
    /// Built-in binary `network-tunnel` service with SSRF/IMDSv2 blocking and `4401` revocation.
    pub network_tunnel: Arc<NetworkTunnelService>,
    /// Shared built-in tunnel provider registry and exposure lifecycle manager.
    pub tunnels: Arc<TunnelManager>,
    /// Workspace scripts & services runtime, port allocator, `ScriptHealthMonitor`, and tunnels.
    pub workspace_scripts: Arc<WorkspaceScriptManager>,
    /// External MCP server HTTP runtime, `pmcp_` credential store, and isolated tunnel listener.
    pub mcp_server: Arc<McpServerService>,
    /// Persistent cross-host `agent_subscriptions` SQLite store.
    pub agent_subscriptions: Arc<AgentSubscriptionStore>,
    /// **Connected host** registry, single-link multiplexer, `0x30` router, and recovery service.
    pub connected_hosts: Arc<ConnectedHostsService>,
    /// Strongly-typed `owned_subscriptions` registry.
    pub delivery: Arc<SessionDelivery>,
    /// Minimal persisted Project registry (`prj_<16 hex>`).
    pub projects: Arc<ProjectRegistry>,
    /// Pure-directory Workspace registry (SQLite `workspaces` table).
    pub workspaces: Arc<WorkspaceRegistry>,
    /// Two-phase commit Workspace Label store (`256`-entry journal + independent `generation`).
    pub labels: Arc<WorkspaceLabelStore>,
    /// Directory Sync coordinator sharing one startup `generation` UUID.
    pub directory_sync: Arc<DirectorySyncService>,
    /// Unified `workspace.archive` sync collection.
    pub workspace_archive_sync: Arc<Mutex<SyncCollectionService>>,
    /// Unified `agent.archive` sync collection.
    pub agent_archive_sync: Arc<Mutex<SyncCollectionService>>,
    /// Unified `agent.queue` sync collection.
    pub agent_queue_sync: Arc<Mutex<SyncCollectionService<AgentQueueMeta>>>,
    /// Creation idempotency receipts (14-day retention, 2000-row batch pruning).
    pub creation_receipts: Arc<CreationReceiptStore>,
    /// Message delivery receipts (14-day retention, 5000-row batch pruning).
    pub message_receipts: Arc<MessageReceiptStore>,
    /// `$LYREL_HOME` secret & traversal path safety guard.
    pub file_guard: Arc<DaemonStateGuard>,
    /// Cross-platform recursive file observer backing `fs.file.subscribe` / `fs.file.update`.
    pub file_observer: Arc<FileObserverService>,
    /// Active file subscriptions multiplexed onto `file_observer` and `owned_subscriptions`.
    pub fs_subscriptions: Arc<FsFileSubscriptionManager>,
    /// Active `lyrel.fs.directory.*` directory watch subscriptions multiplexed onto `file_observer`.
    pub directory_watch: Arc<DirectoryWatchManager>,
    /// Small-file binary upload/download store and opaque token issuer.
    pub file_transfer: Arc<FileTransferStore>,
    /// Agent lifecycle, dual-lane scheduler, timeline, queues, snapshots, and heartbeats.
    pub agents: Arc<AgentManager>,
    /// Connected browser automation hosts and reverse-RPC dispatcher.
    pub browser_tools: Arc<BrowserHostRegistry>,
    /// Unified single-source-of-truth tool catalog backing native tools & `/_internal/mcp/agents`.
    pub tool_catalog: Arc<LyrelToolCatalog>,
    /// Derived **Provider instances** (`extends`) store.
    pub provider_instances: Arc<ProviderInstanceStore>,
    /// CLI installation inspection, update check, and mutually-exclusive update runner.
    pub provider_installation: Arc<ProviderInstallationService>,
    /// Persistent ledger for Lyrel-spawned long-lived helper processes.
    pub managed_processes: Arc<ManagedProcessLedger>,
    /// Detached `lyrel-terminal-worker` orchestration, profiles, activity, and hooks service.
    pub terminals: Arc<TerminalService>,
    /// In-memory directory-level Git and **Forge** runtime snapshot cache (`resolvedCwd`-keyed).
    pub git_runtime_store: Arc<WorkspaceGitRuntimeStore>,
    /// Global non-recursive `.git` root watcher running independently of connected clients.
    pub git_root_watcher: Arc<GitRootWatcherManager>,
    /// Working-tree watcher pushing debounced `checkout_status_update` on file edits/creates.
    pub checkout_worktree_watcher: Arc<WorkspaceCheckoutWatcher>,
    /// Binary `diff` (`0x40`–`0x42`) subscription service with `RecordCache` & UTF-16 highlighting.
    pub diff_service: Arc<DiffService>,
    /// Multi-**Forge** registry covering 5 brands / 3 adapter families.
    pub forge_registry: Arc<ForgeRegistry>,
    /// Five-gate `auto-archive-on-merge` coordinator backed by safe archive & kept-commit refs.
    pub auto_archive: Arc<AutoArchiveCoordinator>,
    /// Human CLI **Hub** credentials stored strictly separately from daemon relationship state.
    pub hub_cli_auth: Arc<HubCliAuthStore>,
    /// Pure-outbound **Hub** machine relationship controller (`$LYREL_HOME/hub-relationship.json`).
    pub hub: Arc<HubRelationshipController>,
    /// Mapping of **Hub** `executionId` -> local `agentId` for control/event forwarding.
    pub hub_executions: Arc<HubExecutionRegistry>,
    /// Atomic persisted daemon configuration (`$LYREL_HOME/lyrel.json`, fallback read `paseo.json`).
    pub daemon_config: Arc<DaemonConfigStore>,
    /// Streaming read-only **Usage source** service gated by host-wide **Check usage**.
    pub usage: Arc<UsageService>,
    /// File-backed persistent **Schedules** engine (`$LYREL_HOME/schedules/<8hex>.json`).
    pub schedules: Arc<ScheduleService>,
    /// Speech runtime: hot-switch config, local model manager, isolated worker, and OpenAI provider.
    pub speech: Arc<SpeechService>,
    /// Durable workflow runtime (`lyrel-workflows` persisted non-destructively in `agent_storage_meta`).
    pub workflows: Arc<WorkflowRuntime>,
    /// Server-side **Plugin** subprocess runtime, `required: true` gate, and redacted logs.
    pub plugins: Arc<PluginRuntimeService>,
    /// Notification planning (`compute_notification_plan`), presence tracking, and push delivery.
    pub notifications: Arc<NotificationService>,
    /// Daemon-wide shutdown token (bounds background CLI updates independently of WS clients).
    pub daemon_shutdown: CancellationToken,
    /// Isolated `$LYREL_HOME` directory owned by this daemon instance.
    pub lyrel_home: PathBuf,
    /// Dynamic Tailscale & extra TCP listener manager.
    pub listener_manager: Arc<crate::tailscale_listeners::DaemonListenerManager>,
    /// Daemon process start timestamp (RFC 3339 UTC).
    pub started_at: String,
    /// Optional supervisor owner IPC endpoint used by `restart_server_request`.
    pub(crate) supervisor_ipc: Mutex<Option<String>>,
    /// Whether this daemon was spawned with `--desktop-managed`.
    pub(crate) desktop_managed: std::sync::atomic::AtomicBool,
    /// Current worker OS PID (reported in `daemon.get_status.response`).
    pub(crate) worker_pid: std::sync::atomic::AtomicU32,
    /// Lazily-initialized opt-in outbound **Relay** controller (`$LYREL_HOME/relay.json`).
    pub(crate) relay: Mutex<Option<Arc<RelayController>>>,
    /// Optional advertised direct endpoint populated from the bound listener address.
    pub(crate) advertised_direct_endpoint: Mutex<Option<DirectEndpoint>>,
    /// Optional relay pairing URL carrying a protected `#offer=` (set by Relay controller).
    pub(crate) relay_pairing_url: Mutex<Option<String>>,
    /// Broadcast channel pushing live `checkout_status_update` events to connected sessions.
    pub(crate) checkout_status_tx: tokio::sync::broadcast::Sender<serde_json::Value>,
    /// Broadcast channel pushing live `workspace_update` events to connected sessions.
    pub(crate) workspace_update_tx: tokio::sync::broadcast::Sender<serde_json::Value>,
}

impl SharedDaemonState {
    /// Subscribes to live `checkout_status_update` payloads.
    pub fn subscribe_checkout_status(&self) -> tokio::sync::broadcast::Receiver<serde_json::Value> {
        self.checkout_status_tx.subscribe()
    }

    /// Broadcasts a `checkout_status_update` event (`CheckoutForgeOutbound::CheckoutStatusUpdate`)
    /// to all subscribed/connected WebSocket sessions.
    pub fn broadcast_checkout_status_update(
        &self,
        workspace_id: &str,
        cwd: &str,
        revision: u64,
        summary: serde_json::Value,
    ) {
        let mut payload = match summary {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        payload.insert("workspaceId".to_owned(), json!(workspace_id));
        payload.insert("cwd".to_owned(), json!(cwd));
        payload.insert("revision".to_owned(), json!(revision));
        let _ = self
            .checkout_status_tx
            .send(serde_json::Value::Object(payload));
    }

    /// Subscribes to live `workspace_update` payloads.
    pub fn subscribe_workspace_updates(
        &self,
    ) -> tokio::sync::broadcast::Receiver<serde_json::Value> {
        self.workspace_update_tx.subscribe()
    }

    /// Broadcasts a `workspace_update` event (`WorkspacesOutbound::WorkspaceUpdate`) to
    /// connected WebSocket sessions.
    pub fn broadcast_workspace_update(&self, workspace: &crate::workspaces::WorkspaceRecord) {
        let _ = self
            .workspace_update_tx
            .send(json!({ "workspace": workspace }));
    }

    /// Records the supervisor IPC endpoint, managed ownership flag, and worker PID.
    pub fn set_runtime_metadata(
        &self,
        supervisor_ipc: Option<String>,
        desktop_managed: bool,
        worker_pid: u32,
    ) {
        *self
            .supervisor_ipc
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = supervisor_ipc;
        self.desktop_managed
            .store(desktop_managed, std::sync::atomic::Ordering::Release);
        self.worker_pid
            .store(worker_pid, std::sync::atomic::Ordering::Release);
    }

    /// Returns the supervisor IPC endpoint, if running under a supervisor.
    pub fn supervisor_ipc(&self) -> Option<String> {
        self.supervisor_ipc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns whether this daemon instance is desktop-managed.
    pub fn is_desktop_managed(&self) -> bool {
        self.desktop_managed
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Returns the worker OS PID.
    pub fn worker_pid(&self) -> u32 {
        self.worker_pid.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Returns the advertised direct endpoint used when composing pairing `InviteLinks`.
    pub fn advertised_direct_endpoint(&self) -> Option<DirectEndpoint> {
        self.advertised_direct_endpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Overrides the advertised direct endpoint (e.g. from the listener address or config).
    pub fn set_advertised_direct_endpoint(&self, endpoint: Option<DirectEndpoint>) {
        *self
            .advertised_direct_endpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = endpoint;
    }

    /// Returns the configured protected relay pairing URL, if relay is enabled.
    pub fn relay_pairing_url(&self) -> Option<String> {
        self.relay_pairing_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Sets or clears the protected relay pairing URL used when composing pairing `InviteLinks`.
    pub fn set_relay_pairing_url(&self, url: Option<String>) {
        *self
            .relay_pairing_url
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = url;
    }

    /// Returns a copy with `speech` replaced (used by tests injecting offline model fixtures or fake workers).
    pub fn with_speech(mut self, speech: Arc<SpeechService>) -> Self {
        self.speech = speech;
        self
    }

    /// Starts any deferred global `.git` root and working-tree checkout watchers inside the active runtime.
    pub fn start_git_root_watchers(&self) {
        self.git_root_watcher.ensure_started();
        self.checkout_worktree_watcher.ensure_started();
    }

    /// Replaces the default [`ForgeRegistry`] (e.g. to inject fake CLI executables in tests).
    pub fn with_forge_registry(mut self, forge_registry: Arc<ForgeRegistry>) -> Self {
        self.forge_registry = forge_registry;
        self
    }

    /// Replaces the default [`NetworkTunnelService`] (e.g. to inject deterministic DNS/limits in tests).
    pub fn with_network_tunnel(mut self, network_tunnel: Arc<NetworkTunnelService>) -> Self {
        self.network_tunnel = network_tunnel;
        self
    }

    /// Replaces the default [`TunnelManager`] (e.g. to inject fake CLI configs in tests),
    /// re-binding `mcp_server` and `workspace_scripts` to the replacement manager.
    pub fn with_tunnels(mut self, tunnels: Arc<TunnelManager>) -> Self {
        self.tunnels = Arc::clone(&tunnels);
        let mcp_server = Arc::new(McpServerService::new(
            Arc::clone(&self.database),
            Arc::clone(&self.daemon_config),
            Arc::clone(&tunnels),
            Arc::clone(&self.tool_catalog),
        ));
        mcp_server.install_default_oauth_hook(Arc::clone(&self.database));
        self.mcp_server = mcp_server;
        self.workspace_scripts = Arc::new(WorkspaceScriptManager::new(
            Arc::clone(&self.workspaces),
            Arc::clone(&self.managed_processes),
            tunnels,
            self.workspace_scripts.health_config(),
        ));
        self
    }

    /// Replaces the default [`WorkspaceScriptManager`] (e.g. custom `HealthMonitorConfig` in tests).
    pub fn with_workspace_scripts(
        mut self,
        workspace_scripts: Arc<WorkspaceScriptManager>,
    ) -> Self {
        self.workspace_scripts = workspace_scripts;
        self
    }

    /// Replaces the default [`HubRelationshipController`] (e.g. with a custom retry policy in tests).
    pub fn with_hub_controller(mut self, hub: Arc<HubRelationshipController>) -> Self {
        self.hub = hub;
        self
    }

    /// Replaces the default [`ConnectedHostsService`] (e.g. with custom channel limits or backoff in tests).
    pub fn with_connected_hosts(mut self, connected_hosts: Arc<ConnectedHostsService>) -> Self {
        self.connected_hosts = connected_hosts;
        self
    }

    /// Replaces the default [`DaemonConfigStore`] (e.g. for isolated tests),
    /// re-binding `mcp_server` to the replacement store.
    pub fn with_daemon_config(mut self, daemon_config: Arc<DaemonConfigStore>) -> Self {
        self.daemon_config = Arc::clone(&daemon_config);
        let mcp_server = Arc::new(McpServerService::new(
            Arc::clone(&self.database),
            daemon_config,
            Arc::clone(&self.tunnels),
            Arc::clone(&self.tool_catalog),
        ));
        mcp_server.install_default_oauth_hook(Arc::clone(&self.database));
        self.mcp_server = mcp_server;
        self
    }

    /// Replaces the default [`UsageService`] (e.g. to inject isolated fixtures in tests).
    pub fn with_usage_service(mut self, usage: Arc<UsageService>) -> Self {
        self.usage = usage;
        self
    }

    /// Configures a deferred **Plugin** readiness gate on [`Self::schedules`] so startup
    /// waits until `gate.release()` before recovering, sweeping, and ticking.
    pub fn with_schedule_plugins_ready_gate(self, gate: PluginsReadyGate) -> Self {
        self.schedules.set_plugins_ready_gate(gate);
        self
    }

    /// Replaces the default [`WorkflowRuntime`] (e.g. to inject a manual clock or fake executor in tests).
    pub fn with_workflows(mut self, workflows: Arc<WorkflowRuntime>) -> Self {
        self.workflows = workflows;
        self
    }

    /// Returns the opt-in [`RelayController`], initializing it lazily without connecting.
    pub fn relay_controller(self: &Arc<Self>) -> Result<Arc<RelayController>, RelayError> {
        let mut guard = self.relay.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let controller = Arc::new(RelayController::new(
            self.lyrel_home.clone(),
            Arc::clone(self),
        )?);
        *guard = Some(Arc::clone(&controller));
        Ok(controller)
    }
}
