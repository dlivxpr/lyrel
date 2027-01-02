//! Daemon composition root: full service initialization, plugin hook wiring, and background
//! loop startup.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lyrel_protocol::invite_links::DirectEndpoint;
use lyrel_protocol::session::sync::{ARCHIVE_HEAD_LIMIT, AgentQueueMeta};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::access::{AccessService, ActiveSessionRegistry};
use crate::agent_queue::AgentMessageQueueStore;
use crate::agent_subscriptions::AgentSubscriptionStore;
use crate::agents::{AgentManager, AgentManagerConfig};
use crate::auto_archive::AutoArchiveCoordinator;
use crate::browser_tools::{AgentBrowserContext, BrowserHostRegistry};
use crate::connected_hosts::{ConnectedHostsConfig, ConnectedHostsService};
use crate::context::{SharedDaemonState, StartupStateError};
use crate::daemon_config::DaemonConfigStore;
use crate::database::DaemonDatabase;
use crate::diff_service::{DiffService, DiffServiceConfig};
use crate::directory_sync::{DirectorySyncService, SyncCollectionService};
use crate::directory_watch::DirectoryWatchManager;
use crate::file_guard::DaemonStateGuard;
use crate::file_observer::{FileObserverConfig, FileObserverService};
use crate::file_transfer::FileTransferStore;
use crate::forge::ForgeRegistry;
use crate::fs_service::FsFileSubscriptionManager;
use crate::git_root_watcher::{
    DEFAULT_CHECKOUT_STATUS_DEBOUNCE, GitRootWatcherConfig, GitRootWatcherManager,
    WorkspaceCheckoutWatcher, spawn_debounced_checkout_status_forwarder,
};
use crate::heartbeat::HeartbeatStore;
use crate::hub_controller::HubExecutionRegistry;
use crate::hub_controller::{
    DirectHubRemote, HubCliAuthStore, HubControllerOptions, HubRelationshipController,
    HubRetryPolicy, daemon_public_key_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_server::McpServerService;
use crate::mcp_tools::{LiveToolCatalogDeps, LyrelToolCatalog, build_live_tool_catalog};
use crate::mock_providers::default_mock_providers;
use crate::network_tunnel::{NetworkTunnelConfig, NetworkTunnelService};
use crate::notifications::NotificationService;
use crate::owned_subscriptions::SessionDelivery;
use crate::paths::provider_snapshots_cache_path;
use crate::plugins::{PluginRuntimeConfig, PluginRuntimeService};
use crate::projects::ProjectRegistry;
use crate::provider_installation::ProviderInstallationService;
use crate::provider_instances::{
    ProviderInstanceAdapter, ProviderInstanceStore, custom_acp_config_from_record,
};
use crate::provider_snapshots::ProviderSnapshotManager;
use crate::providers::{ClaudeCodeProvider, CodexConfig, CodexProvider, build_custom_acp_provider};
use crate::receipts::{CreationReceiptStore, MessageReceiptStore};
use crate::revocation::RevocationBus;
use crate::schedules::{AgentManagerScheduleExecutor, ScheduleService};
use crate::speech::SpeechService;
use crate::terminal_service::{TerminalService, TerminalServiceConfig};
use crate::tunnels::TunnelManager;
use crate::usage::service::UsageService;
use crate::workflows_runtime::{WorkflowRuntime, WorkflowRuntimeConfig};
use crate::workspace_git_runtime::WorkspaceGitRuntimeStore;
use crate::workspace_labels::WorkspaceLabelStore;
use crate::workspace_scripts::{HealthMonitorConfig, WorkspaceScriptManager};
use crate::workspaces::WorkspaceRegistry;
use crate::ws_rpc::DaemonHubSessionHandler;

impl SharedDaemonState {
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
        providers: Vec<Arc<dyn crate::agents::ProviderClient>>,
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
        providers: Vec<Arc<dyn crate::agents::ProviderClient>>,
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
        let usage = if crate::agents::is_isolated_test_mode() {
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

/// Starts all enabled `required: true` plugins and releases `Schedules::PluginsReadyGate`
/// BEFORE accepting client traffic. Any required plugin failure fails closed.
pub(crate) async fn startup_required_plugins_and_gate(state: &SharedDaemonState) -> io::Result<()> {
    state
        .plugins
        .startup_plugins_and_release_gate(&state.schedules)
        .await
        .map_err(|err| io::Error::other(err.to_string()))
}

/// Wires listener-dependent URLs, pre-archive cleanup, background watchers/schedulers,
/// and fail-closed required-plugin fatal shutdown monitoring for a bound daemon listener.
pub(crate) fn wire_and_start_background_loops(
    state: &Arc<SharedDaemonState>,
    local_addr: SocketAddr,
    shutdown: &CancellationToken,
) {
    let missing_required = state.plugins.enabled_required_not_running();
    if !missing_required.is_empty() {
        crate::supervisor::append_daemon_log(
            &state.lyrel_home,
            "warn",
            "DaemonHttpServer::from_listener invoked before required plugins started; PluginsReadyGate remains gated",
            json!({ "plugins": missing_required }),
        );
    }
    let weak_state = Arc::downgrade(state);
    state
        .tool_catalog
        .set_pre_archive_cleanup(Arc::new(move |ws_id| {
            let weak_state = std::sync::Weak::clone(&weak_state);
            Box::pin(async move {
                if let Some(st) = weak_state.upgrade() {
                    crate::ws_rpc::cleanup_workspace_handles_before_archive(&st, &ws_id).await;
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
    state
        .notifications
        .start_background_forwarders(Arc::clone(state), shutdown.clone());
    drop(spawn_debounced_checkout_status_forwarder(
        Arc::clone(state),
        DEFAULT_CHECKOUT_STATUS_DEBOUNCE,
        shutdown.clone(),
    ));
    state.mcp_server.start_on_addr(local_addr);
    // If a running `required: true` plugin exits unexpectedly, fail closed by cancelling
    // both `daemon_shutdown` and the HTTP server shutdown token.
    let mut fatal_rx = state.plugins.fatal_rx();
    let fatal_shutdown = shutdown.clone();
    let fatal_daemon_shutdown = state.daemon_shutdown.clone();
    tokio::spawn(async move {
        while fatal_rx.borrow_and_update().is_none() {
            if fatal_rx.changed().await.is_err() {
                return;
            }
        }
        fatal_daemon_shutdown.cancel();
        fatal_shutdown.cancel();
    });
    state.workspace_scripts.ensure_monitors_started();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn daemon_init_hydrates_agent_archive_sync_from_database() {
        use crate::access::{DaemonKeyPair, NoopSignInPluginHook};
        use crate::agents::CreateAgentInput;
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
