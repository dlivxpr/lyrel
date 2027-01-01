//! Workspaces Session RPC domain (`32` inbound / `37` outbound).
//!
//! Includes workspace lifecycle, labels, recovery, archive management, creation
//! subscriptions, setup observation, scripts, and script tunnels. The
//! `workspace.archive` sync collection triplet lives in [`super::sync`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::tunnels::WorkspaceScriptTunnel;
use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`WorkspacesInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "fetch_workspaces_request",
    "fetch_workspace_request",
    "close_items_request",
    "workspace.title.set.request",
    "workspace.metadata.update.request",
    "workspace.pin.set.request",
    "workspace.base_branch.set.request",
    "workspace.label.list.request",
    "workspace.label.assignment.set.request",
    "workspace.label.update.request",
    "workspace.label.delete.request",
    "workspace.label.delete.inspect.request",
    "workspace.recovery.inspect.request",
    "workspace.recovery.restore.request",
    "workspace.archive.list.request",
    "workspace.archive.undo.request",
    "workspace.archive.inspect.request",
    "workspace_setup_status_request",
    "workspace.setup.subscribe.request",
    "workspace.setup.run.request",
    "workspace.github.search_repositories.request",
    "archive_workspace_request",
    "workspace.create.request",
    "creation.subscribe.request",
    "workspace.clear_attention.request",
    "workspace.mark_unread.request",
    "start_workspace_script_request",
    "workspace.script.list.request",
    "workspace.script.start.request",
    "workspace.script.stop.request",
    "workspace.script.tunnel.open.request",
    "workspace.script.tunnel.close.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`WorkspacesOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "workspace_update",
    "workspace.label.list.response",
    "workspace.label.update",
    "workspace.label.assignment.set.response",
    "workspace.label.update.response",
    "workspace.label.delete.response",
    "workspace.label.delete.inspect.response",
    "script_status_update",
    "workspace_setup_progress",
    "workspace_setup_status_response",
    "workspace.setup.subscribe.response",
    "workspace.setup.run.response",
    "fetch_workspaces_response",
    "fetch_workspace_response",
    "workspace.github.search_repositories.response",
    "start_workspace_script_response",
    "workspace.script.list.response",
    "workspace.script.start.response",
    "workspace.script.stop.response",
    "workspace.script.tunnel.open.response",
    "workspace.script.tunnel.close.response",
    "archive_workspace_response",
    "workspace.create.response",
    "workspace.create.update",
    "creation.subscribe.response",
    "workspace.clear_attention.response",
    "workspace.mark_unread.response",
    "workspace.title.set.response",
    "workspace.metadata.update.response",
    "workspace.pin.set.response",
    "workspace.base_branch.set.response",
    "workspace.recovery.inspect.response",
    "workspace.recovery.restore.response",
    "workspace.archive.list.response",
    "workspace.archive.undo.response",
    "workspace.archive.inspect.response",
    "close_items_response",
];

/// Request payload for `fetch_workspaces_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchWorkspacesRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional include-background flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_background: Option<bool>,
    /// Filter object.
    pub filter: Value,
    /// Sort specification.
    pub sort: Value,
    /// Pagination specification.
    pub page: Value,
    /// Whether to subscribe to live updates.
    pub subscribe: bool,
    /// Optional sync request metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<Value>,
}

/// Request payload scoped to a single `workspaceId` and `requestId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceIdRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `close_items_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseItemsRequest {
    /// Agent identifiers to close.
    #[serde(default)]
    pub agent_ids: Vec<String>,
    /// Terminal identifiers to close.
    #[serde(default)]
    pub terminal_ids: Vec<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.title.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTitleSetRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// New title, or `null` to clear.
    pub title: Option<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.metadata.update.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMetadataUpdateRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Metadata patch object.
    pub patch: Value,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.pin.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePinSetRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Desired pinned state.
    pub pinned: bool,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.base_branch.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBaseBranchSetRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// New base git ref.
    pub base_ref: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.label.list.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Whether to subscribe to label updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<bool>,
    /// Optional sync request metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<Value>,
}

/// Request payload for `workspace.label.assignment.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelAssignmentSetRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Label name.
    pub label: String,
    /// Whether the label is assigned.
    pub assigned: bool,
}

/// Request payload for `workspace.label.update.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelUpdateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Existing label name.
    pub name: String,
    /// Optional new label name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    /// Optional color token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Request payload for `workspace.label.delete.request` / `inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelNameRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Label name.
    pub name: String,
}

/// Request payload for `workspace.archive.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArchiveListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Maximum entries to return.
    pub limit: u64,
    /// Optional search query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Optional workspace filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Optional include-background flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_background: Option<bool>,
    /// Optional pagination cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

/// Request payload for `workspace.archive.inspect.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArchiveInspectRequest {
    /// Workspace identifiers to inspect.
    pub workspace_ids: Vec<String>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.github.search_repositories.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGithubSearchRepositoriesRequest {
    /// Repository search query.
    pub query: String,
    /// Optional result cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `archive_workspace_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveWorkspaceRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Optional force flag overriding warnings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.create.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCreateRequest {
    /// Optional client-supplied workspace identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Optional initial agent configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Value>,
    /// Whether to subscribe to creation updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<bool>,
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional idempotency key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Workspace source definition.
    pub source: Value,
    /// Optional initial title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional initial metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    /// Optional first-agent context hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_agent_context: Option<Value>,
    /// Optional internal workspace marker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal: Option<bool>,
    /// Optional background workspace marker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    /// Optional caller agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_agent_id: Option<String>,
}

