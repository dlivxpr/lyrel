//! Shared `tokio` + `axum` HTTP/WS listener enforcing the locked middleware order:
//! ① DNS-rebinding `Host` check
//! ② External `/mcp` and `COMPAT` `/mcp/agents` (ANY `Origin` -> `403`; else JSON `404`, never SPA)
//! ③ Internal `/_internal/mcp/agents` and `/api/terminal-activity` placeholder boundaries
//! ④ `/ws` WebSocket upgrade (Origin check + keepalive lease + HWM + FIFO `FrameTransport`)
//! ⑤ `/healthz`, Bearer auth / CORS, and static resource fallback (excluding reserved prefixes).

use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE, HOST, ORIGIN,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use lyrel_protocol::invite_links::DirectEndpoint;
use lyrel_protocol::session::sync::{ARCHIVE_HEAD_LIMIT, AgentQueueMeta};
use serde::Deserialize;
use serde_json::json;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::access::{AccessService, AccessTransport, ActiveSessionRegistry};
use crate::agent_manager::{AgentManager, AgentManagerConfig};
use crate::agent_queue::AgentMessageQueueStore;
use crate::agent_subscriptions::AgentSubscriptionStore;
use crate::auto_archive::AutoArchiveCoordinator;
use crate::browser_tools::{AgentBrowserContext, BrowserHostRegistry};
use crate::connected_hosts::{ConnectedHostsConfig, ConnectedHostsService};
use crate::daemon_config::DaemonConfigStore;
use crate::database::DaemonDatabase;
use crate::diff_service::{DiffService, DiffServiceConfig};
use crate::directory_sync::{DirectorySyncService, SyncCollectionService};
use crate::directory_watch::DirectoryWatchManager;
use crate::embedded_web::{
    build_static_response, is_forbidden_static_rel_path, serve_embedded_or_spa,
};
use crate::file_guard::DaemonStateGuard;
use crate::file_observer::{FileObserverConfig, FileObserverService};
use crate::file_transfer::{
    FileTransferError, FileTransferStore, TRANSFER_CHUNK_BYTES, read_download_chunk,
};
use crate::forge::ForgeRegistry;
use crate::fs_service::FsFileSubscriptionManager;
use crate::git_root_watcher::{
    DEFAULT_CHECKOUT_STATUS_DEBOUNCE, GitRootWatcherConfig, GitRootWatcherManager,
    WorkspaceCheckoutWatcher, spawn_debounced_checkout_status_forwarder,
};
use crate::heartbeat::HeartbeatStore;
use crate::hub_controller::{
    DirectHubRemote, HubCliAuthStore, HubControllerOptions, HubRelationshipController,
    HubRetryPolicy, daemon_public_key_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_server::{
    EXTERNAL_MCP_PATH, LEGACY_EXTERNAL_MCP_PATH, McpServerService, handle_external_mcp_http_request,
};
use crate::mock_providers::default_mock_providers;
use crate::network_tunnel::{
    NETWORK_TUNNEL_WS_PATH, NetworkTunnelConfig, NetworkTunnelService, handle_tunnel_ws_connection,
};
use crate::notifications::NotificationService;
use crate::owned_subscriptions::SessionDelivery;
use crate::paths::provider_snapshots_cache_path;
use crate::plugins::{PluginRuntimeConfig, PluginRuntimeService};
use crate::projects::{ProjectError, ProjectRegistry};
use crate::provider_installation::ProviderInstallationService;
use crate::provider_instances::{
    ProviderInstanceAdapter, ProviderInstanceStore, custom_acp_config_from_record,
};
use crate::provider_snapshots::ProviderSnapshotManager;
use crate::providers::{ClaudeCodeProvider, CodexConfig, CodexProvider, build_custom_acp_provider};
use crate::receipts::{CreationReceiptStore, MessageReceiptStore};
use crate::relay_transport::{RelayController, RelayError};
use crate::revocation::RevocationBus;
use crate::schedules::{AgentManagerScheduleExecutor, PluginsReadyGate, ScheduleService};
use crate::speech::SpeechService;
use crate::terminal_activity::ActivityError;
use crate::terminal_service::{TerminalService, TerminalServiceConfig, TerminalServiceError};
use crate::tool_catalog::{
    LiveToolCatalogDeps, LyrelToolCatalog, McpHttpReply, build_live_tool_catalog,
    disable_browser_tools_filter, handle_mcp_json_rpc_async,
};
use crate::tunnels::TunnelManager;
use crate::usage::service::UsageService;
use crate::workflows_runtime::{WorkflowRuntime, WorkflowRuntimeConfig, WorkflowRuntimeError};
use crate::workspace_git_runtime::WorkspaceGitRuntimeStore;
use crate::workspace_labels::{WorkspaceLabelError, WorkspaceLabelStore};
use crate::workspace_scripts::{HealthMonitorConfig, WorkspaceScriptManager};
use crate::workspaces::WorkspaceRegistry;
use crate::ws_hub_rpc::{DaemonHubSessionHandler, HubExecutionRegistry};
use crate::ws_transport::{ServerTimingConfig, handle_ws_connection};

const RESERVED_NO_SPA_PREFIXES: [&str; 4] = ["/api/", "/mcp/", "/_internal/", "/public/"];
const RESERVED_NO_SPA_EXACT: [&str; 4] = ["/api", "/mcp", "/_internal", "/public"];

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

/// Shared runtime services passed into HTTP and WebSocket handlers.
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
    supervisor_ipc: Mutex<Option<String>>,
    /// Whether this daemon was spawned with `--desktop-managed`.
    desktop_managed: std::sync::atomic::AtomicBool,
    /// Current worker OS PID (reported in `daemon.get_status.response`).
    worker_pid: std::sync::atomic::AtomicU32,
    /// Lazily-initialized opt-in outbound **Relay** controller (`$LYREL_HOME/relay.json`).
    relay: Mutex<Option<Arc<RelayController>>>,
    /// Optional advertised direct endpoint populated from the bound listener address.
    advertised_direct_endpoint: Mutex<Option<DirectEndpoint>>,
    /// Optional relay pairing URL carrying a protected `#offer=` (set by Relay controller in Ticket 03).
    relay_pairing_url: Mutex<Option<String>>,
    /// Broadcast channel pushing live `checkout_status_update` events to connected sessions.
    checkout_status_tx: tokio::sync::broadcast::Sender<serde_json::Value>,
    /// Broadcast channel pushing live `workspace_update` events to connected sessions.
    workspace_update_tx: tokio::sync::broadcast::Sender<serde_json::Value>,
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

    /// Attaches [`DaemonHubSessionHandler`] to the **Hub** controller so inbound execution RPCs
    /// received over the direct outbound Hub WebSocket execute against this daemon state.
    pub fn attach_hub_session_handler(self: &Arc<Self>) {
        let handler = Arc::new(DaemonHubSessionHandler::new(
            Arc::clone(self),
            Arc::clone(&self.hub_executions),
        ));
        self.hub.set_session_handler(handler);
    }

    /// Initializes daemon services, executing `workspace-labels` 2PC recovery BEFORE publishing
    /// any directory/workspace state. Fails closed with `workspace_label_storage_uncertain` on
    /// corrupt or uncertain transaction files.
    pub fn initialize(
        database: Arc<DaemonDatabase>,
        access: Arc<AccessService>,
        active_sessions: Arc<ActiveSessionRegistry>,
        delivery: Arc<SessionDelivery>,
        lyrel_home: PathBuf,
    ) -> Result<Self, StartupStateError> {
        let managed_processes = Arc::new(ManagedProcessLedger::system(&lyrel_home));
        let browser_tools = Arc::new(BrowserHostRegistry::new());
        let tool_catalog = Arc::new(LyrelToolCatalog::default_catalog());
        let mut providers = default_mock_providers(false);
        providers.push(Arc::new(ClaudeCodeProvider::default()));
        providers.push(Arc::new(CodexProvider::new(
            CodexConfig::default(),
            Arc::clone(&managed_processes),
        )));
        providers.push(Arc::new(
            crate::providers::opencode::OpenCodeProviderClient::default_from_home(
                &lyrel_home,
                Arc::clone(&managed_processes),
                Arc::clone(&tool_catalog),
            ),
        ));
        providers.extend(crate::providers::default_jsonl_rpc_providers(
            &lyrel_home,
            Arc::clone(&managed_processes),
            Arc::clone(&tool_catalog),
        ));
        for acp_provider in
            crate::providers::builtin_acp_providers(Some(Arc::clone(&managed_processes)))
        {
            providers.push(acp_provider);
        }
        providers.push(Arc::new(crate::providers::MuseMspProvider::new(
            crate::providers::MuseMspConfig::default(),
            Some(Arc::clone(&managed_processes)),
        )));
        Self::initialize_with_providers_and_ledger(
            database,
            access,
            active_sessions,
            delivery,
            lyrel_home,
            providers,
            managed_processes,
            tool_catalog,
            browser_tools,
        )
    }

    /// Initializes daemon services with an explicit provider list (e.g. enabling `mock-slow`
    /// deterministically in tests without mutating process environment variables).
    pub fn initialize_with_providers(
        database: Arc<DaemonDatabase>,
        access: Arc<AccessService>,
        active_sessions: Arc<ActiveSessionRegistry>,
        delivery: Arc<SessionDelivery>,
        lyrel_home: PathBuf,
        providers: Vec<Arc<dyn crate::agent_types::ProviderClient>>,
    ) -> Result<Self, StartupStateError> {
        let managed_processes = Arc::new(ManagedProcessLedger::system(&lyrel_home));
        let browser_tools = Arc::new(BrowserHostRegistry::new());
        let tool_catalog = Arc::new(LyrelToolCatalog::default_catalog());
        Self::initialize_with_providers_and_ledger(
            database,
            access,
            active_sessions,
            delivery,
            lyrel_home,
            providers,
            managed_processes,
            tool_catalog,
            browser_tools,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn initialize_with_providers_and_ledger(
        database: Arc<DaemonDatabase>,
        access: Arc<AccessService>,
        active_sessions: Arc<ActiveSessionRegistry>,
        delivery: Arc<SessionDelivery>,
        lyrel_home: PathBuf,
        providers: Vec<Arc<dyn crate::agent_types::ProviderClient>>,
        managed_processes: Arc<ManagedProcessLedger>,
        tool_catalog: Arc<LyrelToolCatalog>,
        browser_tools: Arc<BrowserHostRegistry>,
    ) -> Result<Self, StartupStateError> {
        let projects = Arc::new(ProjectRegistry::open(lyrel_home.clone())?);
        let workspaces = Arc::new(WorkspaceRegistry::new(Arc::clone(&database)));
        let labels = Arc::new(WorkspaceLabelStore::new(
            lyrel_home.clone(),
            Arc::clone(&workspaces),
        ));

        // Mandatory fail-closed 2PC recovery BEFORE publishing directories or workspaces.
        labels.initialize_and_recover()?;

        let directory_sync = Arc::new(DirectorySyncService::new_random());
        let epoch = directory_sync.base_generation().to_owned();

        let mut ws_archive = SyncCollectionService::new(epoch.clone(), json!({}));
        if let Ok(archived) = workspaces.list_archived(ARCHIVE_HEAD_LIMIT, true) {
            let items: Vec<serde_json::Value> = archived
                .into_iter()
                .filter_map(|w| serde_json::to_value(w).ok())
                .collect();
            ws_archive.replace_all(&items);
        }

        let queues = Arc::new(AgentMessageQueueStore::new(Arc::clone(&database)));
        let mut agent_queue_init =
            SyncCollectionService::new(epoch.clone(), AgentQueueMeta { held: false });
        if let Ok(all_queued) = queues.list_all() {
            let any_held = all_queued.iter().any(|m| m.held);
            agent_queue_init.set_meta(AgentQueueMeta { held: any_held });
            let items: Vec<serde_json::Value> = all_queued
                .iter()
                .map(AgentMessageQueueStore::to_sync_value)
                .collect();
            agent_queue_init.replace_all(&items);
        }

        let mut agent_archive_init = SyncCollectionService::new(epoch, json!({}));
        if let Ok(archived_agents) = AgentManager::list_all_archived_in_db(&database) {
            let items: Vec<serde_json::Value> = archived_agents
                .into_iter()
                .filter_map(|record| serde_json::to_value(&record).ok())
                .collect();
            agent_archive_init.replace_all(&items);
        }

        let agent_archive_sync = Arc::new(Mutex::new(agent_archive_init));
        let agent_queue_sync = Arc::new(Mutex::new(agent_queue_init));
        let heartbeats = Arc::new(HeartbeatStore::new(Arc::clone(&database)));
        let snapshot_cache = provider_snapshots_cache_path(&lyrel_home);
        let daemon_config = Arc::new(DaemonConfigStore::open(&lyrel_home));
        for p in &providers {
            if let Some(enabled) = daemon_config.provider_enabled(p.provider_id()) {
                let _ = p.set_enabled(enabled);
            }
        }
        let snapshots =
            Arc::new(ProviderSnapshotManager::new(providers).with_disk_cache(snapshot_cache));
        snapshots.set_preferences(daemon_config.provider_preferences());
        let provider_instances = Arc::new(ProviderInstanceStore::new(
            lyrel_home.clone(),
            Arc::clone(&database),
        ));
        if let Ok(instances) = provider_instances.list() {
            for inst in instances {
                if inst.extends == "acp" {
                    if let Ok(cfg) = custom_acp_config_from_record(&inst)
                        && let Ok(custom) =
                            build_custom_acp_provider(cfg, Some(Arc::clone(&managed_processes)))
                    {
                        snapshots.upsert_provider(custom);
                    }
                } else if let Some(parent) = snapshots.get_provider(&inst.extends) {
                    snapshots.upsert_provider(Arc::new(ProviderInstanceAdapter::new(inst, parent)));
                }
            }
        }
        let daemon_shutdown = CancellationToken::new();
        let provider_installation = Arc::new(ProviderInstallationService::new(
            Arc::clone(&snapshots),
            daemon_shutdown.clone(),
        ));
        let agents = AgentManager::new(
            AgentManagerConfig::default(),
            Arc::clone(&database),
            snapshots,
            queues,
            heartbeats,
            Arc::clone(&directory_sync),
            Arc::clone(&agent_archive_sync),
            Arc::clone(&agent_queue_sync),
        );

        let creation_receipts = Arc::new(CreationReceiptStore::new(Arc::clone(&database)));
        let message_receipts = Arc::new(MessageReceiptStore::new(Arc::clone(&database)));
        let file_guard = Arc::new(DaemonStateGuard::new(lyrel_home.clone()));
        let file_observer = Arc::new(FileObserverService::new(FileObserverConfig::default()));
        let fs_subscriptions = Arc::new(FsFileSubscriptionManager::new(
            Arc::clone(&file_observer),
            Arc::clone(&file_guard),
        ));
        let directory_watch = Arc::new(DirectoryWatchManager::new(
            Arc::clone(&file_observer),
            Arc::clone(&file_guard),
        ));
        let file_transfer = Arc::new(FileTransferStore::new(
            lyrel_home.clone(),
            (*file_guard).clone(),
        ));
        let terminals = TerminalService::initialize(TerminalServiceConfig::new(lyrel_home.clone()));
        let forge_registry = Arc::new(ForgeRegistry::default());
        let hub_cli_auth = Arc::new(HubCliAuthStore::new(lyrel_home.clone()));
        let hub_executions = Arc::new(HubExecutionRegistry::new());
        let hub = Arc::new(HubRelationshipController::new(HubControllerOptions {
            lyrel_home: lyrel_home.clone(),
            hostname: std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "lyrel-host".to_owned()),
            server_id: access.server_id().to_owned(),
            daemon_key_fingerprint: daemon_public_key_fingerprint(
                access.daemon_public_key_b64().as_bytes(),
            ),
            remote: Arc::new(DirectHubRemote::default()),
            retry_policy: HubRetryPolicy::default(),
        }));
        let auto_archive = Arc::new(AutoArchiveCoordinator::new(lyrel_home.clone()));
        let git_runtime_store = Arc::new(WorkspaceGitRuntimeStore::new());
        let checkout_worktree_watcher = Arc::new(WorkspaceCheckoutWatcher::new(
            Arc::clone(&file_observer),
            daemon_shutdown.clone(),
        ));
        if let Ok(active_ws) = workspaces.list(true, false) {
            for ws in active_ws {
                let ws_path = Path::new(&ws.cwd);
                git_runtime_store.register_workspace(&ws.workspace_id, ws_path);
                checkout_worktree_watcher.register_workspace(&ws.workspace_id, ws_path);
            }
        }
        let git_root_watcher = Arc::new(GitRootWatcherManager::new(
            GitRootWatcherConfig::default(),
            Arc::clone(&git_runtime_store),
            daemon_shutdown.clone(),
        ));
        let persisted_projects: Vec<(String, PathBuf)> = projects
            .list()
            .into_iter()
            .map(|p| (p.project_id, PathBuf::from(p.root_path)))
            .collect();
        git_root_watcher.sync_projects(&persisted_projects);

        let revocation = Arc::new(RevocationBus::new());
        access.attach_revocation_bus(Arc::clone(&revocation));
        let network_tunnel =
            NetworkTunnelService::new(Arc::clone(&revocation), NetworkTunnelConfig::default());
        let tunnels = Arc::new(TunnelManager::with_builtin_providers(Arc::clone(
            &managed_processes,
        )));
        let workspace_scripts = Arc::new(WorkspaceScriptManager::new(
            Arc::clone(&workspaces),
            Arc::clone(&managed_processes),
            Arc::clone(&tunnels),
            HealthMonitorConfig::default(),
        ));
        let agent_subscriptions = Arc::new(AgentSubscriptionStore::new(Arc::clone(&database)));
        let connected_hosts_label = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "lyrel-host".to_owned());
        let connected_hosts = Arc::new(ConnectedHostsService::initialize(
            lyrel_home.clone(),
            access.server_id().to_owned(),
            connected_hosts_label,
            access.daemon_key_seed(),
            access.daemon_public_key_b64().to_owned(),
            Arc::clone(&revocation),
            Arc::clone(&agent_subscriptions),
            daemon_shutdown.clone(),
            ConnectedHostsConfig::default(),
        ));

        let diff_service = Arc::new(DiffService::with_observer(
            DiffServiceConfig::default(),
            Arc::clone(&file_observer),
            Arc::clone(&file_guard),
        ));
        let proxy_cfg = crate::proxy::resolve_proxy_from_current_env().config;
        let speech = Arc::new(SpeechService::new(
            lyrel_home.clone(),
            Arc::clone(&daemon_config),
            Arc::clone(&managed_processes),
            proxy_cfg.clone(),
        ));
        let usage = if crate::agent_types::is_isolated_test_mode() {
            let iso_env = lyrel_home.join("isolated-env");
            let scope_provider = Arc::new(move || crate::usage::UsageDiscoveryScope {
                env: std::collections::HashMap::new(),
                home_dir: Some(iso_env.clone()),
                app_data_dir: Some(iso_env.clone()),
                xdg_config_home: Some(iso_env.clone()),
                xdg_data_home: Some(iso_env.clone()),
                path_env: Some(String::new()),
                cli_overrides: std::collections::HashMap::new(),
                endpoint_overrides: std::collections::HashMap::new(),
                now_ms: None,
            });
            Arc::new(UsageService::with_options(
                crate::usage::sources::default_all_sources(),
                Arc::clone(&daemon_config),
                Some(Arc::clone(&provider_instances)),
                crate::usage::http::UsageHttpClient::new(proxy_cfg.clone()),
                scope_provider,
                Arc::new(crate::usage::RateLimitTracker::new()),
            ))
        } else {
            Arc::new(UsageService::new(
                Arc::clone(&daemon_config),
                Some(Arc::clone(&provider_instances)),
                proxy_cfg.clone(),
            ))
        };
        let notifications = Arc::new(NotificationService::new(
            lyrel_home.clone(),
            access.server_id().to_owned(),
            Arc::clone(&daemon_config),
            proxy_cfg,
        ));
        let agents_for_usage = Arc::clone(&agents);
        usage.set_agent_provider_lookup(Arc::new(move |agent_id: &str| {
            agents_for_usage
                .get_agent(agent_id)
                .ok()
                .flatten()
                .map(|a| a.provider)
        }));
        let schedules = Arc::new(ScheduleService::with_executor(
            lyrel_home.clone(),
            Arc::new(AgentManagerScheduleExecutor::new(Arc::clone(&agents))),
        ));
        let plugins_host_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "lyrel-host".to_owned());
        let plugins = PluginRuntimeService::new(
            PluginRuntimeConfig::new(
                lyrel_home.clone(),
                access.server_id().to_owned(),
                plugins_host_name,
            ),
            Arc::clone(&daemon_config),
            Arc::clone(&managed_processes),
            Arc::clone(&revocation),
            Arc::clone(&active_sessions),
            daemon_shutdown.clone(),
        );
        let plugin_hooks = Arc::clone(plugins.hooks());
        agents.set_plugin_hooks(Arc::clone(&plugin_hooks));
        terminals.set_plugin_hooks(Arc::clone(&plugin_hooks));
        workspace_scripts.set_plugin_hooks(Arc::clone(&plugin_hooks));
        access.set_plugin_hooks(plugin_hooks);
        plugins
            .providers()
            .bind_snapshots(Arc::clone(agents.snapshots()));
        plugins
            .tunnel_providers()
            .bind_tunnels(Arc::clone(&tunnels));
        // Replace default NoopSignInPluginHook with plugin-backed AccessAuthenticators
        // (preserving custom hooks injected directly into AccessService::new).
        access
            .install_default_sign_in_plugin_hook(Arc::clone(plugins.access_authenticators())
                as Arc<dyn crate::access::SignInPluginHook>);
        // Bridge plugin-registered read-only UsageSources into UsageService (gated by Check usage).
        usage.set_dynamic_source_provider(Arc::clone(plugins.usage_sources())
            as Arc<dyn crate::plugins::usage_sources::DynamicUsageSourceProvider>);
        let live_catalog = build_live_tool_catalog(LiveToolCatalogDeps {
            browser_tools: Arc::clone(&browser_tools),
            schedules: Arc::clone(&schedules),
            agents: Arc::clone(&agents),
            workspaces: Arc::clone(&workspaces),
            workspace_scripts: Arc::clone(&workspace_scripts),
            terminals: Arc::clone(&terminals),
            provider_snapshots: Arc::clone(agents.snapshots()),
            connected_hosts: Arc::clone(&connected_hosts),
            forge_registry: Arc::clone(&forge_registry),
            access: Arc::clone(&access),
        });
        tool_catalog.apply_live(&live_catalog);
        let mcp_server = Arc::new(McpServerService::new(
            Arc::clone(&database),
            Arc::clone(&daemon_config),
            Arc::clone(&tunnels),
            Arc::clone(&tool_catalog),
        ));
        mcp_server.install_default_oauth_hook(Arc::clone(&database));
        let workflows = Arc::new(WorkflowRuntime::new(
            Arc::clone(&database),
            WorkflowRuntimeConfig::default(),
        )?);
        workflows.attach_agent_manager(Arc::clone(&agents), lyrel_home.clone());
        let agents_for_browser = Arc::clone(&agents);
        browser_tools.set_agent_context_lookup(Arc::new(move |agent_id: &str| {
            agents_for_browser
                .get_agent(agent_id)
                .ok()
                .flatten()
                .map(|a| AgentBrowserContext {
                    workspace_id: a.workspace_id,
                    cwd: Some(a.cwd),
                })
        }));
        let config_for_browser = Arc::clone(&daemon_config);
        browser_tools
            .set_enabled_check(Arc::new(move || config_for_browser.browser_tools_enabled()));
        let (checkout_status_tx, _) = tokio::sync::broadcast::channel(256);
        let (workspace_update_tx, _) = tokio::sync::broadcast::channel(256);
        Ok(Self {
            database,
            access,
            active_sessions,
            revocation,
            network_tunnel,
            tunnels,
            workspace_scripts,
            mcp_server,
            agent_subscriptions,
            connected_hosts,
            delivery,
            projects,
            workspaces,
            labels,
            directory_sync,
            workspace_archive_sync: Arc::new(Mutex::new(ws_archive)),
            agent_archive_sync,
            agent_queue_sync,
            creation_receipts,
            message_receipts,
            file_guard,
            file_observer,
            fs_subscriptions,
            directory_watch,
            file_transfer,
            agents,
            browser_tools,
            tool_catalog,
            provider_instances,
            provider_installation,
            managed_processes,
            terminals,
            git_runtime_store,
            git_root_watcher,
            checkout_worktree_watcher,
            diff_service,
            forge_registry,
            auto_archive,
            hub_cli_auth,
            hub,
            hub_executions,
            daemon_config: Arc::clone(&daemon_config),
            usage,
            schedules,
            speech,
            workflows,
            plugins,
            notifications,
            daemon_shutdown: daemon_shutdown.clone(),
            lyrel_home,
            listener_manager: Arc::new(crate::tailscale_listeners::DaemonListenerManager::new(
                daemon_config,
                daemon_shutdown,
            )),
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            supervisor_ipc: Mutex::new(None),
            desktop_managed: std::sync::atomic::AtomicBool::new(false),
            worker_pid: std::sync::atomic::AtomicU32::new(std::process::id()),
            relay: Mutex::new(None),
            advertised_direct_endpoint: Mutex::new(None),
            relay_pairing_url: Mutex::new(None),
            checkout_status_tx,
            workspace_update_tx,
        })
    }
}

