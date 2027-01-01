//! Single-write-owner `HostRuntime` module and pure-capability `HostApi` (`LyrelApi`) class.
//!
//! Process-global state survives ~120ms TSX hot reloads so live Host connections,
//! `owned_subscriptions`, `ReplicaCache`, `SecureStore`, and reactive `Signal` views
//! remain intact across hot updates.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::audio_engine::PCM_FORMAT_MIME;
#[cfg(not(target_arch = "wasm32"))]
use crate::browser_profiles::BrowserProfileStore;
#[cfg(not(target_arch = "wasm32"))]
use crate::browser_proxy::{RemoteBrowserProxyPool, TunnelTicketSpec};
use crate::diff_assembler::{
    DiffSnapshotDto, DiffStreamEventDto, DirSubKey, DirSubscriptionMux, MuxAcquireOutcome,
    MuxReleaseOutcome, normalize_dir_key_cwd,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::error::connection_lost_error;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::keep_awake::shared_keep_awake;
use crate::plugin_bridge::PluginBridge;
#[cfg(not(target_arch = "wasm32"))]
use crate::plugin_bridge::PluginBridgeEvent;
use crate::plugin_bundle_cache::shared_plugin_bundle_cache;
use crate::qr_codec::{ParsedPairingLinkDto, parse_pairing_link_dto};
use crate::replica_cache::{CachedWorkspaceLabel, ReplicaCache};
use crate::secure_store::shared_secure_store;
use crate::slice2_dto::{
    ApplyAgentConfigInputDto, ArchiveInspectEntryDto, ArchiveWorkspaceResultDto,
    ArchivedWorkspaceSummaryDto, AttachWorktreeWorkspaceInputDto, AvailableProviderDto,
    BranchSuggestionsDto, CreateProviderInstanceInputDto, CreateWorktreeWorkspaceInputDto,
    DiscoveredWorktreeDto, ProjectConfigReadResultDto, ProjectConfigRevisionDto,
    ProjectConfigWriteResultDto, ProviderDiagnosticDto, ProviderInstallationInfoDto,
    ProviderInstanceDto, ProviderPreferencesDto, ProviderUpdateCheckResultDto,
    ProviderUpdateOutcomeDto, RecoveryInspectResultDto, SetProviderPreferencesInputDto,
    SwitchAgentProviderInputDto, UpdateProviderInstanceInputDto, ValidateBranchDto,
    parse_archive_inspect, parse_archive_workspace_result, parse_archived_workspaces,
    parse_available_providers, parse_branch_suggestions, parse_discovered_worktrees,
    parse_installation_info, parse_project_config_read, parse_project_config_write,
    parse_provider_diagnostic, parse_provider_instance_single, parse_provider_instances,
    parse_provider_preferences, parse_recovery_inspect, parse_update_check_result,
    parse_update_outcome, parse_validate_branch,
};
use crate::slice3_dto::{
    AgentAttentionEventDto, CheckoutStatusUpdateEventDto, CreateWorktreeFromForgeInputDto,
    DiffSubscribeInputDto, DiffSubscribeResultDto, DirectorySubscribeResultDto,
    DirectoryWatchUpdateEventDto, FileDownloadTokenDto, FileUploadResultDto, ForgeDefinitionDto,
    FsFileReadResultDto, FsFileSubscribeResultDto, FsFileWriteInputDto, FsFileWriteResultDto,
    FsListResultDto, LocalFileReadDto, TerminalAttentionEventDto, all_forge_definitions,
    open_native_path, parse_checkout_diff_snapshot, parse_directory_subscribe_result,
    parse_download_token, parse_fs_file_read, parse_fs_file_subscribe, parse_fs_file_write,
    parse_fs_list, read_local_file_bytes, reveal_native_path,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::slice3_dto::{
    parse_agent_attention_event, parse_checkout_status_update_event, parse_diff_subscribe_result,
    parse_directory_watch_update_event, parse_file_upload_result, parse_terminal_attention_event,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::slice4_dto::build_pair_and_connect_result;
use crate::slice4_dto::{
    AccessAccountDto, AccessAccountRevokeResultDto, AccessAccountUpdateInputDto,
    AccessAccountsListResultDto, AccessCredentialRevokeResultDto, AccessInvitationCreateInputDto,
    AccessInvitationCreateResultDto, AccessInvitationListResultDto,
    AccessInvitationRevokeResultDto, AccessPolicySetInputDto, AccessPolicySetResultDto,
    AccessSessionEvictInputDto, AccessSessionEvictResultDto, AccessSessionScopeInputDto,
    AccessSessionSetScopeResultDto, AccessStatusDto, ConnectedHostAddInputDto,
    ConnectedHostDirectoryDto, ConnectedHostRemoveResultDto, ConnectedHostSummaryDto,
    ConnectedHostUpdateInputDto, HubConnectInputDto, HubDisconnectResultDto,
    HubPermissionsUpdateInputDto, HubStatusDto, NetworkTunnelTicketDto, PairAndConnectResultDto,
    ProjectTriggersValidationDto, RelayConfigInputDto, RelayStatusDto,
    parse_access_account_revoke_response, parse_access_account_update_response,
    parse_access_accounts_list_response, parse_access_credential_revoke_response,
    parse_access_invitation_create_response, parse_access_invitation_list_response,
    parse_access_invitation_revoke_response, parse_access_policy_set_response,
    parse_access_session_evict_response, parse_access_session_set_scope_response,
    parse_access_status_response, parse_hosts_list_response, parse_hosts_single_response,
    parse_hub_disconnect_response, parse_hub_status_response, parse_network_tunnel_ticket_response,
    parse_relay_status_response, parse_triggers_validate_response,
};
use crate::slice5_dto::{
    DaemonClientsListResultDto, DaemonPasswordSetResultDto, DaemonStatusDto,
    DaemonUsageSettingDto, HostServerFeaturesDto, McpServerAccessSnapshotDto,
    McpServerApprovalCodeCreateResultDto, McpServerApprovalDecideInputDto,
    McpServerApprovalDecideResultDto, McpServerConfigureInputDto,
    McpServerCredentialRevokeResultDto, McpServerStatusDto, McpServerTokenCreateInputDto,
    McpServerTokenCreateResultDto, RestartServerResultDto, TailscaleSetResultDto,
    TunnelExposureCloseResultDto, TunnelExposureDto, TunnelExposureOpenInputDto,
    TunnelProviderInfoDto, UsageListReportsInputDto, UsageListReportsResultDto,
    build_mcp_server_approval_decide_request, build_mcp_server_configure_request,
    parse_daemon_clients_list, parse_daemon_password_set, parse_daemon_status,
    parse_daemon_usage_enabled, parse_mcp_server_access_snapshot,
    parse_mcp_server_approval_code_create_response, parse_mcp_server_approval_decide_response,
    parse_mcp_server_credential_revoke_response, parse_mcp_server_status,
    parse_mcp_server_token_create_response, parse_tailscale_set_response, parse_tunnel_exposure,
    parse_tunnel_exposure_close_response, parse_tunnel_exposures_list_response,
    parse_tunnel_providers_list_response,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::slice5_dto::{
    UsageStreamEventDto, parse_daemon_session_summary, parse_server_features,
    parse_usage_report_entry,
};
use crate::slice6_dto::{
    BrowserAutomationEventDto, BrowserHostRegistrationDto, BrowserProfileDto,
    BrowserProxyStatusDto, ScheduleActionResultDto, ScheduleCreateInputDto,
    ScheduleInspectResultDto, ScheduleListResultDto, ScheduleLogsResultDto, ScheduleUpdateInputDto,
    ScriptActionResultDto, ScriptOutputDto, ScriptOutputUpdateDto, ScriptStatusEntryDto,
    ScriptStatusUpdateDto, ScriptTunnelResultDto,
    WorkflowDefinitionDto, WorkflowGateResolveInputDto, WorkflowGateResolveResultDto,
    WorkflowRunSummaryDto, WorkflowTriggerInputDto, WorkflowTriggerResultDto,
    WorkflowYamlValidationDto, build_browser_host_register_request, build_schedule_create_request,
    build_schedule_update_request, build_workflow_gate_resolve_request,
    build_workflow_trigger_request, parse_browser_host_register_response,
    parse_schedule_action_response, parse_schedule_delete_response,
    parse_schedule_inspect_response, parse_schedule_list_response, parse_schedule_logs_response,
    parse_script_action_response, parse_script_list_response, parse_script_output_response,
    parse_script_tunnel_response,
    parse_workflow_definitions_list_response, parse_workflow_gate_resolve_response,
    parse_workflow_run_cancel_response, parse_workflow_run_inspect_response,
    parse_workflow_runs_list_response, parse_workflow_trigger_response,
    validate_browser_automation_response, validate_workflow_yaml_local,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::slice6_dto::{
    parse_browser_automation_execute_event, parse_script_output_update, parse_script_status_update,
    parse_workflow_run_update,
};
use crate::slice7_dto::{
    DictationChunkResultDto, DictationStartInputDto, DictationStateDto,
    LocalSpeechModelActionResultDto, LocalSpeechModelsListResultDto, SpeechConfigDto,
    SpeechConfigPatchInputDto, VoiceCapabilitiesDto, VoiceModeResultDto, VoiceSessionStateDto,
    VoiceSpeechEventDto, build_set_speech_config_request, parse_local_speech_model_action_response,
    parse_local_speech_models_list_response, parse_set_voice_mode_response,
    parse_speech_config_from_daemon_config,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::slice7_dto::{
    parse_voice_capabilities, parse_voice_speech_event, voice_runtime_event_kind,
};
use crate::slice8_dto::{
    AuthenticationAttemptUpdateDto, AuthenticationCancelResultDto,
    AuthenticationDisconnectResultDto, AuthenticationInputDto, AuthenticationInputResultDto,
    AuthenticationListSourcesResultDto, AuthenticationObserveAttemptResultDto,
    AuthenticationRevokeResultDto, AuthenticationSourceDto, AuthenticationSourcesUpdateDto,
    AuthenticationStartInputDto, AuthenticationStartResultDto, PluginActionResultDto,
    PluginCatalogGetResultDto, PluginDirectoryInspectResultDto, PluginDirectoryInstallInputDto,
    PluginListResultDto, PluginLogsGetResultDto, PluginNotificationDto, PluginRegistryGetResultDto,
    PluginRegistryListResultDto, PluginRemoveResultDto, PluginRpcClosedDto, PluginRpcEventDto,
    PluginRpcInvokeInputDto, PluginRpcInvokeResultDto, PluginRpcSubscribeResultDto,
    PluginSetRequiredResultDto, PluginSourceInstallInputDto, PluginSourceStatusResultDto,
    PluginSourceUpdateApplyInputDto, PluginSourceUpdateApplyResultDto,
    PluginSourceUpdatePreviewInputDto, PluginSourceUpdatePreviewResultDto,
    PluginSourceUpdateResultDto, PluginSummaryDto, build_plugin_catalog_request,
    decode_and_validate_plugin_binary, parse_auth_cancel_response, parse_auth_disconnect_response,
    parse_auth_input_response, parse_auth_list_sources_response,
    parse_auth_observe_attempt_response, parse_auth_revoke_response, parse_auth_start_response,
    parse_plugin_catalog_response, parse_plugin_directory_inspect_response,
    parse_plugin_directory_install_response, parse_plugin_disable_response,
    parse_plugin_enable_response, parse_plugin_json_input, parse_plugin_list_response,
    parse_plugin_logs_response, parse_plugin_registry_get_response,
    parse_plugin_registry_list_response, parse_plugin_reload_response,
    parse_plugin_remove_response, parse_plugin_rpc_invoke_response,
    parse_plugin_rpc_subscribe_response, parse_plugin_set_required_response,
    parse_plugin_source_install_response, parse_plugin_source_status_response,
    parse_plugin_source_update_apply_response, parse_plugin_source_update_preview_response,
    parse_plugin_source_update_response,
};
use crate::terminal_bridge::{
    CreateTerminalInputDto, TerminalActivityDto, TerminalInfoDto, TerminalProfileDto,
    TerminalResizeIntentKind, TerminalStreamEventDto, TerminalSubscribeResultDto,
    parse_capture_output, parse_terminal_activity, parse_terminal_list, parse_terminal_profiles,
    parse_terminal_single, parse_terminal_subscribe_result,
};
use crate::timeline_reducer::{
    COALESCE_DEFAULT_MS, PANE_FIND_LIMITATION_NOTE, PageMergeMode, PaneFindResultDto,
    TimelineBatchDto, TimelineReducerCore,
};
use crate::transport::{TransportKind, validate_transport_slot};
use crate::voice_bridge::VoiceBridge;

#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use crate::keepalive::ProbeOutcome;
#[cfg(not(target_arch = "wasm32"))]
use crate::ssh_tunnel::{
    SshBackoffConfig, SshTunnelHandle, SshTunnelSpec, start_ssh_tunnel_with_backoff,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::{
    ConnectionEvent, WsConnectionHandle, client_runtime, connect_direct_ws,
    connect_direct_ws_with_invite, connect_relay_ws, connect_routed_host,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::parse_connected_host_target;

/// Transport kind exposed to TSX (`HostRuntime` candidate dispatch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum HostTransportKind {
    /// Desktop private local owner IPC (UDS or Named Pipe).
    LocalIpc,
    /// Direct TCP/WebSocket endpoint (`ws://` or `wss://`).
    DirectWs,
    /// Noise `NK` protected Relay transport (`paseo-relay-e2ee/1`).
    Relay,
    /// Managed local SSH port-forwarding tunnel (`shell: false`, native targets only).
    SshTunnel,
    /// Single-hop routed Connected Host transport (`0x30` binary routing).
    ConnectedHost,
}

impl From<HostTransportKind> for TransportKind {
    fn from(value: HostTransportKind) -> Self {
        match value {
            HostTransportKind::LocalIpc => Self::LocalIpc,
            HostTransportKind::DirectWs => Self::DirectWs,
            HostTransportKind::Relay => Self::Relay,
            HostTransportKind::SshTunnel => Self::SshTunnel,
            HostTransportKind::ConnectedHost => Self::ConnectedHost,
        }
    }
}

impl From<TransportKind> for HostTransportKind {
    fn from(value: TransportKind) -> Self {
        match value {
            TransportKind::LocalIpc => Self::LocalIpc,
            TransportKind::DirectWs => Self::DirectWs,
            TransportKind::Relay => Self::Relay,
            TransportKind::SshTunnel => Self::SshTunnel,
            TransportKind::ConnectedHost => Self::ConnectedHost,
        }
    }
}

/// Connection lifecycle state for one configured Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum HostConnectionState {
    /// Not connected.
    Disconnected,
    /// Handshake in progress.
    Connecting,
    /// Admitted and live.
    Connected,
    /// Reconnecting after confirmed socket loss.
    Reconnecting,
    /// Last attempt failed or was rejected.
    Error,
}

/// Narrow read-only host summary projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HostSummaryDto {
    /// Stable client-side host identifier.
    pub host_id: String,
    /// Human-readable label shown in the shell.
    pub label: String,
    /// Target endpoint (`ws://host:port/ws` or local IPC path).
    pub url: String,
    /// Preferred candidate transport.
    pub transport: HostTransportKind,
    /// Current connection state.
    pub state: HostConnectionState,
    /// Authoritative daemon `serverId` once admitted.
    pub server_id: Option<String>,
    /// Remote daemon version string learned from `server_info.version` on admission.
    pub server_version: Option<String>,
    /// Most recent measured session-layer RTT ping latency in milliseconds.
    pub latency_ms: Option<u32>,
    /// Negotiated subscription ownership (`"modern"` or `"legacy"`).
    pub subscription_ownership: Option<String>,
    /// Last error string when `state == "error"`.
    pub last_error: Option<String>,
    /// Count of active `owned_subscriptions` tracked for automatic restore on reconnect.
    pub active_subscriptions: u32,
    /// Whether this host has a saved controlled password.
    pub has_saved_password: bool,
    /// Whether this client advertises `keeps_host_password: true`.
    pub keeps_host_password: bool,
    /// Negotiated Slice 5 capability flags learned from `server_info.features` on admission.
    pub server_features: Option<HostServerFeaturesDto>,
    /// Negotiated Slice 7 voice capabilities learned from `server_info.capabilities.voice`.
    pub voice_capabilities: Option<VoiceCapabilitiesDto>,
}

/// Reactive wrapper stored inside `nsh_core::global::<HostListSnapshot>()`.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
pub struct HostListSnapshot {
    /// Monotonic revision bumped on every host list state change.
    pub revision: u64,
    /// Current snapshot of all configured hosts.
    pub hosts: Vec<HostSummaryDto>,
}

/// Runtime lifecycle event pushed to `HostRuntime.onEvent` listeners.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RuntimeEventDto {
    /// Event kind (`"hostAdded"`, `"hostUpdated"`, `"hostRemoved"`, `"connected"`, `"disconnected"`, `"subscriptionsRestored"`, `"notification"`).
    pub kind: String,
    /// Affected host identifier.
    pub host_id: String,
    /// Optional detail string or JSON payload.
    pub detail: Option<String>,
}

/// Input DTO for adding a new host configuration.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AddHostInputDto {
    /// Optional explicit host ID (auto-generated if omitted).
    pub host_id: Option<String>,
    /// Human-readable display label.
    pub label: String,
    /// WebSocket URL (`ws://127.0.0.1:6789/ws`) or local owner IPC path.
    pub url: String,
    /// Preferred transport (`"directWs"` or `"localIpc"`).
    pub transport: Option<HostTransportKind>,
}

/// Patch DTO for updating an existing host configuration.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct UpdateHostInputDto {
    /// Updated display label.
    pub label: Option<String>,
    /// Updated endpoint URL or local IPC path.
    pub url: Option<String>,
    /// Updated transport kind.
    pub transport: Option<HostTransportKind>,
}

/// Outcome of removing a host via `HostRuntime.removeHost`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RemoveHostResultDto {
    /// Removed host ID.
    pub host_id: String,
    /// Whether online remote credential revocation completed before local key deletion.
    pub revoked_online: bool,
    /// Whether local cached data, keypair, and saved password were removed.
    pub removed_local: bool,
}

/// Outcome of a foreground-resume dual `5s` check for one host.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ResumeProbeResultDto {
    /// Evaluated host ID.
    pub host_id: String,
    /// Outcome (`"healthy"`, `"pending"`, `"discardedSuspend"`, `"reconnected"`, `"disconnected"`).
    pub outcome: String,
    /// Number of `owned_subscriptions` restored if reconnected.
    pub restored_subscriptions: u32,
}

/// Deterministic cross-Host merged workspace label DTO.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct MergedWorkspaceLabelDto {
    /// Deterministic key `"{hostId}:{name}"`.
    pub key: String,
    /// Owning host ID.
    pub host_id: String,
    /// Host-local label name.
    pub name: String,
    /// Host-local label color preserved independently per host.
    pub color: String,
}

/// Per-Host `ReplicaCache` usage metrics DTO.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CacheStatsDto {
    /// Current cached bytes for this host.
    pub used_bytes: usize,
    /// Soft cap bytes (`128 MiB` default).
    pub soft_cap_bytes: usize,
    /// Cached entity row count for this host.
    pub entity_count: usize,
    /// Cumulative LRU evictions for this host.
    pub evictions: u64,
}

type TimelineListenerEntry = (String, String, Callback<TimelineBatchDto>);
type TerminalListenerEntry = (String, String, Callback<TerminalStreamEventDto>);
type DiffListenerEntry = (String, String, Callback<DiffStreamEventDto>);
type BrowserAutomationListenerEntry = (String, Callback<BrowserAutomationEventDto>);
type ScriptStatusListenerEntry = (String, String, Callback<ScriptStatusUpdateDto>);
type ScriptOutputListenerEntry = (String, String, Callback<ScriptOutputUpdateDto>);
type WorkflowRunListenerEntry = (String, Callback<WorkflowRunSummaryDto>);
type VoiceSpeechListenerEntry = (String, Callback<VoiceSpeechEventDto>);
type PluginRpcEventListenerEntry = (String, Callback<PluginRpcEventDto>);
type PluginRpcClosedListenerEntry = (String, Callback<PluginRpcClosedDto>);
type PluginNotificationListenerEntry = (String, Callback<PluginNotificationDto>);
type AuthSourcesUpdateListenerEntry = (String, Callback<AuthenticationSourcesUpdateDto>);
type AuthAttemptUpdateListenerEntry = (String, Callback<AuthenticationAttemptUpdateDto>);
type CheckoutStatusUpdateListenerEntry = Callback<CheckoutStatusUpdateEventDto>;
type DirectoryUpdateListenerEntry = Callback<DirectoryWatchUpdateEventDto>;
type AgentAttentionListenerEntry = Callback<AgentAttentionEventDto>;
type TerminalAttentionListenerEntry = Callback<TerminalAttentionEventDto>;

thread_local! {
    static ENGINE_EVENT_LISTENERS: RefCell<HashMap<u64, Callback<RuntimeEventDto>>> =
        RefCell::new(HashMap::new());
    static ENGINE_SUB_LISTENERS: RefCell<HashMap<u64, (String, Callback<Value>)>> =
        RefCell::new(HashMap::new());
    static ENGINE_TIMELINE_LISTENERS: RefCell<HashMap<u64, TimelineListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_TERMINAL_LISTENERS: RefCell<HashMap<u64, TerminalListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_DIFF_LISTENERS: RefCell<HashMap<u64, DiffListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_BROWSER_AUTOMATION_LISTENERS: RefCell<HashMap<u64, BrowserAutomationListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_SCRIPT_STATUS_LISTENERS: RefCell<HashMap<u64, ScriptStatusListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_SCRIPT_OUTPUT_LISTENERS: RefCell<HashMap<u64, ScriptOutputListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_WORKFLOW_RUN_LISTENERS: RefCell<HashMap<u64, WorkflowRunListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_VOICE_SPEECH_LISTENERS: RefCell<HashMap<u64, VoiceSpeechListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_PLUGIN_RPC_EVENT_LISTENERS: RefCell<HashMap<u64, PluginRpcEventListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_PLUGIN_RPC_CLOSED_LISTENERS: RefCell<HashMap<u64, PluginRpcClosedListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_PLUGIN_NOTIFICATION_LISTENERS: RefCell<HashMap<u64, PluginNotificationListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_AUTH_SOURCES_LISTENERS: RefCell<HashMap<u64, AuthSourcesUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_AUTH_ATTEMPT_LISTENERS: RefCell<HashMap<u64, AuthAttemptUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_CHECKOUT_STATUS_LISTENERS: RefCell<HashMap<u64, CheckoutStatusUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_DIRECTORY_UPDATE_LISTENERS: RefCell<HashMap<u64, DirectoryUpdateListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_AGENT_ATTENTION_LISTENERS: RefCell<HashMap<u64, AgentAttentionListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_TERMINAL_ATTENTION_LISTENERS: RefCell<HashMap<u64, TerminalAttentionListenerEntry>> =
        RefCell::new(HashMap::new());
    static ENGINE_PUMP_STARTED: RefCell<bool> = const { RefCell::new(false) };
    static ENGINE_MAILBOX_ID: RefCell<Option<u64>> = const { RefCell::new(None) };
    #[cfg(target_arch = "wasm32")]
    static ENGINE_START_MS: RefCell<u64> = const { RefCell::new(0) };
}

fn current_thread_mailbox_id() -> u64 {
    ENGINE_MAILBOX_ID.with(|cell| {
        if let Some(id) = *cell.borrow() {
            return id;
        }
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        core()
            .mailboxes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id)
            .or_default();
        *cell.borrow_mut() = Some(id);
        id
    })
}

fn enqueue_dispatch_all(item: PendingEngineDispatch) {
    let mut mailboxes = core().mailboxes.lock().unwrap_or_else(|e| e.into_inner());
    for q in mailboxes.values_mut() {
        q.push_back(item.clone());
    }
}