/// Request payload for `creation.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreationSubscribeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Creation kind (`"workspace"` or `"agent"`).
    pub kind: String,
    /// Idempotency key identifying the creation operation.
    pub idempotency_key: String,
    /// Whether to subscribe to progress updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<bool>,
}

/// Request payload for workspace script actions (`start`, `stop`, `tunnel.close`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptActionRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Script name defined in project config.
    pub script_name: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `workspace.script.tunnel.open.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptTunnelOpenRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Script name defined in project config.
    pub script_name: String,
    /// Tunnel provider identifier.
    pub provider_id: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Classification of a workspace script entry declared in `lyrel.json` / `paseo.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptKind {
    /// Finite one-shot workspace command script.
    Script,
    /// Long-running background workspace service.
    Service,
}

/// Runtime lifecycle state of a workspace script or service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptLifecycleState {
    /// Not currently running.
    Stopped,
    /// Process launch in progress.
    Starting,
    /// Process is actively running.
    Running,
    /// Graceful shutdown in progress.
    Stopping,
    /// Failed to start or exited with an error.
    Failed,
    /// Finite script completed and exited cleanly.
    Exited,
}

/// Health probe state reported by `ScriptHealthMonitor` for running services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptHealthState {
    /// Within startup grace period or awaiting first probe result.
    Pending,
    /// Port health probe succeeded.
    Healthy,
    /// Consecutive health probe failures reached threshold.
    Unhealthy,
}

/// Runtime status snapshot for a single workspace script or service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatusEntry {
    /// Script name declared in project config.
    pub name: String,
    /// Optional classification (`"script"` or `"service"`).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ScriptKind>,
    /// Current runtime lifecycle state.
    pub status: ScriptLifecycleState,
    /// Optional command string displayed in UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Optional allocated TCP port (`1..=65535`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Optional OS process identifier while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Optional health state monitored for running services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<ScriptHealthState>,
    /// Optional human-readable health probe detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_detail: Option<String>,
    /// Optional exit code after process termination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Optional error message when startup or runtime fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional ISO-8601 start timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// Optional ISO-8601 last-update timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Optional active or recent public tunnel summary for this service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel: Option<WorkspaceScriptTunnel>,
}

/// Payload for `script_status_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatusUpdatePayload {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Updated script and service status snapshots.
    pub scripts: Vec<ScriptStatusEntry>,
}

/// Payload for `workspace.script.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workspace identifier.
    pub workspace_id: String,
    /// All known scripts and services for the workspace.
    pub scripts: Vec<ScriptStatusEntry>,
}

