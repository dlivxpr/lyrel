//! Daemon & clients Session RPC domain (`21` inbound / `23` outbound).
//!
//! Includes session-layer [`SessionPingMessage`] and [`SessionPongMessage`] (strictly
//! isolated from payloadless WS-level keepalive `ping`/`pong`), daemon status, updates,
//! configuration, diagnostics, subscriptions, artifacts, activity logs, and RPC errors.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::envelope::{SessionPingMessage, SessionPongMessage};
use crate::validation::{SkipUnknownVec, WireDecodeError, WireDeserialize};

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`DaemonInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "daemon.clients.list.request",
    "subscription.release.request",
    "session.events.set_subscription.request",
    "daemon.get_status.request",
    "daemon.tailscale.set.request",
    "daemon.get_pairing_offer.request",
    "daemon.config.reload.request",
    "daemon.auth.password.set.request",
    "diagnostics.request",
    "get_daemon_config_request",
    "set_daemon_config_request",
    "shutdown_server_request",
    "restart_server_request",
    "daemon.update.request",
    "list_available_editors_request",
    "open_in_editor_request",
    "client_heartbeat",
    "ping",
    "list_commands_request",
    "register_push_token",
    "push.unregister.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`DaemonOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "daemon.clients.list.response",
    "daemon.clients.changed",
    "subscription.release.response",
    "session.events.set_subscription.response",
    "activity_log",
    "status",
    "pong",
    "push.unregister.response",
    "rpc_error",
    "artifact",
    "list_available_editors_response",
    "open_in_editor_response",
    "daemon.get_status.response",
    "daemon.tailscale.set.response",
    "daemon.get_pairing_offer.response",
    "daemon.config.reload.response",
    "daemon.auth.password.set.response",
    "diagnostics.response",
    "get_daemon_config_response",
    "set_daemon_config_response",
    "list_commands_response",
    "daemon.update.progress",
    "daemon.update.response",
];

/// Known explicit event subscription channels defined by Paseo `v0.22.4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionEventSubscription {
    /// `project.update`
    #[serde(rename = "project.update")]
    ProjectUpdate,
    /// `providers_snapshot_update`
    #[serde(rename = "providers_snapshot_update")]
    ProvidersSnapshotUpdate,
    /// `agent_attention_required`
    #[serde(rename = "agent_attention_required")]
    AgentAttentionRequired,
    /// `agent_permission_request`
    #[serde(rename = "agent_permission_request")]
    AgentPermissionRequest,
    /// `agent_permission_resolved`
    #[serde(rename = "agent_permission_resolved")]
    AgentPermissionResolved,
    /// `checkout_status_update`
    #[serde(rename = "checkout_status_update")]
    CheckoutStatusUpdate,
    /// `script_status_update`
    #[serde(rename = "script_status_update")]
    ScriptStatusUpdate,
    /// `workspace_setup_progress`
    #[serde(rename = "workspace_setup_progress")]
    WorkspaceSetupProgress,
    /// `agent.provider_subagents.update`
    #[serde(rename = "agent.provider_subagents.update")]
    AgentProviderSubagentsUpdate,
    /// `agent.background_work.update`
    #[serde(rename = "agent.background_work.update")]
    AgentBackgroundWorkUpdate,
    /// `terminal_attention_required`
    #[serde(rename = "terminal_attention_required")]
    TerminalAttentionRequired,
    /// `plugin.notification`
    #[serde(rename = "plugin.notification")]
    PluginNotification,
    /// `status.server_info`
    #[serde(rename = "status.server_info")]
    StatusServerInfo,
    /// `status.daemon_config_changed`
    #[serde(rename = "status.daemon_config_changed")]
    StatusDaemonConfigChanged,
    /// `status.plugin_catalog_changed`
    #[serde(rename = "status.plugin_catalog_changed")]
    StatusPluginCatalogChanged,
    /// `status.plugin_settings_changed`
    #[serde(rename = "status.plugin_settings_changed")]
    StatusPluginSettingsChanged,
    /// `status.usage_report_changed`
    #[serde(rename = "status.usage_report_changed")]
    StatusUsageReportChanged,
    /// `activity_log`
    #[serde(rename = "activity_log")]
    ActivityLog,
    /// `hub.execution.agent.update`
    #[serde(rename = "hub.execution.agent.update")]
    HubExecutionAgentUpdate,
    /// `hub.execution.agent.stream`
    #[serde(rename = "hub.execution.agent.stream")]
    HubExecutionAgentStream,
}