/// Configuration for [`DaemonHttpServer`].
#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    /// Persisted daemon server ID reported by `/healthz` and `server_info`.
    pub server_id: String,
    /// Current worker OS PID reported by `/healthz`.
    pub worker_pid: u32,
    /// Extra allowed `Host` patterns in addition to loopback & IP literals (`.suffix` or exact).
    pub allowed_hosts: HashSet<String>,
    /// Extra allowed browser `Origin` headers for `/ws` and CORS.
    pub allowed_origins: HashSet<String>,
    /// Optional HTTP Bearer token enforced in step ⑤ (excluding `/healthz` and `/api/files/download`).
    pub bearer_token: Option<String>,
    /// Optional internal bearer token guarding step ③ (`/_internal/mcp/agents`, `/api/terminal-activity`).
    pub internal_token: Option<String>,
    /// WebSocket timing, lease, backpressure, and codec offload settings.
    pub ws_timing: ServerTimingConfig,
    /// Optional static web UI root served as SPA fallback in step ⑤.
    pub static_dir: Option<PathBuf>,
}

#[derive(Clone)]
struct AppContext {
    state: Arc<SharedDaemonState>,
    config: Arc<HttpServerConfig>,
    shutdown: CancellationToken,
}

/// Running shared HTTP/WS listener backed by `tokio` + `axum`.
pub struct DaemonHttpServer {
    local_addr: SocketAddr,
    shutdown: CancellationToken,
    daemon_shutdown: CancellationToken,
    mcp_server: Arc<McpServerService>,
    workspace_scripts: Arc<WorkspaceScriptManager>,
    tunnels: Arc<TunnelManager>,
    speech: Arc<SpeechService>,
    plugins: Arc<PluginRuntimeService>,
    managed_processes: Arc<ManagedProcessLedger>,
    listener_manager: Arc<crate::tailscale_listeners::DaemonListenerManager>,
    task: JoinHandle<()>,
}