/// Payload for `start_workspace_script_response`, `workspace.script.start.response`,
/// and `workspace.script.stop.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptActionResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Script name targeted by the action.
    pub script_name: String,
    /// Whether the requested action succeeded.
    pub ok: bool,
    /// Optional updated status snapshot for the script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<ScriptStatusEntry>,
    /// Optional terminal session identifier streaming script output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// Optional error message when `ok` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `workspace.script.tunnel.open.response` and `workspace.script.tunnel.close.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptTunnelResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Script/service name targeted by the tunnel operation.
    pub script_name: String,
    /// Whether the requested tunnel operation succeeded.
    pub ok: bool,
    /// Resulting tunnel summary when open or recently updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel: Option<WorkspaceScriptTunnel>,
    /// Optional error message when `ok` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Inbound Session RPC variants for the `Workspaces` domain (`32` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum WorkspacesInbound {
    /// `fetch_workspaces_request`
    #[serde(rename = "fetch_workspaces_request")]
    FetchWorkspacesRequest(FetchWorkspacesRequest),
    /// `fetch_workspace_request`
    #[serde(rename = "fetch_workspace_request")]
    FetchWorkspaceRequest(WorkspaceIdRequest),
    /// `close_items_request`
    #[serde(rename = "close_items_request")]
    CloseItemsRequest(CloseItemsRequest),
    /// `workspace.title.set.request`
    #[serde(rename = "workspace.title.set.request")]
    WorkspaceTitleSetRequest(WorkspaceTitleSetRequest),
    /// `workspace.metadata.update.request`
    #[serde(rename = "workspace.metadata.update.request")]
    WorkspaceMetadataUpdateRequest(WorkspaceMetadataUpdateRequest),
    /// `workspace.pin.set.request`
    #[serde(rename = "workspace.pin.set.request")]
    WorkspacePinSetRequest(WorkspacePinSetRequest),
    /// `workspace.base_branch.set.request`
    #[serde(rename = "workspace.base_branch.set.request")]
    WorkspaceBaseBranchSetRequest(WorkspaceBaseBranchSetRequest),
    /// `workspace.label.list.request`
    #[serde(rename = "workspace.label.list.request")]
    WorkspaceLabelListRequest(WorkspaceLabelListRequest),
    /// `workspace.label.assignment.set.request`
    #[serde(rename = "workspace.label.assignment.set.request")]
    WorkspaceLabelAssignmentSetRequest(WorkspaceLabelAssignmentSetRequest),
    /// `workspace.label.update.request`
    #[serde(rename = "workspace.label.update.request")]
    WorkspaceLabelUpdateRequest(WorkspaceLabelUpdateRequest),
    /// `workspace.label.delete.request`
    #[serde(rename = "workspace.label.delete.request")]
    WorkspaceLabelDeleteRequest(WorkspaceLabelNameRequest),
    /// `workspace.label.delete.inspect.request`
    #[serde(rename = "workspace.label.delete.inspect.request")]
    WorkspaceLabelDeleteInspectRequest(WorkspaceLabelNameRequest),
    /// `workspace.recovery.inspect.request`
    #[serde(rename = "workspace.recovery.inspect.request")]
    WorkspaceRecoveryInspectRequest(WorkspaceIdRequest),
    /// `workspace.recovery.restore.request`
    #[serde(rename = "workspace.recovery.restore.request")]
    WorkspaceRecoveryRestoreRequest(WorkspaceIdRequest),
    /// `workspace.archive.list.request`
    #[serde(rename = "workspace.archive.list.request")]
    WorkspaceArchiveListRequest(WorkspaceArchiveListRequest),
    /// `workspace.archive.undo.request`
    #[serde(rename = "workspace.archive.undo.request")]
    WorkspaceArchiveUndoRequest(WorkspaceIdRequest),
    /// `workspace.archive.inspect.request`
    #[serde(rename = "workspace.archive.inspect.request")]
    WorkspaceArchiveInspectRequest(WorkspaceArchiveInspectRequest),
    /// `workspace_setup_status_request`
    #[serde(rename = "workspace_setup_status_request")]
    WorkspaceSetupStatusRequest(WorkspaceIdRequest),
    /// `workspace.setup.subscribe.request`
    #[serde(rename = "workspace.setup.subscribe.request")]
    WorkspaceSetupSubscribeRequest(WorkspaceIdRequest),
    /// `workspace.setup.run.request`
    #[serde(rename = "workspace.setup.run.request")]
    WorkspaceSetupRunRequest(WorkspaceIdRequest),
    /// `workspace.github.search_repositories.request`
    #[serde(rename = "workspace.github.search_repositories.request")]
    WorkspaceGithubSearchRepositoriesRequest(WorkspaceGithubSearchRepositoriesRequest),
    /// `archive_workspace_request`
    #[serde(rename = "archive_workspace_request")]
    ArchiveWorkspaceRequest(ArchiveWorkspaceRequest),
    /// `workspace.create.request`
    #[serde(rename = "workspace.create.request")]
    WorkspaceCreateRequest(WorkspaceCreateRequest),
    /// `creation.subscribe.request`
    #[serde(rename = "creation.subscribe.request")]
    CreationSubscribeRequest(CreationSubscribeRequest),
    /// `workspace.clear_attention.request`
    #[serde(rename = "workspace.clear_attention.request")]
    WorkspaceClearAttentionRequest(WorkspaceIdRequest),
    /// `workspace.mark_unread.request`
    #[serde(rename = "workspace.mark_unread.request")]
    WorkspaceMarkUnreadRequest(WorkspaceIdRequest),
    /// `start_workspace_script_request`
    #[serde(rename = "start_workspace_script_request")]
    StartWorkspaceScriptRequest(WorkspaceScriptActionRequest),
    /// `workspace.script.list.request`
    #[serde(rename = "workspace.script.list.request")]
    WorkspaceScriptListRequest(WorkspaceIdRequest),
    /// `workspace.script.start.request`
    #[serde(rename = "workspace.script.start.request")]
    WorkspaceScriptStartRequest(WorkspaceScriptActionRequest),
    /// `workspace.script.stop.request`
    #[serde(rename = "workspace.script.stop.request")]
    WorkspaceScriptStopRequest(WorkspaceScriptActionRequest),
    /// `workspace.script.tunnel.open.request`
    #[serde(rename = "workspace.script.tunnel.open.request")]
    WorkspaceScriptTunnelOpenRequest(WorkspaceScriptTunnelOpenRequest),
    /// `workspace.script.tunnel.close.request`
    #[serde(rename = "workspace.script.tunnel.close.request")]
    WorkspaceScriptTunnelCloseRequest(WorkspaceScriptActionRequest),
}