impl WireDeserialize for SessionEventSubscription {
    fn deserialize_wire(value: Value) -> Result<Self, WireDecodeError> {
        let Some(tag) = value.as_str() else {
            return Err(WireDecodeError::malformed(
                "expected string event subscription name",
            ));
        };
        let owned_tag = tag.to_owned();
        serde_json::from_value(value).map_err(|_| WireDecodeError::unknown_variant(owned_tag))
    }
}

/// Request payload for `daemon.clients.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonClientsListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Subscribe to subsequent client list changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
    /// Include internal daemon sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_internal: Option<bool>,
}

/// Request payload for `subscription.release.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionReleaseRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Subscription identifier to release.
    pub subscription_id: String,
}

/// Request payload for `session.events.set_subscription.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEventsSetSubscriptionRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Desired event channels (unknown future channels are pruned via [`SkipUnknownVec`]).
    pub events: SkipUnknownVec<SessionEventSubscription>,
    /// Optional notifications toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<bool>,
}

/// Request payload for `daemon.get_status.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonGetStatusRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional flag to include provider diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_providers: Option<bool>,
    /// Optional flag forcing fresh status probing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_refresh: Option<bool>,
}

/// Request payload for `daemon.tailscale.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonTailscaleSetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target enabled state.
    pub enabled: bool,
    /// Optional confirmation flag for disconnecting edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<bool>,
}

/// Generic request containing only `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestIdOnly {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `daemon.auth.password.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonAuthPasswordSetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// New password, or `null` to clear.
    pub password: Option<String>,
    /// Optional current password for verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_password: Option<String>,
}

// COMPAT(usageSetting): added in v0.14, remove after 2027-05-01.

/// Host-wide `usage` configuration section governing **Check usage**.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUsageConfig {
    /// Whether account discovery and vendor quota requests are enabled.
    /// Defaults to `true` when omitted (including hosts without `usageSetting`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl DaemonUsageConfig {
    /// Returns the effective **Check usage** state (`true` when unset).
    pub const fn is_enabled(&self) -> bool {
        match self.enabled {
            Some(v) => v,
            None => true,
        }
    }
}

/// Typed patch helper for `set_daemon_config_request` toggling host-wide `usage.enabled`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUsageConfigPatch {
    /// Optional `usage` configuration patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<DaemonUsageConfig>,
}

impl DaemonUsageConfigPatch {
    /// Returns the effective **Check usage** state implied by this patch (`true` when unset).
    pub fn usage_enabled(&self) -> bool {
        self.usage
            .as_ref()
            .is_none_or(DaemonUsageConfig::is_enabled)
    }
}

/// Request payload for `set_daemon_config_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDaemonConfigRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Mutable daemon configuration patch.
    pub config: Value,
}

/// Request payload for `shutdown_server_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownServerRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Preserve terminal workers across shutdown when supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_terminals: Option<bool>,
}

/// Request payload for `restart_server_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartServerRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional restart reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Terminate terminal workers during restart when true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_terminals: Option<bool>,
}

/// Request payload for `open_in_editor_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenInEditorRequest {
    /// Target file or directory path.
    pub path: String,
    /// Editor identifier.
    pub editor_id: String,
    /// Optional open mode (`"open"` or `"reveal"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Optional working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `client_heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientHeartbeat {
    /// Client device category (`"web"` or `"mobile"`).
    pub device_type: String,
    /// Focused agent identifier or `null`.
    pub focused_agent_id: Option<String>,
    /// Focused terminal identifier or `null`.
    // COMPAT(terminalFocusHeartbeat): added in v0.1.97, remove optional default after 2026-12-13.
    #[serde(default)]
    pub focused_terminal_id: Option<String>,
    /// ISO timestamp of last user activity.
    pub last_activity_at: String,
    /// Whether the app is currently visible.
    pub app_visible: bool,
    /// Optional ISO timestamp of visibility change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_visibility_changed_at: Option<String>,
}