impl DaemonHttpServer {
    /// Binds and spawns the shared HTTP/WS server on `addr`.
    pub async fn bind(
        addr: SocketAddr,
        state: Arc<SharedDaemonState>,
        config: HttpServerConfig,
    ) -> io::Result<Self> {
        // Start all enabled `required: true` plugins and release Schedules::PluginsReadyGate
        // BEFORE accepting client traffic. Any required plugin failure fails closed.
        state
            .plugins
            .startup_plugins_and_release_gate(&state.schedules)
            .await
            .map_err(|err| io::Error::other(err.to_string()))?;
        let listener = TcpListener::bind(addr).await?;
        Self::from_listener(listener, state, config)
    }

    /// Starts the shared HTTP/WS server on an already-bound [`TcpListener`].
    ///
    /// Note: callers that bypass [`Self::bind`] are responsible for invoking
    /// `state.plugins.startup_plugins_and_release_gate(&state.schedules)` beforehand.
    /// If enabled `required: true` plugins are not yet running, this method emits a
    /// diagnostic warning to `daemon.log` and leaves `PluginsReadyGate` gated until
    /// startup completes.
    pub fn from_listener(
        listener: TcpListener,
        state: Arc<SharedDaemonState>,
        config: HttpServerConfig,
    ) -> io::Result<Self> {
        let missing_required = state.plugins.enabled_required_not_running();
        if !missing_required.is_empty() {
            crate::supervisor::append_daemon_log(
                &state.lyrel_home,
                "warn",
                "DaemonHttpServer::from_listener invoked before required plugins started; PluginsReadyGate remains gated",
                json!({ "plugins": missing_required }),
            );
        }
        let local_addr = listener.local_addr()?;
        let weak_state = Arc::downgrade(&state);
        state.tool_catalog.set_pre_archive_cleanup(Arc::new(move |ws_id| {
            let weak_state = std::sync::Weak::clone(&weak_state);
            Box::pin(async move {
                if let Some(st) = weak_state.upgrade() {
                    crate::ws_transport::cleanup_workspace_handles_before_archive(&st, &ws_id)
                        .await;
                }
            })
        }));
        state.agents.set_mcp_endpoint_url(format!(
            "http://127.0.0.1:{}/_internal/mcp/agents",
            local_addr.port()
        ));
        state.terminals.set_activity_url(format!(
            "http://127.0.0.1:{}/api/terminal-activity",
            local_addr.port()
        ));
        state.set_advertised_direct_endpoint(Some(DirectEndpoint {
            host_port: local_addr.to_string(),
            use_tls: false,
        }));
        state.start_git_root_watchers();
        state.network_tunnel.ensure_revocation_watcher_started();
        state.connected_hosts.start_background_tasks();
        state.schedules.release_plugins_ready_if_not_deferred();
        state
            .schedules
            .start_scheduler_loop(state.daemon_shutdown.clone());
        state
            .agents
            .start_heartbeat_scheduler(state.daemon_shutdown.clone());
        state
            .workflows
            .start_scheduler(state.daemon_shutdown.clone());
        let shutdown = CancellationToken::new();
        state
            .notifications
            .start_background_forwarders(Arc::clone(&state), shutdown.clone());
        drop(spawn_debounced_checkout_status_forwarder(
            Arc::clone(&state),
            DEFAULT_CHECKOUT_STATUS_DEBOUNCE,
            shutdown.clone(),
        ));
        let daemon_shutdown = state.daemon_shutdown.clone();
        let mcp_server = Arc::clone(&state.mcp_server);
        mcp_server.start_on_addr(local_addr);
        let tunnels = Arc::clone(&state.tunnels);
        let workspace_scripts = Arc::clone(&state.workspace_scripts);
        let speech = Arc::clone(&state.speech);
        let plugins = Arc::clone(&state.plugins);
        let managed_processes = Arc::clone(&state.managed_processes);
        // If a running `required: true` plugin exits unexpectedly, fail closed by cancelling
        // both `daemon_shutdown` and the HTTP server shutdown token.
        let mut fatal_rx = plugins.fatal_rx();
        let fatal_shutdown = shutdown.clone();
        let fatal_daemon_shutdown = daemon_shutdown.clone();
        tokio::spawn(async move {
            while fatal_rx.borrow_and_update().is_none() {
                if fatal_rx.changed().await.is_err() {
                    return;
                }
            }
            fatal_daemon_shutdown.cancel();
            fatal_shutdown.cancel();
        });
        workspace_scripts.ensure_monitors_started();
        let state_for_listeners = Arc::clone(&state);
        let listener_manager = Arc::clone(&state.listener_manager);
        let ctx = AppContext {
            state,
            config: Arc::new(config),
            shutdown: shutdown.clone(),
        };

        let app = build_router(ctx);
        let extra_app = app.clone();
        tokio::spawn(async move {
            state_for_listeners
                .listener_manager
                .attach_server(local_addr, extra_app)
                .await;
        });
        let serve_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    serve_shutdown.cancelled().await;
                })
                .await;
        });

        Ok(Self {
            local_addr,
            shutdown,
            daemon_shutdown,
            mcp_server,
            workspace_scripts,
            tunnels,
            speech,
            plugins,
            managed_processes,
            listener_manager,
            task,
        })
    }

    /// Returns the actual bound socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Triggers graceful shutdown and waits for the HTTP server task to finish.
    pub async fn shutdown(self) {
        self.managed_processes.begin_shutdown();
        self.daemon_shutdown.cancel();
        self.shutdown.cancel();
        self.listener_manager.stop_all();
        let ledger = Arc::clone(&self.managed_processes);
        let _ = tokio::task::spawn_blocking(move || ledger.shutdown_helpers()).await;
        self.plugins.shutdown_all().await;
        self.mcp_server.shutdown().await;
        self.workspace_scripts.shutdown().await;
        self.tunnels.shutdown().await;
        self.speech.shutdown().await;
        let _ = self.task.await;
    }
}