#[derive(Clone)]
enum PendingEngineDispatch {
    RuntimeEvent(RuntimeEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    SubscriptionNotification {
        host_id: String,
        payload: Value,
    },
    #[cfg(not(target_arch = "wasm32"))]
    TerminalStream(TerminalStreamEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    DiffStream(DiffStreamEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    BrowserAutomationRequest(BrowserAutomationEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    ScriptStatusUpdate(ScriptStatusUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    ScriptOutputUpdate(ScriptOutputUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    WorkflowRunUpdate {
        host_id: String,
        run: WorkflowRunSummaryDto,
    },
    #[cfg(not(target_arch = "wasm32"))]
    VoiceSpeechEvent(VoiceSpeechEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    PluginRpcEvent(PluginRpcEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    PluginRpcClosed(PluginRpcClosedDto),
    #[cfg(not(target_arch = "wasm32"))]
    PluginNotification(PluginNotificationDto),
    #[cfg(not(target_arch = "wasm32"))]
    AuthSourcesUpdate(AuthenticationSourcesUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    AuthAttemptUpdate(AuthenticationAttemptUpdateDto),
    #[cfg(not(target_arch = "wasm32"))]
    CheckoutStatusUpdate(CheckoutStatusUpdateEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    DirectoryUpdate(DirectoryWatchUpdateEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    AgentAttention(AgentAttentionEventDto),
    #[cfg(not(target_arch = "wasm32"))]
    TerminalAttention(TerminalAttentionEventDto),
    SnapshotDirty,
}

fn engine_now_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        ENGINE_START_MS.with(|m| {
            let mut v = m.borrow_mut();
            *v = v.saturating_add(16);
            *v
        })
    }
}

fn try_start_engine_pump_if_needed() {
    let should_start = ENGINE_PUMP_STARTED.with(|flag| !*flag.borrow());
    if should_start {
        ensure_engine_pump();
    }
}

/// Ensures the background pump is running when called from a `#[module]` method with `cx: &mut ModuleCx`.
fn ensure_engine_pump() {
    let _ = current_thread_mailbox_id();
    let already_running = ENGINE_PUMP_STARTED.with(|flag| {
        let mut started = flag.borrow_mut();
        if *started {
            true
        } else {
            *started = true;
            false
        }
    });
    if already_running {
        return;
    }
    spawn(async {
        loop {
            drain_pending_engine_dispatches();
            timer(std::time::Duration::from_millis(8)).await;
        }
    });
}

fn maybe_prune_thread_mailbox() {
    let all_empty = ENGINE_EVENT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_SUB_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_TIMELINE_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_TERMINAL_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_DIFF_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_SCRIPT_STATUS_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_WORKFLOW_RUN_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_VOICE_SPEECH_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_PLUGIN_NOTIFICATION_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_AUTH_SOURCES_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_AUTH_ATTEMPT_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_CHECKOUT_STATUS_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_AGENT_ATTENTION_LISTENERS.with(|m| m.borrow().is_empty())
        && ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|m| m.borrow().is_empty());
    if !all_empty {
        return;
    }
    ENGINE_MAILBOX_ID.with(|cell| {
        if let Some(id) = cell.borrow_mut().take() {
            core()
                .mailboxes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
    });
}

fn merge_payload_preserving_reserved(msg: &mut Value, payload: Value, reserved: &[&str]) {
    if let Value::Object(map) = payload
        && let Some(obj) = msg.as_object_mut()
    {
        for (k, v) in map {
            if !reserved.contains(&k.as_str()) {
                obj.insert(k, v);
            }
        }
    }
}

fn drain_pending_engine_dispatches() {
    let now_ms = engine_now_ms();
    let maybe_mailbox_id = ENGINE_MAILBOX_ID.with(|cell| *cell.borrow());
    let items: Vec<PendingEngineDispatch> = if let Some(mailbox_id) = maybe_mailbox_id {
        let mut mailboxes = core().mailboxes.lock().unwrap_or_else(|e| e.into_inner());
        mailboxes
            .get_mut(&mailbox_id)
            .map(|q| q.drain(..).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut snapshot_dirty = false;
    for item in items {
        match item {
            PendingEngineDispatch::RuntimeEvent(evt) => {
                ENGINE_EVENT_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(evt.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::SubscriptionNotification { host_id, payload } => {
                ENGINE_SUB_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &host_id {
                            cb.post(payload.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::TerminalStream(ev) => {
                ENGINE_TERMINAL_LISTENERS.with(|map| {
                    for (sub_host, sub_term, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id
                            && (sub_term == "*" || sub_term == &ev.terminal_id)
                        {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::DiffStream(ev) => {
                let ev_cwd_norm = normalize_dir_key_cwd(&ev.cwd);
                ENGINE_DIFF_LISTENERS.with(|map| {
                    for (sub_host, sub_cwd, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id && (sub_cwd == "*" || sub_cwd == &ev_cwd_norm) {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::BrowserAutomationRequest(ev) => {
                ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::ScriptStatusUpdate(ev) => {
                ENGINE_SCRIPT_STATUS_LISTENERS.with(|map| {
                    for (sub_host, sub_ws, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id && (sub_ws == "*" || sub_ws == &ev.workspace_id)
                        {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::ScriptOutputUpdate(ev) => {
                ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|map| {
                    for (sub_host, sub_ws, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id && (sub_ws == "*" || sub_ws == &ev.workspace_id)
                        {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::WorkflowRunUpdate { host_id, run } => {
                ENGINE_WORKFLOW_RUN_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &host_id {
                            cb.post(run.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::VoiceSpeechEvent(ev) => {
                ENGINE_VOICE_SPEECH_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::PluginRpcEvent(ev) => {
                ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::PluginRpcClosed(ev) => {
                ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::PluginNotification(ev) => {
                ENGINE_PLUGIN_NOTIFICATION_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::AuthSourcesUpdate(ev) => {
                ENGINE_AUTH_SOURCES_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::AuthAttemptUpdate(ev) => {
                ENGINE_AUTH_ATTEMPT_LISTENERS.with(|map| {
                    for (sub_host, cb) in map.borrow().values() {
                        if sub_host == &ev.host_id {
                            cb.post(ev.clone());
                        }
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::CheckoutStatusUpdate(ev) => {
                ENGINE_CHECKOUT_STATUS_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::DirectoryUpdate(ev) => {
                ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::AgentAttention(ev) => {
                ENGINE_AGENT_ATTENTION_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            PendingEngineDispatch::TerminalAttention(ev) => {
                ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|map| {
                    for cb in map.borrow().values() {
                        cb.post(ev.clone());
                    }
                });
            }
            PendingEngineDispatch::SnapshotDirty => {
                snapshot_dirty = true;
            }
        }
    }

    // Emit at most one coalesced TimelineBatchDto per (host_id, agent_id) whose 16-32ms window elapsed.
    let due_batches: Vec<(String, String, TimelineBatchDto)> = {
        let mut reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for ((host_id, agent_id), reducer) in reducers.iter_mut() {
            if let Some(batch) = reducer.flush_if_due(now_ms) {
                out.push((host_id.clone(), agent_id.clone(), batch));
            }
        }
        out
    };
    if !due_batches.is_empty() {
        ENGINE_TIMELINE_LISTENERS.with(|map| {
            let borrowed = map.borrow();
            for (host_id, agent_id, batch) in due_batches {
                for (sub_host, sub_agent, cb) in borrowed.values() {
                    if sub_host == &host_id && sub_agent == &agent_id {
                        cb.post(batch.clone());
                    }
                }
            }
        });
    }

    if snapshot_dirty {
        global::<HostListSnapshot>().set(core().snapshot());
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct OwnedSubscriptionRecord {
    sub_key: u64,
    kind: String, // "directory" | "timeline"
    target: String,
    #[allow(dead_code)]
    server_subscription_id: Option<String>,
}

struct HostEntry {
    summary: HostSummaryDto,
    #[cfg(not(target_arch = "wasm32"))]
    conn: Option<WsConnectionHandle>,
    #[cfg(not(target_arch = "wasm32"))]
    ssh_tunnel: Option<SshTunnelHandle>,
    #[cfg(not(target_arch = "wasm32"))]
    conn_gen: u64,
    #[cfg(not(target_arch = "wasm32"))]
    wants_connection: bool,
    usage_reports_subscribed: bool,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    usage_events_sub_id: Option<String>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    browser_host_sub_id: Option<String>,
    subscriptions: BTreeMap<u64, OwnedSubscriptionRecord>,
}

struct RuntimeCore {
    hosts: Mutex<BTreeMap<String, HostEntry>>,
    mailboxes: Mutex<HashMap<u64, VecDeque<PendingEngineDispatch>>>,
    timeline_reducers: Mutex<HashMap<(String, String), TimelineReducerCore>>,
    timeline_reducer_refs: Mutex<HashMap<(String, String), usize>>,
    diff_mux: Mutex<DirSubscriptionMux>,
    fs_mux: Mutex<DirSubscriptionMux>,
    voice: VoiceBridge,
    plugins: PluginBridge,
    #[cfg(not(target_arch = "wasm32"))]
    browser_profiles: Mutex<Option<(PathBuf, Arc<BrowserProfileStore>)>>,
    #[cfg(not(target_arch = "wasm32"))]
    browser_proxy_pool: RemoteBrowserProxyPool,
    next_id: AtomicU64,
    revision: AtomicU64,
    _pump_guard: AtomicBool,
    #[cfg(not(target_arch = "wasm32"))]
    cache_slot: Mutex<Option<(Option<PathBuf>, Arc<ReplicaCache>)>>,
    #[cfg(not(target_arch = "wasm32"))]
    loaded_hosts_dir: Mutex<Option<PathBuf>>,
    #[cfg(target_arch = "wasm32")]
    cache: Arc<ReplicaCache>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedClientHostRecord {
    host_id: String,
    label: String,
    url: String,
    transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_id: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedClientHostsFile {
    version: u32,
    hosts: Vec<PersistedClientHostRecord>,
}

#[cfg(not(target_arch = "wasm32"))]
fn transport_to_persisted_str(transport: HostTransportKind) -> &'static str {
    match transport {
        HostTransportKind::LocalIpc => "localIpc",
        HostTransportKind::DirectWs => "directWs",
        HostTransportKind::Relay => "relay",
        HostTransportKind::SshTunnel => "sshTunnel",
        HostTransportKind::ConnectedHost => "connectedHost",
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn persisted_str_to_transport(raw: &str) -> HostTransportKind {
    match raw {
        "localIpc" => HostTransportKind::LocalIpc,
        "relay" => HostTransportKind::Relay,
        "sshTunnel" => HostTransportKind::SshTunnel,
        "connectedHost" => HostTransportKind::ConnectedHost,
        _ => HostTransportKind::DirectWs,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn is_non_retryable_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    [
        "auth_rejected",
        "hello rejected",
        "password_required",
        "incorrect_password",
        "invite_required",
        "invite_expired",
        "invite_used",
        "invalid_invite",
        "device_revoked",
        "access_revoked",
        "daemon_pin_mismatch",
        "pin_mismatch",
        "4002",
        "4003",
        "1008",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

impl RuntimeCore {
    fn new() -> Self {
        Self {
            hosts: Mutex::new(BTreeMap::new()),
            mailboxes: Mutex::new(HashMap::new()),
            timeline_reducers: Mutex::new(HashMap::new()),
            timeline_reducer_refs: Mutex::new(HashMap::new()),
            diff_mux: Mutex::new(DirSubscriptionMux::new()),
            fs_mux: Mutex::new(DirSubscriptionMux::new()),
            voice: VoiceBridge::with_shared_keep_awake(shared_keep_awake()),
            plugins: PluginBridge::new(),
            #[cfg(not(target_arch = "wasm32"))]
            browser_profiles: Mutex::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            browser_proxy_pool: RemoteBrowserProxyPool::new(),
            next_id: AtomicU64::new(1),
            revision: AtomicU64::new(1),
            _pump_guard: AtomicBool::new(false),
            #[cfg(not(target_arch = "wasm32"))]
            cache_slot: Mutex::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            loaded_hosts_dir: Mutex::new(None),
            #[cfg(target_arch = "wasm32")]
            cache: Arc::new(ReplicaCache::open_default()),
        }
    }

    fn ensure_persisted_hosts_loaded(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = nsh_core::data_dir() else {
                return;
            };
            {
                let mut loaded = self.loaded_hosts_dir.lock().unwrap_or_else(|e| e.into_inner());
                if loaded.as_ref() == Some(&dir) {
                    return;
                }
                *loaded = Some(dir.clone());
            }
            let path = dir.join("client_hosts.json");
            let Ok(raw) = std::fs::read_to_string(&path) else {
                return;
            };
            let Ok(parsed) = serde_json::from_str::<PersistedClientHostsFile>(&raw) else {
                return;
            };
            let store = shared_secure_store();
            let mut changed = false;
            {
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                for rec in parsed.hosts {
                    if rec.host_id.trim().is_empty() || guard.contains_key(&rec.host_id) {
                        continue;
                    }
                    let transport = persisted_str_to_transport(&rec.transport);
                    let host_id = rec.host_id.trim().to_owned();
                    let summary = HostSummaryDto {
                        host_id: host_id.clone(),
                        label: rec.label,
                        url: rec.url,
                        transport,
                        state: HostConnectionState::Disconnected,
                        server_id: rec.server_id,
                        server_version: None,
                        latency_ms: None,
                        subscription_ownership: None,
                        last_error: None,
                        active_subscriptions: 0,
                        has_saved_password: store.has_host_password(&host_id).unwrap_or(false),
                        keeps_host_password: store.keeps_host_password(),
                        server_features: None,
                        voice_capabilities: None,
                    };
                    guard.insert(
                        host_id,
                        HostEntry {
                            summary,
                            conn: None,
                            ssh_tunnel: None,
                            conn_gen: 0,
                            wants_connection: false,
                            usage_reports_subscribed: false,
                            usage_events_sub_id: None,
                            browser_host_sub_id: None,
                            subscriptions: BTreeMap::new(),
                        },
                    );
                    changed = true;
                }
            }
            if changed {
                self.publish_snapshot();
            }
        }
    }

    fn save_persisted_hosts(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = nsh_core::data_dir() else {
                return;
            };
            let records: Vec<PersistedClientHostRecord> = {
                let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .values()
                    .map(|entry| PersistedClientHostRecord {
                        host_id: entry.summary.host_id.clone(),
                        label: entry.summary.label.clone(),
                        url: entry.summary.url.clone(),
                        transport: transport_to_persisted_str(entry.summary.transport).to_owned(),
                        server_id: entry.summary.server_id.clone(),
                    })
                    .collect()
            };
            let payload = PersistedClientHostsFile {
                version: 1,
                hosts: records,
            };
            if let Ok(json) = serde_json::to_string_pretty(&payload) {
                let _ = std::fs::create_dir_all(&dir);
                let target = dir.join("client_hosts.json");
                let tmp = dir.join(format!("client_hosts.json.tmp.{}", std::process::id()));
                if std::fs::write(&tmp, json.as_bytes()).is_ok() {
                    let _ = std::fs::rename(&tmp, &target);
                }
            }
        }
    }

    fn replica_cache(&self) -> Arc<ReplicaCache> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.replica_cache_for_dir(nsh_core::data_dir().as_deref())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Arc::clone(&self.cache)
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn replica_cache_for_dir(&self, data_dir: Option<&Path>) -> Arc<ReplicaCache> {
        let mut guard = self.cache_slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, cache)) = guard.as_ref()
            && cached_dir.as_deref() == data_dir
        {
            return Arc::clone(cache);
        }
        let opened = Arc::new(ReplicaCache::open_for_data_dir(data_dir));
        *guard = Some((data_dir.map(Path::to_path_buf), Arc::clone(&opened)));
        opened
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn browser_profile_store(&self) -> Result<Arc<BrowserProfileStore>, String> {
        self.browser_profile_store_for_dir(nsh_core::data_dir().as_deref())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn browser_profile_store_for_dir(
        &self,
        data_dir: Option<&Path>,
    ) -> Result<Arc<BrowserProfileStore>, String> {
        let base_dir = data_dir
            .map(|d| d.join("browser-profiles"))
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-browser-profiles"));
        let mut guard = self
            .browser_profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, store)) = guard.as_ref()
            && cached_dir == &base_dir
        {
            return Ok(Arc::clone(store));
        }
        let opened = Arc::new(
            BrowserProfileStore::open(&base_dir)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))?,
        );
        *guard = Some((base_dir, Arc::clone(&opened)));
        Ok(opened)
    }

    fn close_browser_proxy_for_host(&self, host_id: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pool = self.browser_proxy_pool.clone();
            let hid = host_id.to_owned();
            client_runtime().spawn(async move {
                pool.close_host(&hid).await;
            });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = host_id;
    }

    fn clear_dir_muxes(&self, host_id: &str) {
        self.diff_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_host(host_id);
        self.fs_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_host(host_id);
    }

    fn server_id_for_host(&self, host_id: &str) -> String {
        self.hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
            .and_then(|e| e.summary.server_id.clone())
            .unwrap_or_else(|| host_id.to_owned())
    }

    fn snapshot(&self) -> HostListSnapshot {
        let hosts = self
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|e| {
                let mut s = e.summary.clone();
                s.active_subscriptions = e.subscriptions.len() as u32;
                s.has_saved_password = shared_secure_store()
                    .has_host_password(&s.host_id)
                    .unwrap_or(false);
                s
            })
            .collect();
        HostListSnapshot {
            revision: self.revision.load(Ordering::Acquire),
            hosts,
        }
    }

    fn publish_snapshot(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        enqueue_dispatch_all(PendingEngineDispatch::SnapshotDirty);
    }

    fn emit_event(&self, kind: &str, host_id: &str, detail: Option<String>) {
        let evt = RuntimeEventDto {
            kind: kind.to_owned(),
            host_id: host_id.to_owned(),
            detail,
        };
        enqueue_dispatch_all(PendingEngineDispatch::RuntimeEvent(evt));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn notify_subscribers(&self, host_id: &str, payload: Value) {
        // Ingest once into the single Rust-owned TimelineReducer (coalesced 16–32ms)
        // before fanning out raw notifications to per-engine-thread mailboxes.
        if let Some(agent_id) = payload
            .get("payload")
            .and_then(|p| p.get("agentId"))
            .and_then(Value::as_str)
        {
            let now_ms = engine_now_ms();
            let mut reducers = self
                .timeline_reducers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(reducer) = reducers.get_mut(&(host_id.to_owned(), agent_id.to_owned())) {
                reducer.ingest_notification(&payload, now_ms);
            }
        }
        enqueue_dispatch_all(PendingEngineDispatch::SubscriptionNotification {
            host_id: host_id.to_owned(),
            payload,
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_terminal_stream(&self, ev: TerminalStreamEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::TerminalStream(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_diff_stream(&self, ev: DiffStreamEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::DiffStream(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_browser_automation_request(&self, ev: BrowserAutomationEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::BrowserAutomationRequest(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_script_status_update(&self, ev: ScriptStatusUpdateDto) {
        enqueue_dispatch_all(PendingEngineDispatch::ScriptStatusUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_script_output_update(&self, ev: ScriptOutputUpdateDto) {
        enqueue_dispatch_all(PendingEngineDispatch::ScriptOutputUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_workflow_run_update(&self, host_id: &str, run: WorkflowRunSummaryDto) {
        enqueue_dispatch_all(PendingEngineDispatch::WorkflowRunUpdate {
            host_id: host_id.to_owned(),
            run,
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_voice_speech_event(&self, ev: VoiceSpeechEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::VoiceSpeechEvent(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_checkout_status_update(&self, ev: CheckoutStatusUpdateEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::CheckoutStatusUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_directory_update(&self, ev: DirectoryWatchUpdateEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::DirectoryUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_agent_attention(&self, ev: AgentAttentionEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::AgentAttention(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_terminal_attention(&self, ev: TerminalAttentionEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::TerminalAttention(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn emit_plugin_bridge_event(&self, host_id: &str, event: PluginBridgeEvent) {
        match event {
            PluginBridgeEvent::RpcEvent(ev) => {
                self.emit_event("pluginRpcEvent", host_id, serde_json::to_string(&ev).ok());
                enqueue_dispatch_all(PendingEngineDispatch::PluginRpcEvent(ev));
            }
            PluginBridgeEvent::RpcClosed(ev) => {
                self.emit_event("pluginRpcClosed", host_id, serde_json::to_string(&ev).ok());
                enqueue_dispatch_all(PendingEngineDispatch::PluginRpcClosed(ev));
            }
            PluginBridgeEvent::Notification(ev) => {
                self.emit_event(
                    "pluginNotification",
                    host_id,
                    serde_json::to_string(&ev).ok(),
                );
                enqueue_dispatch_all(PendingEngineDispatch::PluginNotification(ev));
            }
            PluginBridgeEvent::AuthSourcesUpdate(ev) => {
                self.emit_event(
                    "authenticationSourcesUpdate",
                    host_id,
                    serde_json::to_string(&ev).ok(),
                );
                enqueue_dispatch_all(PendingEngineDispatch::AuthSourcesUpdate(ev));
            }
            PluginBridgeEvent::AuthAttemptUpdate(ev) => {
                self.emit_event(
                    "authenticationAttemptUpdate",
                    host_id,
                    serde_json::to_string(&ev).ok(),
                );
                enqueue_dispatch_all(PendingEngineDispatch::AuthAttemptUpdate(ev));
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn get_conn(&self, host_id: &str) -> Result<WsConnectionHandle, String> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(host_id).ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            )
        })?;
        if let Some(conn) = &entry.conn {
            Ok(conn.clone())
        } else {
            let sid = entry.summary.server_id.as_deref().unwrap_or(host_id);
            Err(connection_lost_error(sid, None, "host is not connected"))
        }
    }
}

fn core() -> &'static Arc<RuntimeCore> {
    static CORE: OnceLock<Arc<RuntimeCore>> = OnceLock::new();
    CORE.get_or_init(|| Arc::new(RuntimeCore::new()))
}

#[cfg(not(target_arch = "wasm32"))]
async fn restore_owned_subscriptions(
    runtime: &Arc<RuntimeCore>,
    host_id: &str,
    conn: &WsConnectionHandle,
) -> u32 {
    let subs: Vec<(u64, String, String)> = {
        let guard = runtime.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(host_id) else {
            return 0;
        };
        entry
            .subscriptions
            .values()
            .map(|s| (s.sub_key, s.kind.clone(), s.target.clone()))
            .collect()
    };

    let mut restored = 0u32;
    let want_usage_reports = {
        runtime
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
            .is_some_and(|e| e.usage_reports_subscribed)
    };
    if want_usage_reports {
        let req = json!({
            "type": "session.events.set_subscription.request",
            "events": ["status.usage_report_changed"],
        });
        if let Ok(resp) = conn.send_rpc(req, true, Duration::from_secs(5)).await {
            let sub_id = resp
                .get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut guard = runtime.hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(host_id) {
                entry.usage_events_sub_id = sub_id;
            }
            restored += 1;
        }
    }
    for (sub_key, kind, target) in subs {
        let req = match kind.as_str() {
            "directory" => json!({
                "type": "session.events.set_subscription.request",
                "events": [],
            }),
            _ => json!({
                "type": "agent.timeline.set_subscription.request",
                "agentId": target,
            }),
        };
        if let Ok(resp) = conn.send_rpc(req, true, Duration::from_secs(5)).await {
            let server_sub_id = resp
                .get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut guard = runtime.hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(host_id)
                && let Some(sub) = entry.subscriptions.get_mut(&sub_key)
            {
                sub.server_subscription_id = server_sub_id;
            }
            restored += 1;
        }
    }
    if restored > 0 {
        runtime.emit_event("subscriptionsRestored", host_id, Some(restored.to_string()));
    }
    restored
}

/// Single-write-owner `HostRuntime` module exposed to TSX.
#[module]
pub struct HostRuntime;

#[module]
impl HostRuntime {
    /// Returns a tracked reactive `Accessor<HostListSnapshot>` surviving TSX hot reloads.
    pub fn hosts(cx: &mut ModuleCx) -> Signal<HostListSnapshot> {
        let _ = cx;
        core().ensure_persisted_hosts_loaded();
        try_start_engine_pump_if_needed();
        let sig = global::<HostListSnapshot>();
        sig.set(core().snapshot());
        sig
    }

    /// Registers a runtime lifecycle event listener and returns a `Stop` cleanup handle.
    pub fn on_event(#[args(event)] listener: Callback<RuntimeEventDto>, cx: &mut ModuleCx) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_EVENT_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_EVENT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `checkout_status_update` events across hosts.
    pub fn on_checkout_status_update(
        #[args(event)] listener: Callback<CheckoutStatusUpdateEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_CHECKOUT_STATUS_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_CHECKOUT_STATUS_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `lyrel.fs.directory.update` events across hosts.
    pub fn on_directory_update(
        #[args(event)] listener: Callback<DirectoryWatchUpdateEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `agent_attention_required` events across hosts.
    pub fn on_agent_attention_required(
        #[args(event)] listener: Callback<AgentAttentionEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_AGENT_ATTENTION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_AGENT_ATTENTION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `terminal_attention_required` events across hosts.
    pub fn on_terminal_attention_required(
        #[args(event)] listener: Callback<TerminalAttentionEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Returns a plain snapshot list of configured hosts.
    pub fn list_hosts() -> Vec<HostSummaryDto> {
        core().ensure_persisted_hosts_loaded();
        core().snapshot().hosts
    }

    /// Adds a new host configuration and updates the reactive `hosts()` signal.
    pub fn add_host(input: AddHostInputDto, cx: &mut ModuleCx) -> Result<HostSummaryDto, String> {
        let _ = cx;
        let transport = input.transport.unwrap_or(HostTransportKind::DirectWs);
        validate_transport_slot(transport.into())?;

        if input.label.trim().is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "host label must not be empty",
                false,
            ));
        }
        if input.url.trim().is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "host url must not be empty",
                false,
            ));
        }

        let host_id = match input.host_id {
            Some(id) if !id.trim().is_empty() => id.trim().to_owned(),
            _ => {
                let n = core().next_id.fetch_add(1, Ordering::Relaxed);
                format!("host_{n}")
            }
        };

        let summary = HostSummaryDto {
            host_id: host_id.clone(),
            label: input.label.trim().to_owned(),
            url: input.url.trim().to_owned(),
            transport,
            state: HostConnectionState::Disconnected,
            server_id: None,
            server_version: None,
            latency_ms: None,
            subscription_ownership: None,
            last_error: None,
            active_subscriptions: 0,
            has_saved_password: shared_secure_store()
                .has_host_password(&host_id)
                .unwrap_or(false),
            keeps_host_password: shared_secure_store().keeps_host_password(),
            server_features: None,
            voice_capabilities: None,
        };

        {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            if guard.contains_key(&host_id) {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("host '{host_id}' already exists"),
                    false,
                ));
            }
            guard.insert(
                host_id.clone(),
                HostEntry {
                    summary: summary.clone(),
                    #[cfg(not(target_arch = "wasm32"))]
                    conn: None,
                    #[cfg(not(target_arch = "wasm32"))]
                    ssh_tunnel: None,
                    #[cfg(not(target_arch = "wasm32"))]
                    conn_gen: 0,
                    #[cfg(not(target_arch = "wasm32"))]
                    wants_connection: false,
                    usage_reports_subscribed: false,
                    usage_events_sub_id: None,
                    browser_host_sub_id: None,
                    subscriptions: BTreeMap::new(),
                },
            );
        }
        core().save_persisted_hosts();
        core().publish_snapshot();
        core().emit_event("hostAdded", &host_id, None);
        drain_pending_engine_dispatches();
        Ok(summary)
    }

    /// Updates an existing host's label, endpoint URL, or transport kind.
    pub fn update_host(
        host_id: String,
        patch: UpdateHostInputDto,
        cx: &mut ModuleCx,
    ) -> Result<HostSummaryDto, String> {
        let _ = cx;
        if let Some(t) = patch.transport {
            validate_transport_slot(t.into())?;
        }
        let updated = {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            if let Some(label) = patch.label {
                entry.summary.label = label.trim().to_owned();
            }
            if let Some(url) = patch.url {
                entry.summary.url = url.trim().to_owned();
            }
            if let Some(transport) = patch.transport {
                entry.summary.transport = transport;
            }
            entry.summary.clone()
        };
        core().save_persisted_hosts();
        core().publish_snapshot();
        core().emit_event("hostUpdated", &host_id, None);
        drain_pending_engine_dispatches();
        Ok(updated)
    }

    /// Removes a host: attempts online remote revocation FIRST when connected, then deletes
    /// the local keypair, saved password, and cached replica rows.
    pub async fn remove_host(
        host_id: String,
        force_offline: Option<bool>,
    ) -> Result<RemoveHostResultDto, String> {
        let force = force_offline.unwrap_or(false);
        let rt = core();
        let cache = rt.replica_cache();
        let secure_store = shared_secure_store();

        #[cfg(not(target_arch = "wasm32"))]
        let maybe_conn = {
            let guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(&host_id).and_then(|e| e.conn.clone())
        };

        // Perform the async remote credential revocation RPC BEFORE entering the
        // synchronous `shared_secure_store().remove_host(...)` call (no nested `block_on`).
        let cred_id = secure_store.persisted_credential_id(&host_id)?;
        let precomputed_revoke: Result<(), String> = if let Some(cid) = cred_id {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if let Some(conn) = maybe_conn.as_ref() {
                    let c = conn.clone();
                    let join_res = client_runtime()
                        .spawn(async move {
                            c.send_rpc(
                                json!({
                                    "type": "access.credential.revoke.request",
                                    "credentialId": cid,
                                }),
                                false,
                                Duration::from_secs(5),
                            )
                            .await
                        })
                        .await;
                    match join_res {
                        Ok(Ok(_)) => Ok(()),
                        Ok(Err(err)) => Err(err),
                        Err(err) => Err(format!("revocation task join error: {err}")),
                    }
                } else {
                    Err("host is offline; cannot revoke credential remotely".to_owned())
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let _ = cid;
                Err("host is offline; cannot revoke credential remotely".to_owned())
            }
        } else {
            Ok(())
        };

        let revoked_online =
            secure_store.remove_host(&host_id, force, |_cred_id| precomputed_revoke)?;

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(conn) = maybe_conn {
            conn.close();
        }

        let removed_entry = rt
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&host_id);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(mut entry) = removed_entry
            && let Some(tunnel) = entry.ssh_tunnel.take()
        {
            client_runtime().spawn(tunnel.shutdown());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = removed_entry;
        rt.clear_dir_muxes(&host_id);
        rt.close_browser_proxy_for_host(&host_id);
        rt.voice.cleanup_on_disconnect(&host_id);
        let _ = cache.delete_host(&host_id);
        rt.save_persisted_hosts();
        rt.publish_snapshot();
        rt.emit_event("hostRemoved", &host_id, None);
        drain_pending_engine_dispatches();
        Ok(RemoveHostResultDto {
            host_id,
            revoked_online,
            removed_local: true,
        })
    }

    /// Connects to a configured host (completing Ed25519 challenge-response when a keypair exists).
    pub async fn connect(
        host_id: String,
        password: Option<String>,
    ) -> Result<HostSummaryDto, String> {
        let rt = core();
        rt.ensure_persisted_hosts_loaded();
        let (url, transport) = {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            entry.summary.state = HostConnectionState::Connecting;
            entry.summary.latency_ms = None;
            entry.summary.last_error = None;
            (entry.summary.url.clone(), entry.summary.transport)
        };
        rt.publish_snapshot();

        validate_transport_slot(transport.into())?;

        #[cfg(target_arch = "wasm32")]
        {
            let _ = transport;
            let rt_cb = Arc::clone(rt);
            match crate::wasm_transport::client::connect_host(
                &host_id,
                &url,
                password,
                None,
                move |hid, inner| {
                    let detail = serde_json::to_string(&inner).ok();
                    rt_cb.emit_event("notification", &hid, detail);
                },
            )
            .await
            {
                Ok(admitted) => {
                    let summary = {
                        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        let entry = guard.get_mut(&host_id).ok_or_else(|| {
                            crate::wasm_transport::client::disconnect(&host_id);
                            coded_error(
                                CODE_INVALID_ARGUMENT,
                                format!("host '{host_id}' was removed during connect"),
                                false,
                            )
                        })?;
                        entry.summary.state = HostConnectionState::Connected;
                        entry.summary.server_id = Some(admitted.server_id);
                        entry.summary.server_version = parse_server_version(&admitted.server_info);
                        entry.summary.latency_ms = None;
                        entry.summary.subscription_ownership =
                            Some(admitted.subscription_ownership);
                        entry.summary.server_features = Some(
                            crate::slice5_dto::parse_server_features(&admitted.server_info),
                        );
                        entry.summary.voice_capabilities =
                            crate::slice7_dto::parse_voice_capabilities(&admitted.server_info);
                        entry.summary.last_error = None;
                        entry.summary.clone()
                    };
                    rt.publish_snapshot();
                    rt.emit_event("connected", &host_id, None);
                    drain_pending_engine_dispatches();
                    Ok(summary)
                }
                Err(err) => {
                    if let Some(entry) = rt
                        .hosts
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(&host_id)
                    {
                        entry.summary.state = HostConnectionState::Error;
                        entry.summary.latency_ms = None;
                        entry.summary.last_error = Some(err.clone());
                    }
                    rt.publish_snapshot();
                    Err(err)
                }
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            connect_host_and_store(rt, &host_id, transport, &url, password)
                .await
                .map(|(summary, _)| summary)
        }
    }

    /// Gracefully disconnects a host without deleting its saved keypair or host password.
    pub async fn disconnect(host_id: String) -> Result<HostSummaryDto, String> {
        let rt = core();
        let (summary, maybe_tunnel) = {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            #[cfg(target_arch = "wasm32")]
            crate::wasm_transport::client::disconnect(&host_id);
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(conn) = entry.conn.take() {
                conn.close();
            }
            #[cfg(not(target_arch = "wasm32"))]
            let tunnel = entry.ssh_tunnel.take();
            #[cfg(target_arch = "wasm32")]
            let tunnel: Option<()> = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                entry.conn_gen = entry.conn_gen.wrapping_add(1);
                entry.wants_connection = false;
            }
            entry.summary.state = HostConnectionState::Disconnected;
            entry.summary.latency_ms = None;
            (entry.summary.clone(), tunnel)
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(tunnel) = maybe_tunnel {
            client_runtime().spawn(tunnel.shutdown());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = maybe_tunnel;
        rt.clear_dir_muxes(&host_id);
        rt.close_browser_proxy_for_host(&host_id);
        rt.voice.cleanup_on_disconnect(&host_id);
        rt.publish_snapshot();
        rt.emit_event("disconnected", &host_id, Some("user_disconnect".to_owned()));
        drain_pending_engine_dispatches();
        Ok(summary)
    }

    /// Triggers foreground-resume dual `5s` window probes (zero-backoff reconnect + restores
    /// all `owned_subscriptions` when confirmed dead).
    pub async fn notify_foreground_resume(
        host_id: Option<String>,
    ) -> Result<Vec<ResumeProbeResultDto>, String> {
        let rt = core();
        let target_ids: Vec<String> = match host_id {
            Some(id) => vec![id],
            None => rt
                .hosts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .cloned()
                .collect(),
        };

        let mut results = Vec::new();
        for id in target_ids {
            #[cfg(target_arch = "wasm32")]
            {
                results.push(ResumeProbeResultDto {
                    host_id: id,
                    outcome: "healthy".to_owned(),
                    restored_subscriptions: 0,
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let (url, transport, maybe_conn, wants_conn) = {
                    let guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.get(&id) {
                        Some(entry) => (
                            entry.summary.url.clone(),
                            entry.summary.transport,
                            entry.conn.clone(),
                            entry.wants_connection,
                        ),
                        None => continue,
                    }
                };
                if let Some(conn) = maybe_conn {
                    if conn.is_alive() {
                        let sample = crate::transport::native_ws::current_clock_sample();
                        let outcome = match conn.check_foreground_resume(sample) {
                            ProbeOutcome::Healthy => "healthy",
                            ProbeOutcome::Pending => "pending",
                            ProbeOutcome::DiscardedSuspend { .. } => "discardedSuspend",
                            ProbeOutcome::WindowFailedWaitSecond { .. } => "pending",
                            ProbeOutcome::ConfirmedDead { .. } => {
                                // Immediate zero-backoff reconnect + restore owned_subscriptions.
                                conn.close();
                                match connect_host_and_store(rt, &id, transport, &url, None).await {
                                    Ok((_, restored)) => {
                                        results.push(ResumeProbeResultDto {
                                            host_id: id,
                                            outcome: "reconnected".to_owned(),
                                            restored_subscriptions: restored,
                                        });
                                        continue;
                                    }
                                    Err(_) => "disconnected",
                                }
                            }
                        };
                        results.push(ResumeProbeResultDto {
                            host_id: id,
                            outcome: outcome.to_owned(),
                            restored_subscriptions: 0,
                        });
                    } else {
                        // Already dead: immediate zero-backoff reconnect + restore subscriptions.
                        match connect_host_and_store(rt, &id, transport, &url, None).await {
                            Ok((_, restored)) => {
                                results.push(ResumeProbeResultDto {
                                    host_id: id,
                                    outcome: "reconnected".to_owned(),
                                    restored_subscriptions: restored,
                                });
                            }
                            Err(_) => {
                                results.push(ResumeProbeResultDto {
                                    host_id: id,
                                    outcome: "disconnected".to_owned(),
                                    restored_subscriptions: 0,
                                });
                            }
                        }
                    }
                } else if wants_conn {
                    // Unexpectedly disconnected host: zero-backoff reconnect + restore subscriptions.
                    match connect_host_and_store(rt, &id, transport, &url, None).await {
                        Ok((_, restored)) => {
                            results.push(ResumeProbeResultDto {
                                host_id: id,
                                outcome: "reconnected".to_owned(),
                                restored_subscriptions: restored,
                            });
                        }
                        Err(_) => {
                            results.push(ResumeProbeResultDto {
                                host_id: id,
                                outcome: "disconnected".to_owned(),
                                restored_subscriptions: 0,
                            });
                        }
                    }
                } else {
                    results.push(ResumeProbeResultDto {
                        host_id: id,
                        outcome: "disconnected".to_owned(),
                        restored_subscriptions: 0,
                    });
                }
            }
        }
        Ok(results)
    }

    /// Manually reconnects a host (cancels pending backoff and connects immediately).
    pub async fn reconnect(host_id: String) -> Result<HostSummaryDto, String> {
        let rt = core();
        rt.ensure_persisted_hosts_loaded();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let old_conn = {
                let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let entry = guard.get_mut(&host_id).ok_or_else(|| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("unknown host_id '{host_id}'"),
                        false,
                    )
                })?;
                entry.conn_gen = entry.conn_gen.wrapping_add(1);
                entry.wants_connection = true;
                entry.summary.state = HostConnectionState::Connecting;
                entry.summary.latency_ms = None;
                entry.summary.last_error = None;
                entry.conn.take()
            };
            if let Some(c) = old_conn {
                c.close();
            }
            rt.publish_snapshot();
        }
        Self::connect(host_id, None).await
    }

    /// Probes session-layer ping RTT in milliseconds and updates `latencyMs` on the host summary.
    pub async fn probe_latency(host_id: String) -> Result<u32, String> {
        let rt = core();
        rt.ensure_persisted_hosts_loaded();
        #[cfg(target_arch = "wasm32")]
        {
            let _ = rt;
            Err(feature_unavailable_error(
                "HostRuntime.probeLatency",
                "RTT probe is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = rt.get_conn(&host_id)?;
            let started = std::time::Instant::now();
            let sent_at = current_wall_ms();
            let req = json!({ "type": "ping", "clientSentAt": sent_at });
            client_runtime()
                .spawn(async move {
                    conn.send_rpc(req, true, Duration::from_secs(3)).await
                })
                .await
                .map_err(|err| format!("probe task join error: {err}"))??;
            let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            {
                let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&host_id)
                    && entry.summary.state == HostConnectionState::Connected
                {
                    entry.summary.latency_ms = Some(rtt_ms);
                }
            }
            rt.publish_snapshot();
            Ok(rtt_ms)
        }
    }

    /// Reloads persisted hosts from `client_hosts.json` in `nsh_core::data_dir()` if present.
    pub fn reload_saved_hosts() -> Vec<HostSummaryDto> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            *core()
                .loaded_hosts_dir
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        core().ensure_persisted_hosts_loaded();
        core().snapshot().hosts
    }

    /// Returns a pure `HostApi` (`LyrelApi`) capability handle bound to `host_id`.
    pub fn get_api(host_id: String) -> Result<HostApi, String> {
        core().ensure_persisted_hosts_loaded();
        let exists = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&host_id);
        if !exists {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            ));
        }
        Ok(HostApi { host_id })
    }

    /// Computes a deterministic merged cross-Host workspace label projection preserving
    /// independent colors per host.
    pub fn merged_workspace_labels() -> Result<Vec<MergedWorkspaceLabelDto>, String> {
        let host_ids: Vec<String> = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let merged = core().replica_cache().merged_workspace_labels(&host_ids)?;
        Ok(merged
            .into_iter()
            .map(|l| MergedWorkspaceLabelDto {
                key: l.key,
                host_id: l.host_id,
                name: l.name,
                color: l.color,
            })
            .collect())
    }

    /// Returns `ReplicaCache` usage metrics for one host.
    pub fn cache_stats(host_id: String) -> Result<CacheStatsDto, String> {
        let s = core().replica_cache().host_stats(&host_id)?;
        Ok(CacheStatsDto {
            used_bytes: s.used_bytes,
            soft_cap_bytes: s.soft_cap_bytes,
            entity_count: s.entity_count,
            evictions: s.evictions,
        })
    }

    /// Advertises `keeps_host_password: true` by default.
    pub fn keeps_host_password() -> bool {
        shared_secure_store().keeps_host_password()
    }

    /// Validates whether a candidate transport slot is active on this platform.
    pub fn check_transport_slot(transport: HostTransportKind) -> Result<bool, String> {
        validate_transport_slot(transport.into()).map(|()| true)
    }

    /// Returns negotiated Slice 5 server feature flags for `host_id`.
    ///
    /// Missing flags default to `false`; callers should apply `COMPAT(usageSetting)` fallback
    /// when `usage_setting` is `false`.
    pub fn host_server_features(host_id: String) -> Result<HostServerFeaturesDto, String> {
        let guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(&host_id).ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            )
        })?;
        Ok(entry.summary.server_features.clone().unwrap_or_default())
    }

    /// Parses any supported **Pairing invitation** link (`#offer=`, `#connect=`, `relay://`,
    /// `tcp://`, `lyrel://`, `paseo://`) into a typed DTO enforcing `security=protected`.
    pub fn parse_pairing_link(raw: String) -> Result<ParsedPairingLinkDto, String> {
        parse_pairing_link_dto(&raw)
    }

    /// One-click pairing connect: parses `link` (mandating `security=protected` for offers and
    /// relay links), connects via `Relay` or `DirectWs`, pins/enrolls credentials only after
    /// admission, and never deletes existing admitted keys or host passwords on rejection.
    pub async fn pair_and_connect(
        host_id: Option<String>,
        label: String,
        link: String,
    ) -> Result<PairAndConnectResultDto, String> {
        let trimmed_label = label.trim().to_owned();
        if trimmed_label.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "host label must not be empty",
                false,
            ));
        }

        let parsed = parse_pairing_link_dto(&link)?;
        let transport = if parsed.recommended_transport == "relay" {
            HostTransportKind::Relay
        } else {
            HostTransportKind::DirectWs
        };
        validate_transport_slot(transport.into())?;

        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, trimmed_label, parsed, transport);
            Err(feature_unavailable_error(
                "HostRuntime.pairAndConnect",
                "WebSocket runtime transport is not compiled for wasm32 native stub",
            ))
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let rt = core();
            let resolved_id = match host_id {
                Some(id) if !id.trim().is_empty() => id.trim().to_owned(),
                _ => {
                    let n = rt.next_id.fetch_add(1, Ordering::Relaxed);
                    format!("host_{n}")
                }
            };

            let had_existing_entry = {
                let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&resolved_id) {
                    entry.summary.state = HostConnectionState::Connecting;
                    entry.summary.last_error = None;
                    true
                } else {
                    guard.insert(
                        resolved_id.clone(),
                        HostEntry {
                            summary: HostSummaryDto {
                                host_id: resolved_id.clone(),
                                label: trimmed_label.clone(),
                                url: parsed.connect_url.clone(),
                                transport,
                                state: HostConnectionState::Connecting,
                                server_id: None,
                                server_version: None,
                                latency_ms: None,
                                subscription_ownership: None,
                                last_error: None,
                                active_subscriptions: 0,
                                has_saved_password: shared_secure_store()
                                    .has_host_password(&resolved_id)
                                    .unwrap_or(false),
                                keeps_host_password: shared_secure_store().keeps_host_password(),
                                server_features: None,
                                voice_capabilities: None,
                            },
                            conn: None,
                            ssh_tunnel: None,
                            conn_gen: 0,
                            wants_connection: false,
                            usage_reports_subscribed: false,
                            usage_events_sub_id: None,
                            browser_host_sub_id: None,
                            subscriptions: BTreeMap::new(),
                        },
                    );
                    false
                }
            };
            rt.publish_snapshot();

            match connect_host_and_store_with_invite(
                rt,
                &resolved_id,
                transport,
                &parsed.connect_url,
                parsed.password.clone(),
                parsed.invite.clone(),
            )
            .await
            {
                Ok((summary, _)) => {
                    // Only update stored label/url/transport after successful admission.
                    let final_label = {
                        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = guard.get_mut(&resolved_id) {
                            entry.summary.label = trimmed_label.clone();
                            entry.summary.url = parsed.connect_url.clone();
                            entry.summary.transport = transport;
                            entry.summary.label.clone()
                        } else {
                            trimmed_label.clone()
                        }
                    };
                    rt.save_persisted_hosts();
                    rt.publish_snapshot();
                    Ok(build_pair_and_connect_result(
                        &summary.host_id,
                        &final_label,
                        &parsed,
                        "connected",
                        summary.server_id,
                        summary.subscription_ownership,
                    ))
                }
                Err(err) => {
                    // Never delete existing admitted keys, passwords, or pre-existing hosts on failure.
                    if !had_existing_entry {
                        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        guard.remove(&resolved_id);
                    }
                    rt.publish_snapshot();
                    Err(err)
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn connect_host_and_store(
    rt: &Arc<RuntimeCore>,
    host_id: &str,
    transport: HostTransportKind,
    url: &str,
    password: Option<String>,
) -> Result<(HostSummaryDto, u32), String> {
    connect_host_and_store_with_invite(rt, host_id, transport, url, password, None).await
}

#[cfg(not(target_arch = "wasm32"))]
async fn connect_host_and_store_with_invite(
    rt: &Arc<RuntimeCore>,
    host_id: &str,
    transport: HostTransportKind,
    url: &str,
    password: Option<String>,
    invite: Option<String>,
) -> Result<(HostSummaryDto, u32), String> {
    let secure_store = shared_secure_store();
    let effective_pw = password.or_else(|| {
        secure_store
            .load_host_password(host_id)
            .ok()
            .flatten()
    });
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<ConnectionEvent>();
    let host_id_owned = host_id.to_owned();
    let url_owned = url.to_owned();
    let client_id = format!("lyrel-nsh-{host_id}");

    let connect_res: Result<(WsConnectionHandle, _, Option<SshTunnelHandle>), String> =
        match transport {
            HostTransportKind::LocalIpc => {
                let auth_resp =
                    crate::transport::send_local_ipc_json(url, &json!({ "type": "owner_auth" }))?;
                let listen = auth_resp
                    .get("listen")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "local IPC owner_auth missing listen address".to_owned())?;
                let ws_url = format!("ws://{listen}/ws");
                client_runtime()
                    .spawn(async move {
                        connect_direct_ws(
                            &host_id_owned,
                            &ws_url,
                            &client_id,
                            effective_pw,
                            &secure_store,
                            event_tx,
                        )
                        .await
                        .map(|(c, i)| (c, i, None))
                    })
                    .await
                    .map_err(|err| format!("connection task join error: {err}"))?
            }
            HostTransportKind::DirectWs => client_runtime()
                .spawn(async move {
                    connect_direct_ws_with_invite(
                        &host_id_owned,
                        &url_owned,
                        &client_id,
                        effective_pw,
                        invite,
                        &secure_store,
                        event_tx,
                    )
                    .await
                    .map(|(c, i)| (c, i, None))
                })
                .await
                .map_err(|err| format!("connection task join error: {err}"))?,
            HostTransportKind::Relay => client_runtime()
                .spawn(async move {
                    connect_relay_ws(
                        &host_id_owned,
                        &url_owned,
                        &client_id,
                        effective_pw,
                        &secure_store,
                        event_tx,
                    )
                    .await
                    .map(|(c, i)| (c, i, None))
                })
                .await
                .map_err(|err| format!("connection task join error: {err}"))?,
            HostTransportKind::SshTunnel => {
                let spec = SshTunnelSpec::parse(url)?;
                let ssh_bin = std::path::PathBuf::from("ssh");
                client_runtime()
                    .spawn(async move {
                        let tunnel = start_ssh_tunnel_with_backoff(
                            &ssh_bin,
                            &spec,
                            SshBackoffConfig::default(),
                        )
                        .await?;
                        let local_ws = tunnel.local_ws_url();
                        match connect_direct_ws(
                            &host_id_owned,
                            &local_ws,
                            &client_id,
                            effective_pw,
                            &secure_store,
                            event_tx,
                        )
                        .await
                        {
                            Ok((conn, info)) => Ok((conn, info, Some(tunnel))),
                            Err(err) => {
                                let diag = tunnel.redacted_stderr();
                                tunnel.shutdown().await;
                                if diag.is_empty() {
                                    Err(err)
                                } else {
                                    Err(format!("{err} (ssh stderr: {diag})"))
                                }
                            }
                        }
                    })
                    .await
                    .map_err(|err| format!("connection task join error: {err}"))?
            }
            HostTransportKind::ConnectedHost => {
                let target = parse_connected_host_target(url)?;
                let parent_conn = rt.get_conn(&target.parent_host_id)?;
                client_runtime()
                    .spawn(async move {
                        connect_routed_host(
                            &host_id_owned,
                            &parent_conn,
                            &target.target_server_id,
                            &client_id,
                            effective_pw,
                            &secure_store,
                            event_tx,
                        )
                        .await
                        .map(|(c, i)| (c, i, None))
                    })
                    .await
                    .map_err(|err| format!("connection task join error: {err}"))?
            }
        };

    let (conn, info, ssh_tunnel) = match connect_res {
        Ok(triple) => triple,
        Err(err) => {
            if let Some(entry) = rt
                .hosts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(host_id)
            {
                entry.summary.state = HostConnectionState::Error;
                entry.summary.latency_ms = None;
                entry.summary.last_error = Some(err.clone());
            }
            rt.publish_snapshot();
            return Err(err);
        }
    };

    finish_connected_host(rt, host_id, conn, info, ssh_tunnel, event_rx).await
}

#[cfg(not(target_arch = "wasm32"))]
type BoxConnectFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(HostSummaryDto, u32), String>> + Send + 'a>,
>;

#[cfg(not(target_arch = "wasm32"))]
fn finish_connected_host<'a>(
    rt: &'a Arc<RuntimeCore>,
    host_id: &'a str,
    conn: WsConnectionHandle,
    info: crate::transport::native_ws::AdmittedSessionInfo,
    ssh_tunnel: Option<SshTunnelHandle>,
    mut event_rx: tokio::sync::mpsc::UnboundedReceiver<ConnectionEvent>,
) -> BoxConnectFuture<'a> {
    Box::pin(async move {
    let (summary, my_conn_gen, old_tunnel) = {
        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = match guard.get_mut(host_id) {
            Some(e) => e,
            None => {
                conn.close();
                if let Some(tunnel) = ssh_tunnel {
                    client_runtime().spawn(tunnel.shutdown());
                }
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("host '{host_id}' was removed during connect"),
                    false,
                ));
            }
        };
        entry.conn_gen = entry.conn_gen.wrapping_add(1);
        entry.conn = Some(conn.clone());
        let old = std::mem::replace(&mut entry.ssh_tunnel, ssh_tunnel);
        entry.wants_connection = true;
        entry.summary.state = HostConnectionState::Connected;
        entry.summary.server_id = Some(info.server_id);
        entry.summary.server_version = parse_server_version(&info.server_info);
        entry.summary.latency_ms = None;
        entry.summary.subscription_ownership = Some(info.subscription_ownership);
        entry.summary.server_features = Some(parse_server_features(&info.server_info));
        entry.summary.voice_capabilities = parse_voice_capabilities(&info.server_info);
        entry.summary.last_error = None;
        (entry.summary.clone(), entry.conn_gen, old)
    };
    if let Some(old) = old_tunnel {
        client_runtime().spawn(old.shutdown());
    }

    // Spawn lightweight notification forwarder bound to `my_conn_gen` so a stale
    // socket closing after zero-backoff reconnect can never clobber the live state.
    let fwd_rt = Arc::clone(rt);
    let fwd_host_id = host_id.to_owned();
    let fwd_conn = conn.clone();
    client_runtime().spawn(async move {
        while let Some(evt) = event_rx.recv().await {
            match evt {
                ConnectionEvent::TerminalStream(ev) => {
                    fwd_rt.emit_terminal_stream(ev);
                }
                ConnectionEvent::DiffStream(ev) => {
                    fwd_rt.emit_diff_stream(ev);
                }
                ConnectionEvent::PluginBinaryEvent {
                    subscription_id,
                    payload,
                } => {
                    let evt = fwd_rt.plugins.on_inbound_binary_event(
                        &fwd_host_id,
                        &subscription_id,
                        &payload,
                    );
                    fwd_rt.emit_plugin_bridge_event(&fwd_host_id, PluginBridgeEvent::RpcEvent(evt));
                }
                ConnectionEvent::SessionNotification(val) => {
                    let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                    if msg_type == "browser.automation.execute.request"
                        && let Ok(evt) = parse_browser_automation_execute_event(&fwd_host_id, &val)
                    {
                        fwd_rt.emit_browser_automation_request(evt.clone());
                        fwd_rt.emit_event(
                            "browserAutomationRequest",
                            &fwd_host_id,
                            serde_json::to_string(&evt).ok(),
                        );
                    }
                    if let Some(payload) = val.get("payload") {
                        match msg_type {
                            "terminal_stream_exit" => {
                                if let Some(tid) = payload.get("terminalId").and_then(Value::as_str)
                                {
                                    if let Some(tail) = fwd_conn.flush_terminal_exit(tid) {
                                        fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                            kind: "output".to_owned(),
                                            host_id: fwd_host_id.clone(),
                                            terminal_id: tid.to_owned(),
                                            slot: payload
                                                .get("slot")
                                                .and_then(Value::as_u64)
                                                .map(|s| s as u32),
                                            data: Some(tail),
                                            rows: None,
                                            cols: None,
                                            retained_history_lines: None,
                                            exit_code: None,
                                            signal: None,
                                            reason: None,
                                            error: None,
                                        });
                                    }
                                    fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                        kind: "exit".to_owned(),
                                        host_id: fwd_host_id.clone(),
                                        terminal_id: tid.to_owned(),
                                        slot: payload
                                            .get("slot")
                                            .and_then(Value::as_u64)
                                            .map(|s| s as u32),
                                        data: None,
                                        rows: None,
                                        cols: None,
                                        retained_history_lines: None,
                                        exit_code: payload
                                            .get("exitCode")
                                            .and_then(Value::as_i64)
                                            .map(|n| n as i32),
                                        signal: payload
                                            .get("signal")
                                            .and_then(Value::as_str)
                                            .map(ToOwned::to_owned),
                                        reason: None,
                                        error: None,
                                    });
                                }
                            }
                            "terminal_attention_required" => {
                                if let Some(tid) = payload.get("terminalId").and_then(Value::as_str)
                                {
                                    fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                        kind: "attention".to_owned(),
                                        host_id: fwd_host_id.clone(),
                                        terminal_id: tid.to_owned(),
                                        slot: None,
                                        data: None,
                                        rows: None,
                                        cols: None,
                                        retained_history_lines: None,
                                        exit_code: None,
                                        signal: None,
                                        reason: payload
                                            .get("reason")
                                            .and_then(Value::as_str)
                                            .map(ToOwned::to_owned),
                                        error: None,
                                    });
                                }
                                if let Some(attn) =
                                    parse_terminal_attention_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_terminal_attention(attn);
                                }
                            }
                            "terminals_changed" => {
                                let tid = payload
                                    .get("terminalId")
                                    .and_then(Value::as_str)
                                    .unwrap_or("*");
                                let removed = payload
                                    .get("removed")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                fwd_rt.emit_terminal_stream(TerminalStreamEventDto {
                                    kind: "changed".to_owned(),
                                    host_id: fwd_host_id.clone(),
                                    terminal_id: tid.to_owned(),
                                    slot: None,
                                    data: serde_json::to_string(payload).ok(),
                                    rows: None,
                                    cols: None,
                                    retained_history_lines: None,
                                    exit_code: None,
                                    signal: None,
                                    reason: if removed {
                                        Some("removed".to_owned())
                                    } else {
                                        None
                                    },
                                    error: None,
                                });
                            }
                            "mcp_server.status.changed" => {
                                if let Ok(status) = parse_mcp_server_status(payload) {
                                    let detail = json!({
                                        "subscriptionId": payload.get("subscriptionId").and_then(Value::as_str),
                                        "status": status,
                                    });
                                    fwd_rt.emit_event(
                                        "mcpServerStatusChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&detail).ok(),
                                    );
                                }
                            }
                            "mcp_server.access.changed" => {
                                if let Ok(snap) = parse_mcp_server_access_snapshot(payload) {
                                    fwd_rt.emit_event(
                                        "mcpServerAccessChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&snap).ok(),
                                    );
                                }
                            }
                            "tunnel.exposure.changed" => {
                                if let Ok(exposure) = parse_tunnel_exposure(payload) {
                                    let detail = json!({
                                        "subscriptionId": payload.get("subscriptionId").and_then(Value::as_str),
                                        "exposure": exposure,
                                    });
                                    fwd_rt.emit_event(
                                        "tunnelExposureChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&detail).ok(),
                                    );
                                }
                            }
                            "daemon.clients.changed" => {
                                let sessions: Vec<_> = payload
                                    .get("sessions")
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|v| parse_daemon_session_summary(v).ok())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let detail = json!({ "sessions": sessions });
                                fwd_rt.emit_event(
                                    "daemonClientsChanged",
                                    &fwd_host_id,
                                    serde_json::to_string(&detail).ok(),
                                );
                            }
                            "access.accounts.changed" => {
                                fwd_rt.emit_event(
                                    "accessAccountsChanged",
                                    &fwd_host_id,
                                    serde_json::to_string(payload).ok(),
                                );
                            }
                            "status"
                                if payload.get("status").and_then(Value::as_str)
                                    == Some("usage_report_changed") =>
                            {
                                if let Some(raw_report) = payload.get("report")
                                    && let Ok(report) = parse_usage_report_entry(raw_report)
                                {
                                    let evt = UsageStreamEventDto {
                                        request_id: String::new(),
                                        host_id: fwd_host_id.clone(),
                                        report,
                                    };
                                    fwd_rt.emit_event(
                                        "usageReportChanged",
                                        &fwd_host_id,
                                        serde_json::to_string(&evt).ok(),
                                    );
                                }
                            }
                            "script_status_update" => {
                                if let Ok(update) = parse_script_status_update(&fwd_host_id, payload)
                                {
                                    fwd_rt.emit_script_status_update(update.clone());
                                    fwd_rt.emit_event(
                                        "scriptStatusUpdate",
                                        &fwd_host_id,
                                        serde_json::to_string(&update).ok(),
                                    );
                                }
                            }
                            "lyrel.script.output.update" | "script_output_update" => {
                                if let Ok(update) = parse_script_output_update(&fwd_host_id, payload)
                                {
                                    fwd_rt.emit_script_output_update(update.clone());
                                    fwd_rt.emit_event(
                                        "scriptOutputUpdate",
                                        &fwd_host_id,
                                        serde_json::to_string(&update).ok(),
                                    );
                                }
                            }
                            "lyrel.workflow.run.update" => {
                                if let Ok(run) = parse_workflow_run_update(payload) {
                                    fwd_rt.emit_workflow_run_update(&fwd_host_id, run.clone());
                                    fwd_rt.emit_event(
                                        "workflowRunUpdate",
                                        &fwd_host_id,
                                        serde_json::to_string(&run).ok(),
                                    );
                                }
                            }
                            "checkout_status_update" => {
                                if let Some(evt) =
                                    parse_checkout_status_update_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_checkout_status_update(evt);
                                }
                            }
                            "lyrel.fs.directory.update" => {
                                if let Some(evt) =
                                    parse_directory_watch_update_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_directory_update(evt);
                                }
                            }
                            "agent_attention_required" => {
                                if let Some(evt) = parse_agent_attention_event(&fwd_host_id, &val)
                                {
                                    fwd_rt.emit_agent_attention(evt);
                                }
                            }
                            "workspace_update" => {
                                fwd_rt.emit_event(
                                    "workspaceUpdate",
                                    &fwd_host_id,
                                    serde_json::to_string(payload).ok(),
                                );
                            }
                            _ => {}
                        }
                    }
                    if let Some(voice_evt) = parse_voice_speech_event(&fwd_host_id, &val) {
                        // Update Rust-owned dictation/voice state and flush local TTS playback
                        // queue immediately on barge-in (`interrupted`) BEFORE notifying TSX.
                        fwd_rt.voice.on_inbound_event(&fwd_host_id, msg_type, &val);
                        if let Some(kind) = voice_runtime_event_kind(msg_type) {
                            fwd_rt.emit_event(
                                kind,
                                &fwd_host_id,
                                Some(voice_evt.payload_json.clone()),
                            );
                        }
                        fwd_rt.emit_voice_speech_event(voice_evt);
                    }
                    if let Some(plugin_evt) =
                        fwd_rt
                            .plugins
                            .on_inbound_json_event(&fwd_host_id, msg_type, &val)
                    {
                        fwd_rt.emit_plugin_bridge_event(&fwd_host_id, plugin_evt);
                    }
                    fwd_rt.notify_subscribers(&fwd_host_id, val.clone());
                    fwd_rt.emit_event(
                        "notification",
                        &fwd_host_id,
                        serde_json::to_string(&val).ok(),
                    );
                }
                ConnectionEvent::Disconnected { reason } => {
                    let (is_current, dead_tunnel, should_reconnect) = {
                        let mut guard = fwd_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = guard.get_mut(&fwd_host_id)
                            && entry.conn_gen == my_conn_gen
                        {
                            entry.conn = None;
                            entry.usage_events_sub_id = None;
                            entry.browser_host_sub_id = None;
                            let dead = entry.ssh_tunnel.take();
                            let non_retryable = is_non_retryable_auth_error(&reason);
                            let retry = entry.wants_connection && !non_retryable;
                            if non_retryable {
                                entry.wants_connection = false;
                            }
                            entry.summary.state = if retry {
                                HostConnectionState::Reconnecting
                            } else if non_retryable {
                                HostConnectionState::Error
                            } else {
                                HostConnectionState::Disconnected
                            };
                            entry.summary.latency_ms = None;
                            entry.summary.last_error = Some(reason.clone());
                            (true, dead, retry)
                        } else {
                            (false, None, false)
                        }
                    };
                    if let Some(tunnel) = dead_tunnel {
                        client_runtime().spawn(tunnel.shutdown());
                    }
                    if is_current {
                        fwd_rt.clear_dir_muxes(&fwd_host_id);
                        fwd_rt.close_browser_proxy_for_host(&fwd_host_id);
                        fwd_rt.voice.cleanup_on_disconnect(&fwd_host_id);
                        fwd_rt.plugins.cleanup_on_disconnect(&fwd_host_id);
                        fwd_rt.publish_snapshot();
                        fwd_rt.emit_event("disconnected", &fwd_host_id, Some(reason));
                        if should_reconnect {
                            spawn_backoff_reconnect(
                                Arc::clone(&fwd_rt),
                                fwd_host_id.clone(),
                                my_conn_gen,
                            );
                        }
                    }
                    break;
                }
                ConnectionEvent::PongReceived => {}
            }
        }
    });

    // Automatically restore any previously registered `owned_subscriptions` exactly once.
    let restored = client_runtime()
        .spawn({
            let rt_clone = Arc::clone(rt);
            let hid = host_id.to_owned();
            let c = conn.clone();
            async move { restore_owned_subscriptions(&rt_clone, &hid, &c).await }
        })
        .await
        .unwrap_or(0);

    rt.save_persisted_hosts();
    rt.publish_snapshot();
    rt.emit_event("connected", host_id, summary.server_id.clone());
    drain_pending_engine_dispatches();

    // Non-blocking session-layer RTT probe bound to `my_conn_gen` so stale probes cannot overwrite
    // latency after reconnect or disconnect.
    let probe_rt = Arc::clone(rt);
    let probe_host_id = host_id.to_owned();
    let probe_conn = conn.clone();
    client_runtime().spawn(async move {
        let started = std::time::Instant::now();
        let sent_at = current_wall_ms();
        let req = json!({ "type": "ping", "clientSentAt": sent_at });
        let ok = probe_conn
            .send_rpc(req, true, std::time::Duration::from_millis(3_000))
            .await
            .is_ok();
        if ok {
            let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            let updated = {
                let mut guard = probe_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&probe_host_id)
                    && entry.conn_gen == my_conn_gen
                    && entry.summary.state == HostConnectionState::Connected
                {
                    entry.summary.latency_ms = Some(rtt_ms);
                    true
                } else {
                    false
                }
            };
            if updated {
                probe_rt.publish_snapshot();
            }
        }
    });

    Ok((summary, restored))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_backoff_reconnect(bg_rt: Arc<RuntimeCore>, bg_host_id: String, my_conn_gen: u64) {
    client_runtime().spawn(async move {
        let delays_ms = [3_000u64, 6_000, 12_000, 24_000, 30_000];
        for (attempt, delay) in delays_ms.iter().enumerate() {
            tokio::time::sleep(Duration::from_millis(*delay)).await;
            let target = {
                let guard = bg_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(&bg_host_id).and_then(|entry| {
                    if entry.conn.is_none()
                        && entry.wants_connection
                        && entry.conn_gen == my_conn_gen
                    {
                        Some((entry.summary.transport, entry.summary.url.clone()))
                    } else {
                        None
                    }
                })
            };
            let Some((transport, url)) = target else {
                break;
            };
            match connect_host_and_store(&bg_rt, &bg_host_id, transport, &url, None).await {
                Ok(_) => break,
                Err(err) => {
                    let non_retryable = is_non_retryable_auth_error(&err);
                    let mut keep_going = false;
                    {
                        let mut guard = bg_rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = guard.get_mut(&bg_host_id)
                            && entry.conn.is_none()
                            && entry.conn_gen == my_conn_gen
                        {
                            if non_retryable
                                || !entry.wants_connection
                                || attempt + 1 >= delays_ms.len()
                            {
                                entry.wants_connection = false;
                                entry.summary.state = HostConnectionState::Error;
                            } else {
                                entry.summary.state = HostConnectionState::Reconnecting;
                                keep_going = true;
                            }
                            entry.summary.last_error = Some(err);
                        }
                    }
                    bg_rt.publish_snapshot();
                    if !keep_going {
                        break;
                    }
                }
            }
        }
    });
}

/// Pure `LyrelApi` capability handle bound to one host (NO connection lifecycle methods!).
#[class]
pub struct HostApi {
    host_id: String,
}

#[class]
impl HostApi {
    /// Returns the host ID bound to this capability handle.
    #[getter]
    pub fn host_id(&self) -> String {
        self.host_id.clone()
    }

    /// Returns the daemon `server_id` learned on admission, or `null` if never admitted.
    #[getter]
    pub fn server_id(&self) -> Option<String> {
        core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.host_id)
            .and_then(|e| e.summary.server_id.clone())
    }

    /// Returns the negotiated Slice 5 server feature flags learned on admission.
    #[getter]
    pub fn server_features(&self) -> HostServerFeaturesDto {
        core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.host_id)
            .and_then(|e| e.summary.server_features.clone())
            .unwrap_or_default()
    }

    /// Subscribes to directory updates (`owned_subscriptions`); auto-restores on reconnect.
    pub fn subscribe_directory(
        &self,
        scope: String,
        #[args(event)] listener: Callback<Value>,
    ) -> Result<Stop, String> {
        register_owned_subscription(&self.host_id, "directory", &scope, listener)
    }

    /// Subscribes to timeline updates for `agent_id` (`owned_subscriptions`); auto-restores on reconnect.
    pub fn subscribe_timeline(
        &self,
        agent_id: String,
        #[args(event)] listener: Callback<Value>,
    ) -> Result<Stop, String> {
        register_owned_subscription(&self.host_id, "timeline", &agent_id, listener)
    }

    /// Subscribes to Rust-coalesced (`16–32ms`) timeline updates for `agent_id`.
    /// Registers an `owned_subscription` so reconnect automatically restores it.
    pub fn subscribe_timeline_reduced(
        &self,
        agent_id: String,
        coalesce_window_ms: Option<u64>,
        #[args(batch)] listener: Callback<TimelineBatchDto>,
    ) -> Result<Stop, String> {
        ensure_engine_pump();
        let rt = core();
        let sub_key = rt.next_id.fetch_add(1, Ordering::Relaxed);
        let window_ms = coalesce_window_ms.unwrap_or(COALESCE_DEFAULT_MS);
        {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&self.host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{}'", self.host_id),
                    false,
                )
            })?;
            entry.subscriptions.insert(
                sub_key,
                OwnedSubscriptionRecord {
                    sub_key,
                    kind: "timeline".to_owned(),
                    target: agent_id.clone(),
                    server_subscription_id: None,
                },
            );
        }
        let reducer_key = (self.host_id.clone(), agent_id.clone());
        {
            let mut refs = rt
                .timeline_reducer_refs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *refs.entry(reducer_key.clone()).or_insert(0) += 1;
        }
        {
            let mut reducers = rt
                .timeline_reducers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            reducers
                .entry(reducer_key)
                .or_insert_with(|| TimelineReducerCore::new(agent_id.clone(), window_ms));
        }
        let host_id_owned = self.host_id.clone();
        let agent_id_owned = agent_id.clone();
        ENGINE_TIMELINE_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(sub_key, (host_id_owned, agent_id_owned, listener));
        });

        let cleanup_host_id = self.host_id.clone();
        let cleanup_agent_id = agent_id;
        Ok(Stop::new(move || {
            let removed_local =
                ENGINE_TIMELINE_LISTENERS.with(|map| map.borrow_mut().remove(&sub_key).is_some());
            {
                let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&cleanup_host_id) {
                    entry.subscriptions.remove(&sub_key);
                }
            }
            if removed_local {
                let key = (cleanup_host_id, cleanup_agent_id);
                let should_drop_reducer = {
                    let mut refs = core()
                        .timeline_reducer_refs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match refs.get_mut(&key) {
                        Some(count) if *count > 1 => {
                            *count -= 1;
                            false
                        }
                        Some(_) => {
                            refs.remove(&key);
                            true
                        }
                        None => false,
                    }
                };
                if should_drop_reducer {
                    let mut reducers = core()
                        .timeline_reducers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    reducers.remove(&key);
                }
            }
            maybe_prune_thread_mailbox();
        }))
    }

    /// Merges a fetched timeline page (`"replace"`, `"prepend"`, or `"resync"`) through
    /// the single Rust-owned `TimelineReducer` for `agent_id`.
    pub fn apply_timeline_page(
        &self,
        agent_id: String,
        page: Value,
        mode: String,
    ) -> Result<TimelineBatchDto, String> {
        let merge_mode = match mode.as_str() {
            "replace" => PageMergeMode::Replace,
            "prepend" => PageMergeMode::Prepend,
            "resync" => PageMergeMode::Resync,
            other => {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid page merge mode '{other}'"),
                    false,
                ));
            }
        };
        let now_ms = engine_now_ms();
        let mut reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let reducer = reducers
            .entry((self.host_id.clone(), agent_id.clone()))
            .or_insert_with(|| TimelineReducerCore::new(agent_id, COALESCE_DEFAULT_MS));
        Ok(reducer.apply_page(&page, merge_mode, now_ms))
    }

    /// Creates a new agent session on this host.
    pub async fn create_agent(this: Instance<Self>, config: Value) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.create.request", "config": config }),
            false,
            15_000,
        )
        .await
    }

    /// Lists agent sessions on this host.
    pub async fn list_agents(
        this: Instance<Self>,
        include_background: Option<bool>,
        include_internal: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fetch_agents_request",
                "includeBackground": include_background.unwrap_or(false),
                "includeInternal": include_internal.unwrap_or(false),
            }),
            true,
            10_000,
        )
        .await
    }

    /// Fetches a paginated timeline page for `agent_id` (`tail`, `before`, or `after`).
    pub async fn fetch_timeline(
        this: Instance<Self>,
        agent_id: String,
        options: Option<Value>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "fetch_agent_timeline_request",
            "agentId": agent_id,
        });
        if let Some(opts) = options {
            merge_payload_preserving_reserved(&mut msg, opts, &["type", "agentId"]);
        }
        send_host_rpc(&host_id, msg, true, 15_000).await
    }

    /// Lists registered projects (offline-first cache fallback when disconnected).
    pub async fn list_projects(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let cache = core().replica_cache();
        match send_host_rpc(
            &host_id,
            json!({ "type": "project.list.request" }),
            true,
            10_000,
        )
        .await
        {
            Ok(resp) => {
                if let Some(payload) = resp.get("payload") {
                    let sync = payload.get("sync");
                    let generation = sync
                        .and_then(|s| s.get("generation"))
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    let seq = sync
                        .and_then(|s| s.get("headSeq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    if let Some(arr) = payload.get("projects").and_then(Value::as_array) {
                        let upserts: Vec<(String, Value)> = arr
                            .iter()
                            .filter_map(|item| {
                                let id = item.get("projectId").and_then(Value::as_str)?;
                                Some((id.to_owned(), item.clone()))
                            })
                            .collect();
                        let _ = cache.commit_network_snapshot(
                            &host_id,
                            "projects",
                            generation,
                            seq,
                            &upserts,
                            &[],
                        );
                    }
                }
                Ok(resp)
            }
            Err(err) => {
                if let Ok(Some(cached)) = cache.load_scope_on_demand(&host_id, "projects")
                {
                    let items: Vec<Value> = cached.entities.into_values().collect();
                    return Ok(json!({
                        "type": "project.list.response",
                        "fromCache": true,
                        "payload": { "projects": items },
                    }));
                }
                Err(err)
            }
        }
    }

    /// Registers a local directory as a Project.
    pub async fn add_project(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "project.add.request", "cwd": cwd }),
            true,
            10_000,
        )
        .await
    }

    /// Renames a Project.
    pub async fn rename_project(
        this: Instance<Self>,
        project_id: String,
        custom_name: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "project.rename.request",
                "projectId": project_id,
                "customName": custom_name,
            }),
            true,
            10_000,
        )
        .await
    }

    /// Removes a Project from the daemon registry.
    pub async fn remove_project(this: Instance<Self>, project_id: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "project.remove.request", "projectId": project_id }),
            true,
            10_000,
        )
        .await
    }

    /// Lists workspaces (offline-first cache fallback when disconnected).
    pub async fn list_workspaces(
        this: Instance<Self>,
        include_background: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let cache = core().replica_cache();
        match send_host_rpc(
            &host_id,
            json!({
                "type": "fetch_workspaces_request",
                "includeBackground": include_background.unwrap_or(false),
                "filter": {},
                "sort": {},
                "page": {},
                "subscribe": false,
            }),
            true,
            10_000,
        )
        .await
        {
            Ok(resp) => {
                if let Some(payload) = resp.get("payload") {
                    let sync = payload.get("sync");
                    let generation = sync
                        .and_then(|s| s.get("generation"))
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    let seq = sync
                        .and_then(|s| s.get("headSeq"))
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    if let Some(arr) = payload.get("entries").and_then(Value::as_array) {
                        let upserts: Vec<(String, Value)> = arr
                            .iter()
                            .filter_map(|item| {
                                let id = item
                                    .get("workspaceId")
                                    .or_else(|| item.get("id"))
                                    .and_then(Value::as_str)?;
                                Some((id.to_owned(), item.clone()))
                            })
                            .collect();
                        let _ = cache.commit_network_snapshot(
                            &host_id,
                            "workspaces",
                            generation,
                            seq,
                            &upserts,
                            &[],
                        );
                    }
                }
                Ok(resp)
            }
            Err(err) => {
                if let Ok(Some(cached)) = cache.load_scope_on_demand(&host_id, "workspaces")
                {
                    let items: Vec<Value> = cached.entities.into_values().collect();
                    return Ok(json!({
                        "type": "fetch_workspaces_response",
                        "fromCache": true,
                        "payload": { "entries": items },
                    }));
                }
                Err(err)
            }
        }
    }

    /// Creates a pure-directory workspace (non-idempotent without `idempotencyKey` -> never auto-replayed!).
    pub async fn create_directory_workspace(
        this: Instance<Self>,
        cwd: String,
        project_id: Option<String>,
        title: Option<String>,
        idempotency_key: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "workspace.create.request",
            "source": {
                "kind": "directory",
                "cwd": cwd,
                "projectId": project_id,
            },
            "title": title,
        });
        if let Some(key) = idempotency_key {
            msg["idempotencyKey"] = Value::String(key);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Lists Git branch suggestions for a repository (`branch_suggestions_request`).
    pub async fn list_branch_suggestions(
        this: Instance<Self>,
        cwd: String,
        query: Option<String>,
    ) -> Result<BranchSuggestionsDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "branch_suggestions_request",
                "cwd": cwd,
                "query": query.unwrap_or_default(),
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_branch_suggestions(&resp))
    }

    /// Validates a Git branch name against the target repository (`validate_branch_request`).
    pub async fn validate_branch(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<ValidateBranchDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "validate_branch_request",
                "cwd": cwd,
                "branch": branch,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_validate_branch(&resp))
    }

    /// Discovers existing Git worktrees for a repository (`checkout.worktrees.list.request`).
    pub async fn list_worktrees(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Vec<DiscoveredWorktreeDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.worktrees.list.request",
                "cwd": cwd,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_discovered_worktrees(&resp))
    }

    /// Creates a new managed **Worktree** workspace (`BranchOff` or `CheckOut`).
    pub async fn create_worktree_workspace(
        this: Instance<Self>,
        input: CreateWorktreeWorkspaceInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut source = json!({
            "isolation": "new_worktree",
            "repoRoot": input.repo_root,
            "baseRef": input.base_ref,
            "branchAction": input.branch_action.wire_str(),
        });
        if let Some(project_id) = input.project_id {
            source["projectId"] = Value::String(project_id);
        }
        if let Some(branch_name) = input.branch_name.filter(|s| !s.trim().is_empty()) {
            source["branchName"] = Value::String(branch_name);
        }
        let mut msg = json!({
            "type": "workspace.create.request",
            "source": source,
            "title": input.title,
        });
        if let Some(key) = input.idempotency_key {
            msg["idempotencyKey"] = Value::String(key);
        }
        send_host_rpc(&host_id, msg, false, 60_000).await
    }

    /// Attaches an **Existing worktree** as a workspace (external worktrees are never removed).
    pub async fn attach_existing_worktree(
        this: Instance<Self>,
        input: AttachWorktreeWorkspaceInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut source = json!({
            "isolation": "existing_worktree",
            "path": input.worktree_path,
        });
        if let Some(repo_root) = input.repo_root {
            source["repoRoot"] = Value::String(repo_root);
        }
        if let Some(project_id) = input.project_id {
            source["projectId"] = Value::String(project_id);
        }
        let mut msg = json!({
            "type": "workspace.create.request",
            "source": source,
            "title": input.title,
        });
        if let Some(key) = input.idempotency_key {
            msg["idempotencyKey"] = Value::String(key);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Inspects safe-archive consequences for one or more workspaces.
    pub async fn inspect_archive(
        this: Instance<Self>,
        workspace_ids: Vec<String>,
    ) -> Result<Vec<ArchiveInspectEntryDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.archive.inspect.request",
                "workspaceIds": workspace_ids,
            }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_archive_inspect(&resp))
    }

    /// Archives a workspace safely (pass `force: true` only after explicit user confirmation).
    pub async fn archive_workspace(
        this: Instance<Self>,
        workspace_id: String,
        force: Option<bool>,
    ) -> Result<ArchiveWorkspaceResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "archive_workspace_request",
                "workspaceId": workspace_id,
                "force": force.unwrap_or(false),
            }),
            false,
            30_000,
        )
        .await?;
        Ok(parse_archive_workspace_result(&resp))
    }

    /// Lists archived workspaces for Undo and Recovery flows (`workspace.archive.list.request`).
    pub async fn list_archived_workspaces(
        this: Instance<Self>,
        limit: Option<u32>,
        include_background: Option<bool>,
    ) -> Result<Vec<ArchivedWorkspaceSummaryDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.archive.list.request",
                "limit": limit.unwrap_or(50),
                "includeBackground": include_background.unwrap_or(false),
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_archived_workspaces(&resp))
    }

    /// Unarchives a previously archived workspace (`workspace.archive.undo.request`).
    pub async fn unarchive_workspace(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.archive.undo.request", "workspaceId": workspace_id }),
            false,
            30_000,
        )
        .await
    }

    /// Inspects whether an archived workspace can be recovered (`refs/lyrel/kept-commits/`).
    pub async fn inspect_workspace_recovery(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<RecoveryInspectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.recovery.inspect.request",
                "workspaceId": workspace_id,
            }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_recovery_inspect(&resp))
    }

    /// Restores an archived workspace using its preserved directory or kept-commit ref.
    pub async fn restore_workspace_recovery(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.recovery.restore.request",
                "workspaceId": workspace_id,
            }),
            false,
            30_000,
        )
        .await
    }

    /// Marks a workspace as unread (`workspace.mark_unread.request`).
    pub async fn mark_workspace_unread(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.mark_unread.request",
                "workspaceId": workspace_id,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(resp
            .get("payload")
            .and_then(|p| p.get("workspace"))
            .and_then(|w| w.get("unread"))
            .and_then(Value::as_bool)
            .unwrap_or(true))
    }

    /// Clears a workspace's unread / attention state (`workspace.clear_attention.request`).
    pub async fn clear_workspace_attention(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.clear_attention.request",
                "workspaceId": workspace_id,
            }),
            false,
            15_000,
        )
        .await?;
        let unread = resp
            .get("payload")
            .and_then(|p| p.get("workspace"))
            .and_then(|w| w.get("unread"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(!unread)
    }

    /// Reads `lyrel.json` (fallback `paseo.json`) and its optimistic-concurrency revision.
    pub async fn read_project_config(
        this: Instance<Self>,
        repo_root: String,
    ) -> Result<ProjectConfigReadResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "read_project_config_request",
                "repoRoot": repo_root,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_project_config_read(&resp))
    }

    /// Writes `lyrel.json` (or active `paseo.json`) using `expected_revision` optimistic locking.
    /// Surfaces `stale_project_config` conflicts via `staleConflict` and `currentRevision`.
    pub async fn write_project_config(
        this: Instance<Self>,
        repo_root: String,
        config_json: String,
        expected_revision: Option<ProjectConfigRevisionDto>,
    ) -> Result<ProjectConfigWriteResultDto, String> {
        let host_id = host_id_from(&this)?;
        let parsed_config: Value = serde_json::from_str(&config_json).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("invalid project config JSON: {err}"),
                false,
            )
        })?;
        let expected_val = expected_revision.map(|r| {
            json!({
                "mtimeMs": r.mtime_ms,
                "size": r.size,
            })
        });
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "write_project_config_request",
                "repoRoot": repo_root,
                "config": parsed_config,
                "expectedRevision": expected_val,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(parse_project_config_write(&resp))
    }

    /// Lists all registered **Providers** and **Provider instances** with availability status.
    pub async fn list_available_providers(
        this: Instance<Self>,
    ) -> Result<Vec<AvailableProviderDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "list_available_providers_request" }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_available_providers(&resp))
    }

    /// Fetches cached or `stat`-validated provider catalog snapshot (`get_providers_snapshot_request`).
    pub async fn get_providers_snapshot(
        this: Instance<Self>,
        cwd: Option<String>,
        if_none_match: Option<String>,
        known_hashes: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "get_providers_snapshot_request" });
        if let Some(dir) = cwd {
            msg["cwd"] = Value::String(dir);
        }
        if let Some(etag) = if_none_match {
            msg["ifNoneMatch"] = Value::String(etag);
        }
        if let Some(hashes) = known_hashes {
            msg["knownHashes"] = json!(hashes);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Forces a manual refresh of provider catalog snapshots (`refresh_providers_snapshot_request`).
    pub async fn refresh_providers_snapshot(
        this: Instance<Self>,
        cwd: Option<String>,
        providers: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "refresh_providers_snapshot_request" });
        if let Some(dir) = cwd {
            msg["cwd"] = Value::String(dir);
        }
        if let Some(list) = providers {
            msg["providers"] = json!(list);
        }
        send_host_rpc(&host_id, msg, true, 125_000).await
    }

    /// Lists configured **Provider instances** (`lyrel.provider_instance.list.request`).
    pub async fn list_provider_instances(
        this: Instance<Self>,
    ) -> Result<Vec<ProviderInstanceDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.provider_instance.list.request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_provider_instances(&resp))
    }

    /// Retrieves one **Provider instance** (`lyrel.provider_instance.get.request`).
    pub async fn get_provider_instance(
        this: Instance<Self>,
        instance_id: String,
    ) -> Result<ProviderInstanceDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider_instance.get.request",
                "instanceId": instance_id,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_provider_instance_single(&resp))
    }

    /// Creates a **Provider instance** extending a base provider (or `"acp"` for custom commands).
    pub async fn create_provider_instance(
        this: Instance<Self>,
        input: CreateProviderInstanceInputDto,
    ) -> Result<ProviderInstanceDto, String> {
        let host_id = host_id_from(&this)?;
        let config_val: Value = match input.config_json.as_deref().map(str::trim) {
            Some(raw) if !raw.is_empty() => serde_json::from_str(raw).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid provider instance config JSON: {err}"),
                    false,
                )
            })?,
            _ => json!({}),
        };
        if !config_val.is_object() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "provider instance config must be a JSON object",
                false,
            ));
        }
        let mut msg = json!({
            "type": "lyrel.provider_instance.create.request",
            "instanceId": input.instance_id,
            "extends": input.extends,
            "displayName": input.display_name,
            "config": config_val,
            "isolateCredentials": input.isolate_credentials.unwrap_or(false),
        });
        if let Some(dir) = input.credentials_dir.filter(|s| !s.trim().is_empty()) {
            msg["credentialsDir"] = Value::String(dir);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        Ok(parse_provider_instance_single(&resp))
    }

    /// Updates an existing **Provider instance** (`lyrel.provider_instance.update.request`).
    pub async fn update_provider_instance(
        this: Instance<Self>,
        instance_id: String,
        patch: UpdateProviderInstanceInputDto,
    ) -> Result<ProviderInstanceDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "lyrel.provider_instance.update.request",
            "instanceId": instance_id,
        });
        if let Some(name) = patch.display_name {
            msg["displayName"] = Value::String(name);
        }
        if let Some(raw) = patch.config_json {
            let trimmed = raw.trim();
            let parsed: Value = if trimmed.is_empty() {
                json!({})
            } else {
                serde_json::from_str(trimmed).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid provider instance config JSON: {err}"),
                        false,
                    )
                })?
            };
            if !parsed.is_object() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "provider instance config must be a JSON object",
                    false,
                ));
            }
            msg["config"] = parsed;
        }
        if patch.clear_credentials_dir == Some(true) {
            msg["credentialsDir"] = Value::Null;
        } else if let Some(dir) = patch.credentials_dir.filter(|s| !s.trim().is_empty()) {
            msg["credentialsDir"] = Value::String(dir);
        }
        if let Some(iso) = patch.isolate_credentials {
            msg["isolateCredentials"] = Value::Bool(iso);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        Ok(parse_provider_instance_single(&resp))
    }

    /// Deletes a **Provider instance** (`lyrel.provider_instance.delete.request`).
    pub async fn delete_provider_instance(
        this: Instance<Self>,
        instance_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider_instance.delete.request",
                "instanceId": instance_id,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(resp
            .get("payload")
            .and_then(|p| p.get("deleted"))
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Inspects CLI installation status (`provider.installation.inspect.request`).
    pub async fn inspect_provider_installation(
        this: Instance<Self>,
        provider: String,
        refresh: Option<bool>,
    ) -> Result<ProviderInstallationInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider.installation.inspect.request",
                "provider": provider,
                "refresh": refresh.unwrap_or(false),
            }),
            true,
            25_000,
        )
        .await?;
        Ok(parse_installation_info(&resp))
    }

    /// Checks whether CLI updates are available (`provider.installation.check_updates.request`).
    pub async fn check_provider_updates(
        this: Instance<Self>,
        provider: String,
        refresh: Option<bool>,
    ) -> Result<ProviderUpdateCheckResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider.installation.check_updates.request",
                "provider": provider,
                "refresh": refresh.unwrap_or(false),
            }),
            true,
            30_000,
        )
        .await?;
        Ok(parse_update_check_result(&resp))
    }

    /// Runs a mutually-exclusive provider CLI update (`provider.installation.update.request`).
    pub async fn update_provider_installation(
        this: Instance<Self>,
        provider: String,
    ) -> Result<ProviderUpdateOutcomeDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider.installation.update.request",
                "provider": provider,
            }),
            false,
            180_000,
        )
        .await?;
        Ok(parse_update_outcome(&resp))
    }

    /// Switches an existing agent session to another provider (`agent.provider.switch.request`).
    pub async fn switch_agent_provider(
        this: Instance<Self>,
        input: SwitchAgentProviderInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.provider.switch.request",
            "agentId": input.agent_id,
            "provider": input.provider,
        });
        if let Some(m) = input.model {
            msg["model"] = Value::String(m);
        }
        if let Some(mode) = input.mode_id {
            msg["modeId"] = Value::String(mode);
        }
        if let Some(th) = input.thinking_option_id {
            msg["thinkingOptionId"] = Value::String(th);
        }
        if let Some(raw_opts) = input.provider_options_json.as_deref().map(str::trim)
            && !raw_opts.is_empty()
        {
            let parsed: Value = serde_json::from_str(raw_opts).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid providerOptions JSON: {err}"),
                    false,
                )
            })?;
            if !parsed.is_object() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "providerOptions must be a JSON object",
                    false,
                ));
            }
            msg["providerOptions"] = parsed;
        }
        if let Some(behavior) = input.active_turn_behavior {
            msg["activeTurnBehavior"] = Value::String(behavior);
        }
        if let Some(clear_perms) = input.clear_pending_permissions {
            msg["clearPendingPermissions"] = Value::Bool(clear_perms);
        }
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Sets an agent session's active model (`set_agent_model_request`).
    pub async fn set_agent_model(
        this: Instance<Self>,
        agent_id: String,
        model_id: Option<String>,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_agent_model_request",
            "agentId": agent_id,
            "modelId": model_id,
        });
        if let Some(exp) = expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Sets an agent session's active mode (`set_agent_mode_request`).
    pub async fn set_agent_mode(
        this: Instance<Self>,
        agent_id: String,
        mode_id: String,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_agent_mode_request",
            "agentId": agent_id,
            "modeId": mode_id,
        });
        if let Some(exp) = expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Sets an agent session's active thinking option (`set_agent_thinking_request`).
    pub async fn set_agent_thinking(
        this: Instance<Self>,
        agent_id: String,
        thinking_option_id: Option<String>,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_agent_thinking_request",
            "agentId": agent_id,
            "thinkingOptionId": thinking_option_id,
        });
        if let Some(exp) = expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Applies bundled model/mode/thinking/options to an agent session (`agent.config.apply.request`).
    pub async fn apply_agent_config(
        this: Instance<Self>,
        input: ApplyAgentConfigInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut config = serde_json::Map::new();
        if input.clear_model == Some(true) {
            config.insert("modelId".to_owned(), Value::Null);
        } else if let Some(m) = input.model_id {
            config.insert("modelId".to_owned(), Value::String(m));
        }
        if let Some(mode) = input.mode_id {
            config.insert("modeId".to_owned(), Value::String(mode));
        }
        if input.clear_thinking == Some(true) {
            config.insert("thinkingOptionId".to_owned(), Value::Null);
        } else if let Some(th) = input.thinking_option_id {
            config.insert("thinkingOptionId".to_owned(), Value::String(th));
        }
        if let Some(raw_opts) = input.options_json.as_deref().map(str::trim)
            && !raw_opts.is_empty()
        {
            let parsed: Value = serde_json::from_str(raw_opts).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid config options JSON: {err}"),
                    false,
                )
            })?;
            if !parsed.is_object() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "config options must be a JSON object",
                    false,
                ));
            }
            config.insert("options".to_owned(), parsed);
        }
        let mut msg = json!({
            "type": "agent.config.apply.request",
            "agentId": input.agent_id,
            "config": Value::Object(config),
        });
        if let Some(exp) = input.expected_provider {
            msg["expectedProvider"] = Value::String(exp);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Fetches troubleshooting diagnostics for a provider (`provider_diagnostic_request`).
    pub async fn get_provider_diagnostic(
        this: Instance<Self>,
        provider: String,
    ) -> Result<ProviderDiagnosticDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "provider_diagnostic_request",
                "provider": provider,
            }),
            true,
            30_000,
        )
        .await?;
        Ok(parse_provider_diagnostic(&resp))
    }

    /// Reads persisted provider ordering and per-provider preferences (`lyrel.provider.preferences_get.request`).
    pub async fn get_provider_preferences(
        this: Instance<Self>,
    ) -> Result<ProviderPreferencesDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.provider.preferences_get.request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_provider_preferences(&resp))
    }

    /// Updates persisted provider preferences (`lyrel.provider.preferences_set.request`).
    pub async fn set_provider_preferences(
        this: Instance<Self>,
        input: SetProviderPreferencesInputDto,
    ) -> Result<ProviderPreferencesDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = if let Some(provider) = input.provider.filter(|s| !s.trim().is_empty()) {
            let mut entry = serde_json::Map::new();
            if let Some(enabled) = input.enabled {
                entry.insert("enabled".to_owned(), Value::Bool(enabled));
            }
            if let Some(raw_env) = input.custom_env_json.as_deref().map(str::trim)
                && !raw_env.is_empty()
            {
                let parsed: Value = serde_json::from_str(raw_env).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid customEnv JSON: {err}"),
                        false,
                    )
                })?;
                if !parsed.is_object() {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "customEnv must be a JSON object",
                        false,
                    ));
                }
                entry.insert("customEnv".to_owned(), parsed);
            }
            if let Some(args) = input.custom_args {
                entry.insert("customArgs".to_owned(), json!(args));
            }
            if let Some(model) = input.default_model {
                entry.insert("defaultModel".to_owned(), Value::String(model));
            }
            if let Some(mode) = input.default_mode {
                entry.insert("defaultMode".to_owned(), Value::String(mode));
            }
            if let Some(thinking) = input.default_thinking {
                entry.insert("defaultThinking".to_owned(), Value::String(thinking));
            }
            if let Some(raw_opts) = input.provider_options_json.as_deref().map(str::trim)
                && !raw_opts.is_empty()
            {
                let parsed: Value = serde_json::from_str(raw_opts).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid providerOptions JSON: {err}"),
                        false,
                    )
                })?;
                if !parsed.is_object() {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "providerOptions must be a JSON object",
                        false,
                    ));
                }
                entry.insert("providerOptions".to_owned(), parsed);
            }
            json!({
                "type": "lyrel.provider.preferences_set.request",
                "provider": provider,
                "preferences": Value::Object(entry),
            })
        } else {
            let mut prefs = serde_json::Map::new();
            if let Some(order) = input.order {
                prefs.insert("order".to_owned(), json!(order));
            }
            if let Some(raw_overrides) = input.overrides_json.as_deref().map(str::trim)
                && !raw_overrides.is_empty()
            {
                let parsed: Value = serde_json::from_str(raw_overrides).map_err(|err| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("invalid overrides JSON: {err}"),
                        false,
                    )
                })?;
                if !parsed.is_object() {
                    return Err(coded_error(
                        CODE_INVALID_ARGUMENT,
                        "overrides must be a JSON object",
                        false,
                    ));
                }
                prefs.insert("overrides".to_owned(), parsed);
            }
            json!({
                "type": "lyrel.provider.preferences_set.request",
                "preferences": Value::Object(prefs),
            })
        };
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        Ok(parse_provider_preferences(&resp))
    }

    /// Persists explicit provider display ordering (`lyrel.provider.order_set.request`).
    pub async fn set_provider_order(
        this: Instance<Self>,
        order: Vec<String>,
    ) -> Result<ProviderPreferencesDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider.order_set.request",
                "order": order,
            }),
            false,
            10_000,
        )
        .await?;
        Ok(parse_provider_preferences(&resp))
    }

    /// Sets or clears a workspace's custom title.
    pub async fn set_workspace_title(
        this: Instance<Self>,
        workspace_id: String,
        title: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.title.set.request", "workspaceId": workspace_id, "title": title }),
            true,
            10_000,
        )
        .await
    }

    /// Pins or unpins a workspace.
    pub async fn set_workspace_pin(
        this: Instance<Self>,
        workspace_id: String,
        pinned: bool,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.pin.set.request", "workspaceId": workspace_id, "pinned": pinned }),
            true,
            10_000,
        )
        .await
    }

    /// Lists workspace labels for this host (updates independent per-Host `ReplicaCache` replica).
    pub async fn list_workspace_labels(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let cache = core().replica_cache();
        match send_host_rpc(
            &host_id,
            json!({ "type": "workspace.label.list.request" }),
            true,
            10_000,
        )
        .await
        {
            Ok(resp) => {
                if let Some(arr) = resp
                    .get("payload")
                    .and_then(|p| p.get("labels"))
                    .and_then(Value::as_array)
                {
                    let labels: Vec<CachedWorkspaceLabel> = arr
                        .iter()
                        .filter_map(|item| {
                            Some(CachedWorkspaceLabel {
                                name: item.get("name")?.as_str()?.to_owned(),
                                color: item.get("color")?.as_str()?.to_owned(),
                            })
                        })
                        .collect();
                    let _ = cache.set_host_labels(&host_id, &labels);
                }
                Ok(resp)
            }
            Err(err) => {
                if let Ok(labels) = cache.get_host_labels(&host_id)
                    && !labels.is_empty()
                {
                    return Ok(json!({
                        "type": "workspace.label.list.response",
                        "fromCache": true,
                        "payload": { "labels": labels },
                    }));
                }
                Err(err)
            }
        }
    }

    /// Assigns or removes a label on a workspace.
    pub async fn set_workspace_label_assignment(
        this: Instance<Self>,
        workspace_id: String,
        label: String,
        assigned: bool,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.label.assignment.set.request",
                "workspaceId": workspace_id,
                "label": label,
                "assigned": assigned,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Renames or recolors a workspace label.
    pub async fn update_workspace_label(
        this: Instance<Self>,
        name: String,
        new_name: Option<String>,
        color: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.label.update.request",
                "name": name,
                "newName": new_name,
                "color": color,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Deletes a workspace label.
    pub async fn delete_workspace_label(
        this: Instance<Self>,
        name: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "workspace.label.delete.request", "name": name }),
            false,
            10_000,
        )
        .await
    }

    /// Sends a prompt to an agent session (canonical Paseo `messageId` + `activeTurnBehavior` + compat fields).
    pub async fn send_prompt(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": agent_id,
            "text": "",
            "attachments": [],
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        if let Some(obj) = msg.as_object_mut() {
            if !obj.contains_key("attachments")
                || obj.get("attachments").is_some_and(Value::is_null)
            {
                obj.insert("attachments".to_owned(), Value::Array(Vec::new()));
            }
            if !obj.contains_key("messageId")
                && let Some(cid) = obj.get("clientMessageId").cloned()
            {
                obj.insert("messageId".to_owned(), cid);
            }
            if !obj.contains_key("activeTurnBehavior")
                && let Some(urg) = obj.get("urgency").cloned()
            {
                obj.insert("activeTurnBehavior".to_owned(), urg);
            }
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Steers an active agent turn (`send_agent_message_request` with `activeTurnBehavior: "steer"` and compat `urgency`).
    pub async fn steer_agent(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": agent_id,
            "text": "",
            "attachments": [],
            "urgency": "steer",
            "activeTurnBehavior": "steer",
        });
        merge_payload_preserving_reserved(
            &mut msg,
            payload,
            &["type", "agentId", "urgency", "activeTurnBehavior"],
        );
        if let Some(obj) = msg.as_object_mut() {
            if !obj.contains_key("attachments")
                || obj.get("attachments").is_some_and(Value::is_null)
            {
                obj.insert("attachments".to_owned(), Value::Array(Vec::new()));
            }
            if !obj.contains_key("messageId")
                && let Some(cid) = obj.get("clientMessageId").cloned()
            {
                obj.insert("messageId".to_owned(), cid);
            }
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Interrupts the active agent turn.
    pub async fn interrupt_agent(this: Instance<Self>, agent_id: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "cancel_agent_request", "agentId": agent_id }),
            false,
            10_000,
        )
        .await
    }

    /// Executes an agent message queue operation (`list`, `sync`, `edit`, `reorder`, `resume`, `withdraw`/`remove`, `promote`).
    pub async fn queue_operation(
        this: Instance<Self>,
        agent_id: String,
        action: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let (msg_type, idempotent, mut msg) = match action.as_str() {
            "list" => (
                "lyrel.queue.list.request".to_owned(),
                true,
                json!({ "type": "lyrel.queue.list.request", "agentId": agent_id }),
            ),
            "sync" => (
                "agent.queue.sync.request".to_owned(),
                true,
                json!({ "type": "agent.queue.sync.request", "args": { "agentId": agent_id } }),
            ),
            "edit" => (
                "lyrel.queue.edit.request".to_owned(),
                false,
                json!({ "type": "lyrel.queue.edit.request", "agentId": agent_id }),
            ),
            "reorder" => (
                "lyrel.queue.reorder.request".to_owned(),
                false,
                json!({ "type": "lyrel.queue.reorder.request", "agentId": agent_id }),
            ),
            "resume" => (
                "lyrel.queue.resume.request".to_owned(),
                false,
                json!({ "type": "lyrel.queue.resume.request", "agentId": agent_id }),
            ),
            "withdraw" | "remove" => (
                "agent.queue.withdraw.request".to_owned(),
                false,
                json!({ "type": "agent.queue.withdraw.request", "agentId": agent_id }),
            ),
            "promote" => (
                "agent.queue.promote.request".to_owned(),
                false,
                json!({ "type": "agent.queue.promote.request", "agentId": agent_id }),
            ),
            other => {
                let tag = format!("agent.queue.{other}.request");
                (
                    tag.clone(),
                    false,
                    json!({ "type": tag, "agentId": agent_id }),
                )
            }
        };
        if msg_type != "agent.queue.sync.request" {
            merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        }
        send_host_rpc(&host_id, msg, idempotent, 10_000).await
    }

    /// Lists read-only provider `child_session` subagent scopes belonging to `agent_id`.
    pub async fn list_subagents(this: Instance<Self>, agent_id: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.provider_subagents.list.request", "agentId": agent_id }),
            true,
            10_000,
        )
        .await
    }

    /// Fetches the read-only timeline page of a provider `child_session` subagent scope.
    pub async fn fetch_subagent_timeline(
        this: Instance<Self>,
        agent_id: String,
        subagent_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "agent.provider_subagents.timeline.get.request",
                "agentId": agent_id,
                "subagentId": subagent_id,
            }),
            true,
            10_000,
        )
        .await
    }

    /// Replies to a pending permission approval request (`agent_permission_response` wire contract,
    /// carrying both Lyrel flat fields and Paseo-compatible `response.behavior`).
    pub async fn reply_permission(
        this: Instance<Self>,
        agent_id: String,
        request_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent_permission_response",
            "agentId": agent_id,
            "permissionId": request_id,
            "cancelled": false,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId", "permissionId"]);
        if msg.get("response").is_none() {
            let explicit_behavior = msg.get("behavior").and_then(Value::as_str);
            let selected_option = msg
                .get("selectedActionId")
                .or_else(|| msg.get("optionId"))
                .and_then(Value::as_str);
            let cancelled = msg
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_reject = cancelled
                || explicit_behavior == Some("deny")
                || selected_option.is_some_and(|opt| {
                    let lower = opt.to_ascii_lowercase();
                    lower.starts_with("reject") || lower.starts_with("deny") || lower == "cancel"
                });
            let mut compat = serde_json::Map::new();
            compat.insert(
                "behavior".to_owned(),
                Value::String(if is_reject { "deny" } else { "allow" }.to_owned()),
            );
            if let Some(sel) = selected_option {
                compat.insert("selectedActionId".to_owned(), Value::String(sel.to_owned()));
            }
            if let Some(m) = msg.get("message").and_then(Value::as_str) {
                compat.insert("message".to_owned(), Value::String(m.to_owned()));
            }
            if let Some(obj) = msg.as_object_mut() {
                if !obj.contains_key("requestId") {
                    obj.insert("requestId".to_owned(), Value::String(request_id.clone()));
                }
                obj.insert("response".to_owned(), Value::Object(compat));
            }
        }
        send_host_rpc(&host_id, msg, false, 10_000).await
    }

    /// Replies to a pending structured question prompt (`agent_permission_response` wire contract,
    /// carrying both Lyrel `answers` and Paseo-compatible `response: { behavior, updatedInput }`).
    pub async fn reply_question(
        this: Instance<Self>,
        agent_id: String,
        request_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent_permission_response",
            "agentId": agent_id,
            "permissionId": request_id,
            "cancelled": false,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId", "permissionId"]);
        if msg.get("response").is_none() {
            let cancelled = msg
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut compat = serde_json::Map::new();
            compat.insert(
                "behavior".to_owned(),
                Value::String(if cancelled { "deny" } else { "allow" }.to_owned()),
            );
            if cancelled {
                let reason = msg
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Dismissed by user");
                compat.insert("message".to_owned(), Value::String(reason.to_owned()));
            } else if let Some(arr) = msg.get("answers").and_then(Value::as_array) {
                let mut answer_map = serde_json::Map::new();
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        let skipped = obj.get("skipped").and_then(Value::as_bool).unwrap_or(false);
                        if skipped {
                            continue;
                        }
                        let key = obj
                            .get("id")
                            .or_else(|| obj.get("question"))
                            .and_then(Value::as_str);
                        let val_str = obj
                            .get("value")
                            .or_else(|| obj.get("answer"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                obj.get("values").and_then(Value::as_array).map(|vs| {
                                    vs.iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                            });
                        if let (Some(q), Some(a)) = (key, val_str) {
                            answer_map.insert(q.to_owned(), Value::String(a));
                        }
                    }
                }
                compat.insert(
                    "updatedInput".to_owned(),
                    json!({ "answers": Value::Object(answer_map) }),
                );
            }
            if let Some(obj) = msg.as_object_mut() {
                obj.insert("response".to_owned(), Value::Object(compat));
            }
        }
        send_host_rpc(&host_id, msg, false, 10_000).await
    }

    /// Creates a new project directory under `parent_path` and registers it as a project (`project.create_directory.request`).
    pub async fn create_project_directory(
        this: Instance<Self>,
        parent_path: String,
        name: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "project.create_directory.request",
                "parentPath": parent_path,
                "name": name,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Clones a GitHub/Git repository into `target_directory` and registers it as a project (`project.github.clone.request`).
    pub async fn clone_github_project(
        this: Instance<Self>,
        repo: String,
        target_directory: String,
        clone_protocol: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "project.github.clone.request",
            "repo": repo,
            "targetDirectory": target_directory,
        });
        if let Some(proto) = clone_protocol {
            msg["cloneProtocol"] = Value::String(proto);
        }
        send_host_rpc(&host_id, msg, false, 60_000).await
    }

    /// Lists recent provider sessions available for import (`fetch_recent_provider_sessions_request`).
    pub async fn fetch_recent_provider_sessions(
        this: Instance<Self>,
        payload: Option<Value>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "fetch_recent_provider_sessions_request" });
        if let Some(p) = payload {
            merge_payload_preserving_reserved(&mut msg, p, &["type"]);
        }
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Imports an existing provider session into a workspace (`import_agent_request`).
    pub async fn import_agent(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "import_agent_request" });
        merge_payload_preserving_reserved(&mut msg, payload, &["type"]);
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Rewinds an agent timeline (append-only retirement via `agent.rewind.request` flat wire contract).
    pub async fn rewind_agent(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.rewind.request",
            "agentId": agent_id,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Forks an agent session into a new tab or workspace (`agent.fork_context.request` flat wire contract).
    /// Completed-turn forks include `boundarySeq`; live mid-run forks omit boundary fields.
    pub async fn fork_agent(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.fork_context.request",
            "sourceAgentId": agent_id,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "sourceAgentId", "agentId"]);
        send_host_rpc(&host_id, msg, false, 15_000).await
    }

    /// Manages a same-session Heartbeat reminder (`lyrel.heartbeat.{list,create,update,delete,trigger}.request` flat contract).
    pub async fn manage_heartbeat(
        this: Instance<Self>,
        agent_id: String,
        action: String,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let idempotent = action == "list";
        let mut msg = json!({
            "type": format!("lyrel.heartbeat.{action}.request"),
            "agentId": agent_id,
        });
        merge_payload_preserving_reserved(&mut msg, payload, &["type", "agentId"]);
        send_host_rpc(&host_id, msg, idempotent, 10_000).await
    }

    /// Requests filesystem directory suggestions (`@` mentions & remote Add Project).
    pub async fn directory_suggestions(
        this: Instance<Self>,
        cwd: String,
        query: String,
        options: Option<Value>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "directory_suggestions_request",
            "cwd": cwd,
            "query": query,
        });
        if let Some(opts) = options {
            merge_payload_preserving_reserved(&mut msg, opts, &["type", "cwd", "query"]);
        }
        send_host_rpc(&host_id, msg, true, 10_000).await
    }

    /// Uploads a binary attachment over the daemon's `file-transfer` (`0x10..=0x12`) frames.
    pub async fn upload_attachment(
        this: Instance<Self>,
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, file_name, mime_type, bytes);
            Err(feature_unavailable_error(
                "HostApi.uploadAttachment",
                "binary WS upload is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            client_runtime()
                .spawn(async move {
                    conn.upload_file_binary(&file_name, &mime_type, bytes, Duration::from_secs(30))
                        .await
                })
                .await
                .map_err(|err| format!("upload task join error: {err}"))?
        }
    }

    /// Stores an exact `TextView.plainText` string for `item_id` inside the Rust-owned
    /// `TimelineReducer` so `findInPane` emits exact UTF-16 offsets for rendered Markdown.
    pub fn set_pane_find_plain_text(&self, agent_id: String, item_id: String, plain_text: String) {
        let mut reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let reducer = reducers
            .entry((self.host_id.clone(), agent_id.clone()))
            .or_insert_with(|| TimelineReducerCore::new(agent_id, COALESCE_DEFAULT_MS));
        reducer.set_plain_text_override(&item_id, &plain_text);
    }

    /// Searches across loaded and historical reduced timeline items maintained in `lyrel-native`,
    /// returning UTF-16 `TextViewRange` offsets and wrapped `activeIndex`.
    /// Note: NSH 0.12.0 `TextView.searchMatches` skips code blocks, formulas, and images.
    pub async fn find_in_pane(
        this: Instance<Self>,
        agent_id: String,
        query: String,
        active_index: Option<i64>,
    ) -> Result<PaneFindResultDto, String> {
        let host_id = host_id_from(&this)?;
        let reducers = core()
            .timeline_reducers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(reducer) = reducers.get(&(host_id, agent_id.clone())) {
            Ok(reducer.find_in_pane(&query, active_index))
        } else {
            Ok(PaneFindResultDto {
                agent_id,
                query: query.trim().to_owned(),
                total_matches: 0,
                active_index: None,
                active_item_id: None,
                matches: Vec::new(),
                note: PANE_FIND_LIMITATION_NOTE.to_owned(),
            })
        }
    }

    /// Lists active **Terminals** on this host, optionally filtered by `cwd` or `workspace_id`.
    pub async fn list_terminals(
        this: Instance<Self>,
        cwd: Option<String>,
        workspace_id: Option<String>,
    ) -> Result<Vec<TerminalInfoDto>, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "list_terminals_request" });
        if let Some(c) = cwd {
            msg["cwd"] = Value::String(c);
        }
        if let Some(ws) = workspace_id {
            msg["workspaceId"] = Value::String(ws);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        Ok(parse_terminal_list(&resp))
    }

    /// Subscribes to terminal collection change events for a `cwd` / `workspace_id` scope.
    pub async fn subscribe_terminals(
        this: Instance<Self>,
        cwd: Option<String>,
        workspace_id: Option<String>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "subscribe_terminals_request" });
        if let Some(c) = cwd {
            msg["cwd"] = Value::String(c);
        }
        if let Some(ws) = workspace_id {
            msg["workspaceId"] = Value::String(ws);
        }
        let _ = send_host_rpc(&host_id, msg, true, 10_000).await?;
        Ok(())
    }

    /// Unsubscribes from terminal collection change events (fire-and-forget notification).
    pub async fn unsubscribe_terminals(
        this: Instance<Self>,
        cwd: Option<String>,
        workspace_id: Option<String>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, cwd, workspace_id);
            Err(feature_unavailable_error(
                "HostApi.unsubscribeTerminals",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            let mut msg = json!({ "type": "unsubscribe_terminals_request" });
            if let Some(c) = cwd {
                msg["cwd"] = Value::String(c);
            }
            if let Some(ws) = workspace_id {
                msg["workspaceId"] = Value::String(ws);
            }
            conn.send_session_notification(msg)
        }
    }

    /// Creates a new managed **Terminal** on the host (supporting **Terminal profile** selection).
    pub async fn create_terminal(
        this: Instance<Self>,
        input: CreateTerminalInputDto,
    ) -> Result<TerminalInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let rows = input.rows.unwrap_or(24).max(1);
        let cols = input.cols.unwrap_or(80).max(1);
        let mut msg = json!({
            "type": "create_terminal_request",
            "cwd": input.cwd,
            "size": { "rows": rows, "cols": cols },
        });
        if let Some(ws) = input.workspace_id {
            msg["workspaceId"] = Value::String(ws);
        }
        if let Some(name) = input.name {
            msg["name"] = Value::String(name);
        }
        if let Some(agent_id) = input.agent_id {
            msg["agentId"] = Value::String(agent_id);
        }
        if let Some(cmd) = input.command {
            msg["command"] = Value::String(cmd);
        }
        if let Some(args) = input.args {
            msg["args"] = json!(args);
        }
        if let Some(profile_id) = input.profile_id {
            msg["profileId"] = Value::String(profile_id);
        }
        let resp = send_host_rpc(&host_id, msg, false, 20_000).await?;
        Ok(parse_terminal_single(&resp))
    }

    /// Renames a managed **Terminal** (`terminal.rename.request`).
    pub async fn rename_terminal(
        this: Instance<Self>,
        terminal_id: String,
        title: String,
    ) -> Result<TerminalInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "terminal.rename.request",
                "terminalId": terminal_id,
                "title": title,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_single(&resp))
    }

    /// Subscribes this connection to a **Terminal**'s multiplexed binary stream (`0x01`–`0x08`).
    /// Register `onTerminalEvent(terminalId, ...)` first so replay frames are never missed.
    pub async fn subscribe_terminal(
        this: Instance<Self>,
        terminal_id: String,
        max_history_lines: Option<u32>,
    ) -> Result<TerminalSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "subscribe_terminal_request",
            "terminalId": terminal_id,
        });
        if let Some(max_lines) = max_history_lines {
            msg["restore"] = json!({ "maxHistoryLines": max_lines });
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        Ok(parse_terminal_subscribe_result(&resp))
    }

    /// Unsubscribes from a **Terminal** binary stream slot and releases client-side replay state.
    pub async fn unsubscribe_terminal(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id);
            Err(feature_unavailable_error(
                "HostApi.unsubscribeTerminal",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            conn.unregister_terminal_slot(&terminal_id);
            let msg = json!({
                "type": "unsubscribe_terminal_request",
                "terminalId": terminal_id,
            });
            conn.send_session_notification(msg)
        }
    }

    /// Registers a single-writer stream listener for `terminal_id` (or `"*"` for all terminals
    /// on this host). Returns a `Stop` cleanup handle.
    ///
    /// Note: callers outside `AppShell` must ensure the `HostRuntime` pump is running first
    /// (e.g. `await HostRuntime.hosts()` or `await HostRuntime.onEvent(...)`), because NSH
    /// `#[class]` calls do not bind a reactive runtime for `spawn()`.
    pub fn on_terminal_event(
        &self,
        terminal_id: String,
        #[args(event)] listener: Callback<TerminalStreamEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_TERMINAL_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(id, (host_id, terminal_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_TERMINAL_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Sends raw keyboard/paste bytes over binary `Input (0x02)` frame on the subscribed slot.
    pub async fn send_terminal_input(
        this: Instance<Self>,
        terminal_id: String,
        data: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id, data);
            Err(feature_unavailable_error(
                "HostApi.sendTerminalInput",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            conn.send_terminal_input(&terminal_id, data.as_bytes())
        }
    }

    /// Sends a binary `Resize (0x03)` frame with explicit `intent: "claim" | "update"`.
    pub async fn resize_terminal(
        this: Instance<Self>,
        terminal_id: String,
        rows: u32,
        cols: u32,
        intent: TerminalResizeIntentKind,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, terminal_id, rows, cols, intent);
            Err(feature_unavailable_error(
                "HostApi.resizeTerminal",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            conn.send_terminal_resize(&terminal_id, rows, cols, intent.to_protocol())
        }
    }

    /// Kills a managed **Terminal** (`kill_terminal_request`).
    pub async fn kill_terminal(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalInfoDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "kill_terminal_request",
                "terminalId": terminal_id,
            }),
            false,
            10_000,
        )
        .await?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Ok(conn) = core().get_conn(&host_id) {
            conn.unregister_terminal_slot(&terminal_id);
        }
        Ok(parse_terminal_single(&resp))
    }

    /// Captures rendered terminal text/scrollback (`capture_terminal_request`).
    pub async fn capture_terminal(
        this: Instance<Self>,
        terminal_id: String,
        start: Option<i64>,
        end: Option<i64>,
        strip_ansi: Option<bool>,
    ) -> Result<String, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "capture_terminal_request",
            "terminalId": terminal_id,
            "stripAnsi": strip_ansi.unwrap_or(true),
        });
        if let Some(s) = start {
            msg["start"] = json!(s);
        }
        if let Some(e) = end {
            msg["end"] = json!(e);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        Ok(parse_capture_output(&resp))
    }

    /// Lists available **Terminal profiles** (`lyrel.terminal_profile.list.request`).
    pub async fn list_terminal_profiles(
        this: Instance<Self>,
    ) -> Result<Vec<TerminalProfileDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.terminal_profile.list.request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_profiles(&resp))
    }

    /// Creates or updates a **Terminal profile** (`lyrel.terminal_profile.upsert.request`).
    pub async fn upsert_terminal_profile(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "lyrel.terminal_profile.upsert.request" });
        merge_payload_preserving_reserved(&mut msg, payload, &["type"]);
        send_host_rpc(&host_id, msg, true, 10_000).await
    }

    /// Deletes a custom **Terminal profile** (`lyrel.terminal_profile.delete.request`).
    pub async fn delete_terminal_profile(
        this: Instance<Self>,
        profile_id: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.terminal_profile.delete.request",
                "profileId": profile_id,
            }),
            true,
            10_000,
        )
        .await
    }

    /// Reads the host's persisted **Terminal profile** defaults (`lyrel.terminal_profile.config.get.request`).
    pub async fn get_terminal_profile_config(
        this: Instance<Self>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.terminal_profile.config.get.request" }),
            true,
            10_000,
        )
        .await
    }

    /// Updates the host's persisted **Terminal profile** defaults (`lyrel.terminal_profile.config.set.request`).
    pub async fn set_terminal_profile_config(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "lyrel.terminal_profile.config.set.request" });
        merge_payload_preserving_reserved(&mut msg, payload, &["type"]);
        send_host_rpc(&host_id, msg, true, 10_000).await
    }

    /// Reads the host's persisted daemon config JSON (`get_daemon_config_request`).
    pub async fn get_daemon_config(
        this: Instance<Self>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "get_daemon_config_request" }),
            false,
            10_000,
        )
        .await
    }

    /// Patches the host's persisted daemon config JSON (`set_daemon_config_request`).
    pub async fn set_daemon_config(
        this: Instance<Self>,
        config: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "set_daemon_config_request",
                "config": config,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Marks a **Terminal** focused, clearing any `finished` or `needs_input` attention state.
    pub async fn focus_terminal(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalActivityDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.terminal.focus.request",
                "terminalId": terminal_id,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_activity(&resp))
    }

    /// Marks a **Terminal** as read (clears `finished` only, preserves `needs_input`).
    pub async fn mark_terminal_read(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalActivityDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.terminal.mark_read.request",
                "terminalId": terminal_id,
            }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_terminal_activity(&resp))
    }

    // ── Slice 3: Static Forge manifest, Explorer/FS, Diff (`0x40`–`0x42`), Git & Forge ──

    /// Returns the static 5-brand **Forge** manifest from `lyrel-protocol::forge_manifest`.
    pub fn forge_definitions(&self) -> Vec<ForgeDefinitionDto> {
        all_forge_definitions()
    }

    /// Lists entries inside a directory via `file_explorer_request` (`mode: "list"`).
    pub async fn file_explorer_list(
        this: Instance<Self>,
        cwd: String,
        path: Option<String>,
    ) -> Result<FsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "file_explorer_request",
            "cwd": cwd,
            "mode": "list",
        });
        if let Some(p) = path {
            msg["path"] = Value::String(p);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        Ok(parse_fs_list(&resp))
    }

    /// Reads file contents & metadata via `file_explorer_request` (`mode: "file"`).
    pub async fn file_explorer_read(
        this: Instance<Self>,
        cwd: String,
        path: String,
        accept_binary: Option<bool>,
        max_bytes: Option<u64>,
        if_revision: Option<String>,
    ) -> Result<FsFileReadResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "file_explorer_request",
            "cwd": cwd,
            "path": path,
            "mode": "file",
        });
        if let Some(ab) = accept_binary {
            msg["acceptBinary"] = Value::Bool(ab);
        }
        if let Some(mb) = max_bytes {
            msg["maxBytes"] = json!(mb);
        }
        if let Some(rev) = if_revision {
            msg["ifRevision"] = Value::String(rev);
        }
        let resp = send_host_rpc(&host_id, msg, true, 20_000).await?;
        Ok(parse_fs_file_read(&resp))
    }

    /// Writes a file atomically with optimistic concurrency locking (`fs.file.write.request`).
    pub async fn fs_file_write(
        this: Instance<Self>,
        input: FsFileWriteInputDto,
    ) -> Result<FsFileWriteResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "fs.file.write.request",
            "cwd": input.cwd,
            "path": input.path,
            "content": input.content,
            "expectedModifiedAt": input.expected_modified_at,
        });
        if let Some(enc) = input.content_encoding {
            msg["contentEncoding"] = Value::String(enc);
        }
        if let Some(rev) = input.expected_revision {
            msg["expectedRevision"] = Value::String(rev);
        }
        let resp = send_host_rpc(&host_id, msg, false, 20_000).await?;
        Ok(parse_fs_file_write(&resp))
    }

    /// Subscribes to live disk updates for `path` inside `(serverId, cwd)`, multiplexing sibling
    /// workspaces sharing the same `(serverId, cwd, path)` onto one daemon subscription.
    pub async fn fs_file_subscribe(
        this: Instance<Self>,
        cwd: String,
        path: String,
        consumer_id: Option<String>,
    ) -> Result<FsFileSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let server_id = core().server_id_for_host(&host_id);
        let norm_path = path.trim().replace('\\', "/");
        let consumer = consumer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_owned();
        let key = DirSubKey::new(&host_id, &server_id, &cwd, &format!("fs:{norm_path}"));

        let acquire = core()
            .fs_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire(key.clone(), &consumer);
        if let MuxAcquireOutcome::Reuse {
            subscription_id: Some(sub_id),
            ..
        } = acquire
        {
            return Ok(FsFileSubscribeResultDto {
                subscription_id: sub_id,
                path: norm_path,
                revision: None,
                modified_at: None,
                reused: true,
            });
        }

        let res = send_host_rpc(
            &host_id,
            json!({
                "type": "fs.file.subscribe.request",
                "cwd": cwd,
                "path": norm_path,
            }),
            true,
            15_000,
        )
        .await;
        match res {
            Ok(resp) => {
                let dto = parse_fs_file_subscribe(&resp, false);
                core()
                    .fs_mux
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .bind_server_subscription(&key, dto.subscription_id.clone(), None);
                Ok(dto)
            }
            Err(err) => {
                core()
                    .fs_mux
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .release(&key, &consumer);
                Err(err)
            }
        }
    }

    /// Releases one consumer reference on a multiplexed `(serverId, cwd, path)` file subscription.
    /// Sends `fs.file.unsubscribe.request` only when the last consumer detaches.
    pub async fn fs_file_unsubscribe(
        this: Instance<Self>,
        cwd: String,
        path: String,
        consumer_id: Option<String>,
        subscription_id: Option<String>,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let server_id = core().server_id_for_host(&host_id);
        let norm_path = path.trim().replace('\\', "/");
        let consumer = consumer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        let key = DirSubKey::new(&host_id, &server_id, &cwd, &format!("fs:{norm_path}"));

        let release = {
            let mut mux = core().fs_mux.lock().unwrap_or_else(|e| e.into_inner());
            let r = mux.release(&key, consumer);
            if r == MuxReleaseOutcome::NotFound
                && let Some(ref sid) = subscription_id
            {
                mux.release_by_subscription_id(&host_id, sid, Some(consumer))
            } else {
                r
            }
        };

        match release {
            MuxReleaseOutcome::StillActive { .. } => Ok(false),
            MuxReleaseOutcome::NeedUnsubscribe {
                subscription_id: sub_id,
                ..
            } => {
                if let Some(id) = sub_id.or(subscription_id) {
                    let _ = send_host_rpc(
                        &host_id,
                        json!({
                            "type": "fs.file.unsubscribe.request",
                            "subscriptionId": id,
                        }),
                        true,
                        10_000,
                    )
                    .await?;
                }
                Ok(true)
            }
            MuxReleaseOutcome::NotFound => {
                if let Some(id) = subscription_id {
                    let _ = send_host_rpc(
                        &host_id,
                        json!({
                            "type": "fs.file.unsubscribe.request",
                            "subscriptionId": id,
                        }),
                        true,
                        10_000,
                    )
                    .await?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
        }
    }

    /// Creates a new file or directory via `fs.entry.create.request`.
    pub async fn fs_entry_create(
        this: Instance<Self>,
        cwd: String,
        parent_path: String,
        name: String,
        kind: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.create.request",
                "cwd": cwd,
                "parentPath": parent_path,
                "name": name,
                "kind": kind,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Renames a file or directory via `fs.entry.rename.request`.
    pub async fn fs_entry_rename(
        this: Instance<Self>,
        cwd: String,
        path: String,
        name: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.rename.request",
                "cwd": cwd,
                "path": path,
                "name": name,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Duplicates a file or directory via `fs.entry.duplicate.request`.
    pub async fn fs_entry_duplicate(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.duplicate.request",
                "cwd": cwd,
                "path": path,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Deletes a file or directory via `fs.entry.delete.request`.
    pub async fn fs_entry_delete(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "fs.entry.delete.request",
                "cwd": cwd,
                "path": path,
            }),
            false,
            15_000,
        )
        .await
    }

    /// Subscribes to live directory-tree change notifications via `lyrel.fs.directory.subscribe.request`.
    pub async fn subscribe_directory_watch(
        this: Instance<Self>,
        cwd: String,
        path: String,
        subscription_id: Option<String>,
    ) -> Result<DirectorySubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "lyrel.fs.directory.subscribe.request",
            "cwd": cwd,
            "path": path,
        });
        if let Some(sub_id) = subscription_id.filter(|s| !s.trim().is_empty()) {
            msg["subscriptionId"] = Value::String(sub_id);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        Ok(parse_directory_subscribe_result(&resp))
    }

    /// Unsubscribes from live directory-tree change notifications via `lyrel.fs.directory.unsubscribe.request`.
    pub async fn unsubscribe_directory_watch(
        this: Instance<Self>,
        subscription_id: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let _ = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.fs.directory.unsubscribe.request",
                "subscriptionId": subscription_id,
            }),
            false,
            15_000,
        )
        .await?;
        Ok(())
    }

    /// Reads local file bytes from a local filesystem path or `file://` URI (20 MiB cap).
    pub async fn read_local_file_bytes(
        this: Instance<Self>,
        uri_or_path: String,
    ) -> Result<LocalFileReadDto, String> {
        let _ = this;
        #[cfg(target_arch = "wasm32")]
        {
            read_local_file_bytes(&uri_or_path)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            client_runtime()
                .spawn_blocking(move || read_local_file_bytes(&uri_or_path))
                .await
                .map_err(|err| format!("read_local_file_bytes task join error: {err}"))?
        }
    }

    /// Issues a short-lived one-shot HTTP download token (`file_download_token_request`).
    pub async fn file_download_token(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<FileDownloadTokenDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "file_download_token_request",
                "cwd": cwd,
                "path": path,
            }),
            true,
            15_000,
        )
        .await?;
        Ok(parse_download_token(&resp))
    }

    /// Uploads a file via `256 KiB` sequential binary `file-transfer` (`0x10`–`0x12`) frames.
    pub async fn file_upload(
        this: Instance<Self>,
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<FileUploadResultDto, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, file_name, mime_type, bytes);
            Err(feature_unavailable_error(
                "HostApi.fileUpload",
                "binary WS upload is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            let resp = client_runtime()
                .spawn(async move {
                    conn.upload_file_binary(&file_name, &mime_type, bytes, Duration::from_secs(60))
                        .await
                })
                .await
                .map_err(|err| format!("upload task join error: {err}"))??;
            Ok(parse_file_upload_result(&resp))
        }
    }

    /// Registers a listener for reassembled binary diff snapshots (`0x40`–`0x42`) scoped to
    /// `cwd` (or `"*"` for all directories on this host).
    pub fn on_diff_event(
        &self,
        cwd: String,
        #[args(event)] listener: Callback<DiffStreamEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        let cwd_filter = if cwd == "*" {
            "*".to_owned()
        } else {
            normalize_dir_key_cwd(&cwd)
        };
        ENGINE_DIFF_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, cwd_filter, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_DIFF_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to binary `diff` frames (`0x40`–`0x42`) multiplexed by `(serverId, cwd, compare)`.
    pub async fn diff_subscribe(
        this: Instance<Self>,
        input: DiffSubscribeInputDto,
    ) -> Result<DiffSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let server_id = core().server_id_for_host(&host_id);
        let scope = format!(
            "diff:{}|{}|{}|{}|{}",
            input.base.trim(),
            input.head.trim(),
            input.merge_base.as_deref().unwrap_or(""),
            u8::from(input.ignore_whitespace.unwrap_or(false)),
            u8::from(input.highlight.unwrap_or(true)),
        );
        let consumer = input
            .consumer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_owned();
        let key = DirSubKey::new(&host_id, &server_id, &input.cwd, &scope);

        let acquire = core()
            .diff_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire(key.clone(), &consumer);
        if let MuxAcquireOutcome::Reuse {
            subscription_id: Some(sub_id),
            slot: Some(slot),
            ..
        } = acquire
        {
            return Ok(DiffSubscribeResultDto {
                subscription_id: sub_id,
                slot: slot as u32,
                revision: 0,
                compare_key: scope,
                base_sha: String::new(),
                head_sha: String::new(),
                merge_base_sha: String::new(),
                diff_too_large: false,
                omitted: Vec::new(),
                entry_count: 0,
                reused: true,
            });
        }

        #[cfg(target_arch = "wasm32")]
        {
            core()
                .diff_mux
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .release(&key, &consumer);
            Err(feature_unavailable_error(
                "HostApi.diffSubscribe",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = match core().get_conn(&host_id) {
                Ok(c) => c,
                Err(err) => {
                    core()
                        .diff_mux
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .release(&key, &consumer);
                    return Err(err);
                }
            };
            let req_id = conn.next_request_id("diff_sub");
            conn.register_pending_diff_cwd(req_id.clone(), input.cwd.clone());
            let mut msg = json!({
                "type": "diff.subscribe.request",
                "requestId": req_id,
                "cwd": input.cwd,
                "base": input.base,
                "head": input.head,
            });
            if let Some(mb) = input.merge_base {
                msg["mergeBase"] = Value::String(mb);
            }
            if let Some(iw) = input.ignore_whitespace {
                msg["ignoreWhitespace"] = Value::Bool(iw);
            }
            if let Some(hl) = input.highlight {
                msg["highlight"] = Value::Bool(hl);
            }

            let conn_for_call = conn.clone();
            let res = client_runtime()
                .spawn(async move {
                    conn_for_call
                        .send_rpc(msg, true, Duration::from_secs(20))
                        .await
                })
                .await
                .map_err(|err| format!("diff subscribe task join error: {err}"))?;
            match res {
                Ok(resp) => {
                    let dto = parse_diff_subscribe_result(&resp, false);
                    core()
                        .diff_mux
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .bind_server_subscription(
                            &key,
                            dto.subscription_id.clone(),
                            Some(dto.slot.min(u8::MAX as u32) as u8),
                        );
                    Ok(dto)
                }
                Err(err) => {
                    conn.remove_pending_diff_cwd(&req_id);
                    core()
                        .diff_mux
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .release(&key, &consumer);
                    Err(err)
                }
            }
        }
    }

    /// Releases one consumer reference on a multiplexed `(serverId, cwd, compare)` diff
    /// subscription; sends `diff.unsubscribe.request` only when the last consumer detaches.
    pub async fn diff_unsubscribe(
        this: Instance<Self>,
        subscription_id: String,
        consumer_id: Option<String>,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let release = core()
            .diff_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .release_by_subscription_id(&host_id, &subscription_id, consumer_id.as_deref());
        match release {
            MuxReleaseOutcome::StillActive { .. } => Ok(false),
            MuxReleaseOutcome::NeedUnsubscribe {
                subscription_id: sub_id,
                slot,
            } => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Ok(conn) = core().get_conn(&host_id) {
                    if let Some(s) = slot {
                        conn.unregister_diff_slot(s);
                    }
                    let id = sub_id.unwrap_or(subscription_id);
                    let _ = conn.send_session_notification(json!({
                        "type": "diff.unsubscribe.request",
                        "subscriptionId": id,
                    }));
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = (sub_id, slot, subscription_id);
                }
                Ok(true)
            }
            MuxReleaseOutcome::NotFound => Ok(false),
        }
    }

    /// Fetches a one-shot diff snapshot via `checkout.diff.get.request`.
    pub async fn checkout_diff_get(
        this: Instance<Self>,
        cwd: String,
        compare: Value,
    ) -> Result<DiffSnapshotDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.diff.get.request",
                "cwd": cwd,
                "compare": compare,
            }),
            true,
            20_000,
        )
        .await?;
        Ok(parse_checkout_diff_snapshot(&resp))
    }

    /// Fetches directory-backed Git status (`checkout_status_request`).
    pub async fn checkout_status(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_status_request", "cwd": cwd }),
            true,
            15_000,
        )
        .await
    }

    /// Forces a fresh Git status refresh (`checkout.refresh.request`).
    pub async fn checkout_refresh(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout.refresh.request", "cwd": cwd }),
            true,
            20_000,
        )
        .await
    }

    /// Commits staged (or all) changes via `checkout_commit_request` (synthesizes commit message
    /// when `message` is omitted).
    pub async fn checkout_commit(
        this: Instance<Self>,
        cwd: String,
        message: Option<String>,
        add_all: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_commit_request",
            "cwd": cwd,
        });
        if let Some(m) = message {
            msg["message"] = Value::String(m);
        }
        if let Some(aa) = add_all {
            msg["addAll"] = Value::Bool(aa);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Merges `branch` into the current checkout (`checkout_merge_request`).
    pub async fn checkout_merge(
        this: Instance<Self>,
        cwd: String,
        branch: String,
        no_ff: Option<bool>,
        squash: Option<bool>,
        message: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_merge_request",
            "cwd": cwd,
            "branch": branch,
        });
        if let Some(nf) = no_ff {
            msg["noFf"] = Value::Bool(nf);
        }
        if let Some(sq) = squash {
            msg["squash"] = Value::Bool(sq);
        }
        if let Some(m) = message {
            msg["message"] = Value::String(m);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Merges the repository base branch into the current checkout (`checkout_merge_from_base_request`).
    pub async fn checkout_merge_from_base(
        this: Instance<Self>,
        cwd: String,
        base_branch: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_merge_from_base_request",
            "cwd": cwd,
        });
        if let Some(bb) = base_branch {
            msg["baseBranch"] = Value::String(bb);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Pulls upstream changes (`checkout_pull_request`).
    pub async fn checkout_pull(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_pull_request", "cwd": cwd }),
            false,
            60_000,
        )
        .await
    }

    /// Pushes current branch upstream (`checkout_push_request`).
    pub async fn checkout_push(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_push_request", "cwd": cwd }),
            false,
            60_000,
        )
        .await
    }

    /// Discards working tree / staged changes for `paths` (`checkout.discard_changes.request`).
    pub async fn checkout_discard_changes(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.discard_changes.request",
                "cwd": cwd,
                "paths": paths,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Stages working tree / untracked paths via `lyrel.checkout.stage.request`.
    pub async fn checkout_stage(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.checkout.stage.request",
                "cwd": cwd,
                "paths": paths,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Unstages indexed paths via `lyrel.checkout.unstage.request`.
    pub async fn checkout_unstage(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.checkout.unstage.request",
                "cwd": cwd,
                "paths": paths,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Switches or creates a branch (`checkout_switch_branch_request`).
    pub async fn checkout_switch_branch(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "checkout_switch_branch_request",
                "cwd": cwd,
                "branch": branch,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Renames the current branch (`checkout.rename_branch.request`).
    pub async fn checkout_rename_branch(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "checkout.rename_branch.request",
                "cwd": cwd,
                "branch": branch,
            }),
            false,
            20_000,
        )
        .await
    }

    /// Saves working tree changes to Git stash (`stash_save_request`).
    pub async fn stash_save(
        this: Instance<Self>,
        cwd: String,
        message: Option<String>,
        include_untracked: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "stash_save_request",
            "cwd": cwd,
        });
        if let Some(m) = message {
            msg["message"] = Value::String(m);
        }
        if let Some(iu) = include_untracked {
            msg["includeUntracked"] = Value::Bool(iu);
        }
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Pops a Git stash entry (`stash_pop_request`).
    pub async fn stash_pop(
        this: Instance<Self>,
        cwd: String,
        stash_ref: Option<String>,
        index: Option<u32>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "stash_pop_request",
            "cwd": cwd,
        });
        if let Some(r) = stash_ref {
            msg["ref"] = Value::String(r);
        }
        if let Some(i) = index {
            msg["index"] = json!(i);
        }
        send_host_rpc(&host_id, msg, false, 20_000).await
    }

    /// Lists Git stash entries (`stash_list_request`).
    pub async fn stash_list(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "stash_list_request", "cwd": cwd }),
            true,
            15_000,
        )
        .await
    }

    /// Lists recent commits on the current branch (`checkout.commits.list.request`).
    pub async fn checkout_commits_list(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout.commits.list.request", "cwd": cwd }),
            true,
            15_000,
        )
        .await
    }

    /// Fetches single-commit file diff(s) (`checkout.commits.file_diff.request`).
    pub async fn checkout_commit_file_diff(
        this: Instance<Self>,
        cwd: String,
        sha: String,
        path: Option<String>,
        max_bytes: Option<u64>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout.commits.file_diff.request",
            "cwd": cwd,
            "sha": sha,
        });
        if let Some(p) = path {
            msg["path"] = Value::String(p);
        }
        if let Some(mb) = max_bytes {
            msg["maxBytes"] = json!(mb);
        }
        send_host_rpc(&host_id, msg, true, 20_000).await
    }

    /// Fetches directory-backed **Change request** status (`checkout_pr_status_request`).
    pub async fn checkout_pr_status(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "checkout_pr_status_request", "cwd": cwd }),
            true,
            30_000,
        )
        .await
    }

    /// Fetches **Change request** review/comment timeline (`pull_request_timeline_request`).
    pub async fn pull_request_timeline(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "pull_request_timeline_request",
            "cwd": cwd,
            "number": number,
        });
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Creates a new **Change request** on the detected **Forge** (`checkout_pr_create_request`).
    #[allow(clippy::too_many_arguments)]
    pub async fn checkout_pr_create(
        this: Instance<Self>,
        cwd: String,
        title: String,
        body: Option<String>,
        base: Option<String>,
        head: Option<String>,
        draft: Option<bool>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_pr_create_request",
            "cwd": cwd,
            "title": title,
        });
        if let Some(b) = body {
            msg["body"] = Value::String(b);
        }
        if let Some(base_ref) = base {
            msg["base"] = Value::String(base_ref);
        }
        if let Some(head_ref) = head {
            msg["head"] = Value::String(head_ref);
        }
        if let Some(d) = draft {
            msg["draft"] = Value::Bool(d);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Merges a **Change request** (`checkout_pr_merge_request`).
    pub async fn checkout_pr_merge(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        method: Option<String>,
        delete_branch: Option<bool>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout_pr_merge_request",
            "cwd": cwd,
            "number": number,
        });
        if let Some(m) = method {
            msg["method"] = Value::String(m);
        }
        if let Some(db) = delete_branch {
            msg["deleteBranch"] = Value::Bool(db);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Enables or disables auto-merge on a **Change request** (`checkout.forge.set_auto_merge.request`).
    pub async fn forge_set_auto_merge(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        enabled: bool,
        method: Option<String>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout.forge.set_auto_merge.request",
            "cwd": cwd,
            "number": number,
            "enabled": enabled,
        });
        if let Some(m) = method {
            msg["method"] = Value::String(m);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, false, 30_000).await
    }

    /// Fetches detailed CI check output (`checkout.forge.get_check_details.request`).
    pub async fn forge_get_check_details(
        this: Instance<Self>,
        cwd: String,
        number: Option<u64>,
        head_sha: Option<String>,
        check_id: Option<String>,
        check_name: Option<String>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "checkout.forge.get_check_details.request",
            "cwd": cwd,
        });
        if let Some(n) = number {
            msg["number"] = json!(n);
        }
        if let Some(s) = head_sha {
            msg["headSha"] = Value::String(s);
        }
        if let Some(cid) = check_id {
            msg["checkId"] = Value::String(cid);
        }
        if let Some(cn) = check_name {
            msg["checkName"] = Value::String(cn);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Searches **Change requests** / issues on the detected **Forge** (`forge.search.request`).
    pub async fn forge_search(
        this: Instance<Self>,
        cwd: String,
        query: String,
        state: Option<String>,
        limit: Option<u32>,
        remote: Option<String>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "forge.search.request",
            "cwd": cwd,
            "query": query,
        });
        if let Some(s) = state {
            msg["state"] = Value::String(s);
        }
        if let Some(l) = limit {
            msg["limit"] = json!(l);
        }
        if let Some(r) = remote {
            msg["remote"] = Value::String(r);
        }
        send_host_rpc(&host_id, msg, true, 30_000).await
    }

    /// Creates a managed **Worktree** from a **Forge** **Change request**
    /// (`create_paseo_worktree_request` with `forgeCheckout`).
    pub async fn create_worktree_from_forge_checkout(
        this: Instance<Self>,
        input: CreateWorktreeFromForgeInputDto,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut fc = json!({
            "number": input.number,
        });
        if let Some(r) = input.remote {
            fc["remote"] = Value::String(r);
        }
        if let Some(fr) = input.fetch_remote {
            fc["fetchRemote"] = Value::String(fr);
        }
        if let Some(ba) = input.branch_action {
            fc["branchAction"] = Value::String(ba);
        }
        if let Some(bn) = input.branch_name {
            fc["branchName"] = Value::String(bn);
        }
        let mut msg = json!({
            "type": "create_paseo_worktree_request",
            "repoRoot": input.repo_root,
            "forgeCheckout": fc,
        });
        if let Some(pid) = input.project_id {
            msg["projectId"] = Value::String(pid);
        }
        if let Some(t) = input.title {
            msg["title"] = Value::String(t);
        }
        send_host_rpc(&host_id, msg, false, 60_000).await
    }

    /// Opens a file/directory with the host OS default application (desktop only; returns
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android).
    pub async fn open_path(_this: Instance<Self>, path: String) -> Result<bool, String> {
        open_native_path(&path)
    }

    /// Reveals a file/directory in the host OS file manager (desktop only; returns
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android).
    pub async fn reveal_path(_this: Instance<Self>, path: String) -> Result<bool, String> {
        reveal_native_path(&path)
    }

    /// Sends a session-layer RTT `ping` (isolated from the top-level keepalive `ping`),
    /// updating `HostSummaryDto.latencyMs` when connected.
    pub async fn ping_rtt(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let started = std::time::Instant::now();
        let sent_at = current_wall_ms();
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "ping", "clientSentAt": sent_at }),
            true,
            5_000,
        )
        .await?;
        let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        record_host_latency(&host_id, rtt_ms);
        Ok(resp)
    }

    // -------------------------------------------------------------------------
    // Dedicated `agent.skills.*` RPCs
    // -------------------------------------------------------------------------

    /// Fetches the host's orchestration skills status snapshot (`agent.skills.get_status.request`).
    pub async fn get_agent_skills_status(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.skills.get_status.request" }),
            false,
            10_000,
        )
        .await
    }

    /// Saves the host's orchestration skills selection (`agent.skills.save_selection.request`).
    ///
    /// Returns `{ confirmationRequired: { removals } }` without mutating config when deselections
    /// have not been explicitly confirmed.
    pub async fn save_agent_skills_selection(
        this: Instance<Self>,
        selection: Value,
        confirmed_removals: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "agent.skills.save_selection.request",
            "selection": selection,
        });
        if let Some(removals) = confirmed_removals {
            msg["confirmedRemovals"] = json!(removals);
        }
        send_host_rpc(&host_id, msg, false, 10_000).await
    }

    /// Reconciles managed orchestration skills on the host (`agent.skills.reconcile.request`).
    pub async fn reconcile_agent_skills(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.skills.reconcile.request" }),
            false,
            10_000,
        )
        .await
    }

    /// Uninstalls managed orchestration skills on the host (`agent.skills.uninstall.request`).
    pub async fn uninstall_agent_skills(this: Instance<Self>) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({ "type": "agent.skills.uninstall.request" }),
            false,
            10_000,
        )
        .await
    }

    /// Imports a legacy client-side skill selection only if unset on the host
    /// (`agent.skills.import_legacy_selection.request`).
    pub async fn import_legacy_agent_skills_selection(
        this: Instance<Self>,
        selection: Value,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "agent.skills.import_legacy_selection.request",
                "selection": selection,
            }),
            false,
            10_000,
        )
        .await
    }

    // -------------------------------------------------------------------------
    // Slice 4: Relay configuration & status
    // -------------------------------------------------------------------------

    /// Reads the daemon's opt-in **Relay** configuration and live connection state
    /// (`lyrel.relay.status.get.request`; requires `access.manage`).
    pub async fn get_relay_status(this: Instance<Self>) -> Result<RelayStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "lyrel.relay.status.get.request" }),
            true,
            10_000,
        )
        .await?;
        parse_relay_status_response(&resp)
    }

    /// Updates and atomically persists the daemon's opt-in **Relay** configuration
    /// (`lyrel.relay.config.update.request`; requires `access.manage`).
    ///
    /// Supports independent `useTls` (actual outbound WS) and `publicUseTls` (advertised offer).
    pub async fn update_relay_config(
        this: Instance<Self>,
        input: RelayConfigInputDto,
    ) -> Result<RelayStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "lyrel.relay.config.update.request",
            "enabled": input.enabled,
        });
        if let Some(ep) = input.endpoint {
            msg["endpoint"] = Value::String(ep);
        }
        if let Some(use_tls) = input.use_tls {
            msg["useTls"] = Value::Bool(use_tls);
        }
        if let Some(pub_tls) = input.public_use_tls {
            msg["publicUseTls"] = Value::Bool(pub_tls);
        }
        if let Some(route_id) = input.route_id {
            msg["routeId"] = Value::String(route_id);
        }
        if let Some(base_url) = input.pairing_base_url {
            msg["pairingBaseUrl"] = Value::String(base_url);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_relay_status_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 4: Access governance & pairing invitations
    // -------------------------------------------------------------------------

    /// Queries the host's access policy and the calling principal (`access.status.get.request`).
    pub async fn access_status_get(this: Instance<Self>) -> Result<AccessStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "access.status.get.request" }),
            true,
            10_000,
        )
        .await?;
        parse_access_status_response(&resp)
    }

    /// Updates the host's access policy (`access.policy.set.request`; requires `access.manage`).
    pub async fn access_policy_set(
        this: Instance<Self>,
        input: AccessPolicySetInputDto,
    ) -> Result<AccessPolicySetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.policy.set.request" });
        if let Some(mode) = input.mode {
            msg["mode"] = Value::String(mode);
        }
        if let Some(relay_auth) = input.relay_requires_auth {
            msg["relayRequiresAuth"] = Value::Bool(relay_auth);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_policy_set_response(&resp)
    }

    /// Lists active accounts and credentials (`access.accounts.list.request`).
    pub async fn access_accounts_list(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<AccessAccountsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.accounts.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_access_accounts_list_response(&resp)
    }

    /// Updates an account's label, explicit additive permissions, or metadata
    /// (`access.account.update.request`).
    pub async fn access_account_update(
        this: Instance<Self>,
        input: AccessAccountUpdateInputDto,
    ) -> Result<AccessAccountDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.account.update.request" });
        if let Some(aid) = input.account_id {
            msg["accountId"] = Value::String(aid);
        }
        if let Some(label) = input.label {
            msg["label"] = Value::String(label);
        }
        if let Some(perms) = input.permissions {
            msg["permissions"] = json!(perms);
        }
        if let Some(meta_json) = input.metadata_json {
            let meta: Value = serde_json::from_str(&meta_json).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid metadataJson: {err}"),
                    false,
                )
            })?;
            msg["metadata"] = meta;
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_account_update_response(&resp)
    }

    /// Revokes an account and immediately disconnects its active sessions and tunnels
    /// (`access.account.revoke.request`; requires `access.manage`).
    pub async fn access_account_revoke(
        this: Instance<Self>,
        account_id: String,
    ) -> Result<AccessAccountRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "access.account.revoke.request",
                "accountId": account_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_access_account_revoke_response(&resp)
    }

    /// Revokes an enrolled device credential and immediately disconnects its active sessions
    /// (`access.credential.revoke.request`).
    pub async fn access_credential_revoke(
        this: Instance<Self>,
        credential_id: String,
    ) -> Result<AccessCredentialRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "access.credential.revoke.request",
                "credentialId": credential_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_access_credential_revoke_response(&resp)
    }

    /// Creates a single-use **Pairing invitation** (`access.invitation.create.request`) and
    /// includes a self-contained SVG QR code data URL when a pairing link is available.
    pub async fn access_invitation_create(
        this: Instance<Self>,
        input: AccessInvitationCreateInputDto,
    ) -> Result<AccessInvitationCreateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "access.invitation.create.request",
            "targetKind": input.target_kind,
        });
        if let Some(aid) = input.target_account_id {
            msg["targetAccountId"] = Value::String(aid);
        }
        if let Some(label) = input.target_label {
            msg["targetLabel"] = Value::String(label);
        }
        if let Some(perms) = input.target_permissions {
            msg["targetPermissions"] = json!(perms);
        }
        if let Some(ttl) = input.expires_in_ms {
            msg["expiresInMs"] = json!(ttl);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_invitation_create_response(&resp)
    }

    /// Lists active unconsumed **Pairing invitation** entries (`access.invitation.list.request`).
    pub async fn access_invitation_list(
        this: Instance<Self>,
    ) -> Result<AccessInvitationListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "access.invitation.list.request" }),
            true,
            10_000,
        )
        .await?;
        parse_access_invitation_list_response(&resp)
    }

    /// Revokes an active **Pairing invitation** (`access.invitation.revoke.request`).
    pub async fn access_invitation_revoke(
        this: Instance<Self>,
        invitation_id: String,
    ) -> Result<AccessInvitationRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "access.invitation.revoke.request",
                "invitationId": invitation_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_access_invitation_revoke_response(&resp)
    }

    /// Immediately evicts one live session or all sessions for an account
    /// (`access.session.evict.request`).
    pub async fn access_session_evict(
        this: Instance<Self>,
        input: AccessSessionEvictInputDto,
    ) -> Result<AccessSessionEvictResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "access.session.evict.request" });
        if let Some(sid) = input.session_id {
            msg["sessionId"] = Value::String(sid);
        }
        if let Some(aid) = input.account_id {
            msg["accountId"] = Value::String(aid);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_session_evict_response(&resp)
    }

    /// Restricts or clears the project/workspace/path scope for an active session
    /// (`access.session.set_scope.request`).
    pub async fn access_session_set_scope(
        this: Instance<Self>,
        input: AccessSessionScopeInputDto,
    ) -> Result<AccessSessionSetScopeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "access.session.set_scope.request",
            "sessionId": input.session_id,
        });
        if input.clear == Some(true) {
            msg["scope"] = Value::Null;
        } else {
            let mut scope = json!({});
            if let Some(pids) = input.project_ids {
                scope["projectIds"] = json!(pids);
            }
            if let Some(wids) = input.workspace_ids {
                scope["workspaceIds"] = json!(wids);
            }
            if let Some(prefixes) = input.path_prefixes {
                scope["pathPrefixes"] = json!(prefixes);
            }
            msg["scope"] = scope;
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_access_session_set_scope_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 4: Connected hosts CRUD & replaceIdentity
    // -------------------------------------------------------------------------

    /// Lists the daemon's **Connected host** directory (`hosts.list.request`).
    pub async fn hosts_list(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<ConnectedHostDirectoryDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "hosts.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_hosts_list_response(&resp)
    }

    /// Registers a new remote **Connected host** on the daemon (`hosts.add.request`).
    pub async fn hosts_add(
        this: Instance<Self>,
        input: ConnectedHostAddInputDto,
    ) -> Result<ConnectedHostSummaryDto, String> {
        let host_id = host_id_from(&this)?;
        let mut body = json!({
            "connection": input.connection,
        });
        if let Some(label) = input.label {
            body["label"] = Value::String(label);
        }
        if let Some(sk) = input.source_key {
            body["sourceKey"] = Value::String(sk);
        }
        if let Some(meta_json) = input.metadata_json {
            let meta: Value = serde_json::from_str(&meta_json).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid metadataJson: {err}"),
                    false,
                )
            })?;
            body["metadata"] = meta;
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hosts.add.request",
                "input": body,
            }),
            false,
            15_000,
        )
        .await?;
        parse_hosts_single_response(&resp)
    }

    /// Updates an existing **Connected host** registration, optionally confirming
    /// `replaceIdentity: true` to replace a pinned remote daemon identity (`hosts.update.request`).
    pub async fn hosts_update(
        this: Instance<Self>,
        input: ConnectedHostUpdateInputDto,
    ) -> Result<ConnectedHostSummaryDto, String> {
        let host_id = host_id_from(&this)?;
        let mut patch = json!({});
        if input.clear_label == Some(true) {
            patch["label"] = Value::Null;
        } else if let Some(label) = input.label {
            patch["label"] = Value::String(label);
        }
        if let Some(enabled) = input.enabled {
            patch["enabled"] = Value::Bool(enabled);
        }
        if let Some(connection) = input.connection {
            patch["connection"] = Value::String(connection);
        }
        if let Some(replace) = input.replace_identity {
            patch["replaceIdentity"] = Value::Bool(replace);
        }
        if let Some(meta_json) = input.metadata_json {
            let meta: Value = serde_json::from_str(&meta_json).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid metadataJson: {err}"),
                    false,
                )
            })?;
            patch["metadata"] = meta;
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hosts.update.request",
                "registrationId": input.registration_id,
                "patch": patch,
            }),
            false,
            15_000,
        )
        .await?;
        parse_hosts_single_response(&resp)
    }

    /// Removes a **Connected host** registration (`hosts.remove.request`).
    pub async fn hosts_remove(
        this: Instance<Self>,
        registration_id: String,
    ) -> Result<ConnectedHostRemoveResultDto, String> {
        let host_id = host_id_from(&this)?;
        let _ = send_host_rpc(
            &host_id,
            json!({
                "type": "hosts.remove.request",
                "registrationId": registration_id,
            }),
            false,
            10_000,
        )
        .await?;
        Ok(ConnectedHostRemoveResultDto {
            registration_id,
            removed: true,
        })
    }

    // -------------------------------------------------------------------------
    // Slice 4: Hub outbound relationship management
    // -------------------------------------------------------------------------

    /// Queries the daemon's outbound **Hub** relationship status
    /// (`hub.management.daemon.get_status.request`).
    pub async fn hub_get_status(this: Instance<Self>) -> Result<HubStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "hub.management.daemon.get_status.request" }),
            true,
            10_000,
        )
        .await?;
        parse_hub_status_response(&resp)
    }

    /// Initiates a pure-outbound **Hub** relationship (`hub.management.daemon.connect.request`).
    pub async fn hub_connect(
        this: Instance<Self>,
        input: HubConnectInputDto,
    ) -> Result<HubStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hub.management.daemon.connect.request",
                "hubUrl": input.hub_url,
                "token": input.token,
                "permissions": input.permissions.unwrap_or_default(),
            }),
            false,
            20_000,
        )
        .await?;
        parse_hub_status_response(&resp)
    }

    /// Disconnects the daemon's outbound **Hub** relationship
    /// (`hub.management.daemon.disconnect.request`).
    pub async fn hub_disconnect(
        this: Instance<Self>,
        force: Option<bool>,
    ) -> Result<HubDisconnectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "hub.management.daemon.disconnect.request" });
        if let Some(f) = force {
            msg["force"] = Value::Bool(f);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_hub_disconnect_response(&resp)
    }

    /// Explicitly grants or revokes **Hub** permissions (such as `"hub.execute"`)
    /// (`hub.management.daemon.permissions.update.request`).
    pub async fn hub_update_permissions(
        this: Instance<Self>,
        input: HubPermissionsUpdateInputDto,
    ) -> Result<HubStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "hub.management.daemon.permissions.update.request",
                "grant": input.grant,
                "revoke": input.revoke,
            }),
            false,
            15_000,
        )
        .await?;
        parse_hub_status_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 4: Triggers-as-Code validation & network-tunnel ticket issuance
    // -------------------------------------------------------------------------

    /// Validates declarative YAML triggers under `<projectRoot>/.lyrel/triggers/` (falling back
    /// to `.paseo/triggers/`) via `lyrel-workflows` (`lyrel.triggers.validate.request`).
    pub async fn validate_project_triggers(
        this: Instance<Self>,
        project_root: String,
    ) -> Result<ProjectTriggersValidationDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.triggers.validate.request",
                "projectRoot": project_root,
            }),
            true,
            15_000,
        )
        .await?;
        parse_triggers_validate_response(&resp)
    }

    /// Issues a one-time, short-lived ticket for the binary `network-tunnel` WebSocket endpoint
    /// (`network.tunnel.create_ticket.request`).
    pub async fn network_tunnel_create_ticket(
        this: Instance<Self>,
    ) -> Result<NetworkTunnelTicketDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "network.tunnel.create_ticket.request" }),
            false,
            10_000,
        )
        .await?;
        parse_network_tunnel_ticket_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 5: External MCP Server (`mcp_server.*`)
    // -------------------------------------------------------------------------

    /// Queries the daemon's external MCP server status (`mcp_server.get_status.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "mcpServerStatusChanged"`.
    pub async fn mcp_server_get_status(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<McpServerStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "mcp_server.get_status.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_mcp_server_status(&resp)
    }

    /// Updates the daemon's external MCP server settings (`mcp_server.configure.request`).
    ///
    /// Set `clearTunnelProviderId: true` or `clearPublicUrl: true` to transmit explicit JSON
    /// `null` clears; omit both value and clear flag to leave a field unchanged.
    pub async fn mcp_server_configure(
        this: Instance<Self>,
        input: McpServerConfigureInputDto,
    ) -> Result<McpServerStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_mcp_server_configure_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 20_000).await?;
        parse_mcp_server_status(&resp)
    }

    /// Lists saved external MCP credentials and pending OAuth approvals
    /// (`mcp_server.access.list.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "mcpServerAccessChanged"`.
    pub async fn mcp_server_list_access(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<McpServerAccessSnapshotDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "mcp_server.access.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_mcp_server_access_snapshot(&resp)
    }

    /// Creates a static `pmcp_` bearer token (`mcp_server.tokens.create.request`).
    ///
    /// The plaintext `token` is returned **once** and is never logged or persisted in client cache.
    pub async fn mcp_server_create_token(
        this: Instance<Self>,
        input: McpServerTokenCreateInputDto,
    ) -> Result<McpServerTokenCreateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "mcp_server.tokens.create.request",
            "label": input.label,
            "permissions": input.permissions,
        });
        if let Some(expires_at) = input.expires_at {
            msg["expiresAt"] = Value::String(expires_at);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_mcp_server_token_create_response(&resp)
    }

    /// Revokes a static or OAuth external MCP credential (`mcp_server.credentials.revoke.request`).
    pub async fn mcp_server_revoke_credential(
        this: Instance<Self>,
        credential_id: String,
    ) -> Result<McpServerCredentialRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "mcp_server.credentials.revoke.request",
                "credentialId": credential_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_mcp_server_credential_revoke_response(&resp)
    }

    /// Approves or denies a pending OAuth 2.1 browser authorization request
    /// (`mcp_server.approvals.decide.request`).
    pub async fn mcp_server_decide_approval(
        this: Instance<Self>,
        input: McpServerApprovalDecideInputDto,
    ) -> Result<McpServerApprovalDecideResultDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_mcp_server_approval_decide_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_mcp_server_approval_decide_response(&resp)
    }

    /// Generates a one-time pre-authorized approval code (`XXXXX-XXXXX`)
    /// (`mcp_server.approval_codes.create.request`). The code is never logged.
    pub async fn mcp_server_create_approval_code(
        this: Instance<Self>,
        permissions: Vec<String>,
    ) -> Result<McpServerApprovalCodeCreateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "mcp_server.approval_codes.create.request",
                "permissions": permissions,
            }),
            false,
            10_000,
        )
        .await?;
        parse_mcp_server_approval_code_create_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 5: Built-in Tunnels (`tunnel.*`)
    // -------------------------------------------------------------------------

    /// Lists registered built-in tunnel providers and their availability
    /// (`tunnel.providers.list.request`).
    pub async fn tunnel_list_providers(
        this: Instance<Self>,
    ) -> Result<Vec<TunnelProviderInfoDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "tunnel.providers.list.request" }),
            true,
            15_000,
        )
        .await?;
        parse_tunnel_providers_list_response(&resp)
    }

    /// Lists active and recently closed tunnel exposures (`tunnel.exposures.list.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "tunnelExposureChanged"`.
    pub async fn tunnel_list_exposures(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<Vec<TunnelExposureDto>, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "tunnel.exposures.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_tunnel_exposures_list_response(&resp)
    }

    /// Opens a tunnel exposure for a local target (`tunnel.exposure.open.request`).
    pub async fn tunnel_open_exposure(
        this: Instance<Self>,
        input: TunnelExposureOpenInputDto,
    ) -> Result<TunnelExposureDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "tunnel.exposure.open.request",
            "providerId": input.provider_id,
            "host": input.host,
            "port": input.port,
        });
        if let Some(id) = input.id {
            msg["id"] = Value::String(id);
        }
        if let Some(label) = input.label {
            msg["label"] = Value::String(label);
        }
        if let Some(slug) = input.slug {
            msg["slug"] = Value::String(slug);
        }
        let resp = send_host_rpc(&host_id, msg, false, 30_000).await?;
        parse_tunnel_exposure(&resp)
    }

    /// Closes an active tunnel exposure (`tunnel.exposure.close.request`).
    pub async fn tunnel_close_exposure(
        this: Instance<Self>,
        exposure_id: String,
    ) -> Result<TunnelExposureCloseResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "tunnel.exposure.close.request",
                "exposureId": exposure_id,
            }),
            false,
            15_000,
        )
        .await?;
        parse_tunnel_exposure_close_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 5: Streaming Usage reports & Check usage setting
    // -------------------------------------------------------------------------

    /// Streams **Usage reports** (`usage.list_reports.request`).
    ///
    /// Each `usage.list_reports.update` frame is emitted immediately as a `RuntimeEventDto`
    /// (`kind: "usageListReportsUpdate"`, JSON `UsageStreamEventDto` in `detail`) before
    /// the final `usage.list_reports.response` resolves this Promise.
    pub async fn usage_list_reports(
        this: Instance<Self>,
        input: Option<UsageListReportsInputDto>,
    ) -> Result<UsageListReportsResultDto, String> {
        let host_id = host_id_from(&this)?;
        let opts = input.unwrap_or_default();
        let timeout_ms = opts.timeout_ms.unwrap_or(30_000);
        let req_id = opts
            .request_id
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let n = core().next_id.fetch_add(1, Ordering::Relaxed);
                format!("usage_{n}")
            });
        let mut msg = json!({
            "type": "usage.list_reports.request",
            "requestId": req_id,
        });
        if let Some(agent_id) = opts.agent_id {
            msg["agentId"] = Value::String(agent_id);
        }
        if let Some(report_ids) = opts.report_ids {
            msg["reportIds"] = json!(report_ids);
        }
        if let Some(force) = opts.force_refresh {
            msg["forceRefresh"] = Value::Bool(force);
        }

        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, msg, timeout_ms);
            Err(feature_unavailable_error(
                "HostApi.usageListReports",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&host_id)?;
            let rt = Arc::clone(core());
            let host_id_fwd = host_id.clone();
            let req_id_fwd = req_id.clone();
            let (update_tx, mut update_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let collector = client_runtime().spawn(async move {
                let mut reports = Vec::new();
                while let Some(frame) = update_rx.recv().await {
                    let payload = frame.get("payload").unwrap_or(&frame);
                    let raw_report = payload.get("report").unwrap_or(payload);
                    if let Ok(entry) = parse_usage_report_entry(raw_report) {
                        let evt = UsageStreamEventDto {
                            request_id: req_id_fwd.clone(),
                            host_id: host_id_fwd.clone(),
                            report: entry.clone(),
                        };
                        rt.emit_event(
                            "usageListReportsUpdate",
                            &host_id_fwd,
                            serde_json::to_string(&evt).ok(),
                        );
                        reports.push(entry);
                    }
                }
                reports
            });

            let rpc_res = client_runtime()
                .spawn(async move {
                    conn.send_streaming_rpc(
                        msg,
                        "usage.list_reports.update",
                        Duration::from_millis(timeout_ms),
                        update_tx,
                    )
                    .await
                })
                .await
                .map_err(|err| format!("usage stream task join error: {err}"))?;

            // Wait for every already-enqueued update to be emitted and collected.
            let reports = collector.await.unwrap_or_default();
            let (resolved_req_id, resp) = rpc_res?;
            let error = resp
                .get("payload")
                .unwrap_or(&resp)
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok(UsageListReportsResultDto {
                request_id: resolved_req_id,
                error,
                reports,
            })
        }
    }

    /// Subscribes or unsubscribes live `status.usage_report_changed` events via
    /// `session.events.set_subscription.request` / `subscription.release.request`.
    ///
    /// Live updates arrive on `HostRuntime.onEvent` with `kind: "usageReportChanged"`.
    pub async fn usage_subscribe_reports(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let old_sub_id = {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            entry.usage_reports_subscribed = enabled;
            if !enabled {
                entry.usage_events_sub_id.take()
            } else {
                entry.usage_events_sub_id.clone()
            }
        };

        if enabled {
            let resp = send_host_rpc(
                &host_id,
                json!({
                    "type": "session.events.set_subscription.request",
                    "events": ["status.usage_report_changed"],
                }),
                true,
                10_000,
            )
            .await?;
            let sub_id = resp
                .get("payload")
                .and_then(|p| p.get("subscriptionId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            {
                let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&host_id) {
                    entry.usage_events_sub_id = sub_id;
                }
            }
            if let Some(prev) = old_sub_id {
                let _ = send_host_rpc(
                    &host_id,
                    json!({
                        "type": "subscription.release.request",
                        "subscriptionId": prev,
                    }),
                    true,
                    5_000,
                )
                .await;
            }
            Ok(true)
        } else {
            if let Some(prev) = old_sub_id {
                let _ = send_host_rpc(
                    &host_id,
                    json!({
                        "type": "subscription.release.request",
                        "subscriptionId": prev,
                    }),
                    true,
                    5_000,
                )
                .await;
            }
            Ok(false)
        }
    }

    /// Reads the host-wide **Check usage** toggle (`get_daemon_config_request`).
    ///
    /// Per `COMPAT(usageSetting)`, returns `{ enabled: true, supported: false }` when the
    /// connected host does not advertise `server_info.features.usageSetting`.
    pub async fn usage_get_enabled(this: Instance<Self>) -> Result<DaemonUsageSettingDto, String> {
        let host_id = host_id_from(&this)?;
        let supported = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host_id)
            .and_then(|e| e.summary.server_features.as_ref())
            .is_some_and(|f| f.usage_setting);
        if !supported {
            return Ok(DaemonUsageSettingDto {
                enabled: true,
                supported: false,
            });
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "get_daemon_config_request" }),
            true,
            10_000,
        )
        .await?;
        Ok(DaemonUsageSettingDto {
            enabled: parse_daemon_usage_enabled(&resp),
            supported: true,
        })
    }

    /// Updates the host-wide **Check usage** toggle (`set_daemon_config_request` with
    /// `{ usage: { enabled } }`).
    ///
    /// Fails honestly with `unsupported_capability` if the host does not advertise `usageSetting`.
    pub async fn usage_set_enabled(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<DaemonUsageSettingDto, String> {
        let host_id = host_id_from(&this)?;
        let supported = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host_id)
            .and_then(|e| e.summary.server_features.as_ref())
            .is_some_and(|f| f.usage_setting);
        if !supported {
            return Err(coded_error(
                "unsupported_capability",
                "host does not advertise usageSetting",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "set_daemon_config_request",
                "config": { "usage": { "enabled": enabled } },
            }),
            false,
            10_000,
        )
        .await?;
        Ok(DaemonUsageSettingDto {
            enabled: parse_daemon_usage_enabled(&resp),
            supported: true,
        })
    }

    // -------------------------------------------------------------------------
    // Daemon status, Tailscale, Connected clients, Host password & Restart
    // -------------------------------------------------------------------------

    /// Fetches daemon runtime status including version, PID, listen address, password state,
    /// and Tailscale availability (`daemon.get_status.request`).
    pub async fn get_daemon_status(
        this: Instance<Self>,
        include_providers: Option<bool>,
        force_refresh: Option<bool>,
    ) -> Result<DaemonStatusDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "daemon.get_status.request" });
        if let Some(inc) = include_providers {
            msg["includeProviders"] = Value::Bool(inc);
        }
        if let Some(force) = force_refresh {
            msg["forceRefresh"] = Value::Bool(force);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_daemon_status(&resp)
    }

    /// Enables or disables the Tailscale extra listener on the daemon (`daemon.tailscale.set.request`).
    pub async fn set_tailscale_enabled(
        this: Instance<Self>,
        enabled: bool,
        confirmed: Option<bool>,
    ) -> Result<TailscaleSetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "daemon.tailscale.set.request",
            "enabled": enabled,
        });
        if let Some(c) = confirmed {
            msg["confirmed"] = Value::Bool(c);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_tailscale_set_response(&resp)
    }

    /// Lists active connected client sessions (`daemon.clients.list.request`).
    /// When `observe` is `true`, updates arrive on `HostRuntime.onEvent` with `kind: "daemonClientsChanged"`.
    pub async fn list_daemon_clients(
        this: Instance<Self>,
        observe: Option<bool>,
        include_internal: Option<bool>,
    ) -> Result<DaemonClientsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "daemon.clients.list.request" });
        if let Some(obs) = observe {
            msg["observe"] = Value::Bool(obs);
        }
        if let Some(inc) = include_internal {
            msg["includeInternal"] = Value::Bool(inc);
        }
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_daemon_clients_list(&resp)
    }

    /// Sets, changes, or clears the daemon host password (`daemon.auth.password.set.request`).
    pub async fn set_daemon_password(
        this: Instance<Self>,
        password: Option<String>,
        current_password: Option<String>,
    ) -> Result<DaemonPasswordSetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "daemon.auth.password.set.request",
            "password": password,
        });
        if let Some(cur) = current_password {
            msg["currentPassword"] = Value::String(cur);
        }
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_daemon_password_set(&resp)
    }

    /// Requests a supervised daemon restart (`restart_server_request`).
    pub async fn restart_server(
        this: Instance<Self>,
        reason: Option<String>,
        kill_terminals: Option<bool>,
    ) -> Result<RestartServerResultDto, String> {
        let host_id = host_id_from(&this)?;
        let keep_terminals = kill_terminals != Some(true);
        let mut msg = json!({
            "type": "restart_server_request",
            "killTerminals": !keep_terminals,
        });
        if let Some(r) = reason {
            msg["reason"] = Value::String(r);
        }
        // The daemon replies with status="server_restarting" and reloads its worker shortly after.
        let _ = send_host_rpc(&host_id, msg, false, 5_000).await;
        Ok(RestartServerResultDto {
            status: "restarting".to_owned(),
            keep_terminals,
        })
    }

    // -------------------------------------------------------------------------
    // Slice 6: In-app Browser host, profiles & remote SOCKS5 proxy
    // -------------------------------------------------------------------------

    /// Registers this desktop window/workspace as a browser automation host
    /// (`browser.host.register.request`).
    pub async fn register_browser_host(
        this: Instance<Self>,
        host_kind: String,
        label: Option<String>,
        instance_id: Option<String>,
        host_window: Option<String>,
        workspace_id: Option<String>,
        supported_commands: Vec<String>,
    ) -> Result<BrowserHostRegistrationDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_browser_host_register_request(
            &host_kind,
            label,
            instance_id,
            host_window,
            workspace_id,
            supported_commands,
        );
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        let reg = parse_browser_host_register_response(&resp)?;
        {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&host_id) {
                entry.browser_host_sub_id = Some(reg.subscription_id.clone());
            }
        }
        Ok(reg)
    }

    /// Unregisters a previously registered browser host subscription
    /// (`subscription.release.request`).
    pub async fn unregister_browser_host(
        this: Instance<Self>,
        subscription_id: String,
    ) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let _ = send_host_rpc(
            &host_id,
            json!({
                "type": "subscription.release.request",
                "subscriptionId": subscription_id,
            }),
            true,
            5_000,
        )
        .await?;
        {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&host_id)
                && entry.browser_host_sub_id.as_deref() == Some(subscription_id.as_str())
            {
                entry.browser_host_sub_id = None;
            }
        }
        Ok(true)
    }

    /// Sends a validated `browser.automation.execute.response` reply back to the daemon.
    pub fn send_browser_automation_response(
        &self,
        raw_response_json: String,
    ) -> Result<(), String> {
        let msg = validate_browser_automation_response(&raw_response_json)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = msg;
            Err(feature_unavailable_error(
                "HostApi.sendBrowserAutomationResponse",
                "native WebSocket transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = core().get_conn(&self.host_id)?;
            conn.send_session_notification(msg)
        }
    }

    /// Subscribes to inbound `browser.automation.execute.request` reverse RPC commands.
    pub fn on_browser_automation_request(
        &self,
        #[args(event)] listener: Callback<BrowserAutomationEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_BROWSER_AUTOMATION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Lists the built-in `Default` and named browser profiles for `route`.
    pub fn browser_list_profiles(&self, route: String) -> Result<Vec<BrowserProfileDto>, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = route;
            Err(feature_unavailable_error(
                "HostApi.browserListProfiles",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            let records = store
                .list(&route)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))?;
            Ok(records
                .into_iter()
                .map(|r| BrowserProfileDto {
                    route: r.route,
                    id: r.id,
                    label: r.label,
                    is_default: r.is_default,
                    created_at_ms: r.created_at_ms,
                    data_dir: r.data_dir.to_string_lossy().into_owned(),
                })
                .collect())
        }
    }

    /// Creates a new isolated named browser profile for `route`.
    pub fn browser_create_profile(
        &self,
        route: String,
        profile_id: String,
        label: Option<String>,
    ) -> Result<BrowserProfileDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (route, profile_id, label);
            Err(feature_unavailable_error(
                "HostApi.browserCreateProfile",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            let r = store
                .create(&route, &profile_id, label.as_deref())
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))?;
            Ok(BrowserProfileDto {
                route: r.route,
                id: r.id,
                label: r.label,
                is_default: r.is_default,
                created_at_ms: r.created_at_ms,
                data_dir: r.data_dir.to_string_lossy().into_owned(),
            })
        }
    }

    /// Clears stored cookies/cache/data inside a browser profile partition without deleting it.
    pub fn browser_clear_profile(&self, route: String, profile_id: String) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (route, profile_id);
            Err(feature_unavailable_error(
                "HostApi.browserClearProfile",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            store
                .clear_data(&route, &profile_id)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))
        }
    }

    /// Deletes a named browser profile partition (`Default` is strictly protected).
    pub fn browser_delete_profile(&self, route: String, profile_id: String) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (route, profile_id);
            Err(feature_unavailable_error(
                "HostApi.browserDeleteProfile",
                "native browser profile partitions are unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = core().browser_profile_store()?;
            store
                .delete(&route, &profile_id)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))
        }
    }

    /// Ensures a single shared loopback SOCKS5 proxy exists for this remote host.
    ///
    /// Tickets are minted internally via `network.tunnel.create_ticket.request` and are never
    /// logged or returned to TSX.
    pub async fn browser_ensure_remote_proxy(
        this: Instance<Self>,
        profile_id: String,
    ) -> Result<BrowserProxyStatusDto, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, profile_id);
            Err(feature_unavailable_error(
                "HostApi.browserEnsureRemoteProxy",
                "native loopback SOCKS5 proxy is unavailable on Web/wasm32",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(addr) = core().browser_proxy_pool.local_addr(&host_id) {
                return Ok(BrowserProxyStatusDto {
                    host_id,
                    active: true,
                    local_port: Some(addr.port()),
                    proxy_url: Some(format!("socks5://127.0.0.1:{}", addr.port())),
                    error: None,
                });
            }

            let host_url = {
                let guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .get(&host_id)
                    .map(|e| e.summary.url.clone())
                    .ok_or_else(|| {
                        coded_error(
                            CODE_INVALID_ARGUMENT,
                            format!("unknown host_id '{host_id}'"),
                            false,
                        )
                    })?
            };

            let ticket_resp = send_host_rpc(
                &host_id,
                json!({ "type": "network.tunnel.create_ticket.request" }),
                false,
                10_000,
            )
            .await?;
            let ticket_dto = parse_network_tunnel_ticket_response(&ticket_resp)?;
            let tunnel_ws_url = derive_tunnel_ws_url(&host_url, &ticket_dto.path)?;
            let spec = TunnelTicketSpec::new(tunnel_ws_url, ticket_dto.ticket);
            let pool = core().browser_proxy_pool.clone();
            let hid_for_task = host_id.clone();
            let addr = client_runtime()
                .spawn(async move { pool.ensure_proxy(&hid_for_task, &profile_id, spec).await })
                .await
                .map_err(|err| format!("browser proxy task join error: {err}"))?
                .map_err(|err| coded_error(err.code, err.message, false))?;

            Ok(BrowserProxyStatusDto {
                host_id,
                active: true,
                local_port: Some(addr.port()),
                proxy_url: Some(format!("socks5://127.0.0.1:{}", addr.port())),
                error: None,
            })
        }
    }

    /// Returns the current loopback SOCKS5 proxy status for this host (ticket-free).
    pub fn browser_get_proxy_status(&self) -> BrowserProxyStatusDto {
        #[cfg(target_arch = "wasm32")]
        {
            BrowserProxyStatusDto {
                host_id: self.host_id.clone(),
                active: false,
                local_port: None,
                proxy_url: None,
                error: Some("native loopback SOCKS5 proxy is unavailable on Web/wasm32".to_owned()),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            match core().browser_proxy_pool.local_addr(&self.host_id) {
                Some(addr) => BrowserProxyStatusDto {
                    host_id: self.host_id.clone(),
                    active: true,
                    local_port: Some(addr.port()),
                    proxy_url: Some(format!("socks5://127.0.0.1:{}", addr.port())),
                    error: None,
                },
                None => BrowserProxyStatusDto {
                    host_id: self.host_id.clone(),
                    active: false,
                    local_port: None,
                    proxy_url: None,
                    error: None,
                },
            }
        }
    }

    /// Closes the shared loopback SOCKS5 proxy for this host, if active.
    pub async fn browser_close_remote_proxy(
        this: Instance<Self>,
    ) -> Result<BrowserProxyStatusDto, String> {
        let host_id = host_id_from(&this)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pool = core().browser_proxy_pool.clone();
            let hid = host_id.clone();
            client_runtime()
                .spawn(async move {
                    pool.close_host(&hid).await;
                })
                .await
                .map_err(|err| format!("browser proxy close join error: {err}"))?;
        }
        Ok(BrowserProxyStatusDto {
            host_id,
            active: false,
            local_port: None,
            proxy_url: None,
            error: None,
        })
    }

    // -------------------------------------------------------------------------
    // Slice 6: Workspace scripts & Services (`workspace.script.*`)
    // -------------------------------------------------------------------------

    /// Lists declared workspace scripts and services (`workspace.script.list.request`).
    pub async fn list_workspace_scripts(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Vec<ScriptStatusEntryDto>, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.list.request",
                "workspaceId": workspace_id,
            }),
            true,
            10_000,
        )
        .await?;
        parse_script_list_response(&resp)
    }

    /// Starts a workspace script or service (`workspace.script.start.request`).
    pub async fn start_workspace_script(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.start.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            false,
            15_000,
        )
        .await?;
        parse_script_action_response(&resp)
    }

    /// Stops a running workspace script or service (`workspace.script.stop.request`).
    pub async fn stop_workspace_script(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.stop.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            false,
            15_000,
        )
        .await?;
        parse_script_action_response(&resp)
    }

    /// Opens a public tunnel for a running service (`workspace.script.tunnel.open.request`).
    pub async fn open_workspace_script_tunnel(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
        provider_id: String,
    ) -> Result<ScriptTunnelResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.tunnel.open.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
                "providerId": provider_id,
            }),
            false,
            30_000,
        )
        .await?;
        parse_script_tunnel_response(&resp)
    }

    /// Closes a service's public tunnel (`workspace.script.tunnel.close.request`).
    pub async fn close_workspace_script_tunnel(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptTunnelResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "workspace.script.tunnel.close.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            false,
            15_000,
        )
        .await?;
        parse_script_tunnel_response(&resp)
    }

    /// Subscribes to deduplicated `script_status_update` events (`"*"` matches all workspaces).
    pub fn on_script_status_update(
        &self,
        workspace_id: String,
        #[args(event)] listener: Callback<ScriptStatusUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_SCRIPT_STATUS_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(id, (host_id, workspace_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_SCRIPT_STATUS_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Fetches the bounded ring-buffer output snapshot for a workspace script or service.
    pub async fn get_workspace_script_output(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptOutputDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.script.output.request",
                "workspaceId": workspace_id,
                "scriptName": script_name,
            }),
            true,
            10_000,
        )
        .await?;
        parse_script_output_response(&resp)
    }

    /// Subscribes to `lyrel.script.output.update` / `script_output_update` events (`"*"` matches all workspaces).
    pub fn on_script_output_update(
        &self,
        workspace_id: String,
        #[args(event)] listener: Callback<ScriptOutputUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|map| {
            map.borrow_mut()
                .insert(id, (host_id, workspace_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_SCRIPT_OUTPUT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    // -------------------------------------------------------------------------
    // Slice 6: Schedules (`schedule/*`)
    // -------------------------------------------------------------------------

    /// Lists all persisted schedules (`schedule/list`).
    pub async fn list_schedules(this: Instance<Self>) -> Result<ScheduleListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp =
            send_host_rpc(&host_id, json!({ "type": "schedule/list" }), true, 10_000).await?;
        parse_schedule_list_response(&resp)
    }

    /// Creates a persisted schedule (`schedule/create`).
    pub async fn create_schedule(
        this: Instance<Self>,
        input: ScheduleCreateInputDto,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_schedule_create_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_schedule_action_response(&resp)
    }

    /// Inspects one persisted schedule (`schedule/inspect`).
    pub async fn inspect_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleInspectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/inspect", "scheduleId": schedule_id }),
            true,
            10_000,
        )
        .await?;
        parse_schedule_inspect_response(&resp)
    }

    /// Updates a persisted schedule (`schedule/update`).
    pub async fn update_schedule(
        this: Instance<Self>,
        input: ScheduleUpdateInputDto,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_schedule_update_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 10_000).await?;
        parse_schedule_action_response(&resp)
    }

    /// Pauses an active schedule (`schedule/pause`).
    pub async fn pause_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/pause", "scheduleId": schedule_id }),
            false,
            10_000,
        )
        .await?;
        parse_schedule_action_response(&resp)
    }

    /// Resumes a paused schedule (`schedule/resume`).
    pub async fn resume_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/resume", "scheduleId": schedule_id }),
            false,
            10_000,
        )
        .await?;
        parse_schedule_action_response(&resp)
    }

    /// Deletes a persisted schedule (`schedule/delete`).
    pub async fn delete_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/delete", "scheduleId": schedule_id }),
            false,
            10_000,
        )
        .await?;
        parse_schedule_delete_response(&resp)
    }

    /// Executes a schedule immediately once (`schedule/run-once`).
    pub async fn run_schedule_once(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/run-once", "scheduleId": schedule_id }),
            false,
            30_000,
        )
        .await?;
        parse_schedule_action_response(&resp)
    }

    /// Lists execution log entries for one schedule (`schedule/logs`).
    pub async fn list_schedule_logs(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleLogsResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "schedule/logs", "scheduleId": schedule_id }),
            true,
            10_000,
        )
        .await?;
        parse_schedule_logs_response(&resp)
    }

    // -------------------------------------------------------------------------
    // Slice 6: Durable Workflows (`lyrel.workflow.*` + local `wasm32` validator)
    // -------------------------------------------------------------------------

    /// Validates workflow YAML locally using the pure-Rust `lyrel-workflows` engine
    /// (`wasm32`-clean, zero daemon round-trip).
    pub fn validate_workflow_yaml(
        &self,
        yaml: String,
        source_path: Option<String>,
    ) -> WorkflowYamlValidationDto {
        validate_workflow_yaml_local(&yaml, source_path.as_deref())
    }

    /// Toggles enablement for an opt-in built-in provider (e.g. `omp`) via
    /// `lyrel.provider.set_enabled.request`.
    pub async fn set_provider_enabled(
        this: Instance<Self>,
        provider: String,
        enabled: bool,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.provider.set_enabled.request",
                "provider": provider,
                "enabled": enabled,
            }),
            false,
            10_000,
        )
        .await
    }

    /// Lists workflow definitions and project triggers (`lyrel.workflow.definitions.list.request`).
    pub async fn list_workflow_definitions(
        this: Instance<Self>,
        project_root: Option<String>,
    ) -> Result<Vec<WorkflowDefinitionDto>, String> {
        let host_id = require_workflow_feature(&this)?;
        let mut msg = json!({ "type": "lyrel.workflow.definitions.list.request" });
        if let Some(root) = project_root {
            msg["projectRoot"] = Value::String(root);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        parse_workflow_definitions_list_response(&resp)
    }

    /// Saves a validated workflow YAML file into `<project_root>/.lyrel/triggers/<filename>`
    /// (`lyrel.workflow.definition.save.request`).
    pub async fn save_workflow_definition(
        this: Instance<Self>,
        project_root: String,
        filename: String,
        yaml: String,
        overwrite: Option<bool>,
    ) -> Result<Value, String> {
        let host_id = require_workflow_feature(&this)?;
        send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.workflow.definition.save.request",
                "projectRoot": project_root,
                "filename": filename,
                "yaml": yaml,
                "overwrite": overwrite.unwrap_or(false),
            }),
            true,
            15_000,
        )
        .await
    }

    /// Lists durable workflow runs (`lyrel.workflow.runs.list.request`).
    pub async fn list_workflow_runs(
        this: Instance<Self>,
        workflow_id: Option<String>,
        status: Option<String>,
        limit: Option<u32>,
    ) -> Result<Vec<WorkflowRunSummaryDto>, String> {
        let host_id = require_workflow_feature(&this)?;
        let mut msg = json!({ "type": "lyrel.workflow.runs.list.request" });
        if let Some(wf) = workflow_id {
            msg["workflowId"] = Value::String(wf);
        }
        if let Some(st) = status {
            msg["status"] = Value::String(st);
        }
        if let Some(lim) = limit {
            msg["limit"] = Value::from(lim);
        }
        let resp = send_host_rpc(&host_id, msg, true, 10_000).await?;
        parse_workflow_runs_list_response(&resp)
    }

    /// Inspects one durable workflow run (`lyrel.workflow.runs.inspect.request`).
    pub async fn inspect_workflow_run(
        this: Instance<Self>,
        run_id: String,
    ) -> Result<WorkflowRunSummaryDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.workflow.runs.inspect.request",
                "runId": run_id,
            }),
            true,
            10_000,
        )
        .await?;
        parse_workflow_run_inspect_response(&resp)
    }

    /// Manually triggers a workflow run (`lyrel.workflow.runs.trigger.request`).
    pub async fn trigger_workflow_run(
        this: Instance<Self>,
        input: WorkflowTriggerInputDto,
    ) -> Result<WorkflowTriggerResultDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let msg = build_workflow_trigger_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_workflow_trigger_response(&resp)
    }

    /// Cancels an active or parked workflow run (`lyrel.workflow.runs.cancel.request`).
    pub async fn cancel_workflow_run(
        this: Instance<Self>,
        run_id: String,
    ) -> Result<WorkflowRunSummaryDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "lyrel.workflow.runs.cancel.request",
                "runId": run_id,
            }),
            false,
            10_000,
        )
        .await?;
        parse_workflow_run_cancel_response(&resp)
    }

    /// Resolves an open human-in-the-loop workflow **Gate** (`lyrel.workflow.gate.resolve.request`).
    pub async fn resolve_workflow_gate(
        this: Instance<Self>,
        input: WorkflowGateResolveInputDto,
    ) -> Result<WorkflowGateResolveResultDto, String> {
        let host_id = require_workflow_feature(&this)?;
        let msg = build_workflow_gate_resolve_request(&input)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        parse_workflow_gate_resolve_response(&resp)
    }

    /// Subscribes to live `lyrel.workflow.run.update` notifications.
    pub fn on_workflow_run_update(
        &self,
        #[args(event)] listener: Callback<WorkflowRunSummaryDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_WORKFLOW_RUN_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_WORKFLOW_RUN_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    // -------------------------------------------------------------------------
    // Slice 7: Dictation, Realtime Voice, Speech Config, Local Models & Meter
    // -------------------------------------------------------------------------

    /// Returns voice capabilities learned from `server_info.capabilities.voice` on admission.
    #[getter]
    pub fn voice_capabilities(&self) -> VoiceCapabilitiesDto {
        core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.host_id)
            .and_then(|e| e.summary.voice_capabilities.clone())
            .unwrap_or_default()
    }

    /// Reads secret-redacted effective speech settings via `get_daemon_config_request`.
    pub async fn get_speech_config(this: Instance<Self>) -> Result<SpeechConfigDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "get_daemon_config_request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_speech_config_from_daemon_config(&resp))
    }

    /// Updates speech settings via `set_daemon_config_request` and returns the redacted snapshot.
    ///
    /// Set `clearOpenaiApiKey: true` to transmit explicit JSON `null` clearing `speech.openai.apiKey`.
    pub async fn update_speech_config(
        this: Instance<Self>,
        patch: SpeechConfigPatchInputDto,
    ) -> Result<SpeechConfigDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_set_speech_config_request(&patch)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        Ok(parse_speech_config_from_daemon_config(&resp))
    }

    /// Lists local `sherpa-onnx` speech models (`speech.local_models.list.request`).
    pub async fn list_local_speech_models(
        this: Instance<Self>,
    ) -> Result<LocalSpeechModelsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "speech.local_models.list.request" }),
            true,
            10_000,
        )
        .await?;
        parse_local_speech_models_list_response(&resp)
    }

    /// Downloads a local speech model by catalog ID (`speech.local_models.download.request`).
    pub async fn download_local_speech_model(
        this: Instance<Self>,
        model_id: String,
    ) -> Result<LocalSpeechModelActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "modelId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "speech.local_models.download.request",
                "modelId": trimmed,
            }),
            false,
            120_000,
        )
        .await?;
        parse_local_speech_model_action_response(&resp)
    }

    /// Deletes a local speech model by catalog ID (`speech.local_models.delete.request`).
    pub async fn delete_local_speech_model(
        this: Instance<Self>,
        model_id: String,
    ) -> Result<LocalSpeechModelActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "modelId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "speech.local_models.delete.request",
                "modelId": trimmed,
            }),
            false,
            30_000,
        )
        .await?;
        parse_local_speech_model_action_response(&resp)
    }

    /// Starts a streaming dictation session (`dictation_stream_start`), opens audio capture
    /// through the OS audio stack (or explicit `useSynthetic: true` synthetic pipeline),
    /// streams 16 kHz PCM16LE mono chunks, and acquires `KeepAwake`.
    pub async fn start_dictation(
        this: Instance<Self>,
        input: DictationStartInputDto,
    ) -> Result<DictationStateDto, String> {
        let host_id = host_id_from(&this)?;
        let dictation_id = input
            .dictation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let n = core().next_id.fetch_add(1, Ordering::Relaxed);
                format!("dict_{n}")
            });
        let (state, capture_stop) =
            core()
                .voice
                .start_dictation_capture(&host_id, dictation_id.clone(), &input)?;
        let mut msg = json!({
            "type": "dictation_stream_start",
            "dictationId": dictation_id,
            "format": PCM_FORMAT_MIME,
        });
        if let Some(prompt) = input
            .transcription_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["transcriptionPrompt"] = Value::String(prompt.to_owned());
        }
        if let Err(err) = send_host_notification(&host_id, msg) {
            core().voice.abort_dictation_start(&host_id, &err);
            return Err(err);
        }

        let pump_host_id = host_id.clone();
        let pump_dict_id = dictation_id.clone();
        #[cfg(not(target_arch = "wasm32"))]
        client_runtime().spawn(async move {
            while !capture_stop.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(80)).await;
                if capture_stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(chunks) = core().voice.drain_dictation_capture_chunks(&pump_host_id) else {
                    break;
                };
                for (cid, seq, chunk) in chunks {
                    if cid != pump_dict_id {
                        break;
                    }
                    let msg = json!({
                        "type": "dictation_stream_chunk",
                        "dictationId": cid,
                        "seq": seq,
                        "audio": chunk.pcm16le_base64,
                        "format": chunk.format,
                    });
                    if send_host_notification(&pump_host_id, msg).is_err() {
                        return;
                    }
                }
            }
        });
        #[cfg(target_arch = "wasm32")]
        let _ = (capture_stop, pump_host_id, pump_dict_id);

        Ok(state)
    }

    /// Injects deterministic base64 PCM16LE audio into the active synthetic dictation capture
    /// pipeline, updating the native RMS level meter immediately.
    pub fn push_synthetic_dictation_pcm_base64(
        &self,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        core().voice.push_synthetic_dictation_pcm_base64(
            &self.host_id,
            &pcm16le_base64,
            source_rate_hz,
        )
    }

    /// Generates and injects a deterministic sine wave into the active synthetic dictation
    /// capture pipeline, updating the native RMS level meter immediately.
    pub fn push_synthetic_dictation_sine(
        &self,
        frequency_hz: f64,
        duration_ms: u32,
        amplitude: f64,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        core().voice.push_synthetic_dictation_sine(
            &self.host_id,
            frequency_hz,
            duration_ms,
            amplitude,
            source_rate_hz,
        )
    }

    /// Mutes or unmutes application audio output playback on this host (e.g. while dictating).
    pub fn set_audio_output_muted(&self, muted: bool) {
        core().voice.set_output_muted(&self.host_id, muted);
    }

    /// Returns whether application audio output playback is currently muted on this host.
    #[getter]
    pub fn audio_output_muted(&self) -> bool {
        core().voice.output_muted(&self.host_id)
    }

    /// Resamples a base64 PCM16LE dictation chunk to 16 kHz mono, updates the native level
    /// meter, and transmits `dictation_stream_chunk` with a monotonic `seq`.
    pub async fn send_dictation_pcm_base64(
        this: Instance<Self>,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<DictationChunkResultDto, String> {
        let host_id = host_id_from(&this)?;
        let (dictation_id, seq, chunk) =
            core()
                .voice
                .prepare_dictation_chunk(&host_id, &pcm16le_base64, source_rate_hz)?;
        let msg = json!({
            "type": "dictation_stream_chunk",
            "dictationId": dictation_id,
            "seq": seq,
            "audio": chunk.pcm16le_base64,
            "format": chunk.format,
        });
        send_host_notification(&host_id, msg)?;
        Ok(DictationChunkResultDto {
            dictation_id,
            seq,
            bytes_sent: chunk.byte_len,
            format: chunk.format.to_owned(),
            level_rms: chunk.level_rms,
        })
    }

    /// Stops capture, flushes any remaining audio chunks, finishes the active dictation stream
    /// (`dictation_stream_finish`), and returns updated state.
    ///
    /// If zero chunks were captured, cancels cleanly and releases `KeepAwake` immediately so the
    /// daemon does not stall waiting for chunk `0`.
    pub async fn finish_dictation(this: Instance<Self>) -> Result<DictationStateDto, String> {
        let host_id = host_id_from(&this)?;
        let tail_chunks = core().voice.stop_dictation_capture_and_drain(&host_id)?;
        for (cid, seq, chunk) in tail_chunks {
            let msg = json!({
                "type": "dictation_stream_chunk",
                "dictationId": cid,
                "seq": seq,
                "audio": chunk.pcm16le_base64,
                "format": chunk.format,
            });
            send_host_notification(&host_id, msg)?;
        }
        let (dictation_id, next_seq) = core().voice.mark_dictation_finishing(&host_id)?;
        if next_seq == 0 {
            let _ = core().voice.cancel_dictation_local(&host_id);
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "dictation_stream_cancel",
                    "dictationId": dictation_id,
                }),
            );
            return Ok(core().voice.dictation_state(&host_id));
        }
        let final_seq = next_seq.saturating_sub(1);
        send_host_notification(
            &host_id,
            json!({
                "type": "dictation_stream_finish",
                "dictationId": dictation_id,
                "finalSeq": final_seq,
            }),
        )?;
        Ok(core().voice.dictation_state(&host_id))
    }

    /// Cancels the active dictation stream (`dictation_stream_cancel`), clears buffers, and
    /// releases its `KeepAwake` lease.
    pub async fn cancel_dictation(this: Instance<Self>) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        if let Some(dictation_id) = core().voice.cancel_dictation_local(&host_id) {
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "dictation_stream_cancel",
                    "dictationId": dictation_id,
                }),
            );
        }
        Ok(())
    }

    /// Returns a read-only snapshot of the Rust-owned dictation stream state.
    pub fn dictation_state(&self) -> DictationStateDto {
        core().voice.dictation_state(&self.host_id)
    }

    /// Enables or disables Realtime Voice mode (`set_voice_mode`).
    ///
    /// On `enabled: true` success, acquires a `KeepAwake` lease. On `enabled: false` or error,
    /// clears playback buffers and releases `KeepAwake`.
    pub async fn set_voice_mode(
        this: Instance<Self>,
        enabled: bool,
        agent_id: Option<String>,
        use_synthetic: Option<bool>,
    ) -> Result<VoiceModeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_voice_mode",
            "enabled": enabled,
        });
        if let Some(aid) = agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            msg["agentId"] = Value::String(aid.to_owned());
        }
        match send_host_rpc(&host_id, msg, false, 15_000).await {
            Ok(resp) => {
                let parsed = parse_set_voice_mode_response(&resp)?;
                core()
                    .voice
                    .apply_voice_mode_result(&host_id, &parsed, use_synthetic);
                Ok(parsed)
            }
            Err(err) => {
                if !enabled {
                    core().voice.suspend_local(&host_id, Some("disable_error"));
                } else {
                    let failed = VoiceModeResultDto {
                        enabled: false,
                        request_id: None,
                        agent_id,
                        error_code: None,
                        error: Some(err.clone()),
                    };
                    core()
                        .voice
                        .apply_voice_mode_result(&host_id, &failed, use_synthetic);
                }
                Err(err)
            }
        }
    }

    /// Resamples and transmits a Realtime Voice PCM16LE base64 chunk (`voice_audio_chunk`).
    ///
    /// Silently drops the chunk without sending when muted.
    pub async fn send_voice_pcm_base64(
        this: Instance<Self>,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
        is_last: Option<bool>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let Some(chunk) =
            core()
                .voice
                .prepare_voice_chunk(&host_id, &pcm16le_base64, source_rate_hz)?
        else {
            return Ok(());
        };
        let msg = json!({
            "type": "voice_audio_chunk",
            "audio": chunk.pcm16le_base64,
            "format": chunk.format,
            "isLast": is_last.unwrap_or(false),
        });
        send_host_notification(&host_id, msg)
    }

    /// Mutes or unmutes outbound microphone capture for the active Realtime Voice session.
    pub fn set_voice_muted(&self, muted: bool) {
        core().voice.set_voice_muted(&self.host_id, muted);
    }

    /// Aborts the current Realtime Voice assistant turn (`abort_request`) and IMMEDIATELY
    /// flushes the local TTS playback queue.
    pub async fn abort_voice_turn(this: Instance<Self>) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        core()
            .voice
            .flush_voice_playback(&host_id, Some("interrupted"));
        send_host_notification(&host_id, json!({ "type": "abort_request" }))
    }

    /// Acknowledges playback completion of an `audio_output` item (`audio_played`).
    pub async fn ack_audio_played(this: Instance<Self>, id: String) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "audio_played id must not be empty",
                false,
            ));
        }
        core().voice.ack_audio_played_local(&host_id, trimmed);
        send_host_notification(&host_id, json!({ "type": "audio_played", "id": trimmed }))
    }

    /// Suspends active Realtime Voice and Dictation (e.g. background, lock screen, panel close):
    /// flushes local playback queue, stops level metering, releases `KeepAwake`, and notifies the
    /// daemon when still connected.
    pub async fn suspend_voice_session(
        this: Instance<Self>,
        reason: Option<String>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let (was_voice_active, active_dictation_id) =
            core().voice.suspend_local(&host_id, reason.as_deref());
        if let Some(dictation_id) = active_dictation_id {
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "dictation_stream_cancel",
                    "dictationId": dictation_id,
                }),
            );
        }
        if was_voice_active {
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "set_voice_mode",
                    "enabled": false,
                }),
            );
        }
        Ok(())
    }

    /// Returns a read-only snapshot of the Rust-owned Realtime Voice session state.
    pub fn voice_session_state(&self) -> VoiceSessionStateDto {
        core().voice.voice_session_state(&self.host_id)
    }

    /// Runs the native RMS level meter pump, pushing normalized levels (`0.0..=1.0`) directly
    /// into an NSH `AnimatedValue` without per-frame TSX `signal.set()` calls.
    pub async fn run_voice_level_meter(this: Instance<Self>, target: AnimatedRef) {
        let Ok(host_id) = host_id_from(&this) else {
            return;
        };
        let (meter, stop) = core().voice.bind_level_meter(&host_id);
        let mut last = -1.0_f32;
        while !stop.load(Ordering::Relaxed) {
            let rms = meter.rms();
            if (rms - last).abs() > 0.002 {
                target.set(rms);
                last = rms;
            }
            timer(std::time::Duration::from_millis(16)).await;
        }
        target.set(0.0);
        target.stop();
    }

    /// Detaches any bound native `AnimatedValue` voice level meter loop for this host.
    pub fn unbind_voice_level_meter(&self) {
        core().voice.unbind_level_meter(&self.host_id);
    }

    /// Subscribes to structured `VoiceSpeech` inbound events (`dictation_stream_*`,
    /// `voice_input_state`, `transcription_result`, `assistant_chunk`, `audio_output`).
    pub fn on_voice_speech_event(
        &self,
        #[args(event)] listener: Callback<VoiceSpeechEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_VOICE_SPEECH_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_VOICE_SPEECH_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    // -------------------------------------------------------------------------
    // Slice 8: Plugins (`19` inbound / `22` outbound), Binary `0x20`–`0x22`,
    // and Authentication (`7` inbound / `9` outbound)
    // -------------------------------------------------------------------------

    /// Fetches the plugin catalog, attaching local `(pluginId, sha256)` cached bundles
    /// from [`PluginBundleCache`] by default so the daemon skips redundant downloads.
    pub async fn get_plugin_catalog(
        this: Instance<Self>,
        include_cached_bundles: Option<bool>,
    ) -> Result<PluginCatalogGetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let cached = if include_cached_bundles.unwrap_or(true) {
            shared_plugin_bundle_cache().cached_client_bundles()?
        } else {
            Vec::new()
        };
        let req = build_plugin_catalog_request(&cached);
        let resp = send_host_rpc(&host_id, req, true, 15_000).await?;
        parse_plugin_catalog_response(&resp)
    }

    /// Lists all installed plugins and updates Rust's single-writer plugin snapshot.
    pub async fn list_plugins(this: Instance<Self>) -> Result<PluginListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.list.request" }),
            true,
            10_000,
        )
        .await?;
        let parsed = parse_plugin_list_response(&resp)?;
        core()
            .plugins
            .apply_plugin_list(&host_id, &parsed.plugins, parsed.plugins_enabled);
        Ok(parsed)
    }

    /// Updates the host-wide third-party **Plugin** trust gate (`set_daemon_config_request`
    /// with `{ pluginsEnabled: enabled }`).
    pub async fn set_plugins_enabled(this: Instance<Self>, enabled: bool) -> Result<bool, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "set_daemon_config_request",
                "config": { "pluginsEnabled": enabled },
            }),
            false,
            10_000,
        )
        .await?;
        let effective = resp
            .get("config")
            .and_then(|c| c.get("pluginsEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(enabled);
        Ok(effective)
    }

    /// Reads the bounded redacted tail log ring buffer for one plugin.
    pub async fn get_plugin_logs(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginLogsGetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.logs.get.request", "pluginId": pid }),
            true,
            10_000,
        )
        .await?;
        parse_plugin_logs_response(&resp)
    }

    /// Inspects a local plugin directory manifest without installing or running code.
    pub async fn inspect_plugin_directory(
        this: Instance<Self>,
        path: String,
    ) -> Result<PluginDirectoryInspectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin directory path must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.directory.inspect.request", "path": trimmed }),
            true,
            15_000,
        )
        .await?;
        parse_plugin_directory_inspect_response(&resp)
    }

    /// Installs a plugin from a local directory path (`plugin.directory.install.request`).
    pub async fn install_plugin_directory(
        this: Instance<Self>,
        input: PluginDirectoryInstallInputDto,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = input.path.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin directory path must not be empty",
                false,
            ));
        }
        let mut msg = json!({
            "type": "plugin.directory.install.request",
            "path": trimmed,
        });
        if let Some(id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            msg["id"] = Value::String(id.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, false, 60_000).await?;
        let parsed = parse_plugin_directory_install_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Installs a plugin from a managed source (`plugin.source.install.request`).
    pub async fn install_plugin_source(
        this: Instance<Self>,
        input: PluginSourceInstallInputDto,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let source = input.source.trim();
        if source.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin source must not be empty",
                false,
            ));
        }
        let mut msg = json!({
            "type": "plugin.source.install.request",
            "source": source,
        });
        if let Some(id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            msg["id"] = Value::String(id.to_owned());
        }
        if let Some(git_ref) = input
            .git_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["ref"] = Value::String(git_ref.to_owned());
        }
        if let Some(plugin_path) = input
            .plugin_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginPath"] = Value::String(plugin_path.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, false, 120_000).await?;
        let parsed = parse_plugin_source_install_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Checks managed source status for one or all installed plugins.
    pub async fn get_plugin_source_status(
        this: Instance<Self>,
        plugin_id: Option<String>,
    ) -> Result<PluginSourceStatusResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "plugin.source.status.request" });
        if let Some(pid) = plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginId"] = Value::String(pid.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, true, 30_000).await?;
        parse_plugin_source_status_response(&resp)
    }

    /// Lists configured Open Registries (`plugin.registry.list.request`).
    pub async fn list_plugin_registries(
        this: Instance<Self>,
    ) -> Result<PluginRegistryListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.registry.list.request" }),
            true,
            15_000,
        )
        .await?;
        parse_plugin_registry_list_response(&resp)
    }

    /// Fetches detailed listings for a configured Open Registry (`plugin.registry.get.request`).
    pub async fn get_plugin_registry(
        this: Instance<Self>,
        id: String,
    ) -> Result<PluginRegistryGetResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "registry id must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.registry.get.request", "id": trimmed }),
            true,
            30_000,
        )
        .await?;
        parse_plugin_registry_get_response(&resp)
    }

    /// Updates managed source plugins (`plugin.source.update.request`).
    pub async fn update_plugin_source(
        this: Instance<Self>,
        plugin_id: Option<String>,
    ) -> Result<PluginSourceUpdateResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "plugin.source.update.request" });
        if let Some(pid) = plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginId"] = Value::String(pid.to_owned());
        }
        let resp = send_host_rpc(&host_id, msg, false, 120_000).await?;
        parse_plugin_source_update_response(&resp)
    }

    /// Generates reviewable managed source update proposals prior to confirmation.
    pub async fn preview_plugin_source_update(
        this: Instance<Self>,
        input: PluginSourceUpdatePreviewInputDto,
    ) -> Result<PluginSourceUpdatePreviewResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "plugin.source.update.preview.request" });
        if let Some(pid) = input
            .plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["pluginId"] = Value::String(pid.to_owned());
        }
        if let Some(target_raw) = input
            .target_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let target: Value = serde_json::from_str(target_raw).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid update preview targetJson: {err}"),
                    false,
                )
            })?;
            msg["target"] = target;
        }
        let resp = send_host_rpc(&host_id, msg, true, 60_000).await?;
        parse_plugin_source_update_preview_response(&resp)
    }

    /// Applies user-confirmed managed source update proposals (`plugin.source.update.apply.request`).
    pub async fn apply_plugin_source_update(
        this: Instance<Self>,
        input: PluginSourceUpdateApplyInputDto,
    ) -> Result<PluginSourceUpdateApplyResultDto, String> {
        let host_id = host_id_from(&this)?;
        let proposals = serde_json::to_value(&input.proposals).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("failed to serialize update proposals: {err}"),
                false,
            )
        })?;
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "plugin.source.update.apply.request",
                "proposals": proposals,
            }),
            false,
            120_000,
        )
        .await?;
        parse_plugin_source_update_apply_response(&resp)
    }

    /// Reloads a plugin atomically (`plugin.reload.request`), preserving the old instance on failure.
    pub async fn reload_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.reload.request", "pluginId": pid }),
            false,
            60_000,
        )
        .await?;
        let parsed = parse_plugin_reload_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Enables an installed plugin (`plugin.enable.request`).
    pub async fn enable_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.enable.request", "pluginId": pid }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_plugin_enable_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Disables an installed plugin (`plugin.disable.request`).
    pub async fn disable_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.disable.request", "pluginId": pid }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_plugin_disable_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Toggles the fail-closed `required` flag for an installed plugin (`plugin.set_required.request`).
    pub async fn set_plugin_required(
        this: Instance<Self>,
        plugin_id: String,
        required: bool,
    ) -> Result<PluginSetRequiredResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "plugin.set_required.request",
                "pluginId": pid,
                "required": required,
            }),
            false,
            15_000,
        )
        .await?;
        let parsed = parse_plugin_set_required_response(&resp)?;
        if let Some(plugin) = &parsed.plugin {
            core().plugins.upsert_plugin(&host_id, plugin);
        }
        Ok(parsed)
    }

    /// Removes an installed plugin (`plugin.remove.request`), retaining its persistent data dir.
    pub async fn remove_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginRemoveResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "plugin.remove.request", "pluginId": pid }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_plugin_remove_response(&resp)?;
        if parsed.removed {
            core().plugins.remove_plugin(&host_id, pid);
        }
        Ok(parsed)
    }

    /// Invokes a plugin RPC method with either JSON input or a top-level-only binary payload.
    ///
    /// Rejects requests supplying both `inputJson` and `binaryBase64` to enforce the
    /// `0x20`–`0x22` top-level-only binary rule before sending.
    pub async fn invoke_plugin_rpc(
        this: Instance<Self>,
        input: PluginRpcInvokeInputDto,
    ) -> Result<PluginRpcInvokeResultDto, String> {
        let pid = input.plugin_id.trim().to_owned();
        let method = input.method.trim().to_owned();
        if pid.is_empty() || method.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId and method must not be empty",
                false,
            ));
        }
        let has_json = input
            .input_json
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_bin = input
            .binary_base64
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if has_json && has_bin {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin RPC accepts either inputJson or top-level binaryBase64, not both",
                false,
            ));
        }
        if has_bin {
            return Self::invoke_plugin_rpc_binary(
                this,
                pid,
                method,
                input.binary_base64.unwrap_or_default(),
                input.timeout_ms,
            )
            .await;
        }
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "plugin.rpc.invoke.request",
            "pluginId": pid,
            "method": method,
        });
        if let Some(json_val) = parse_plugin_json_input(input.input_json.as_deref())? {
            msg["input"] = json_val;
        }
        let resp = send_host_rpc(&host_id, msg, false, input.timeout_ms.unwrap_or(30_000)).await?;
        parse_plugin_rpc_invoke_response(&resp)
    }

    /// Invokes a plugin RPC method using a zero-copy `0x22 Input` binary frame.
    ///
    /// Enforces `assert_plugin_wire_value` before transmitting and handles either a raw
    /// `0x21 Output` binary reply or a JSON `plugin.rpc.invoke.response`.
    pub async fn invoke_plugin_rpc_binary(
        this: Instance<Self>,
        plugin_id: String,
        method: String,
        payload_base64: String,
        timeout_ms: Option<u64>,
    ) -> Result<PluginRpcInvokeResultDto, String> {
        let pid = plugin_id.trim().to_owned();
        let meth = method.trim().to_owned();
        if pid.is_empty() || meth.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId and method must not be empty",
                false,
            ));
        }
        let bytes = decode_and_validate_plugin_binary(&payload_base64)?;
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (this, bytes, timeout_ms);
            Err(feature_unavailable_error(
                "HostApi.invokePluginRpcBinary",
                "native WebSocket binary plugin transport is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use crate::transport::native_ws::PluginRpcWireResult;
            use base64::Engine as _;
            use base64::engine::general_purpose::STANDARD;

            let host_id = host_id_from(&this)?;
            let conn = core().get_conn(&host_id)?;
            let timeout = Duration::from_millis(timeout_ms.unwrap_or(30_000));
            let res = client_runtime()
                .spawn(async move {
                    conn.send_plugin_binary_rpc(&pid, &meth, bytes, timeout)
                        .await
                })
                .await
                .map_err(|err| format!("plugin binary RPC join error: {err}"))??;
            match res {
                PluginRpcWireResult::Binary(out) => Ok(PluginRpcInvokeResultDto {
                    request_id: String::new(),
                    plugin_id: Some(plugin_id),
                    result_json: None,
                    binary_base64: Some(STANDARD.encode(out)),
                    is_binary: true,
                    error: None,
                }),
                PluginRpcWireResult::Json(val) => parse_plugin_rpc_invoke_response(&val),
            }
        }
    }

    /// Starts a dedicated per-caller plugin RPC subscription (`plugin.rpc.subscribe.request`).
    pub async fn subscribe_plugin_rpc(
        this: Instance<Self>,
        input: PluginRpcInvokeInputDto,
    ) -> Result<PluginRpcSubscribeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let pid = input.plugin_id.trim().to_owned();
        let method = input.method.trim().to_owned();
        if pid.is_empty() || method.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "pluginId and method must not be empty",
                false,
            ));
        }
        if input
            .binary_base64
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "plugin.rpc.subscribe.request accepts JSON input only; binary events arrive via 0x20 Event",
                false,
            ));
        }
        let mut msg = json!({
            "type": "plugin.rpc.subscribe.request",
            "pluginId": pid,
            "method": method,
        });
        if let Some(json_val) = parse_plugin_json_input(input.input_json.as_deref())? {
            msg["input"] = json_val;
        }
        let resp = send_host_rpc(&host_id, msg, false, input.timeout_ms.unwrap_or(15_000)).await?;
        let parsed = parse_plugin_rpc_subscribe_response(&resp)?;
        if parsed.ok
            && let Some(sub_id) = &parsed.subscription_id
        {
            core()
                .plugins
                .register_rpc_subscription(&host_id, sub_id.clone(), pid, method);
        }
        Ok(parsed)
    }

    /// Detaches a tracked plugin RPC subscription from Rust's local registry.
    ///
    /// Note: the `Plugins` wire protocol (`v0.22.4`, 19 inbound) defines no
    /// `plugin.rpc.unsubscribe.request` tag, so this cleans up client-side tracking only.
    pub fn unsubscribe_plugin_rpc(&self, subscription_id: String) -> bool {
        core()
            .plugins
            .unregister_rpc_subscription(&self.host_id, subscription_id.trim())
    }

    /// Lists registered authentication sources (`authentication.list_sources.request`).
    pub async fn list_auth_sources(
        this: Instance<Self>,
        subscribe: Option<bool>,
    ) -> Result<AuthenticationListSourcesResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({ "type": "authentication.list_sources.request" });
        if let Some(sub) = subscribe {
            msg["subscribe"] = Value::Bool(sub);
        }
        let resp = send_host_rpc(&host_id, msg, true, 15_000).await?;
        let parsed = parse_auth_list_sources_response(&resp)?;
        core().plugins.apply_auth_sources(&host_id, &parsed.sources);
        Ok(parsed)
    }

    /// Starts an interactive authentication attempt (`authentication.start.request`).
    pub async fn start_auth_attempt(
        this: Instance<Self>,
        input: AuthenticationStartInputDto,
    ) -> Result<AuthenticationStartResultDto, String> {
        let host_id = host_id_from(&this)?;
        let source_id = input.source_id.trim();
        let method_id = input.method_id.trim();
        if source_id.is_empty() || method_id.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "sourceId and methodId must not be empty",
                false,
            ));
        }
        let mut msg = json!({
            "type": "authentication.start.request",
            "sourceId": source_id,
            "methodId": method_id,
        });
        if let Some(is_local) = input.is_local_client {
            msg["isLocalClient"] = Value::Bool(is_local);
        }
        let resp = send_host_rpc(&host_id, msg, false, 30_000).await?;
        let parsed = parse_auth_start_response(&resp)?;
        if let Some(attempt) = &parsed.attempt {
            core().plugins.upsert_auth_attempt(&host_id, attempt);
        }
        Ok(parsed)
    }

    /// Observes an active authentication attempt (`authentication.observe_attempt.request`).
    pub async fn observe_auth_attempt(
        this: Instance<Self>,
        attempt_id: String,
    ) -> Result<AuthenticationObserveAttemptResultDto, String> {
        let host_id = host_id_from(&this)?;
        let aid = attempt_id.trim();
        if aid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "attemptId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.observe_attempt.request", "attemptId": aid }),
            true,
            15_000,
        )
        .await?;
        let parsed = parse_auth_observe_attempt_response(&resp)?;
        if let Some(attempt) = &parsed.attempt {
            core().plugins.upsert_auth_attempt(&host_id, attempt);
        }
        Ok(parsed)
    }

    /// Submits interactive prompt input for an authentication attempt without logging secrets.
    pub async fn submit_auth_input(
        this: Instance<Self>,
        input: AuthenticationInputDto,
    ) -> Result<AuthenticationInputResultDto, String> {
        let host_id = host_id_from(&this)?;
        let aid = input.attempt_id.trim();
        let pid = input.prompt_id.trim();
        if aid.is_empty() || pid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "attemptId and promptId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "authentication.input.request",
                "attemptId": aid,
                "promptId": pid,
                "value": input.value,
            }),
            false,
            30_000,
        )
        .await?;
        let parsed = parse_auth_input_response(&resp)?;
        if let Some(attempt) = &parsed.attempt {
            core().plugins.upsert_auth_attempt(&host_id, attempt);
        }
        Ok(parsed)
    }

    /// Cancels an active authentication attempt (`authentication.cancel.request`).
    pub async fn cancel_auth_attempt(
        this: Instance<Self>,
        attempt_id: String,
    ) -> Result<AuthenticationCancelResultDto, String> {
        let host_id = host_id_from(&this)?;
        let aid = attempt_id.trim();
        if aid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "attemptId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.cancel.request", "attemptId": aid }),
            false,
            15_000,
        )
        .await?;
        parse_auth_cancel_response(&resp)
    }

    /// Disconnects an authentication source (`authentication.disconnect.request`).
    pub async fn disconnect_auth_source(
        this: Instance<Self>,
        source_id: String,
    ) -> Result<AuthenticationDisconnectResultDto, String> {
        let host_id = host_id_from(&this)?;
        let sid = source_id.trim();
        if sid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "sourceId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.disconnect.request", "sourceId": sid }),
            false,
            15_000,
        )
        .await?;
        parse_auth_disconnect_response(&resp)
    }

    /// Revokes credentials for an authentication source (`authentication.revoke.request`).
    pub async fn revoke_auth_source(
        this: Instance<Self>,
        source_id: String,
    ) -> Result<AuthenticationRevokeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let sid = source_id.trim();
        if sid.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "sourceId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "authentication.revoke.request", "sourceId": sid }),
            false,
            15_000,
        )
        .await?;
        parse_auth_revoke_response(&resp)
    }

    /// Subscribes to `plugin.rpc.event` and `0x20 Event` binary plugin subscription frames.
    pub fn on_plugin_rpc_event(
        &self,
        #[args(event)] listener: Callback<PluginRpcEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_PLUGIN_RPC_EVENT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `plugin.rpc.closed` events.
    pub fn on_plugin_rpc_closed(
        &self,
        #[args(event)] listener: Callback<PluginRpcClosedDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_PLUGIN_RPC_CLOSED_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `plugin.notification` events.
    pub fn on_plugin_notification(
        &self,
        #[args(event)] listener: Callback<PluginNotificationDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_PLUGIN_NOTIFICATION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_PLUGIN_NOTIFICATION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `authentication.sources.update` events.
    pub fn on_auth_sources_update(
        &self,
        #[args(event)] listener: Callback<AuthenticationSourcesUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_AUTH_SOURCES_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_AUTH_SOURCES_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Subscribes to `authentication.attempt.update` events.
    pub fn on_auth_attempt_update(
        &self,
        #[args(event)] listener: Callback<AuthenticationAttemptUpdateDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_AUTH_ATTEMPT_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_AUTH_ATTEMPT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }

    /// Returns a read-only snapshot of Rust-owned installed plugin summaries for this host.
    pub fn plugins_snapshot(&self) -> Vec<PluginSummaryDto> {
        core().plugins.plugins_snapshot(&self.host_id)
    }

    /// Returns a read-only snapshot of recent `plugin.notification` events for this host.
    pub fn plugin_notifications(&self) -> Vec<PluginNotificationDto> {
        core().plugins.recent_notifications(&self.host_id)
    }

    /// Returns a read-only snapshot of Rust-owned authentication sources for this host.
    pub fn auth_sources_snapshot(&self) -> Vec<AuthenticationSourceDto> {
        core().plugins.auth_sources_snapshot(&self.host_id)
    }

    /// Executes a raw session RPC with explicit idempotency and timeout control.
    pub async fn raw_rpc(
        this: Instance<Self>,
        message: Value,
        idempotent: bool,
        timeout_ms: Option<u64>,
    ) -> Result<Value, String> {
        let host_id = host_id_from(&this)?;
        send_host_rpc(&host_id, message, idempotent, timeout_ms.unwrap_or(10_000)).await
    }

    /// Sends a reply-less session notification frame (for example `client_heartbeat`
    /// or `register_push_token`) without registering a pending RPC waiter.
    pub fn send_notification(&self, message: Value) -> Result<(), String> {
        send_host_notification(&self.host_id, message)
    }
}

fn register_owned_subscription(
    host_id: &str,
    kind: &str,
    target: &str,
    listener: Callback<Value>,
) -> Result<Stop, String> {
    ensure_engine_pump();
    let rt = core();
    let sub_key = rt.next_id.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id).ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            )
        })?;
        entry.subscriptions.insert(
            sub_key,
            OwnedSubscriptionRecord {
                sub_key,
                kind: kind.to_owned(),
                target: target.to_owned(),
                server_subscription_id: None,
            },
        );
    }
    ENGINE_SUB_LISTENERS.with(|map| {
        map.borrow_mut()
            .insert(sub_key, (host_id.to_owned(), listener));
    });

    let cleanup_host_id = host_id.to_owned();
    Ok(Stop::new(move || {
        ENGINE_SUB_LISTENERS.with(|map| {
            map.borrow_mut().remove(&sub_key);
        });
        let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&cleanup_host_id) {
            entry.subscriptions.remove(&sub_key);
        }
        drop(guard);
        maybe_prune_thread_mailbox();
    }))
}