/// Request payload for `list_commands_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListCommandsRequest {
    /// Target agent identifier.
    pub agent_id: String,
    /// Optional unsaved draft configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_config: Option<Value>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `register_push_token`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterPushTokenRequest {
    /// Push notification registration token.
    pub token: String,
    /// Optional notification preferences object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferences: Option<Value>,
}

/// Request payload for `push.unregister.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushUnregisterRequest {
    /// Push token to unregister.
    pub token: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Structured RPC error payload (`rpc_error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcErrorPayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional request `"type"` tag that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_type: Option<String>,
    /// Human-readable error message.
    pub error: String,
    /// Optional stable error code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// Artifact payload kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    /// Markdown document.
    Markdown,
    /// Unified diff.
    Diff,
    /// Image payload.
    Image,
    /// Code snippet.
    Code,
}

/// Artifact message payload (`artifact`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactPayload {
    /// Artifact format kind.
    #[serde(rename = "type")]
    pub kind: ArtifactKind,
    /// Stable artifact identifier.
    pub id: String,
    /// Human-readable title.
    pub title: String,
    /// Text or base64 content.
    pub content: String,
    /// Whether `content` is base64-encoded.
    pub is_base64: bool,
}

/// Daemon update progress phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DaemonUpdatePhase {
    /// Update initiated.
    Starting,
    /// Downloading release artifacts.
    Downloading,
    /// Installing update.
    Installing,
    /// Update finished.
    Complete,
}

/// Payload for `daemon.update.progress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUpdateProgressPayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Current update phase.
    pub phase: DaemonUpdatePhase,
}

/// Payload for `daemon.update.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUpdateResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Whether the update succeeded.
    pub success: bool,
    /// Optional error message.
    pub error: Option<String>,
    /// Previous version string if known.
    pub previous_version: Option<String>,
    /// New version string if known.
    pub new_version: Option<String>,
}

/// Payload for `status` messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusPayload {
    /// Status string (e.g. `"server_info"`).
    pub status: String,
    /// Additional additive status properties.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

/// Inbound Session RPC variants for the `Daemon` domain (`21` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum DaemonInbound {
    /// `daemon.clients.list.request`
    #[serde(rename = "daemon.clients.list.request")]
    DaemonClientsListRequest(DaemonClientsListRequest),
    /// `subscription.release.request`
    #[serde(rename = "subscription.release.request")]
    SubscriptionReleaseRequest(SubscriptionReleaseRequest),
    /// `session.events.set_subscription.request`
    #[serde(rename = "session.events.set_subscription.request")]
    SessionEventsSetSubscriptionRequest(SessionEventsSetSubscriptionRequest),
    /// `daemon.get_status.request`
    #[serde(rename = "daemon.get_status.request")]
    DaemonGetStatusRequest(DaemonGetStatusRequest),
    /// `daemon.tailscale.set.request`
    #[serde(rename = "daemon.tailscale.set.request")]
    DaemonTailscaleSetRequest(DaemonTailscaleSetRequest),
    /// `daemon.get_pairing_offer.request`
    #[serde(rename = "daemon.get_pairing_offer.request")]
    DaemonGetPairingOfferRequest(RequestIdOnly),
    /// `daemon.config.reload.request`
    #[serde(rename = "daemon.config.reload.request")]
    DaemonConfigReloadRequest(RequestIdOnly),
    /// `daemon.auth.password.set.request`
    #[serde(rename = "daemon.auth.password.set.request")]
    DaemonAuthPasswordSetRequest(DaemonAuthPasswordSetRequest),
    /// `diagnostics.request`
    #[serde(rename = "diagnostics.request")]
    DiagnosticsRequest(RequestIdOnly),
    /// `get_daemon_config_request`
    #[serde(rename = "get_daemon_config_request")]
    GetDaemonConfigRequest(RequestIdOnly),
    /// `set_daemon_config_request`
    #[serde(rename = "set_daemon_config_request")]
    SetDaemonConfigRequest(SetDaemonConfigRequest),
    /// `shutdown_server_request`
    #[serde(rename = "shutdown_server_request")]
    ShutdownServerRequest(ShutdownServerRequest),
    /// `restart_server_request`
    #[serde(rename = "restart_server_request")]
    RestartServerRequest(RestartServerRequest),
    /// `daemon.update.request`
    #[serde(rename = "daemon.update.request")]
    DaemonUpdateRequest(RequestIdOnly),
    /// `list_available_editors_request`
    #[serde(rename = "list_available_editors_request")]
    ListAvailableEditorsRequest(RequestIdOnly),
    /// `open_in_editor_request`
    #[serde(rename = "open_in_editor_request")]
    OpenInEditorRequest(OpenInEditorRequest),
    /// `client_heartbeat`
    #[serde(rename = "client_heartbeat")]
    ClientHeartbeat(ClientHeartbeat),
    /// Session-layer `ping` carrying `requestId`.
    #[serde(rename = "ping")]
    Ping(SessionPingMessage),
    /// `list_commands_request`
    #[serde(rename = "list_commands_request")]
    ListCommandsRequest(ListCommandsRequest),
    /// `register_push_token`
    #[serde(rename = "register_push_token")]
    RegisterPushToken(RegisterPushTokenRequest),
    /// `push.unregister.request`
    #[serde(rename = "push.unregister.request")]
    PushUnregisterRequest(PushUnregisterRequest),
}