fn build_router(ctx: AppContext) -> Router {
    Router::new()
        // ② External /mcp and COMPAT(legacyExternalMcpPath) /mcp/agents (expiry 2027-06-14)
        // mounted after DNS-rebinding Host guard and BEFORE global CORS / SPA / daemon Bearer auth.
        .route(EXTERNAL_MCP_PATH, any(external_mcp_handler))
        .route("/mcp/{*rest}", any(external_mcp_subpath_handler))
        .route(LEGACY_EXTERNAL_MCP_PATH, any(external_mcp_handler))
        .route("/mcp/agents/{*rest}", any(external_mcp_subpath_handler))
        // Ticket 05 OAuth 2.1 + PKCE discovery and authorization hook routes (JSON 404 until wired).
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth_http_handler),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth_http_handler),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth_http_handler),
        )
        .route("/oauth/{*rest}", any(oauth_http_handler))
        // ③ Internal agent MCP adapter bound to per-agent token & unified LyrelToolCatalog.
        .route("/_internal/mcp/agents", post(internal_agent_mcp_handler))
        .route(
            "/_internal/mcp/agents/{*rest}",
            any(internal_boundary_handler),
        )
        .route("/api/terminal-activity", post(terminal_activity_handler))
        .route(
            "/api/terminal-activity",
            any(terminal_activity_method_guard),
        )
        // File download bypasses step ⑤ Bearer auth (authenticated by short-lived opaque token).
        .route("/api/files/download", get(file_download_handler))
        .route(
            "/api/files/download/{token}",
            get(file_download_path_handler),
        )
        // Small-file upload goes through step ⑤ Bearer auth when configured.
        .route("/api/files/upload", post(file_upload_handler))
        // ④ /ws WebSocket upgrade and dedicated /ws/tunnel binary tunnel upgrade.
        .route("/ws", get(ws_upgrade_handler))
        .route(
            NETWORK_TUNNEL_WS_PATH,
            get(network_tunnel_ws_upgrade_handler),
        )
        // ⑤ /healthz, Bearer auth / CORS, and static resource fallback.
        .route("/healthz", get(healthz_handler))
        .fallback(any(step5_bearer_cors_static_handler))
        .with_state(ctx.clone())
        // ① Outermost DNS-rebinding Host validation runs before EVERY route.
        .layer(middleware::from_fn_with_state(ctx, host_guard_middleware))
}