fn host_id_from(this: &Instance<HostApi>) -> Result<String, String> {
    if this.is_disposed() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "HostApi is disposed",
            false,
        ));
    }
    Ok(this.with(|s| s.host_id.clone()))
}

fn require_workflow_feature(this: &Instance<HostApi>) -> Result<String, String> {
    let host_id = host_id_from(this)?;
    let supported = core()
        .hosts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&host_id)
        .and_then(|e| e.summary.server_features.as_ref())
        .is_some_and(|f| f.workflows);
    if !supported {
        return Err(coded_error(
            "unsupported_capability",
            "Host does not advertise server_info.features.workflows",
            false,
        ));
    }
    Ok(host_id)
}

async fn send_host_rpc(
    host_id: &str,
    message: Value,
    idempotent: bool,
    timeout_ms: u64,
) -> Result<Value, String> {
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm_transport::client::send_rpc(host_id, message, idempotent, timeout_ms).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let conn = core().get_conn(host_id)?;
        client_runtime()
            .spawn(async move {
                conn.send_rpc(message, idempotent, Duration::from_millis(timeout_ms))
                    .await
            })
            .await
            .map_err(|err| format!("RPC task join error: {err}"))?
    }
}

fn send_host_notification(host_id: &str, message: Value) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm_transport::client::send_notification(host_id, message)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let conn = core().get_conn(host_id)?;
        conn.send_session_notification(message)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn derive_tunnel_ws_url(host_url: &str, tunnel_path: &str) -> Result<String, String> {
    let trimmed = host_url.trim();
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("ws://") {
        ("ws://", r)
    } else if let Some(r) = trimmed.strip_prefix("wss://") {
        ("wss://", r)
    } else {
        return Err(coded_error(
            "unsupported_capability",
            format!(
                "remote browser SOCKS5 proxy requires a ws:// or wss:// host URL (got '{scheme_hint}')",
                scheme_hint = trimmed.split(':').next().unwrap_or("unknown")
            ),
            false,
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "host URL is missing authority for tunnel WebSocket",
            false,
        ));
    }
    let path = if tunnel_path.starts_with('/') {
        tunnel_path.to_owned()
    } else {
        format!("/{tunnel_path}")
    };
    Ok(format!("{scheme}{authority}{path}"))
}