impl DaemonInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::DaemonClientsListRequest(_) => "daemon.clients.list.request",
            Self::SubscriptionReleaseRequest(_) => "subscription.release.request",
            Self::SessionEventsSetSubscriptionRequest(_) => {
                "session.events.set_subscription.request"
            }
            Self::DaemonGetStatusRequest(_) => "daemon.get_status.request",
            Self::DaemonTailscaleSetRequest(_) => "daemon.tailscale.set.request",
            Self::DaemonGetPairingOfferRequest(_) => "daemon.get_pairing_offer.request",
            Self::DaemonConfigReloadRequest(_) => "daemon.config.reload.request",
            Self::DaemonAuthPasswordSetRequest(_) => "daemon.auth.password.set.request",
            Self::DiagnosticsRequest(_) => "diagnostics.request",
            Self::GetDaemonConfigRequest(_) => "get_daemon_config_request",
            Self::SetDaemonConfigRequest(_) => "set_daemon_config_request",
            Self::ShutdownServerRequest(_) => "shutdown_server_request",
            Self::RestartServerRequest(_) => "restart_server_request",
            Self::DaemonUpdateRequest(_) => "daemon.update.request",
            Self::ListAvailableEditorsRequest(_) => "list_available_editors_request",
            Self::OpenInEditorRequest(_) => "open_in_editor_request",
            Self::ClientHeartbeat(_) => "client_heartbeat",
            Self::Ping(_) => "ping",
            Self::ListCommandsRequest(_) => "list_commands_request",
            Self::RegisterPushToken(_) => "register_push_token",
            Self::PushUnregisterRequest(_) => "push.unregister.request",
        }
    }
}