async fn host_guard_middleware(
    State(ctx): State<AppContext>,
    req: Request,
    next: Next,
) -> Response {
    // OAuth discovery/login routes perform their own `knownOrigins -> 421 Misdirected Request`
    // validation (supporting configured `publicUrl` and returning 421 instead of 403).
    if is_oauth_path(req.uri().path()) {
        return next.run(req).await;
    }
    let host = req.headers().get(HOST).and_then(|v| v.to_str().ok());
    if !is_hostname_allowed(host, &ctx.config.allowed_hosts) {
        let configured = ctx.state.daemon_config.allowed_hostnames();
        if configured.is_empty() || !is_hostname_allowed(host, &configured) {
            return json_error(
                StatusCode::FORBIDDEN,
                "host_not_allowed",
                "Host not allowed",
            );
        }
    }
    next.run(req).await
}

fn is_oauth_path(path: &str) -> bool {
    matches!(
        path,
        "/.well-known/oauth-protected-resource"
            | "/.well-known/oauth-protected-resource/mcp"
            | "/.well-known/oauth-authorization-server"
    ) || path == "/oauth"
        || path.starts_with("/oauth/")
}

async fn external_mcp_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let request_origin = resolve_request_origin(req.headers());
    handle_external_mcp_http_request(&ctx.state.mcp_server, req, request_origin.as_deref()).await
}

async fn external_mcp_subpath_handler(headers: HeaderMap) -> Response {
    // Hard-reject ANY Origin header on external /mcp/* and COMPAT /mcp/agents/* subpaths.
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Browser requests are refused.",
        );
    }
    json_error(StatusCode::NOT_FOUND, "not_found", "MCP endpoint not found")
}

async fn oauth_http_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    ctx.state
        .mcp_server
        .handle_oauth_http(req, None, false)
        .await
}

fn resolve_request_origin(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(HOST))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| s.eq_ignore_ascii_case("https"))
        .map(|_| "https")
        .unwrap_or("http");
    Some(format!("{proto}://{host}"))
}

const MAX_INTERNAL_MCP_BODY_BYTES: usize = 1024 * 1024;

async fn internal_agent_mcp_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let headers = req.headers().clone();
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on internal MCP endpoint",
        );
    }
    let Some(token) = extract_bearer_token(&headers).map(ToOwned::to_owned) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Internal authentication required",
        );
    };

    let Some(binding) = ctx.state.agents.mcp_tokens().lookup_constant_time(&token) else {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid agent MCP credential",
        );
    };

    let body = match to_bytes(req.into_body(), MAX_INTERNAL_MCP_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "MCP request body exceeds 1 MiB limit",
            );
        }
    };
    let payload: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": serde_json::Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            )
                .into_response();
        }
    };

    let mut effective_binding = binding;
    if !ctx.state.daemon_config.browser_tools_enabled() {
        effective_binding.filter = disable_browser_tools_filter(&effective_binding.filter);
    }

    let method = payload.get("method").and_then(serde_json::Value::as_str);
    if method == Some("tools/call")
        && let Some(params) = payload.get("params").and_then(serde_json::Value::as_object)
        && let Some(tool_name) = params.get("name").and_then(serde_json::Value::as_str)
    {
        let plugin_tools = ctx
            .state
            .agents
            .list_plugin_tools_for_agent(&effective_binding.agent_id);
        if plugin_tools.iter().any(|t| t.descriptor.name == tool_name) {
            let resp_id = payload.get("id").cloned().unwrap_or(serde_json::Value::Null);
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let policy_decision = effective_binding.tool_policy.evaluate(tool_name);
            let reply_val = match policy_decision {
                Ok(crate::agent_types::ToolPolicyDecision::Allow) => {
                    match ctx
                        .state
                        .agents
                        .invoke_plugin_tool_for_agent(&effective_binding.agent_id, tool_name, args)
                        .await
                    {
                        Ok(res) => {
                            let text_out = res.text.clone().unwrap_or_else(|| {
                                res.structured_content
                                    .as_ref()
                                    .and_then(|v| serde_json::to_string(v).ok())
                                    .unwrap_or_default()
                            });
                            json!({
                                "jsonrpc": "2.0",
                                "id": resp_id,
                                "result": {
                                    "content": [{ "type": "text", "text": text_out }],
                                    "structuredContent": res.structured_content,
                                    "isError": res.is_error,
                                }
                            })
                        }
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": resp_id,
                            "result": {
                                "content": [{ "type": "text", "text": err.to_string() }],
                                "isError": true,
                                "errorCode": err.code(),
                            }
                        }),
                    }
                }
                Ok(crate::agent_types::ToolPolicyDecision::Ask) => json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": format!("Tool '{tool_name}' requires explicit user approval") }],
                        "isError": true,
                        "errorCode": "permission_required",
                    }
                }),
                Ok(crate::agent_types::ToolPolicyDecision::Deny { message }) => json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                        "errorCode": "tool_denied",
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": err.to_string() }],
                        "isError": true,
                        "errorCode": "invalid_tool_policy",
                    }
                }),
            };
            return (StatusCode::OK, Json(reply_val)).into_response();
        }
    }

    match handle_mcp_json_rpc_async(&ctx.state.tool_catalog, &effective_binding, &payload).await {
        McpHttpReply::Accepted => StatusCode::ACCEPTED.into_response(),
        McpHttpReply::Json(mut val) => {
            if method == Some("tools/list") {
                let plugin_tools = ctx
                    .state
                    .agents
                    .list_plugin_tools_for_agent(&effective_binding.agent_id);
                if !plugin_tools.is_empty()
                    && let Some(arr) = val
                        .pointer_mut("/result/tools")
                        .and_then(serde_json::Value::as_array_mut)
                {
                    let existing: HashSet<String> = arr
                        .iter()
                        .filter_map(|t| t.get("name").and_then(serde_json::Value::as_str).map(ToOwned::to_owned))
                        .collect();
                    for tool in plugin_tools {
                        if !existing.contains(&tool.descriptor.name) {
                            arr.push(json!({
                                "name": tool.descriptor.name,
                                "title": tool.descriptor.title,
                                "description": tool.descriptor.description,
                                "inputSchema": tool.descriptor.input_schema,
                                "annotations": {
                                    "lyrelGroup": "plugin",
                                    "pluginId": tool.plugin_id,
                                }
                            }));
                        }
                    }
                }
            }
            (StatusCode::OK, Json(val)).into_response()
        }
    }
}