impl WorkspacesInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::FetchWorkspacesRequest(_) => "fetch_workspaces_request",
            Self::FetchWorkspaceRequest(_) => "fetch_workspace_request",
            Self::CloseItemsRequest(_) => "close_items_request",
            Self::WorkspaceTitleSetRequest(_) => "workspace.title.set.request",
            Self::WorkspaceMetadataUpdateRequest(_) => "workspace.metadata.update.request",
            Self::WorkspacePinSetRequest(_) => "workspace.pin.set.request",
            Self::WorkspaceBaseBranchSetRequest(_) => "workspace.base_branch.set.request",
            Self::WorkspaceLabelListRequest(_) => "workspace.label.list.request",
            Self::WorkspaceLabelAssignmentSetRequest(_) => "workspace.label.assignment.set.request",
            Self::WorkspaceLabelUpdateRequest(_) => "workspace.label.update.request",
            Self::WorkspaceLabelDeleteRequest(_) => "workspace.label.delete.request",
            Self::WorkspaceLabelDeleteInspectRequest(_) => "workspace.label.delete.inspect.request",
            Self::WorkspaceRecoveryInspectRequest(_) => "workspace.recovery.inspect.request",
            Self::WorkspaceRecoveryRestoreRequest(_) => "workspace.recovery.restore.request",
            Self::WorkspaceArchiveListRequest(_) => "workspace.archive.list.request",
            Self::WorkspaceArchiveUndoRequest(_) => "workspace.archive.undo.request",
            Self::WorkspaceArchiveInspectRequest(_) => "workspace.archive.inspect.request",
            Self::WorkspaceSetupStatusRequest(_) => "workspace_setup_status_request",
            Self::WorkspaceSetupSubscribeRequest(_) => "workspace.setup.subscribe.request",
            Self::WorkspaceSetupRunRequest(_) => "workspace.setup.run.request",
            Self::WorkspaceGithubSearchRepositoriesRequest(_) => {
                "workspace.github.search_repositories.request"
            }
            Self::ArchiveWorkspaceRequest(_) => "archive_workspace_request",
            Self::WorkspaceCreateRequest(_) => "workspace.create.request",
            Self::CreationSubscribeRequest(_) => "creation.subscribe.request",
            Self::WorkspaceClearAttentionRequest(_) => "workspace.clear_attention.request",
            Self::WorkspaceMarkUnreadRequest(_) => "workspace.mark_unread.request",
            Self::StartWorkspaceScriptRequest(_) => "start_workspace_script_request",
            Self::WorkspaceScriptListRequest(_) => "workspace.script.list.request",
            Self::WorkspaceScriptStartRequest(_) => "workspace.script.start.request",
            Self::WorkspaceScriptStopRequest(_) => "workspace.script.stop.request",
            Self::WorkspaceScriptTunnelOpenRequest(_) => "workspace.script.tunnel.open.request",
            Self::WorkspaceScriptTunnelCloseRequest(_) => "workspace.script.tunnel.close.request",
        }
    }
}

/// Outbound Session RPC variants for the `Workspaces` domain (`37` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum WorkspacesOutbound {
    /// `workspace_update`
    #[serde(rename = "workspace_update")]
    WorkspaceUpdate {
        /// Event payload.
        payload: Value,
    },
    /// `workspace.label.list.response`
    #[serde(rename = "workspace.label.list.response")]
    WorkspaceLabelListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.label.update`
    #[serde(rename = "workspace.label.update")]
    WorkspaceLabelUpdate {
        /// Event payload.
        payload: Value,
    },
    /// `workspace.label.assignment.set.response`
    #[serde(rename = "workspace.label.assignment.set.response")]
    WorkspaceLabelAssignmentSetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.label.update.response`
    #[serde(rename = "workspace.label.update.response")]
    WorkspaceLabelUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.label.delete.response`
    #[serde(rename = "workspace.label.delete.response")]
    WorkspaceLabelDeleteResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.label.delete.inspect.response`
    #[serde(rename = "workspace.label.delete.inspect.response")]
    WorkspaceLabelDeleteInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `script_status_update`
    #[serde(rename = "script_status_update")]
    ScriptStatusUpdate {
        /// Event payload ([`ScriptStatusUpdatePayload`]).
        payload: Value,
    },
    /// `workspace_setup_progress`
    #[serde(rename = "workspace_setup_progress")]
    WorkspaceSetupProgress {
        /// Event payload.
        payload: Value,
    },
    /// `workspace_setup_status_response`
    #[serde(rename = "workspace_setup_status_response")]
    WorkspaceSetupStatusResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.setup.subscribe.response`
    #[serde(rename = "workspace.setup.subscribe.response")]
    WorkspaceSetupSubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.setup.run.response`
    #[serde(rename = "workspace.setup.run.response")]
    WorkspaceSetupRunResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fetch_workspaces_response`
    #[serde(rename = "fetch_workspaces_response")]
    FetchWorkspacesResponse {
        /// Response payload.
        payload: Value,
    },
    /// `fetch_workspace_response`
    #[serde(rename = "fetch_workspace_response")]
    FetchWorkspaceResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.github.search_repositories.response`
    #[serde(rename = "workspace.github.search_repositories.response")]
    WorkspaceGithubSearchRepositoriesResponse {
        /// Response payload.
        payload: Value,
    },
    /// `start_workspace_script_response`
    #[serde(rename = "start_workspace_script_response")]
    StartWorkspaceScriptResponse {
        /// Response payload ([`WorkspaceScriptActionResponsePayload`]).
        payload: Value,
    },
    /// `workspace.script.list.response`
    #[serde(rename = "workspace.script.list.response")]
    WorkspaceScriptListResponse {
        /// Response payload ([`WorkspaceScriptListResponsePayload`]).
        payload: Value,
    },
    /// `workspace.script.start.response`
    #[serde(rename = "workspace.script.start.response")]
    WorkspaceScriptStartResponse {
        /// Response payload ([`WorkspaceScriptActionResponsePayload`]).
        payload: Value,
    },
    /// `workspace.script.stop.response`
    #[serde(rename = "workspace.script.stop.response")]
    WorkspaceScriptStopResponse {
        /// Response payload ([`WorkspaceScriptActionResponsePayload`]).
        payload: Value,
    },
    /// `workspace.script.tunnel.open.response`
    #[serde(rename = "workspace.script.tunnel.open.response")]
    WorkspaceScriptTunnelOpenResponse {
        /// Response payload ([`WorkspaceScriptTunnelResponsePayload`]).
        payload: Value,
    },
    /// `workspace.script.tunnel.close.response`
    #[serde(rename = "workspace.script.tunnel.close.response")]
    WorkspaceScriptTunnelCloseResponse {
        /// Response payload ([`WorkspaceScriptTunnelResponsePayload`]).
        payload: Value,
    },
    /// `archive_workspace_response`
    #[serde(rename = "archive_workspace_response")]
    ArchiveWorkspaceResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.create.response`
    #[serde(rename = "workspace.create.response")]
    WorkspaceCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.create.update`
    #[serde(rename = "workspace.create.update")]
    WorkspaceCreateUpdate {
        /// Creation progress payload.
        payload: Value,
    },
    /// `creation.subscribe.response`
    #[serde(rename = "creation.subscribe.response")]
    CreationSubscribeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.clear_attention.response`
    #[serde(rename = "workspace.clear_attention.response")]
    WorkspaceClearAttentionResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.mark_unread.response`
    #[serde(rename = "workspace.mark_unread.response")]
    WorkspaceMarkUnreadResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.title.set.response`
    #[serde(rename = "workspace.title.set.response")]
    WorkspaceTitleSetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.metadata.update.response`
    #[serde(rename = "workspace.metadata.update.response")]
    WorkspaceMetadataUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.pin.set.response`
    #[serde(rename = "workspace.pin.set.response")]
    WorkspacePinSetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.base_branch.set.response`
    #[serde(rename = "workspace.base_branch.set.response")]
    WorkspaceBaseBranchSetResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.recovery.inspect.response`
    #[serde(rename = "workspace.recovery.inspect.response")]
    WorkspaceRecoveryInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.recovery.restore.response`
    #[serde(rename = "workspace.recovery.restore.response")]
    WorkspaceRecoveryRestoreResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.archive.list.response`
    #[serde(rename = "workspace.archive.list.response")]
    WorkspaceArchiveListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.archive.undo.response`
    #[serde(rename = "workspace.archive.undo.response")]
    WorkspaceArchiveUndoResponse {
        /// Response payload.
        payload: Value,
    },
    /// `workspace.archive.inspect.response`
    #[serde(rename = "workspace.archive.inspect.response")]
    WorkspaceArchiveInspectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `close_items_response`
    #[serde(rename = "close_items_response")]
    CloseItemsResponse {
        /// Response payload.
        payload: Value,
    },
}