/// Outbound Session RPC variants for the `Daemon` domain (`23` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum DaemonOutbound {
    /// `daemon.clients.list.response`
    #[serde(rename = "daemon.clients.list.response")]
    DaemonClientsListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `daemon.clients.changed`
    #[serde(rename = "daemon.clients.changed")]
    DaemonClientsChanged {
        /// Event payload.
        payload: Value,
    },
    /// `subscription.release.response`
    #[serde(rename = "subscription.release.response")]
    SubscriptionReleaseResponse {
        /// Response payload.
        payload: Value,
    },
    /// `session.events.set_subscription.response`
    #[serde(rename = "session.events.set_subscription.response")]
    SessionEventsSetSubscriptionResponse {
        /// Response payload.
        payload: Value,
    },
    /// `activity_log`
    #[serde(rename = "activity_log")]
    ActivityLog {
        /// Activity log payload.
        payload: Value,
    },
    /// `status`
    #[serde(rename = "status")]
    Status {
        /// Status payload.
        payload: StatusPayload,
    },
    /// Session-layer `pong` carrying RTT timestamps.
    #[serde(rename = "pong")]
    Pong(SessionPongMessage),
    /// `push.unregister.response`
    #[serde(rename = "push.unregister.response")]
    PushUnregisterResponse {
        /// Response payload.
        payload: RequestIdOnly,
    },
    /// `rpc_error`
    #[serde(rename = "rpc_error")]
    RpcError {
        /// Error payload.
        payload: RpcErrorPayload,
    },
    /// `artifact`
    #[serde(rename = "artifact")]
    Artifact {
        /// Artifact payload.
        payload: ArtifactPayload,
    },
    /// `list_available_editors_response`
    #[serde(rename = "list_available_editors_response")]
    ListAvailableEditorsResponse {
        /// Response payload.
        payload: Value,
    },
    /// `open_in_editor_response`
    #[serde(rename = "open_in_editor_response")]
    OpenInEditorResponse {
        /// Response payload.
        payload: Value,
    },
    /// `daemon.get_status.response`
    #[serde(rename = "daemon.get_status.response")]
    DaemonGetStatusResponse {
        /// Status response payload.
        payload: Value,
    },
    /// `daemon.tailscale.set.response`
    #[serde(rename = "daemon.tailscale.set.response")]
    DaemonTailscaleSetResponse {
        /// Tailscale update payload.
        payload: Value,
    },
    /// `daemon.get_pairing_offer.response`
    #[serde(rename = "daemon.get_pairing_offer.response")]
    DaemonGetPairingOfferResponse {
        /// Pairing offer payload.
        payload: Value,
    },
    /// `daemon.config.reload.response`
    #[serde(rename = "daemon.config.reload.response")]
    DaemonConfigReloadResponse {
        /// Reload result payload.
        payload: Value,
    },
    /// `daemon.auth.password.set.response`
    #[serde(rename = "daemon.auth.password.set.response")]
    DaemonAuthPasswordSetResponse {
        /// Password update payload.
        payload: Value,
    },
    /// `diagnostics.response`
    #[serde(rename = "diagnostics.response")]
    DiagnosticsResponse {
        /// Diagnostic payload.
        payload: Value,
    },
    /// `get_daemon_config_response`
    #[serde(rename = "get_daemon_config_response")]
    GetDaemonConfigResponse {
        /// Config response payload.
        payload: Value,
    },
    /// `set_daemon_config_response`
    #[serde(rename = "set_daemon_config_response")]
    SetDaemonConfigResponse {
        /// Config response payload.
        payload: Value,
    },
    /// `list_commands_response`
    #[serde(rename = "list_commands_response")]
    ListCommandsResponse {
        /// Commands response payload.
        payload: Value,
    },
    /// `daemon.update.progress`
    #[serde(rename = "daemon.update.progress")]
    DaemonUpdateProgress {
        /// Update progress payload.
        payload: DaemonUpdateProgressPayload,
    },
    /// `daemon.update.response`
    #[serde(rename = "daemon.update.response")]
    DaemonUpdateResponse {
        /// Update completion payload.
        payload: DaemonUpdateResponsePayload,
    },
}