const MAX_TERMINAL_ACTIVITY_BODY_BYTES: usize = 64 * 1024;

async fn terminal_activity_method_guard(headers: HeaderMap) -> Response {
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on /api/terminal-activity",
        );
    }
    json_error(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Only POST is supported on /api/terminal-activity",
    )
}

async fn terminal_activity_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let headers = req.headers().clone();
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on /api/terminal-activity",
        );
    }

    let header_token = extract_bearer_token(&headers)
        .or_else(|| {
            headers
                .get("x-lyrel-activity-token")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            headers
                .get("x-paseo-activity-token")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned);

    let body = match to_bytes(req.into_body(), MAX_TERMINAL_ACTIVITY_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Terminal activity body exceeds 64 KiB limit",
            );
        }
    };
    if body.is_empty() {
        return if header_token.is_none() {
            json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Terminal activity token required",
            )
        } else {
            json_error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Invalid terminalId or activity token",
            )
        };
    }
    let payload: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return if header_token.is_none() {
                json_error(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "Terminal activity token required",
                )
            } else {
                json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    &format!("Invalid JSON payload: {err}"),
                )
            };
        }
    };

    let token = header_token.or_else(|| {
        payload
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });

    let Some(token) = token else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Terminal activity token required",
        );
    };

    let Some(terminal_id) = payload
        .get("terminalId")
        .or_else(|| payload.get("terminal_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_terminal_id",
            "terminalId is required",
        );
    };

    let Some(event) = payload
        .get("event")
        .or_else(|| payload.get("state"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_event",
            "event is required",
        );
    };

    if !ctx
        .state
        .terminals
        .activity()
        .verify_token_constant_time(terminal_id, &token)
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid terminalId or activity token",
        );
    }

    match ctx
        .state
        .terminals
        .record_activity_event(terminal_id, event)
    {
        Ok(transition) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "terminalId": terminal_id,
                "activity": transition.snapshot,
                "stateChanged": transition.state_changed,
                "attentionChanged": transition.attention_changed,
            })),
        )
            .into_response(),
        Err(TerminalServiceError::Activity(ActivityError::InvalidEvent(ev))) => json_error(
            StatusCode::BAD_REQUEST,
            "invalid_activity_event",
            &format!("Unsupported terminal activity event: {ev}"),
        ),
        Err(err) => json_error(StatusCode::NOT_FOUND, err.code(), &err.to_string()),
    }
}

async fn internal_boundary_handler(State(ctx): State<AppContext>, headers: HeaderMap) -> Response {
    let Some(token) = extract_bearer_token(&headers) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Internal authentication required",
        );
    };
    let Some(expected) = ctx.config.internal_token.as_deref() else {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid internal credential",
        );
    };
    if !constant_time_eq(expected.as_bytes(), token.as_bytes()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid internal credential",
        );
    }
    json_error(
        StatusCode::NOT_FOUND,
        "not_implemented",
        "Internal endpoint placeholder not yet enabled",
    )
}

#[derive(Deserialize)]
struct DownloadQuery {
    token: Option<String>,
}

async fn file_download_path_handler(
    State(ctx): State<AppContext>,
    axum::extract::Path(token): axum::extract::Path<String>,
) -> Response {
    serve_file_download(&ctx, Some(token.as_str())).await
}

async fn file_download_handler(
    State(ctx): State<AppContext>,
    Query(query): Query<DownloadQuery>,
) -> Response {
    serve_file_download(&ctx, query.token.as_deref()).await
}

async fn serve_file_download(ctx: &AppContext, raw_token: Option<&str>) -> Response {
    let Some(token) = raw_token.filter(|t| !t.trim().is_empty()) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "invalid_token",
            "Invalid or expired download token",
        );
    };
    let path = match ctx.state.file_transfer.consume_download_token(token) {
        Ok(p) => p,
        Err(FileTransferError::Forbidden { code, message }) => {
            return json_error(StatusCode::FORBIDDEN, code, &message);
        }
        Err(FileTransferError::InvalidToken) => {
            return json_error(
                StatusCode::NOT_FOUND,
                "invalid_token",
                "Invalid or expired download token",
            );
        }
        Err(err) => {
            return json_error(StatusCode::BAD_REQUEST, "download_failed", &err.to_string());
        }
    };

    let open_path = path.clone();
    let store = Arc::clone(&ctx.state.file_transfer);
    let (file, file_len) =
        match tokio::task::spawn_blocking(move || store.open_download_file(&open_path)).await {
            Ok(Ok(res)) => res,
            Ok(Err(FileTransferError::Forbidden { code, message })) => {
                return json_error(StatusCode::FORBIDDEN, code, &message);
            }
            _ => return json_error(StatusCode::NOT_FOUND, "not_found", "File not found"),
        };

    // Single stable file handle streamed sequentially in `256 KiB` chunks with bounded backpressure.
    let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, io::Error>>(4);
    tokio::task::spawn_blocking(move || {
        let mut handle = file;
        let mut buf = vec![0u8; TRANSFER_CHUNK_BYTES];
        loop {
            match read_download_chunk(&mut handle, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = bytes::Bytes::copy_from_slice(&buf[..n]);
                    if chunk_tx.blocking_send(Ok(chunk)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = chunk_tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    let stream = futures_util::stream::unfold(chunk_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });

    let content_type = guess_content_type(&path);
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(len_val) = HeaderValue::from_str(&file_len.to_string()) {
        resp.headers_mut()
            .insert(axum::http::header::CONTENT_LENGTH, len_val);
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && let Ok(val) = HeaderValue::from_str(&format!(
            "attachment; filename=\"{}\"",
            name.replace('"', "")
        ))
    {
        resp.headers_mut().insert(CONTENT_DISPOSITION, val);
    }
    resp
}

async fn file_upload_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let headers = req.headers().clone();
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed_with_scheme(
            origin,
            host,
            forwarded_proto,
            &ctx.config.allowed_origins,
        )
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin not allowed",
        );
    }
    if let Some(expected) = ctx.config.bearer_token.as_deref() {
        let valid = extract_bearer_token(&headers)
            .is_some_and(|supplied| constant_time_eq(expected.as_bytes(), supplied.as_bytes()));
        if !valid {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Bearer token required",
            );
        }
    }
    let file_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("upload.bin")
        .to_owned();
    let mime_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let declared_size = headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let store_begin = Arc::clone(&ctx.state.file_transfer);
    let mut handle = match tokio::task::spawn_blocking(move || {
        store_begin.begin_stream_upload(&file_name, &mime_type, declared_size)
    })
    .await
    {
        Ok(Ok(h)) => h,
        Ok(Err(FileTransferError::Forbidden { code, message })) => {
            return json_error(StatusCode::FORBIDDEN, code, &message);
        }
        Ok(Err(FileTransferError::TooLarge { .. })) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
                "Uploaded file exceeds maximum allowed size",
            );
        }
        Ok(Err(err)) => {
            return json_error(StatusCode::BAD_REQUEST, "upload_failed", &err.to_string());
        }
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Upload initialization task failed",
            );
        }
    };

    // Stream request body sequentially in `<= 256 KiB` slices into the single open temp handle.
    use futures_util::StreamExt;
    let mut body_stream = req.into_body().into_data_stream();
    while let Some(next_chunk) = body_stream.next().await {
        let bytes = match next_chunk {
            Ok(b) => b,
            Err(err) => {
                handle.abort();
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "upload_failed",
                    &format!("Failed to read upload stream: {err}"),
                );
            }
        };
        if bytes.is_empty() {
            continue;
        }
        let write_res = tokio::task::spawn_blocking(move || {
            let res = handle.write_chunk(&bytes);
            (handle, res)
        })
        .await;
        match write_res {
            Ok((returned, Ok(()))) => {
                handle = returned;
            }
            Ok((_, Err(FileTransferError::TooLarge { .. }))) => {
                return json_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "file_too_large",
                    "Uploaded file exceeds maximum allowed size",
                );
            }
            Ok((_, Err(FileTransferError::Forbidden { code, message }))) => {
                return json_error(StatusCode::FORBIDDEN, code, &message);
            }
            Ok((_, Err(err))) => {
                return json_error(StatusCode::BAD_REQUEST, "upload_failed", &err.to_string());
            }
            Err(_) => {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "Upload write task failed",
                );
            }
        }
    }

    let store_finish = Arc::clone(&ctx.state.file_transfer);
    match tokio::task::spawn_blocking(move || handle.finish(store_finish.guard())).await {
        Ok(Ok(record)) => (StatusCode::OK, Json(record)).into_response(),
        Ok(Err(FileTransferError::Forbidden { code, message })) => {
            json_error(StatusCode::FORBIDDEN, code, &message)
        }
        Ok(Err(FileTransferError::TooLarge { .. })) => json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            "Uploaded file exceeds maximum allowed size",
        ),
        Ok(Err(err)) => json_error(StatusCode::BAD_REQUEST, "upload_failed", &err.to_string()),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Upload completion task failed",
        ),
    }
}