impl WorkspacesOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::WorkspaceUpdate { .. } => "workspace_update",
            Self::WorkspaceLabelListResponse { .. } => "workspace.label.list.response",
            Self::WorkspaceLabelUpdate { .. } => "workspace.label.update",
            Self::WorkspaceLabelAssignmentSetResponse { .. } => {
                "workspace.label.assignment.set.response"
            }
            Self::WorkspaceLabelUpdateResponse { .. } => "workspace.label.update.response",
            Self::WorkspaceLabelDeleteResponse { .. } => "workspace.label.delete.response",
            Self::WorkspaceLabelDeleteInspectResponse { .. } => {
                "workspace.label.delete.inspect.response"
            }
            Self::ScriptStatusUpdate { .. } => "script_status_update",
            Self::WorkspaceSetupProgress { .. } => "workspace_setup_progress",
            Self::WorkspaceSetupStatusResponse { .. } => "workspace_setup_status_response",
            Self::WorkspaceSetupSubscribeResponse { .. } => "workspace.setup.subscribe.response",
            Self::WorkspaceSetupRunResponse { .. } => "workspace.setup.run.response",
            Self::FetchWorkspacesResponse { .. } => "fetch_workspaces_response",
            Self::FetchWorkspaceResponse { .. } => "fetch_workspace_response",
            Self::WorkspaceGithubSearchRepositoriesResponse { .. } => {
                "workspace.github.search_repositories.response"
            }
            Self::StartWorkspaceScriptResponse { .. } => "start_workspace_script_response",
            Self::WorkspaceScriptListResponse { .. } => "workspace.script.list.response",
            Self::WorkspaceScriptStartResponse { .. } => "workspace.script.start.response",
            Self::WorkspaceScriptStopResponse { .. } => "workspace.script.stop.response",
            Self::WorkspaceScriptTunnelOpenResponse { .. } => {
                "workspace.script.tunnel.open.response"
            }
            Self::WorkspaceScriptTunnelCloseResponse { .. } => {
                "workspace.script.tunnel.close.response"
            }
            Self::ArchiveWorkspaceResponse { .. } => "archive_workspace_response",
            Self::WorkspaceCreateResponse { .. } => "workspace.create.response",
            Self::WorkspaceCreateUpdate { .. } => "workspace.create.update",
            Self::CreationSubscribeResponse { .. } => "creation.subscribe.response",
            Self::WorkspaceClearAttentionResponse { .. } => "workspace.clear_attention.response",
            Self::WorkspaceMarkUnreadResponse { .. } => "workspace.mark_unread.response",
            Self::WorkspaceTitleSetResponse { .. } => "workspace.title.set.response",
            Self::WorkspaceMetadataUpdateResponse { .. } => "workspace.metadata.update.response",
            Self::WorkspacePinSetResponse { .. } => "workspace.pin.set.response",
            Self::WorkspaceBaseBranchSetResponse { .. } => "workspace.base_branch.set.response",
            Self::WorkspaceRecoveryInspectResponse { .. } => "workspace.recovery.inspect.response",
            Self::WorkspaceRecoveryRestoreResponse { .. } => "workspace.recovery.restore.response",
            Self::WorkspaceArchiveListResponse { .. } => "workspace.archive.list.response",
            Self::WorkspaceArchiveUndoResponse { .. } => "workspace.archive.undo.response",
            Self::WorkspaceArchiveInspectResponse { .. } => "workspace.archive.inspect.response",
            Self::CloseItemsResponse { .. } => "close_items_response",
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
) -> Result<Option<WorkspacesInbound>, WireDecodeError> {
    let msg = match tag {
        "fetch_workspaces_request" => WorkspacesInbound::FetchWorkspacesRequest(parse(raw_json)?),
        "fetch_workspace_request" => WorkspacesInbound::FetchWorkspaceRequest(parse(raw_json)?),
        "close_items_request" => WorkspacesInbound::CloseItemsRequest(parse(raw_json)?),
        "workspace.title.set.request" => {
            WorkspacesInbound::WorkspaceTitleSetRequest(parse(raw_json)?)
        }
        "workspace.metadata.update.request" => {
            WorkspacesInbound::WorkspaceMetadataUpdateRequest(parse(raw_json)?)
        }
        "workspace.pin.set.request" => WorkspacesInbound::WorkspacePinSetRequest(parse(raw_json)?),
        "workspace.base_branch.set.request" => {
            WorkspacesInbound::WorkspaceBaseBranchSetRequest(parse(raw_json)?)
        }
        "workspace.label.list.request" => {
            WorkspacesInbound::WorkspaceLabelListRequest(parse(raw_json)?)
        }
        "workspace.label.assignment.set.request" => {
            WorkspacesInbound::WorkspaceLabelAssignmentSetRequest(parse(raw_json)?)
        }
        "workspace.label.update.request" => {
            WorkspacesInbound::WorkspaceLabelUpdateRequest(parse(raw_json)?)
        }
        "workspace.label.delete.request" => {
            WorkspacesInbound::WorkspaceLabelDeleteRequest(parse(raw_json)?)
        }
        "workspace.label.delete.inspect.request" => {
            WorkspacesInbound::WorkspaceLabelDeleteInspectRequest(parse(raw_json)?)
        }
        "workspace.recovery.inspect.request" => {
            WorkspacesInbound::WorkspaceRecoveryInspectRequest(parse(raw_json)?)
        }
        "workspace.recovery.restore.request" => {
            WorkspacesInbound::WorkspaceRecoveryRestoreRequest(parse(raw_json)?)
        }
        "workspace.archive.list.request" => {
            WorkspacesInbound::WorkspaceArchiveListRequest(parse(raw_json)?)
        }
        "workspace.archive.undo.request" => {
            WorkspacesInbound::WorkspaceArchiveUndoRequest(parse(raw_json)?)
        }
        "workspace.archive.inspect.request" => {
            WorkspacesInbound::WorkspaceArchiveInspectRequest(parse(raw_json)?)
        }
        "workspace_setup_status_request" => {
            WorkspacesInbound::WorkspaceSetupStatusRequest(parse(raw_json)?)
        }
        "workspace.setup.subscribe.request" => {
            WorkspacesInbound::WorkspaceSetupSubscribeRequest(parse(raw_json)?)
        }
        "workspace.setup.run.request" => {
            WorkspacesInbound::WorkspaceSetupRunRequest(parse(raw_json)?)
        }
        "workspace.github.search_repositories.request" => {
            WorkspacesInbound::WorkspaceGithubSearchRepositoriesRequest(parse(raw_json)?)
        }
        "archive_workspace_request" => WorkspacesInbound::ArchiveWorkspaceRequest(parse(raw_json)?),
        "workspace.create.request" => WorkspacesInbound::WorkspaceCreateRequest(parse(raw_json)?),
        "creation.subscribe.request" => {
            WorkspacesInbound::CreationSubscribeRequest(parse(raw_json)?)
        }
        "workspace.clear_attention.request" => {
            WorkspacesInbound::WorkspaceClearAttentionRequest(parse(raw_json)?)
        }
        "workspace.mark_unread.request" => {
            WorkspacesInbound::WorkspaceMarkUnreadRequest(parse(raw_json)?)
        }
        "start_workspace_script_request" => {
            WorkspacesInbound::StartWorkspaceScriptRequest(parse(raw_json)?)
        }
        "workspace.script.list.request" => {
            WorkspacesInbound::WorkspaceScriptListRequest(parse(raw_json)?)
        }
        "workspace.script.start.request" => {
            WorkspacesInbound::WorkspaceScriptStartRequest(parse(raw_json)?)
        }
        "workspace.script.stop.request" => {
            WorkspacesInbound::WorkspaceScriptStopRequest(parse(raw_json)?)
        }
        "workspace.script.tunnel.open.request" => {
            WorkspacesInbound::WorkspaceScriptTunnelOpenRequest(parse(raw_json)?)
        }
        "workspace.script.tunnel.close.request" => {
            WorkspacesInbound::WorkspaceScriptTunnelCloseRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<WorkspacesOutbound>, WireDecodeError> {
    let msg = match tag {
        "workspace_update" => WorkspacesOutbound::WorkspaceUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.label.list.response" => WorkspacesOutbound::WorkspaceLabelListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.label.update" => WorkspacesOutbound::WorkspaceLabelUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.label.assignment.set.response" => {
            WorkspacesOutbound::WorkspaceLabelAssignmentSetResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.label.update.response" => WorkspacesOutbound::WorkspaceLabelUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.label.delete.response" => WorkspacesOutbound::WorkspaceLabelDeleteResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.label.delete.inspect.response" => {
            WorkspacesOutbound::WorkspaceLabelDeleteInspectResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "script_status_update" => WorkspacesOutbound::ScriptStatusUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace_setup_progress" => WorkspacesOutbound::WorkspaceSetupProgress {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace_setup_status_response" => WorkspacesOutbound::WorkspaceSetupStatusResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.setup.subscribe.response" => {
            WorkspacesOutbound::WorkspaceSetupSubscribeResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.setup.run.response" => WorkspacesOutbound::WorkspaceSetupRunResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fetch_workspaces_response" => WorkspacesOutbound::FetchWorkspacesResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "fetch_workspace_response" => WorkspacesOutbound::FetchWorkspaceResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.github.search_repositories.response" => {
            WorkspacesOutbound::WorkspaceGithubSearchRepositoriesResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "start_workspace_script_response" => WorkspacesOutbound::StartWorkspaceScriptResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.script.list.response" => WorkspacesOutbound::WorkspaceScriptListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.script.start.response" => WorkspacesOutbound::WorkspaceScriptStartResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.script.stop.response" => WorkspacesOutbound::WorkspaceScriptStopResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.script.tunnel.open.response" => {
            WorkspacesOutbound::WorkspaceScriptTunnelOpenResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.script.tunnel.close.response" => {
            WorkspacesOutbound::WorkspaceScriptTunnelCloseResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "archive_workspace_response" => WorkspacesOutbound::ArchiveWorkspaceResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.create.response" => WorkspacesOutbound::WorkspaceCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.create.update" => WorkspacesOutbound::WorkspaceCreateUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "creation.subscribe.response" => WorkspacesOutbound::CreationSubscribeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.clear_attention.response" => {
            WorkspacesOutbound::WorkspaceClearAttentionResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.mark_unread.response" => WorkspacesOutbound::WorkspaceMarkUnreadResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.title.set.response" => WorkspacesOutbound::WorkspaceTitleSetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.metadata.update.response" => {
            WorkspacesOutbound::WorkspaceMetadataUpdateResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.pin.set.response" => WorkspacesOutbound::WorkspacePinSetResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.base_branch.set.response" => {
            WorkspacesOutbound::WorkspaceBaseBranchSetResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.recovery.inspect.response" => {
            WorkspacesOutbound::WorkspaceRecoveryInspectResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.recovery.restore.response" => {
            WorkspacesOutbound::WorkspaceRecoveryRestoreResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "workspace.archive.list.response" => WorkspacesOutbound::WorkspaceArchiveListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.archive.undo.response" => WorkspacesOutbound::WorkspaceArchiveUndoResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "workspace.archive.inspect.response" => {
            WorkspacesOutbound::WorkspaceArchiveInspectResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "close_items_response" => WorkspacesOutbound::CloseItemsResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

// -----------------------------------------------------------------------------
// Lyrel Script Output Extension (`lyrel.script.output.*`)
// -----------------------------------------------------------------------------

/// Lyrel extension inbound wire tags for script output snapshots.
///
/// Intentionally excluded from [`INBOUND_TAGS`] / [`super::ALL_INBOUND_TAGS`] so exact
/// Paseo `v0.22.4` parity (`32` / `37` in `Workspaces`, `288` / `322` total) remains unchanged.
pub const SCRIPT_OUTPUT_INBOUND_TAGS: &[&str] = &["lyrel.script.output.request"];

/// Lyrel extension outbound wire tags for script output snapshots and streaming updates.
///
/// Intentionally excluded from [`OUTBOUND_TAGS`] / [`super::ALL_OUTBOUND_TAGS`] so exact
/// Paseo `v0.22.4` parity (`32` / `37` in `Workspaces`, `288` / `322` total) remains unchanged.
pub const SCRIPT_OUTPUT_OUTBOUND_TAGS: &[&str] = &[
    "lyrel.script.output.response",
    "lyrel.script.output.update",
];

/// Request payload for `lyrel.script.output.request` (and legacy alias `workspace.script.output.request`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptOutputRequest {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Script or service name defined in project config.
    pub script_name: String,
    /// Correlating request identifier.
    pub request_id: String,
}

/// Payload for `lyrel.script.output.response` (and `workspace.script.output.response`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptOutputResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Target script or service name.
    pub script_name: String,
    /// Whether the output snapshot lookup succeeded.
    pub ok: bool,
    /// Latest retained UTF-8 output text.
    pub text: String,
    /// Whether older output bytes were evicted due to the ring buffer cap.
    pub truncated: bool,
    /// Configured ring buffer ceiling in bytes.
    pub max_bytes: usize,
    /// Optional error message when `ok` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `lyrel.script.output.update` (and `script_output_update`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOutputUpdatePayload {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Target script or service name.
    pub script_name: String,
    /// Incremental UTF-8 chunk appended in this update.
    pub chunk: String,
    /// Latest full retained UTF-8 text in the ring buffer.
    pub text: String,
    /// Whether older output bytes were evicted due to the ring buffer cap.
    pub truncated: bool,
}

/// Inbound Lyrel script output extension messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ScriptOutputInbound {
    /// `lyrel.script.output.request`
    #[serde(rename = "lyrel.script.output.request")]
    WorkspaceScriptOutputRequest(WorkspaceScriptOutputRequest),
}

impl ScriptOutputInbound {
    /// Returns the canonical `lyrel.script.output.*` wire tag.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::WorkspaceScriptOutputRequest(_) => "lyrel.script.output.request",
        }
    }
}

/// Outbound Lyrel script output extension messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ScriptOutputOutbound {
    /// `lyrel.script.output.response`
    #[serde(rename = "lyrel.script.output.response")]
    WorkspaceScriptOutputResponse {
        /// Response payload.
        payload: WorkspaceScriptOutputResponsePayload,
    },
    /// `lyrel.script.output.update`
    #[serde(rename = "lyrel.script.output.update")]
    ScriptOutputUpdate {
        /// Streaming output update payload.
        payload: ScriptOutputUpdatePayload,
    },
}

impl ScriptOutputOutbound {
    /// Returns the canonical `lyrel.script.output.*` wire tag.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::WorkspaceScriptOutputResponse { .. } => "lyrel.script.output.response",
            Self::ScriptOutputUpdate { .. } => "lyrel.script.output.update",
        }
    }
}