fn parse_server_version(server_info: &Value) -> Option<String> {
    server_info
        .get("version")
        .or_else(|| server_info.get("serverVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn record_host_latency(host_id: &str, rtt_ms: u32) {
    let rt = core();
    let updated = {
        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id)
            && entry.summary.state == HostConnectionState::Connected
        {
            entry.summary.latency_ms = Some(rtt_ms);
            true
        } else {
            false
        }
    };
    if updated {
        rt.publish_snapshot();
    }
}

fn current_wall_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_server_version_reads_version_or_server_version() {
        assert_eq!(
            parse_server_version(&json!({ "version": "0.23.1" })).as_deref(),
            Some("0.23.1")
        );
        assert_eq!(
            parse_server_version(&json!({ "serverVersion": " 0.1.0 " })).as_deref(),
            Some("0.1.0")
        );
        assert_eq!(parse_server_version(&json!({ "version": "   " })), None);
        assert_eq!(parse_server_version(&json!({})), None);
    }

    #[test]
    fn merge_payload_preserves_reserved_keys() {
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": "agt_real",
            "urgency": "steer",
            "text": "",
        });
        let caller = json!({
            "type": "evil_override",
            "agentId": "agt_other",
            "sourceAgentId": "src_other",
            "permissionId": "perm_other",
            "urgency": "interrupt",
            "text": "hello world",
            "clientMessageId": "cm_1",
        });
        merge_payload_preserving_reserved(&mut msg, caller, &["type", "agentId", "urgency"]);
        assert_eq!(msg["type"], "send_agent_message_request");
        assert_eq!(msg["agentId"], "agt_real");
        assert_eq!(msg["urgency"], "steer");
        assert_eq!(msg["text"], "hello world");
        assert_eq!(msg["clientMessageId"], "cm_1");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn runtime_core_rebinds_replica_cache_and_browser_profiles_per_data_dir() {
        let rt = RuntimeCore::new();

        // Replica cache: None falls back to in-memory and stays pointer-stable.
        let mem_1 = rt.replica_cache_for_dir(None);
        let mem_2 = rt.replica_cache_for_dir(None);
        assert!(Arc::ptr_eq(&mem_1, &mem_2));

        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        let rc_a1 = rt.replica_cache_for_dir(Some(dir_a.path()));
        let rc_a2 = rt.replica_cache_for_dir(Some(dir_a.path()));
        assert!(Arc::ptr_eq(&rc_a1, &rc_a2));
        rc_a1
            .commit_network_snapshot(
                "h1",
                "projects",
                "g1",
                1,
                &[("pa".to_owned(), json!({ "id": "pa" }))],
                &[],
            )
            .unwrap();
        drop(rc_a1);
        drop(rc_a2);

        let rc_b = rt.replica_cache_for_dir(Some(dir_b.path()));
        assert_eq!(rc_b.load_scope_on_demand("h1", "projects").unwrap(), None);

        // Browser profiles: isolates per data_dir and rebinds cleanly on change.
        let bp_a1 = rt.browser_profile_store_for_dir(Some(dir_a.path())).unwrap();
        let bp_a2 = rt.browser_profile_store_for_dir(Some(dir_a.path())).unwrap();
        assert!(Arc::ptr_eq(&bp_a1, &bp_a2));
        bp_a1.create("route_1", "work", Some("Work")).unwrap();
        assert_eq!(bp_a1.list("route_1").unwrap().len(), 2);
        drop(bp_a1);
        drop(bp_a2);

        let bp_b = rt.browser_profile_store_for_dir(Some(dir_b.path())).unwrap();
        assert_eq!(bp_b.list("route_1").unwrap().len(), 1);
        bp_b.create("route_1", "personal", Some("Personal"))
            .unwrap();

        // Removing dir_a must not impact dir_b handles.
        drop(dir_a);
        assert_eq!(bp_b.list("route_1").unwrap().len(), 2);
        assert_eq!(rc_b.load_scope_on_demand("h1", "projects").unwrap(), None);

        let dir_c = tempfile::tempdir().expect("tempdir c");
        let bp_c = rt.browser_profile_store_for_dir(Some(dir_c.path())).unwrap();
        assert_eq!(bp_c.list("route_1").unwrap().len(), 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn non_retryable_auth_error_classification_and_persisted_host_roundtrip() {
        assert!(is_non_retryable_auth_error(
            r#"AUTH_REJECTED: {"code":"AUTH_REJECTED","message":"hello rejected (incorrect_password)"}"#
        ));
        assert!(is_non_retryable_auth_error("close 4003 record auth failed"));
        assert!(is_non_retryable_auth_error("device_revoked by owner"));
        assert!(!is_non_retryable_auth_error("connection refused (os error 111)"));
        assert!(!is_non_retryable_auth_error("socket closed during read"));

        for t in [
            HostTransportKind::LocalIpc,
            HostTransportKind::DirectWs,
            HostTransportKind::Relay,
            HostTransportKind::SshTunnel,
            HostTransportKind::ConnectedHost,
        ] {
            assert_eq!(persisted_str_to_transport(transport_to_persisted_str(t)), t);
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let file = PersistedClientHostsFile {
            version: 1,
            hosts: vec![PersistedClientHostRecord {
                host_id: "h_ssh".to_owned(),
                label: "Build Box".to_owned(),
                url: "ssh://dev@buildbox:22?remotePort=6789".to_owned(),
                transport: transport_to_persisted_str(HostTransportKind::SshTunnel).to_owned(),
                server_id: Some("srv_build".to_owned()),
            }],
        };
        let path = dir.path().join("client_hosts.json");
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let loaded: PersistedClientHostsFile =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded.hosts.len(), 1);
        assert_eq!(
            persisted_str_to_transport(&loaded.hosts[0].transport),
            HostTransportKind::SshTunnel
        );
    }

    #[test]
    fn host_id_from_returns_err_instead_of_panicking_when_disposed() {
        let inst = Instance::new(HostApi {
            host_id: "h_test".to_owned(),
        });
        assert_eq!(host_id_from(&inst).as_deref(), Ok("h_test"));
        inst.dispose();
        let err = host_id_from(&inst).expect_err("disposed HostApi must return Err");
        assert!(err.contains("HostApi is disposed"), "unexpected err: {err}");
    }
}