async fn ws_upgrade_handler(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed_with_scheme(
            origin,
            host,
            forwarded_proto,
            &ctx.config.allowed_origins,
        )
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin not allowed",
        );
    }

    let state = Arc::clone(&ctx.state);
    let timing = ctx.config.ws_timing;
    let shutdown = ctx.shutdown.clone();

    ws.max_message_size(timing.max_message_bytes)
        .max_frame_size(timing.max_message_bytes)
        .on_upgrade(move |socket| async move {
            handle_ws_connection(socket, state, timing, shutdown, AccessTransport::Direct).await;
        })
}

async fn network_tunnel_ws_upgrade_handler(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed_with_scheme(
            origin,
            host,
            forwarded_proto,
            &ctx.config.allowed_origins,
        )
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin not allowed",
        );
    }

    let service = Arc::clone(&ctx.state.network_tunnel);
    let max_msg = ctx.config.ws_timing.max_message_bytes;
    let shutdown = ctx.shutdown.clone();

    ws.max_message_size(max_msg)
        .max_frame_size(max_msg)
        .on_upgrade(move |socket| async move {
            handle_tunnel_ws_connection(socket, service, shutdown).await;
        })
}

async fn healthz_handler(State(ctx): State<AppContext>) -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "serverId": ctx.config.server_id,
        "pid": ctx.config.worker_pid,
    }))
}

async fn step5_bearer_cors_static_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let path = req.uri().path().to_owned();
    let headers = req.headers().clone();
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    let origin = headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    // Check Bearer authentication when configured.
    if let Some(expected) = ctx.config.bearer_token.as_deref() {
        let valid = extract_bearer_token(&headers)
            .is_some_and(|supplied| constant_time_eq(expected.as_bytes(), supplied.as_bytes()));
        if !valid {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Bearer token required",
            );
        }
    }

    let mut resp = if is_reserved_no_spa_path(&path) {
        json_error(StatusCode::NOT_FOUND, "not_found", "Endpoint not found")
    } else if let Some(static_dir) = &ctx.config.static_dir {
        serve_static_or_spa(static_dir.clone(), path).await
    } else {
        serve_embedded_or_spa(&path)
    };

    if let Some(orig) = origin
        && is_origin_allowed_with_scheme(&orig, host, forwarded_proto, &ctx.config.allowed_origins)
        && let Ok(val) = HeaderValue::from_str(&orig)
    {
        resp.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, val);
        resp.headers_mut().insert(
            ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("authorization, content-type"),
        );
        resp.headers_mut().insert(
            ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
        );
    }

    resp
}

async fn serve_static_or_spa(static_dir: PathBuf, request_path: String) -> Response {
    let rel = request_path.trim_start_matches('/').to_owned();
    // Reject traversal components (raw or percent-encoded), absolute prefixes, backslashes,
    // and NUL bytes before touching the filesystem, while still allowing benign filenames like
    // `foo..bar.js`.
    if is_forbidden_static_rel_path(&rel) {
        return json_error(StatusCode::FORBIDDEN, "forbidden", "Invalid path");
    }

    let read_result = tokio::task::spawn_blocking(move || {
        let canon_dir = match std::fs::canonicalize(&static_dir) {
            Ok(p) => p,
            Err(_) => return Err((StatusCode::NOT_FOUND, "not_found", "Static asset not found")),
        };

        let candidate = if rel.is_empty() {
            static_dir.join("index.html")
        } else {
            let joined = static_dir.join(&rel);
            if !joined.starts_with(&static_dir) {
                return Err((StatusCode::FORBIDDEN, "forbidden", "Invalid path"));
            }
            if joined.is_file() {
                joined
            } else {
                static_dir.join("index.html")
            }
        };

        // Canonicalize the resolved target so symlinks cannot escape static_dir.
        let canon_target = match std::fs::canonicalize(&candidate) {
            Ok(p) => p,
            Err(_) => return Err((StatusCode::NOT_FOUND, "not_found", "Static asset not found")),
        };
        if !canon_target.starts_with(&canon_dir) {
            return Err((StatusCode::FORBIDDEN, "forbidden", "Invalid path"));
        }

        match std::fs::read(&canon_target) {
            Ok(bytes) => Ok((canon_target, bytes)),
            Err(_) => Err((StatusCode::NOT_FOUND, "not_found", "Static asset not found")),
        }
    })
    .await;

    match read_result {
        Ok(Ok((canon_target, bytes))) => build_static_response(&canon_target, Body::from(bytes)),
        Ok(Err((status, code, msg))) => json_error(status, code, msg),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Failed to read static asset",
        ),
    }
}