/// Decodes a `lyrel.script.output.request` (or `workspace.script.output.request` alias) inbound message.
pub fn decode_script_output_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<ScriptOutputInbound>, WireDecodeError> {
    match tag {
        "lyrel.script.output.request" | "workspace.script.output.request" => {
            Ok(Some(ScriptOutputInbound::WorkspaceScriptOutputRequest(
                parse(raw_json)?,
            )))
        }
        _ => Ok(None),
    }
}

/// Decodes a `lyrel.script.output.*` (or `workspace.script.output.response` / `script_output_update` alias) outbound message.
pub fn decode_script_output_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<ScriptOutputOutbound>, WireDecodeError> {
    match tag {
        "lyrel.script.output.response" | "workspace.script.output.response" => {
            Ok(Some(ScriptOutputOutbound::WorkspaceScriptOutputResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }))
        }
        "lyrel.script.output.update" | "script_output_update" => {
            Ok(Some(ScriptOutputOutbound::ScriptOutputUpdate {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod script_output_tests {
    use super::*;
    use crate::compat::validate_lyrel_extension_tag;
    use crate::session::{ALL_INBOUND_TAGS, ALL_OUTBOUND_TAGS};

    #[test]
    fn script_output_extension_tags_are_valid_and_preserve_paseo_parity() {
        for tag in SCRIPT_OUTPUT_INBOUND_TAGS {
            assert!(validate_lyrel_extension_tag(tag).is_ok(), "bad tag: {tag}");
            assert!(!ALL_INBOUND_TAGS.contains(tag));
        }
        for tag in SCRIPT_OUTPUT_OUTBOUND_TAGS {
            assert!(validate_lyrel_extension_tag(tag).is_ok(), "bad tag: {tag}");
            assert!(!ALL_OUTBOUND_TAGS.contains(tag));
        }
    }

    #[test]
    fn roundtrips_script_output_inbound_and_outbound() {
        let req = ScriptOutputInbound::WorkspaceScriptOutputRequest(WorkspaceScriptOutputRequest {
            workspace_id: "ws_1".to_owned(),
            script_name: "dev".to_owned(),
            request_id: "req_1".to_owned(),
        });
        let raw_req = serde_json::to_string(&req).unwrap();
        assert_eq!(
            decode_script_output_inbound("lyrel.script.output.request", &raw_req).unwrap(),
            Some(req.clone())
        );
        assert_eq!(
            decode_script_output_inbound(
                "workspace.script.output.request",
                r#"{"type":"workspace.script.output.request","workspaceId":"ws_1","scriptName":"dev","requestId":"req_1"}"#
            )
            .unwrap(),
            Some(req)
        );

        let resp = ScriptOutputOutbound::WorkspaceScriptOutputResponse {
            payload: WorkspaceScriptOutputResponsePayload {
                request_id: "req_1".to_owned(),
                workspace_id: "ws_1".to_owned(),
                script_name: "dev".to_owned(),
                ok: true,
                text: "ready\n".to_owned(),
                truncated: false,
                max_bytes: 131072,
                error: None,
            },
        };
        let raw_resp = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            decode_script_output_outbound("lyrel.script.output.response", &raw_resp).unwrap(),
            Some(resp)
        );

        let upd = ScriptOutputOutbound::ScriptOutputUpdate {
            payload: ScriptOutputUpdatePayload {
                workspace_id: "ws_1".to_owned(),
                script_name: "dev".to_owned(),
                chunk: "line\n".to_owned(),
                text: "ready\nline\n".to_owned(),
                truncated: false,
            },
        };
        let raw_upd = serde_json::to_string(&upd).unwrap();
        assert_eq!(
            decode_script_output_outbound("lyrel.script.output.update", &raw_upd).unwrap(),
            Some(upd)
        );
    }
}