impl DaemonOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::DaemonClientsListResponse { .. } => "daemon.clients.list.response",
            Self::DaemonClientsChanged { .. } => "daemon.clients.changed",
            Self::SubscriptionReleaseResponse { .. } => "subscription.release.response",
            Self::SessionEventsSetSubscriptionResponse { .. } => {
                "session.events.set_subscription.response"
            }
            Self::ActivityLog { .. } => "activity_log",
            Self::Status { .. } => "status",
            Self::Pong(_) => "pong",
            Self::PushUnregisterResponse { .. } => "push.unregister.response",
            Self::RpcError { .. } => "rpc_error",
            Self::Artifact { .. } => "artifact",
            Self::ListAvailableEditorsResponse { .. } => "list_available_editors_response",
            Self::OpenInEditorResponse { .. } => "open_in_editor_response",
            Self::DaemonGetStatusResponse { .. } => "daemon.get_status.response",
            Self::DaemonTailscaleSetResponse { .. } => "daemon.tailscale.set.response",
            Self::DaemonGetPairingOfferResponse { .. } => "daemon.get_pairing_offer.response",
            Self::DaemonConfigReloadResponse { .. } => "daemon.config.reload.response",
            Self::DaemonAuthPasswordSetResponse { .. } => "daemon.auth.password.set.response",
            Self::DiagnosticsResponse { .. } => "diagnostics.response",
            Self::GetDaemonConfigResponse { .. } => "get_daemon_config_response",
            Self::SetDaemonConfigResponse { .. } => "set_daemon_config_response",
            Self::ListCommandsResponse { .. } => "list_commands_response",
            Self::DaemonUpdateProgress { .. } => "daemon.update.progress",
            Self::DaemonUpdateResponse { .. } => "daemon.update.response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<DaemonInbound>, WireDecodeError> {
    let msg = match tag {
        "daemon.clients.list.request" => DaemonInbound::DaemonClientsListRequest(parse(raw_json)?),
        "subscription.release.request" => {
            DaemonInbound::SubscriptionReleaseRequest(parse(raw_json)?)
        }
        "session.events.set_subscription.request" => {
            DaemonInbound::SessionEventsSetSubscriptionRequest(parse(raw_json)?)
        }
        "daemon.get_status.request" => DaemonInbound::DaemonGetStatusRequest(parse(raw_json)?),
        "daemon.tailscale.set.request" => {
            DaemonInbound::DaemonTailscaleSetRequest(parse(raw_json)?)
        }
        "daemon.get_pairing_offer.request" => {
            DaemonInbound::DaemonGetPairingOfferRequest(parse(raw_json)?)
        }
        "daemon.config.reload.request" => {
            DaemonInbound::DaemonConfigReloadRequest(parse(raw_json)?)
        }
        "daemon.auth.password.set.request" => {
            DaemonInbound::DaemonAuthPasswordSetRequest(parse(raw_json)?)
        }
        "diagnostics.request" => DaemonInbound::DiagnosticsRequest(parse(raw_json)?),
        "get_daemon_config_request" => DaemonInbound::GetDaemonConfigRequest(parse(raw_json)?),
        "set_daemon_config_request" => DaemonInbound::SetDaemonConfigRequest(parse(raw_json)?),
        "shutdown_server_request" => DaemonInbound::ShutdownServerRequest(parse(raw_json)?),
        "restart_server_request" => DaemonInbound::RestartServerRequest(parse(raw_json)?),
        "daemon.update.request" => DaemonInbound::DaemonUpdateRequest(parse(raw_json)?),
        "list_available_editors_request" => {
            DaemonInbound::ListAvailableEditorsRequest(parse(raw_json)?)
        }
        "open_in_editor_request" => DaemonInbound::OpenInEditorRequest(parse(raw_json)?),
        "client_heartbeat" => DaemonInbound::ClientHeartbeat(parse(raw_json)?),
        "ping" => DaemonInbound::Ping(parse(raw_json)?),
        "list_commands_request" => DaemonInbound::ListCommandsRequest(parse(raw_json)?),
        "register_push_token" => DaemonInbound::RegisterPushToken(parse(raw_json)?),
        "push.unregister.request" => DaemonInbound::PushUnregisterRequest(parse(raw_json)?),
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<DaemonOutbound>, WireDecodeError> {
    let msg = match tag {
        "daemon.clients.list.response" => DaemonOutbound::DaemonClientsListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.clients.changed" => DaemonOutbound::DaemonClientsChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "subscription.release.response" => DaemonOutbound::SubscriptionReleaseResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "session.events.set_subscription.response" => {
            DaemonOutbound::SessionEventsSetSubscriptionResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "activity_log" => DaemonOutbound::ActivityLog {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "status" => DaemonOutbound::Status {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "pong" => DaemonOutbound::Pong(parse(raw_json)?),
        "push.unregister.response" => DaemonOutbound::PushUnregisterResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "rpc_error" => DaemonOutbound::RpcError {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "artifact" => DaemonOutbound::Artifact {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "list_available_editors_response" => DaemonOutbound::ListAvailableEditorsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "open_in_editor_response" => DaemonOutbound::OpenInEditorResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.get_status.response" => DaemonOutbound::DaemonGetStatusResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.tailscale.set.response" => DaemonOutbound::DaemonTailscaleSetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.get_pairing_offer.response" => DaemonOutbound::DaemonGetPairingOfferResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.config.reload.response" => DaemonOutbound::DaemonConfigReloadResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.auth.password.set.response" => DaemonOutbound::DaemonAuthPasswordSetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "diagnostics.response" => DaemonOutbound::DiagnosticsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "get_daemon_config_response" => DaemonOutbound::GetDaemonConfigResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "set_daemon_config_response" => DaemonOutbound::SetDaemonConfigResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "list_commands_response" => DaemonOutbound::ListCommandsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.update.progress" => DaemonOutbound::DaemonUpdateProgress {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "daemon.update.response" => DaemonOutbound::DaemonUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}