pub(crate) fn guess_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn is_reserved_no_spa_path(path: &str) -> bool {
    RESERVED_NO_SPA_EXACT.contains(&path)
        || RESERVED_NO_SPA_PREFIXES.iter().any(|p| path.starts_with(p))
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

/// Vite-style hostname allowlist check protecting against DNS-rebinding attacks.
///
/// Always allows `localhost`, `*.localhost`, IPv4/IPv6 literals, plus configured exact or
/// leading-dot suffix patterns (e.g. `.example.com`).
pub fn is_hostname_allowed(host_header: Option<&str>, extra_hosts: &HashSet<String>) -> bool {
    let Some(hostname) = host_header.and_then(parse_hostname_from_host_header) else {
        return false;
    };
    if hostname == "localhost" || hostname.ends_with(".localhost") {
        return true;
    }
    if hostname.parse::<IpAddr>().is_ok() {
        return true;
    }
    for pattern in extra_hosts {
        let pat = pattern.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if let Some(base) = pat.strip_prefix('.') {
            if !base.is_empty() && (hostname == base || hostname.ends_with(&format!(".{base}"))) {
                return true;
            }
        } else if hostname == pat {
            return true;
        }
    }
    false
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_hostname_from_host_header(raw: &str) -> Option<String> {
    parse_host_and_port(raw, 80).map(|(host, _)| host)
}

fn parse_host_and_port(raw: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = rest[..end].trim().to_ascii_lowercase();
        let after = &rest[end + 1..];
        let port = if let Some(port_str) = after.strip_prefix(':') {
            port_str.trim().parse::<u16>().ok()?
        } else if after.is_empty() {
            default_port
        } else {
            return None;
        };
        return Some((host, port));
    }
    match trimmed.split_once(':') {
        Some((host, port_str)) => {
            let host = host.trim().to_ascii_lowercase();
            let port = port_str.trim().parse::<u16>().ok()?;
            if host.is_empty() {
                None
            } else {
                Some((host, port))
            }
        }
        None => Some((trimmed.to_ascii_lowercase(), default_port)),
    }
}

/// Validates browser `Origin` headers against configured allowlist entries or exact
/// `(scheme, host, port)` match with the request `Host` header (defaulting ports to `80`/`443`).
pub fn is_origin_allowed_with_scheme(
    origin: &str,
    host_header: Option<&str>,
    forwarded_proto: Option<&str>,
    allowed: &HashSet<String>,
) -> bool {
    let trimmed = origin.trim();
    if allowed.iter().any(|a| a.eq_ignore_ascii_case(trimmed)) {
        return true;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    let origin_scheme = parsed.scheme().to_ascii_lowercase();
    if origin_scheme != "http" && origin_scheme != "https" {
        return false;
    }
    let Some(origin_host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    let Some(origin_port) = parsed.port_or_known_default() else {
        return false;
    };

    let req_scheme = forwarded_proto
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| s.eq_ignore_ascii_case("https"))
        .map(|_| "https")
        .unwrap_or("http");
    let default_port = if req_scheme == "https" { 443 } else { 80 };

    let Some((req_host, req_port)) = host_header.and_then(|h| parse_host_and_port(h, default_port))
    else {
        return false;
    };

    // Strip brackets from URL::host_str() for IPv6 comparisons (url returns "[::1]").
    let origin_host_norm = origin_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&origin_host);

    origin_scheme == req_scheme && origin_host_norm == req_host && origin_port == req_port
}

#[cfg(test)]
fn is_origin_allowed(origin: &str, host_header: Option<&str>, allowed: &HashSet<String>) -> bool {
    is_origin_allowed_with_scheme(origin, host_header, None, allowed)
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": code,
            "message": message,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_compares_bytes_accurately() {
        assert!(constant_time_eq(b"secret-tok", b"secret-tok"));
        assert!(!constant_time_eq(b"secret-tok", b"secret-toX"));
        assert!(!constant_time_eq(b"short", b"longer-value"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn origin_check_enforces_scheme_host_and_port_match() {
        let mut allowed = HashSet::new();
        allowed.insert("https://trusted.example".to_owned());

        // Exact same origin allowed.
        assert!(is_origin_allowed(
            "http://127.0.0.1:8080",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Cross-port rejected.
        assert!(!is_origin_allowed(
            "http://127.0.0.1:9999",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Cross-scheme rejected.
        assert!(!is_origin_allowed(
            "https://127.0.0.1:8080",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Forwarded HTTPS matches https origin and default port 443.
        assert!(is_origin_allowed_with_scheme(
            "https://127.0.0.1",
            Some("127.0.0.1"),
            Some("https"),
            &allowed
        ));
        assert!(is_origin_allowed_with_scheme(
            "https://127.0.0.1:443",
            Some("127.0.0.1"),
            Some("https"),
            &allowed
        ));
        // Default HTTP port 80 matches omitted port.
        assert!(is_origin_allowed(
            "http://localhost:80",
            Some("localhost"),
            &allowed
        ));
        // IPv6 host + port match and cross-port reject.
        assert!(is_origin_allowed(
            "http://[::1]:6789",
            Some("[::1]:6789"),
            &allowed
        ));
        assert!(!is_origin_allowed(
            "http://[::1]:9999",
            Some("[::1]:6789"),
            &allowed
        ));
        // Configured allowlist origin allowed regardless of Host header.
        assert!(is_origin_allowed(
            "https://trusted.example",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Malformed origin rejected.
        assert!(!is_origin_allowed(
            "not-a-url",
            Some("127.0.0.1:8080"),
            &allowed
        ));
    }

    #[tokio::test]
    async fn daemon_init_hydrates_agent_archive_sync_from_database() {
        use crate::access::{DaemonKeyPair, NoopSignInPluginHook};
        use crate::agent_manager::CreateAgentInput;
        use crate::mock_providers::{MOCK_PROVIDER_ID, MockProviderClient};
        use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};

        let home = tempfile::tempdir().expect("tempdir");
        let db_path = home.path().join("lyrel.db");

        let archived_id = {
            let db = Arc::new(DaemonDatabase::open(&db_path).expect("open db"));
            let keypair = DaemonKeyPair::load_or_generate(home.path()).expect("keypair");
            let access = Arc::new(AccessService::new(
                Arc::clone(&db),
                home.path().to_path_buf(),
                "srv_archive_init_test".to_owned(),
                keypair,
                Arc::new(PasswordAttemptLimiter::new(
                    PasswordAttemptLimiterConfig::default(),
                )),
                Arc::new(NoopSignInPluginHook),
            ));
            let state1 = SharedDaemonState::initialize_with_providers(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
                vec![Arc::new(MockProviderClient::new())],
            )
            .expect("init state1");

            let archived_agent = state1
                .agents
                .create_agent(CreateAgentInput {
                    id: Some("agt_archived_startup".to_owned()),
                    provider: MOCK_PROVIDER_ID.to_owned(),
                    cwd: home.path().display().to_string(),
                    workspace_id: None,
                    title: Some("Archived Startup Agent".to_owned()),
                    model: None,
                    mode: None,
                    thinking: None,
                    provider_options: Default::default(),
                    tool_policy: Default::default(),
                    internal: false,
                    background: false,
                    parent_agent_id: None,
                })
                .await
                .expect("create archived_agent");

            let _active_agent = state1
                .agents
                .create_agent(CreateAgentInput {
                    id: Some("agt_active_startup".to_owned()),
                    provider: MOCK_PROVIDER_ID.to_owned(),
                    cwd: home.path().display().to_string(),
                    workspace_id: None,
                    title: Some("Active Startup Agent".to_owned()),
                    model: None,
                    mode: None,
                    thinking: None,
                    provider_options: Default::default(),
                    tool_policy: Default::default(),
                    internal: false,
                    background: false,
                    parent_agent_id: None,
                })
                .await
                .expect("create active_agent");

            state1
                .agents
                .archive_agent(&archived_agent.id)
                .await
                .expect("archive agent");
            archived_agent.id
        };

        // Re-initialize daemon state from the same persisted SQLite database.
        let db2 = Arc::new(DaemonDatabase::open(&db_path).expect("reopen db"));
        let keypair2 = DaemonKeyPair::load_or_generate(home.path()).expect("keypair2");
        let access2 = Arc::new(AccessService::new(
            Arc::clone(&db2),
            home.path().to_path_buf(),
            "srv_archive_init_test".to_owned(),
            keypair2,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state2 = SharedDaemonState::initialize_with_providers(
            db2,
            access2,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
            vec![Arc::new(MockProviderClient::new())],
        )
        .expect("init state2");

        let payload = state2
            .agent_archive_sync
            .lock()
            .expect("lock agent_archive_sync")
            .sync_response("req_archive_init".to_owned(), None, None);
        let snapshot = payload.snapshot.expect("snapshot payload");
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(
            snapshot.items[0].value.get("id").and_then(|v| v.as_str()),
            Some(archived_id.as_str())
        );
        assert!(
            snapshot.items[0]
                .value
                .get("archivedAt")
                .and_then(|v| v.as_str())
                .is_some()
        );
    }

    #[test]
    fn broadcast_checkout_status_update_emits_expected_wire_payload() {
        use crate::access::{DaemonKeyPair, NoopSignInPluginHook};
        use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};

        let home = tempfile::tempdir().expect("temp home");
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).expect("open db"));
        let kp = DaemonKeyPair::load_or_generate(home.path()).expect("kp");
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_checkout_test".to_owned(),
            kp,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("init state");
        let mut rx = state.subscribe_checkout_status();
        state.broadcast_checkout_status_update(
            "ws_1",
            "C:/repo",
            42,
            json!({ "branch": "main", "isDirty": true }),
        );
        let payload = rx.try_recv().expect("checkout status payload");
        assert_eq!(payload["workspaceId"], "ws_1");
        assert_eq!(payload["cwd"], "C:/repo");
        assert_eq!(payload["revision"], 42);
        assert_eq!(payload["branch"], "main");
        assert_eq!(payload["isDirty"], true);
    }
}
