//! Centralized `AuthorizationService` evaluating parsed domain operations against 9 additive semantic permissions.
//!
//! UI presets (`owner` / `operator` / `viewer`) expand solely into explicit [`DaemonPermission`]
//! grants and are never evaluated directly. Authorization never branches on raw RPC string names;
//! callers pass strongly-typed [`InboundOperation`] / [`OutboundOperation`] enums derived via
//! exhaustive matching over parsed `lyrel-protocol` messages.

use std::collections::HashSet;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::access::{AccessInbound, AccessOutbound};
use lyrel_protocol::session::agents_timeline::{AgentsTimelineInbound, AgentsTimelineOutbound};
use lyrel_protocol::session::authentication::{AuthenticationInbound, AuthenticationOutbound};
use lyrel_protocol::session::browser_automation::{
    BrowserAutomationInbound, BrowserAutomationOutbound,
};
use lyrel_protocol::session::checkout_forge::{CheckoutForgeInbound, CheckoutForgeOutbound};
use lyrel_protocol::session::daemon::{DaemonInbound, DaemonOutbound};
use lyrel_protocol::session::fs::{FsInbound, FsOutbound};
use lyrel_protocol::session::hosts_hub::{HostsHubInbound, HostsHubOutbound};
use lyrel_protocol::session::legacy_slash::{LegacySlashInbound, LegacySlashOutbound};
use lyrel_protocol::session::mcp_server::{McpServerInbound, McpServerOutbound};
use lyrel_protocol::session::plugins::{PluginsInbound, PluginsOutbound};
use lyrel_protocol::session::projects::{ProjectsInbound, ProjectsOutbound};
use lyrel_protocol::session::providers_usage::{ProvidersUsageInbound, ProvidersUsageOutbound};
use lyrel_protocol::session::sync::{SyncInbound, SyncOutbound};
use lyrel_protocol::session::terminals::{TerminalsInbound, TerminalsOutbound};
use lyrel_protocol::session::tunnels::{TunnelsInbound, TunnelsOutbound};
use lyrel_protocol::session::voice_speech::{VoiceSpeechInbound, VoiceSpeechOutbound};
use lyrel_protocol::session::workspaces::{WorkspacesInbound, WorkspacesOutbound};
use lyrel_protocol::session::{SessionInboundMessage, SessionOutboundMessage};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// All 9 additive semantic permissions in canonical order.
pub const ALL_DAEMON_PERMISSIONS: [DaemonPermission; 9] = [
    DaemonPermission::DaemonRead,
    DaemonPermission::DaemonManage,
    DaemonPermission::TunnelManage,
    DaemonPermission::AccessManage,
    DaemonPermission::WorkspaceRead,
    DaemonPermission::WorkspaceWrite,
    DaemonPermission::WorkspaceManage,
    DaemonPermission::AutomationManage,
    DaemonPermission::HubExecute,
];

/// Every client permission except [`DaemonPermission::HubExecute`].
pub const NON_HUB_CLIENT_PERMISSIONS: [DaemonPermission; 8] = [
    DaemonPermission::DaemonRead,
    DaemonPermission::DaemonManage,
    DaemonPermission::TunnelManage,
    DaemonPermission::AccessManage,
    DaemonPermission::WorkspaceRead,
    DaemonPermission::WorkspaceWrite,
    DaemonPermission::WorkspaceManage,
    DaemonPermission::AutomationManage,
];

/// UI-facing permission presets that expand strictly into explicit additive grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPreset {
    /// Full administrative and Hub access (all 9 permissions).
    Owner,
    /// Operational workspace and automation access without daemon/access/tunnel/hub admin.
    Operator,
    /// Read-only daemon and workspace access.
    Viewer,
}

impl PermissionPreset {
    /// Expands this preset into explicit additive [`DaemonPermission`] grants.
    pub fn expand(self) -> Vec<DaemonPermission> {
        match self {
            Self::Owner => ALL_DAEMON_PERMISSIONS.to_vec(),
            Self::Operator => vec![
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
                DaemonPermission::WorkspaceWrite,
                DaemonPermission::WorkspaceManage,
                DaemonPermission::AutomationManage,
            ],
            Self::Viewer => vec![
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
            ],
        }
    }
}

/// Resource scope reserved internally on [`Grant`] for fine-grained future authorization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GrantScope {
    /// Applies across the entire daemon.
    Global,
    /// Applies only to resources belonging to the specified project ID.
    Project(String),
    /// Applies only to resources belonging to the specified workspace ID.
    Workspace(String),
}

/// Internal resource-scoped permission grant.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Grant {
    /// Semantic permission granted.
    pub permission: DaemonPermission,
    /// Resource scope restricting where this grant applies.
    pub scope: GrantScope,
}

impl Grant {
    /// Creates a daemon-wide global grant for `permission`.
    pub const fn global(permission: DaemonPermission) -> Self {
        Self {
            permission,
            scope: GrantScope::Global,
        }
    }

    /// Returns whether this grant covers `target`.
    pub fn matches_target(&self, target: &ResourceTarget<'_>) -> bool {
        match (&self.scope, target) {
            (GrantScope::Global, _) => true,
            (_, ResourceTarget::Global) => true,
            (GrantScope::Project(allowed), ResourceTarget::Project { project_id }) => {
                allowed == project_id
            }
            (
                GrantScope::Project(allowed),
                ResourceTarget::Workspace {
                    project_id: Some(pid),
                    ..
                },
            ) => allowed == pid,
            (
                GrantScope::Project(_),
                ResourceTarget::Workspace {
                    project_id: None, ..
                },
            ) => false,
            (GrantScope::Workspace(_), ResourceTarget::Project { .. }) => false,
            (GrantScope::Workspace(allowed), ResourceTarget::Workspace { workspace_id, .. }) => {
                allowed == workspace_id
            }
        }
    }
}

/// Target resource evaluated against a session's [`Grant`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceTarget<'a> {
    /// Daemon-wide operation with no specific project/workspace target.
    Global,
    /// Operation targeting a specific project.
    Project {
        /// Stable project identifier (`prj_...`).
        project_id: &'a str,
    },
    /// Operation targeting a specific workspace (optionally under a project).
    Workspace {
        /// Stable workspace identifier.
        workspace_id: &'a str,
        /// Owning project identifier, if attached to a project.
        project_id: Option<&'a str>,
    },
}

/// Boolean formula expressing the permissions required for an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRequirement {
    /// No permission required (available to any authenticated/open session).
    None,
    /// Caller must hold this exact permission.
    One(DaemonPermission),
    /// Caller must hold at least one permission in the slice (OR semantics).
    Any(&'static [DaemonPermission]),
    /// Caller must hold every permission in the slice (AND semantics).
    All(&'static [DaemonPermission]),
}

/// Parsed permission-bearing state for a live session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAuthorization {
    grants: Vec<Grant>,
}

impl SessionAuthorization {
    /// Creates an authorization snapshot granting `permissions` globally.
    pub fn from_permissions(permissions: impl IntoIterator<Item = DaemonPermission>) -> Self {
        let mut seen = HashSet::new();
        let grants = permissions
            .into_iter()
            .filter(|perm| seen.insert(*perm))
            .map(Grant::global)
            .collect();
        Self { grants }
    }

    /// Creates an authorization snapshot from explicit resource-scoped [`Grant`]s.
    pub fn from_grants(grants: Vec<Grant>) -> Self {
        Self { grants }
    }

    /// Expands a UI [`PermissionPreset`] into global grants.
    pub fn from_preset(preset: PermissionPreset) -> Self {
        Self::from_permissions(preset.expand())
    }

    /// Returns the deduplicated list of permissions present in this session (across all scopes).
    pub fn list_permissions(&self) -> Vec<DaemonPermission> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for g in &self.grants {
            if seen.insert(g.permission) {
                out.push(g.permission);
            }
        }
        out
    }

    /// Returns the underlying resource-scoped grants.
    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    /// Replaces the session's grants with global grants for `permissions`.
    pub fn replace_permissions(&mut self, permissions: impl IntoIterator<Item = DaemonPermission>) {
        *self = Self::from_permissions(permissions);
    }

    /// Returns whether this session holds `permission` globally or for `target`.
    pub fn allows_permission_for(
        &self,
        permission: DaemonPermission,
        target: &ResourceTarget<'_>,
    ) -> bool {
        self.grants
            .iter()
            .any(|g| g.permission == permission && g.matches_target(target))
    }

    /// Returns whether this session satisfies `req` for `target`.
    pub fn allows_requirement(
        &self,
        req: PermissionRequirement,
        target: &ResourceTarget<'_>,
    ) -> bool {
        match req {
            PermissionRequirement::None => true,
            PermissionRequirement::One(p) => self.allows_permission_for(p, target),
            PermissionRequirement::Any(list) => {
                list.iter().any(|p| self.allows_permission_for(*p, target))
            }
            PermissionRequirement::All(list) => {
                list.iter().all(|p| self.allows_permission_for(*p, target))
            }
        }
    }
}

/// Error returned when a session lacks permission for a domain operation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("permission denied for operation {operation}")]
pub struct AuthorizationError {
    /// Stable error code (`"permission_denied"`).
    pub code: &'static str,
    /// Debug name of the denied domain operation.
    pub operation: String,
    /// Requirement that was not satisfied.
    pub requirement: PermissionRequirement,
}

/// Parsed legacy `status` frame discriminant used by outbound authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LegacyStatusKind {
    /// `payload.status == "agent_created"`
    AgentCreated,
    /// `payload.status == "agent_create_failed"`
    AgentCreateFailed,
    /// `payload.status == "agent_resumed"`
    AgentResumed,
    /// Any other legacy status value (e.g. `"server_info"`, `"error"`).
    Other,
}

impl LegacyStatusKind {
    /// Classifies a parsed `StatusPayload::status` field.
    pub fn from_parsed_status(status: &str) -> Self {
        match status {
            "agent_created" => Self::AgentCreated,
            "agent_create_failed" => Self::AgentCreateFailed,
            "agent_resumed" => Self::AgentResumed,
            _ => Self::Other,
        }
    }
}

/// Closed domain operation enum covering every inbound Session RPC variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InboundOperation {
    // Access (14)
    AccessStatusGetRequest,
    AccessPolicySetRequest,
    AccessAccountsListRequest,
    AccessAccountUpdateRequest,
    AccessAccountAvatarSetRequest,
    AccessAccountAvatarGetRequest,
    AccessAccountRevokeRequest,
    AccessAccountUpsertExternalRequest,
    AccessCredentialRevokeRequest,
    AccessInvitationCreateRequest,
    AccessInvitationListRequest,
    AccessInvitationRevokeRequest,
    AccessSessionEvictRequest,
    AccessSessionSetScopeRequest,
    // Agents & Timeline (45)
    FetchAgentsRequest,
    FetchAgentHistoryRequest,
    FetchRecentProviderSessionsRequest,
    FetchAgentRequest,
    DeleteAgentRequest,
    ArchiveAgentRequest,
    AgentUnarchiveRequest,
    UpdateAgentRequest,
    AgentMetadataUpdateRequest,
    SendAgentMessageRequest,
    AgentProviderSwitchRequest,
    WaitForFinishRequest,
    AgentTimelineAppendRequest,
    AgentSkillsGetStatusRequest,
    AgentSkillsReconcileRequest,
    AgentSkillsUninstallRequest,
    AgentSkillsSaveSelectionRequest,
    AgentSkillsImportLegacySelectionRequest,
    CreateAgentRequest,
    ResumeAgentRequest,
    ImportAgentRequest,
    RefreshAgentRequest,
    CancelAgentRequest,
    FetchAgentTimelineRequest,
    AgentTimelineSearchRequest,
    AgentTimelineListPromptsRequest,
    ProviderSubagentListRequest,
    ProviderSubagentsArchiveRequest,
    AgentBackgroundWorkListRequest,
    AgentBackgroundWorkStopRequest,
    AgentQueueWithdrawRequest,
    AgentQueuePromoteRequest,
    ProviderSubagentTimelineRequest,
    SetAgentTimelineSubscriptionRequest,
    AgentForkContextRequest,
    SetAgentModeRequest,
    SetAgentModelRequest,
    SetAgentThinkingRequest,
    SetAgentFeatureRequest,
    AgentConfigApplyRequest,
    AgentDetachRequest,
    AgentRewindRequest,
    AgentPermissionResponse,
    AgentCreateRequest,
    ClearAgentAttention,
    // Authentication (7)
    AuthListSourcesRequest,
    AuthStartRequest,
    AuthObserveAttemptRequest,
    AuthInputRequest,
    AuthCancelRequest,
    AuthDisconnectRequest,
    AuthRevokeRequest,
    // Browser Automation (2)
    BrowserHostRegisterRequest,
    BrowserAutomationExecuteResponse,
    // Checkout & Forge (37)
    DiffSubscribeRequest,
    DiffUnsubscribeRequest,
    CheckoutStatusRequest,
    CheckoutDiffGetRequest,
    SubscribeCheckoutDiffRequest,
    UnsubscribeCheckoutDiffRequest,
    CheckoutCommitRequest,
    CheckoutMergeRequest,
    CheckoutMergeFromBaseRequest,
    CheckoutPullRequest,
    CheckoutPushRequest,
    CheckoutRefreshRequest,
    CheckoutDiscardChangesRequest,
    CheckoutPrCreateRequest,
    CheckoutPrMergeRequest,
    CheckoutForgeSetAutoMergeRequest,
    CheckoutGithubSetAutoMergeRequest,
    CheckoutCommitsListRequest,
    CheckoutWorktreesListRequest,
    CheckoutCommitFileDiffRequest,
    CheckoutForgeGetCheckDetailsRequest,
    CheckoutGithubGetCheckDetailsRequest,
    CheckoutPrStatusRequest,
    PullRequestTimelineRequest,
    CheckoutSwitchBranchRequest,
    CheckoutRenameBranchRequest,
    StashSaveRequest,
    StashPopRequest,
    StashListRequest,
    ValidateBranchRequest,
    BranchSuggestionsRequest,
    ForgeSearchRequest,
    GithubSearchRequest,
    DirectorySuggestionsRequest,
    PaseoWorktreeListRequest,
    PaseoWorktreeArchiveRequest,
    CreatePaseoWorktreeRequest,
    // Daemon (21)
    DaemonClientsListRequest,
    SubscriptionReleaseRequest,
    SessionEventsSetSubscriptionRequest,
    DaemonGetStatusRequest,
    DaemonTailscaleSetRequest,
    DaemonGetPairingOfferRequest,
    DaemonConfigReloadRequest,
    DaemonAuthPasswordSetRequest,
    DiagnosticsRequest,
    GetDaemonConfigRequest,
    SetDaemonConfigRequest,
    ShutdownServerRequest,
    RestartServerRequest,
    DaemonUpdateRequest,
    ListAvailableEditorsRequest,
    OpenInEditorRequest,
    ClientHeartbeat,
    Ping,
    ListCommandsRequest,
    RegisterPushToken,
    PushUnregisterRequest,
    // Fs (10)
    FileExplorerRequest,
    FileSubscribeRequest,
    FileUnsubscribeRequest,
    FileWriteRequest,
    FileEntryCreateRequest,
    FileEntryRenameRequest,
    FileEntryDuplicateRequest,
    FileEntryDeleteRequest,
    FileDownloadTokenRequest,
    FileUploadRequest,
    // Hosts & Hub (16)
    HostsListRequest,
    HostsAddRequest,
    HostsUpdateRequest,
    HostsRemoveRequest,
    HostsLinkOpenRequest,
    HostsLinkAckRequest,
    HostsRouteOpenRequest,
    HostsRouteFrameRequest,
    HostsRouteCloseRequest,
    HubExecutionAgentCreateRequest,
    HubExecutionAgentValidateRequest,
    HubExecutionControlRequest,
    HubManagementDaemonConnectRequest,
    HubManagementDaemonGetStatusRequest,
    HubManagementDaemonDisconnectRequest,
    HubManagementDaemonPermissionsUpdateRequest,
    // Legacy Slash (21)
    ChatCreate,
    ChatList,
    ChatInspect,
    ChatDelete,
    ChatPost,
    ChatRead,
    ChatWait,
    ScheduleCreate,
    ScheduleList,
    ScheduleInspect,
    ScheduleLogs,
    SchedulePause,
    ScheduleResume,
    ScheduleDelete,
    ScheduleRunOnce,
    ScheduleUpdate,
    LoopRun,
    LoopList,
    LoopInspect,
    LoopLogs,
    LoopStop,
    // McpServer (7)
    McpServerGetStatusRequest,
    McpServerConfigureRequest,
    McpServerAccessListRequest,
    McpServerTokensCreateRequest,
    McpServerCredentialsRevokeRequest,
    McpServerApprovalsDecideRequest,
    McpServerApprovalCodesCreateRequest,
    // Plugins (19)
    PluginCatalogGetRequest,
    PluginListRequest,
    PluginLogsGetRequest,
    PluginDirectoryInstallRequest,
    PluginDirectoryInspectRequest,
    PluginSourceInstallRequest,
    PluginSourceStatusRequest,
    PluginRegistryListRequest,
    PluginRegistryGetRequest,
    PluginSourceUpdateRequest,
    PluginSourceUpdatePreviewRequest,
    PluginSourceUpdateApplyRequest,
    PluginReloadRequest,
    PluginEnableRequest,
    PluginDisableRequest,
    PluginSetRequiredRequest,
    PluginRemoveRequest,
    PluginRpcInvokeRequest,
    PluginRpcSubscribeRequest,
    // Projects (13)
    ProjectListRequest,
    ProjectSuggestionsRequest,
    ProjectRenameRequest,
    ProjectIconSetRequest,
    ProjectRemoveRequest,
    ReadProjectConfigRequest,
    WriteProjectConfigRequest,
    OpenProjectRequest,
    ProjectAddRequest,
    ProjectCreateDirectoryRequest,
    ProjectGithubCloneRequest,
    ProjectIconRequest,
    ProjectIconGetRequest,
    // Providers & Usage (15)
    ListProviderModelsRequest,
    ListProviderModesRequest,
    ListProviderFeaturesRequest,
    ProviderControlsListRequest,
    ListAvailableProvidersRequest,
    GetProvidersSnapshotRequest,
    RefreshProvidersSnapshotRequest,
    ProviderDiagnosticRequest,
    ProviderInstallationInspectRequest,
    ProviderInstallationCheckUpdatesRequest,
    ProviderInstallationUpdateRequest,
    ProviderInstallationUpdateSubscribeRequest,
    ProviderInstanceSecretsSetRequest,
    ProviderUsageListRequest,
    UsageListReportsRequest,
    // Sync (3)
    AgentQueueSyncRequest,
    WorkspaceArchiveSyncRequest,
    AgentArchiveSyncRequest,
    // Terminals (10)
    ListTerminalsRequest,
    SubscribeTerminalsRequest,
    UnsubscribeTerminalsRequest,
    CreateTerminalRequest,
    RenameTerminalRequest,
    SubscribeTerminalRequest,
    UnsubscribeTerminalRequest,
    TerminalInput,
    KillTerminalRequest,
    CaptureTerminalRequest,
    // Tunnels (5)
    TunnelProvidersListRequest,
    TunnelExposuresListRequest,
    TunnelExposureOpenRequest,
    TunnelExposureCloseRequest,
    NetworkTunnelCreateTicketRequest,
    // Voice & Speech (11)
    VoiceAudioChunk,
    AudioPlayed,
    AbortRequest,
    SetVoiceMode,
    DictationStreamStart,
    DictationStreamChunk,
    DictationStreamFinish,
    DictationStreamCancel,
    SpeechLocalModelsListRequest,
    SpeechLocalModelsDownloadRequest,
    SpeechLocalModelsDeleteRequest,
    // Workspaces (32)
    FetchWorkspacesRequest,
    FetchWorkspaceRequest,
    CloseItemsRequest,
    WorkspaceTitleSetRequest,
    WorkspaceMetadataUpdateRequest,
    WorkspacePinSetRequest,
    WorkspaceBaseBranchSetRequest,
    WorkspaceLabelListRequest,
    WorkspaceLabelAssignmentSetRequest,
    WorkspaceLabelUpdateRequest,
    WorkspaceLabelDeleteRequest,
    WorkspaceLabelDeleteInspectRequest,
    WorkspaceRecoveryInspectRequest,
    WorkspaceRecoveryRestoreRequest,
    WorkspaceArchiveListRequest,
    WorkspaceArchiveUndoRequest,
    WorkspaceArchiveInspectRequest,
    WorkspaceSetupStatusRequest,
    WorkspaceSetupSubscribeRequest,
    WorkspaceSetupRunRequest,
    WorkspaceGithubSearchRepositoriesRequest,
    ArchiveWorkspaceRequest,
    WorkspaceCreateRequest,
    CreationSubscribeRequest,
    WorkspaceClearAttentionRequest,
    WorkspaceMarkUnreadRequest,
    StartWorkspaceScriptRequest,
    WorkspaceScriptListRequest,
    WorkspaceScriptStartRequest,
    WorkspaceScriptStopRequest,
    WorkspaceScriptTunnelOpenRequest,
    WorkspaceScriptTunnelCloseRequest,
}

impl From<&SessionInboundMessage> for InboundOperation {
    fn from(msg: &SessionInboundMessage) -> Self {
        match msg {
            SessionInboundMessage::Access(inner) => match inner.as_ref() {
                AccessInbound::StatusGetRequest(_) => Self::AccessStatusGetRequest,
                AccessInbound::PolicySetRequest(_) => Self::AccessPolicySetRequest,
                AccessInbound::AccountsListRequest(_) => Self::AccessAccountsListRequest,
                AccessInbound::AccountUpdateRequest(_) => Self::AccessAccountUpdateRequest,
                AccessInbound::AccountAvatarSetRequest(_) => Self::AccessAccountAvatarSetRequest,
                AccessInbound::AccountAvatarGetRequest(_) => Self::AccessAccountAvatarGetRequest,
                AccessInbound::AccountRevokeRequest(_) => Self::AccessAccountRevokeRequest,
                AccessInbound::AccountUpsertExternalRequest(_) => {
                    Self::AccessAccountUpsertExternalRequest
                }
                AccessInbound::CredentialRevokeRequest(_) => Self::AccessCredentialRevokeRequest,
                AccessInbound::InvitationCreateRequest(_) => Self::AccessInvitationCreateRequest,
                AccessInbound::InvitationListRequest(_) => Self::AccessInvitationListRequest,
                AccessInbound::InvitationRevokeRequest(_) => Self::AccessInvitationRevokeRequest,
                AccessInbound::SessionEvictRequest(_) => Self::AccessSessionEvictRequest,
                AccessInbound::SessionSetScopeRequest(_) => Self::AccessSessionSetScopeRequest,
            },
            SessionInboundMessage::AgentsTimeline(inner) => match inner.as_ref() {
                AgentsTimelineInbound::FetchAgentsRequest(_) => Self::FetchAgentsRequest,
                AgentsTimelineInbound::FetchAgentHistoryRequest(_) => {
                    Self::FetchAgentHistoryRequest
                }
                AgentsTimelineInbound::FetchRecentProviderSessionsRequest(_) => {
                    Self::FetchRecentProviderSessionsRequest
                }
                AgentsTimelineInbound::FetchAgentRequest(_) => Self::FetchAgentRequest,
                AgentsTimelineInbound::DeleteAgentRequest(_) => Self::DeleteAgentRequest,
                AgentsTimelineInbound::ArchiveAgentRequest(_) => Self::ArchiveAgentRequest,
                AgentsTimelineInbound::AgentUnarchiveRequest(_) => Self::AgentUnarchiveRequest,
                AgentsTimelineInbound::UpdateAgentRequest(_) => Self::UpdateAgentRequest,
                AgentsTimelineInbound::AgentMetadataUpdateRequest(_) => {
                    Self::AgentMetadataUpdateRequest
                }
                AgentsTimelineInbound::SendAgentMessageRequest(_) => Self::SendAgentMessageRequest,
                AgentsTimelineInbound::AgentProviderSwitchRequest(_) => {
                    Self::AgentProviderSwitchRequest
                }
                AgentsTimelineInbound::WaitForFinishRequest(_) => Self::WaitForFinishRequest,
                AgentsTimelineInbound::AgentTimelineAppendRequest(_) => {
                    Self::AgentTimelineAppendRequest
                }
                AgentsTimelineInbound::AgentSkillsGetStatusRequest(_) => {
                    Self::AgentSkillsGetStatusRequest
                }
                AgentsTimelineInbound::AgentSkillsReconcileRequest(_) => {
                    Self::AgentSkillsReconcileRequest
                }
                AgentsTimelineInbound::AgentSkillsUninstallRequest(_) => {
                    Self::AgentSkillsUninstallRequest
                }
                AgentsTimelineInbound::AgentSkillsSaveSelectionRequest(_) => {
                    Self::AgentSkillsSaveSelectionRequest
                }
                AgentsTimelineInbound::AgentSkillsImportLegacySelectionRequest(_) => {
                    Self::AgentSkillsImportLegacySelectionRequest
                }
                AgentsTimelineInbound::CreateAgentRequest(_) => Self::CreateAgentRequest,
                AgentsTimelineInbound::ResumeAgentRequest(_) => Self::ResumeAgentRequest,
                AgentsTimelineInbound::ImportAgentRequest(_) => Self::ImportAgentRequest,
                AgentsTimelineInbound::RefreshAgentRequest(_) => Self::RefreshAgentRequest,
                AgentsTimelineInbound::CancelAgentRequest(_) => Self::CancelAgentRequest,
                AgentsTimelineInbound::FetchAgentTimelineRequest(_) => {
                    Self::FetchAgentTimelineRequest
                }
                AgentsTimelineInbound::AgentTimelineSearchRequest(_) => {
                    Self::AgentTimelineSearchRequest
                }
                AgentsTimelineInbound::AgentTimelineListPromptsRequest(_) => {
                    Self::AgentTimelineListPromptsRequest
                }
                AgentsTimelineInbound::ProviderSubagentListRequest(_) => {
                    Self::ProviderSubagentListRequest
                }
                AgentsTimelineInbound::ProviderSubagentsArchiveRequest(_) => {
                    Self::ProviderSubagentsArchiveRequest
                }
                AgentsTimelineInbound::AgentBackgroundWorkListRequest(_) => {
                    Self::AgentBackgroundWorkListRequest
                }
                AgentsTimelineInbound::AgentBackgroundWorkStopRequest(_) => {
                    Self::AgentBackgroundWorkStopRequest
                }
                AgentsTimelineInbound::AgentQueueWithdrawRequest(_) => {
                    Self::AgentQueueWithdrawRequest
                }
                AgentsTimelineInbound::AgentQueuePromoteRequest(_) => {
                    Self::AgentQueuePromoteRequest
                }
                AgentsTimelineInbound::ProviderSubagentTimelineRequest(_) => {
                    Self::ProviderSubagentTimelineRequest
                }
                AgentsTimelineInbound::SetAgentTimelineSubscriptionRequest(_) => {
                    Self::SetAgentTimelineSubscriptionRequest
                }
                AgentsTimelineInbound::AgentForkContextRequest(_) => Self::AgentForkContextRequest,
                AgentsTimelineInbound::SetAgentModeRequest(_) => Self::SetAgentModeRequest,
                AgentsTimelineInbound::SetAgentModelRequest(_) => Self::SetAgentModelRequest,
                AgentsTimelineInbound::SetAgentThinkingRequest(_) => Self::SetAgentThinkingRequest,
                AgentsTimelineInbound::SetAgentFeatureRequest(_) => Self::SetAgentFeatureRequest,
                AgentsTimelineInbound::AgentConfigApplyRequest(_) => Self::AgentConfigApplyRequest,
                AgentsTimelineInbound::AgentDetachRequest(_) => Self::AgentDetachRequest,
                AgentsTimelineInbound::AgentRewindRequest(_) => Self::AgentRewindRequest,
                AgentsTimelineInbound::AgentPermissionResponse(_) => Self::AgentPermissionResponse,
                AgentsTimelineInbound::AgentCreateRequest(_) => Self::AgentCreateRequest,
                AgentsTimelineInbound::ClearAgentAttention(_) => Self::ClearAgentAttention,
            },
            SessionInboundMessage::Authentication(inner) => match inner.as_ref() {
                AuthenticationInbound::ListSourcesRequest(_) => Self::AuthListSourcesRequest,
                AuthenticationInbound::StartRequest(_) => Self::AuthStartRequest,
                AuthenticationInbound::ObserveAttemptRequest(_) => Self::AuthObserveAttemptRequest,
                AuthenticationInbound::InputRequest(_) => Self::AuthInputRequest,
                AuthenticationInbound::CancelRequest(_) => Self::AuthCancelRequest,
                AuthenticationInbound::DisconnectRequest(_) => Self::AuthDisconnectRequest,
                AuthenticationInbound::RevokeRequest(_) => Self::AuthRevokeRequest,
            },
            SessionInboundMessage::BrowserAutomation(inner) => match inner.as_ref() {
                BrowserAutomationInbound::HostRegisterRequest(_) => {
                    Self::BrowserHostRegisterRequest
                }
                BrowserAutomationInbound::ExecuteResponse { .. } => {
                    Self::BrowserAutomationExecuteResponse
                }
            },
            SessionInboundMessage::CheckoutForge(inner) => match inner.as_ref() {
                CheckoutForgeInbound::DiffSubscribeRequest(_) => Self::DiffSubscribeRequest,
                CheckoutForgeInbound::DiffUnsubscribeRequest(_) => Self::DiffUnsubscribeRequest,
                CheckoutForgeInbound::CheckoutStatusRequest(_) => Self::CheckoutStatusRequest,
                CheckoutForgeInbound::CheckoutDiffGetRequest(_) => Self::CheckoutDiffGetRequest,
                CheckoutForgeInbound::SubscribeCheckoutDiffRequest(_) => {
                    Self::SubscribeCheckoutDiffRequest
                }
                CheckoutForgeInbound::UnsubscribeCheckoutDiffRequest(_) => {
                    Self::UnsubscribeCheckoutDiffRequest
                }
                CheckoutForgeInbound::CheckoutCommitRequest(_) => Self::CheckoutCommitRequest,
                CheckoutForgeInbound::CheckoutMergeRequest(_) => Self::CheckoutMergeRequest,
                CheckoutForgeInbound::CheckoutMergeFromBaseRequest(_) => {
                    Self::CheckoutMergeFromBaseRequest
                }
                CheckoutForgeInbound::CheckoutPullRequest(_) => Self::CheckoutPullRequest,
                CheckoutForgeInbound::CheckoutPushRequest(_) => Self::CheckoutPushRequest,
                CheckoutForgeInbound::CheckoutRefreshRequest(_) => Self::CheckoutRefreshRequest,
                CheckoutForgeInbound::CheckoutDiscardChangesRequest(_) => {
                    Self::CheckoutDiscardChangesRequest
                }
                CheckoutForgeInbound::CheckoutPrCreateRequest(_) => Self::CheckoutPrCreateRequest,
                CheckoutForgeInbound::CheckoutPrMergeRequest(_) => Self::CheckoutPrMergeRequest,
                CheckoutForgeInbound::CheckoutForgeSetAutoMergeRequest(_) => {
                    Self::CheckoutForgeSetAutoMergeRequest
                }
                CheckoutForgeInbound::CheckoutGithubSetAutoMergeRequest(_) => {
                    Self::CheckoutGithubSetAutoMergeRequest
                }
                CheckoutForgeInbound::CheckoutCommitsListRequest(_) => {
                    Self::CheckoutCommitsListRequest
                }
                CheckoutForgeInbound::CheckoutWorktreesListRequest(_) => {
                    Self::CheckoutWorktreesListRequest
                }
                CheckoutForgeInbound::CheckoutCommitFileDiffRequest(_) => {
                    Self::CheckoutCommitFileDiffRequest
                }
                CheckoutForgeInbound::CheckoutForgeGetCheckDetailsRequest(_) => {
                    Self::CheckoutForgeGetCheckDetailsRequest
                }
                CheckoutForgeInbound::CheckoutGithubGetCheckDetailsRequest(_) => {
                    Self::CheckoutGithubGetCheckDetailsRequest
                }
                CheckoutForgeInbound::CheckoutPrStatusRequest(_) => Self::CheckoutPrStatusRequest,
                CheckoutForgeInbound::PullRequestTimelineRequest(_) => {
                    Self::PullRequestTimelineRequest
                }
                CheckoutForgeInbound::CheckoutSwitchBranchRequest(_) => {
                    Self::CheckoutSwitchBranchRequest
                }
                CheckoutForgeInbound::CheckoutRenameBranchRequest(_) => {
                    Self::CheckoutRenameBranchRequest
                }
                CheckoutForgeInbound::StashSaveRequest(_) => Self::StashSaveRequest,
                CheckoutForgeInbound::StashPopRequest(_) => Self::StashPopRequest,
                CheckoutForgeInbound::StashListRequest(_) => Self::StashListRequest,
                CheckoutForgeInbound::ValidateBranchRequest(_) => Self::ValidateBranchRequest,
                CheckoutForgeInbound::BranchSuggestionsRequest(_) => Self::BranchSuggestionsRequest,
                CheckoutForgeInbound::ForgeSearchRequest(_) => Self::ForgeSearchRequest,
                CheckoutForgeInbound::GithubSearchRequest(_) => Self::GithubSearchRequest,
                CheckoutForgeInbound::DirectorySuggestionsRequest(_) => {
                    Self::DirectorySuggestionsRequest
                }
                CheckoutForgeInbound::PaseoWorktreeListRequest(_) => Self::PaseoWorktreeListRequest,
                CheckoutForgeInbound::PaseoWorktreeArchiveRequest(_) => {
                    Self::PaseoWorktreeArchiveRequest
                }
                CheckoutForgeInbound::CreatePaseoWorktreeRequest(_) => {
                    Self::CreatePaseoWorktreeRequest
                }
            },
            SessionInboundMessage::Daemon(inner) => match inner.as_ref() {
                DaemonInbound::DaemonClientsListRequest(_) => Self::DaemonClientsListRequest,
                DaemonInbound::SubscriptionReleaseRequest(_) => Self::SubscriptionReleaseRequest,
                DaemonInbound::SessionEventsSetSubscriptionRequest(_) => {
                    Self::SessionEventsSetSubscriptionRequest
                }
                DaemonInbound::DaemonGetStatusRequest(_) => Self::DaemonGetStatusRequest,
                DaemonInbound::DaemonTailscaleSetRequest(_) => Self::DaemonTailscaleSetRequest,
                DaemonInbound::DaemonGetPairingOfferRequest(_) => {
                    Self::DaemonGetPairingOfferRequest
                }
                DaemonInbound::DaemonConfigReloadRequest(_) => Self::DaemonConfigReloadRequest,
                DaemonInbound::DaemonAuthPasswordSetRequest(_) => {
                    Self::DaemonAuthPasswordSetRequest
                }
                DaemonInbound::DiagnosticsRequest(_) => Self::DiagnosticsRequest,
                DaemonInbound::GetDaemonConfigRequest(_) => Self::GetDaemonConfigRequest,
                DaemonInbound::SetDaemonConfigRequest(_) => Self::SetDaemonConfigRequest,
                DaemonInbound::ShutdownServerRequest(_) => Self::ShutdownServerRequest,
                DaemonInbound::RestartServerRequest(_) => Self::RestartServerRequest,
                DaemonInbound::DaemonUpdateRequest(_) => Self::DaemonUpdateRequest,
                DaemonInbound::ListAvailableEditorsRequest(_) => Self::ListAvailableEditorsRequest,
                DaemonInbound::OpenInEditorRequest(_) => Self::OpenInEditorRequest,
                DaemonInbound::ClientHeartbeat(_) => Self::ClientHeartbeat,
                DaemonInbound::Ping(_) => Self::Ping,
                DaemonInbound::ListCommandsRequest(_) => Self::ListCommandsRequest,
                DaemonInbound::RegisterPushToken(_) => Self::RegisterPushToken,
                DaemonInbound::PushUnregisterRequest(_) => Self::PushUnregisterRequest,
            },
            SessionInboundMessage::Fs(inner) => match inner.as_ref() {
                FsInbound::FileExplorerRequest(_) => Self::FileExplorerRequest,
                FsInbound::FileSubscribeRequest(_) => Self::FileSubscribeRequest,
                FsInbound::FileUnsubscribeRequest(_) => Self::FileUnsubscribeRequest,
                FsInbound::FileWriteRequest(_) => Self::FileWriteRequest,
                FsInbound::FileEntryCreateRequest(_) => Self::FileEntryCreateRequest,
                FsInbound::FileEntryRenameRequest(_) => Self::FileEntryRenameRequest,
                FsInbound::FileEntryDuplicateRequest(_) => Self::FileEntryDuplicateRequest,
                FsInbound::FileEntryDeleteRequest(_) => Self::FileEntryDeleteRequest,
                FsInbound::FileDownloadTokenRequest(_) => Self::FileDownloadTokenRequest,
                FsInbound::FileUploadRequest(_) => Self::FileUploadRequest,
            },
            SessionInboundMessage::HostsHub(inner) => match inner.as_ref() {
                HostsHubInbound::HostsListRequest(_) => Self::HostsListRequest,
                HostsHubInbound::HostsAddRequest(_) => Self::HostsAddRequest,
                HostsHubInbound::HostsUpdateRequest(_) => Self::HostsUpdateRequest,
                HostsHubInbound::HostsRemoveRequest(_) => Self::HostsRemoveRequest,
                HostsHubInbound::HostsLinkOpenRequest(_) => Self::HostsLinkOpenRequest,
                HostsHubInbound::HostsLinkAckRequest(_) => Self::HostsLinkAckRequest,
                HostsHubInbound::HostsRouteOpenRequest(_) => Self::HostsRouteOpenRequest,
                HostsHubInbound::HostsRouteFrameRequest(_) => Self::HostsRouteFrameRequest,
                HostsHubInbound::HostsRouteCloseRequest(_) => Self::HostsRouteCloseRequest,
                HostsHubInbound::HubExecutionAgentCreateRequest(_) => {
                    Self::HubExecutionAgentCreateRequest
                }
                HostsHubInbound::HubExecutionAgentValidateRequest(_) => {
                    Self::HubExecutionAgentValidateRequest
                }
                HostsHubInbound::HubExecutionControlRequest(_) => Self::HubExecutionControlRequest,
                HostsHubInbound::HubManagementDaemonConnectRequest(_) => {
                    Self::HubManagementDaemonConnectRequest
                }
                HostsHubInbound::HubManagementDaemonGetStatusRequest(_) => {
                    Self::HubManagementDaemonGetStatusRequest
                }
                HostsHubInbound::HubManagementDaemonDisconnectRequest(_) => {
                    Self::HubManagementDaemonDisconnectRequest
                }
                HostsHubInbound::HubManagementDaemonPermissionsUpdateRequest(_) => {
                    Self::HubManagementDaemonPermissionsUpdateRequest
                }
            },
            SessionInboundMessage::LegacySlash(inner) => match inner.as_ref() {
                LegacySlashInbound::ChatCreate(_) => Self::ChatCreate,
                LegacySlashInbound::ChatList(_) => Self::ChatList,
                LegacySlashInbound::ChatInspect(_) => Self::ChatInspect,
                LegacySlashInbound::ChatDelete(_) => Self::ChatDelete,
                LegacySlashInbound::ChatPost(_) => Self::ChatPost,
                LegacySlashInbound::ChatRead(_) => Self::ChatRead,
                LegacySlashInbound::ChatWait(_) => Self::ChatWait,
                LegacySlashInbound::ScheduleCreate(_) => Self::ScheduleCreate,
                LegacySlashInbound::ScheduleList(_) => Self::ScheduleList,
                LegacySlashInbound::ScheduleInspect(_) => Self::ScheduleInspect,
                LegacySlashInbound::ScheduleLogs(_) => Self::ScheduleLogs,
                LegacySlashInbound::SchedulePause(_) => Self::SchedulePause,
                LegacySlashInbound::ScheduleResume(_) => Self::ScheduleResume,
                LegacySlashInbound::ScheduleDelete(_) => Self::ScheduleDelete,
                LegacySlashInbound::ScheduleRunOnce(_) => Self::ScheduleRunOnce,
                LegacySlashInbound::ScheduleUpdate(_) => Self::ScheduleUpdate,
                LegacySlashInbound::LoopRun(_) => Self::LoopRun,
                LegacySlashInbound::LoopList(_) => Self::LoopList,
                LegacySlashInbound::LoopInspect(_) => Self::LoopInspect,
                LegacySlashInbound::LoopLogs(_) => Self::LoopLogs,
                LegacySlashInbound::LoopStop(_) => Self::LoopStop,
            },
            SessionInboundMessage::McpServer(inner) => match inner.as_ref() {
                McpServerInbound::GetStatusRequest(_) => Self::McpServerGetStatusRequest,
                McpServerInbound::ConfigureRequest(_) => Self::McpServerConfigureRequest,
                McpServerInbound::AccessListRequest(_) => Self::McpServerAccessListRequest,
                McpServerInbound::TokensCreateRequest(_) => Self::McpServerTokensCreateRequest,
                McpServerInbound::CredentialsRevokeRequest(_) => {
                    Self::McpServerCredentialsRevokeRequest
                }
                McpServerInbound::ApprovalsDecideRequest(_) => {
                    Self::McpServerApprovalsDecideRequest
                }
                McpServerInbound::ApprovalCodesCreateRequest(_) => {
                    Self::McpServerApprovalCodesCreateRequest
                }
            },
            SessionInboundMessage::Plugins(inner) => match inner.as_ref() {
                PluginsInbound::CatalogGetRequest(_) => Self::PluginCatalogGetRequest,
                PluginsInbound::ListRequest(_) => Self::PluginListRequest,
                PluginsInbound::LogsGetRequest(_) => Self::PluginLogsGetRequest,
                PluginsInbound::DirectoryInstallRequest(_) => Self::PluginDirectoryInstallRequest,
                PluginsInbound::DirectoryInspectRequest(_) => Self::PluginDirectoryInspectRequest,
                PluginsInbound::SourceInstallRequest(_) => Self::PluginSourceInstallRequest,
                PluginsInbound::SourceStatusRequest(_) => Self::PluginSourceStatusRequest,
                PluginsInbound::RegistryListRequest(_) => Self::PluginRegistryListRequest,
                PluginsInbound::RegistryGetRequest(_) => Self::PluginRegistryGetRequest,
                PluginsInbound::SourceUpdateRequest(_) => Self::PluginSourceUpdateRequest,
                PluginsInbound::SourceUpdatePreviewRequest(_) => {
                    Self::PluginSourceUpdatePreviewRequest
                }
                PluginsInbound::SourceUpdateApplyRequest(_) => Self::PluginSourceUpdateApplyRequest,
                PluginsInbound::ReloadRequest(_) => Self::PluginReloadRequest,
                PluginsInbound::EnableRequest(_) => Self::PluginEnableRequest,
                PluginsInbound::DisableRequest(_) => Self::PluginDisableRequest,
                PluginsInbound::SetRequiredRequest(_) => Self::PluginSetRequiredRequest,
                PluginsInbound::RemoveRequest(_) => Self::PluginRemoveRequest,
                PluginsInbound::RpcInvokeRequest(_) => Self::PluginRpcInvokeRequest,
                PluginsInbound::RpcSubscribeRequest(_) => Self::PluginRpcSubscribeRequest,
            },
            SessionInboundMessage::Projects(inner) => match inner.as_ref() {
                ProjectsInbound::ProjectListRequest(_) => Self::ProjectListRequest,
                ProjectsInbound::ProjectSuggestionsRequest(_) => Self::ProjectSuggestionsRequest,
                ProjectsInbound::ProjectRenameRequest(_) => Self::ProjectRenameRequest,
                ProjectsInbound::ProjectIconSetRequest(_) => Self::ProjectIconSetRequest,
                ProjectsInbound::ProjectRemoveRequest(_) => Self::ProjectRemoveRequest,
                ProjectsInbound::ReadProjectConfigRequest(_) => Self::ReadProjectConfigRequest,
                ProjectsInbound::WriteProjectConfigRequest(_) => Self::WriteProjectConfigRequest,
                ProjectsInbound::OpenProjectRequest(_) => Self::OpenProjectRequest,
                ProjectsInbound::ProjectAddRequest(_) => Self::ProjectAddRequest,
                ProjectsInbound::ProjectCreateDirectoryRequest(_) => {
                    Self::ProjectCreateDirectoryRequest
                }
                ProjectsInbound::ProjectGithubCloneRequest(_) => Self::ProjectGithubCloneRequest,
                ProjectsInbound::ProjectIconRequest(_) => Self::ProjectIconRequest,
                ProjectsInbound::ProjectIconGetRequest(_) => Self::ProjectIconGetRequest,
            },
            SessionInboundMessage::ProvidersUsage(inner) => match inner.as_ref() {
                ProvidersUsageInbound::ListProviderModelsRequest(_) => {
                    Self::ListProviderModelsRequest
                }
                ProvidersUsageInbound::ListProviderModesRequest(_) => {
                    Self::ListProviderModesRequest
                }
                ProvidersUsageInbound::ListProviderFeaturesRequest(_) => {
                    Self::ListProviderFeaturesRequest
                }
                ProvidersUsageInbound::ProviderControlsListRequest(_) => {
                    Self::ProviderControlsListRequest
                }
                ProvidersUsageInbound::ListAvailableProvidersRequest(_) => {
                    Self::ListAvailableProvidersRequest
                }
                ProvidersUsageInbound::GetProvidersSnapshotRequest(_) => {
                    Self::GetProvidersSnapshotRequest
                }
                ProvidersUsageInbound::RefreshProvidersSnapshotRequest(_) => {
                    Self::RefreshProvidersSnapshotRequest
                }
                ProvidersUsageInbound::ProviderDiagnosticRequest(_) => {
                    Self::ProviderDiagnosticRequest
                }
                ProvidersUsageInbound::ProviderInstallationInspectRequest(_) => {
                    Self::ProviderInstallationInspectRequest
                }
                ProvidersUsageInbound::ProviderInstallationCheckUpdatesRequest(_) => {
                    Self::ProviderInstallationCheckUpdatesRequest
                }
                ProvidersUsageInbound::ProviderInstallationUpdateRequest(_) => {
                    Self::ProviderInstallationUpdateRequest
                }
                ProvidersUsageInbound::ProviderInstallationUpdateSubscribeRequest(_) => {
                    Self::ProviderInstallationUpdateSubscribeRequest
                }
                ProvidersUsageInbound::ProviderInstanceSecretsSetRequest(_) => {
                    Self::ProviderInstanceSecretsSetRequest
                }
                ProvidersUsageInbound::ProviderUsageListRequest(_) => {
                    Self::ProviderUsageListRequest
                }
                ProvidersUsageInbound::UsageListReportsRequest(_) => Self::UsageListReportsRequest,
            },
            SessionInboundMessage::Sync(inner) => match inner.as_ref() {
                SyncInbound::AgentQueueSyncRequest(_) => Self::AgentQueueSyncRequest,
                SyncInbound::WorkspaceArchiveSyncRequest(_) => Self::WorkspaceArchiveSyncRequest,
                SyncInbound::AgentArchiveSyncRequest(_) => Self::AgentArchiveSyncRequest,
            },
            SessionInboundMessage::Terminals(inner) => match inner.as_ref() {
                TerminalsInbound::ListTerminalsRequest(_) => Self::ListTerminalsRequest,
                TerminalsInbound::SubscribeTerminalsRequest(_) => Self::SubscribeTerminalsRequest,
                TerminalsInbound::UnsubscribeTerminalsRequest(_) => {
                    Self::UnsubscribeTerminalsRequest
                }
                TerminalsInbound::CreateTerminalRequest(_) => Self::CreateTerminalRequest,
                TerminalsInbound::RenameTerminalRequest(_) => Self::RenameTerminalRequest,
                TerminalsInbound::SubscribeTerminalRequest(_) => Self::SubscribeTerminalRequest,
                TerminalsInbound::UnsubscribeTerminalRequest(_) => Self::UnsubscribeTerminalRequest,
                TerminalsInbound::TerminalInput(_) => Self::TerminalInput,
                TerminalsInbound::KillTerminalRequest(_) => Self::KillTerminalRequest,
                TerminalsInbound::CaptureTerminalRequest(_) => Self::CaptureTerminalRequest,
            },
            SessionInboundMessage::Tunnels(inner) => match inner.as_ref() {
                TunnelsInbound::ProvidersListRequest(_) => Self::TunnelProvidersListRequest,
                TunnelsInbound::ExposuresListRequest(_) => Self::TunnelExposuresListRequest,
                TunnelsInbound::ExposureOpenRequest(_) => Self::TunnelExposureOpenRequest,
                TunnelsInbound::ExposureCloseRequest(_) => Self::TunnelExposureCloseRequest,
                TunnelsInbound::NetworkTunnelCreateTicketRequest(_) => {
                    Self::NetworkTunnelCreateTicketRequest
                }
            },
            SessionInboundMessage::VoiceSpeech(inner) => match inner.as_ref() {
                VoiceSpeechInbound::VoiceAudioChunk(_) => Self::VoiceAudioChunk,
                VoiceSpeechInbound::AudioPlayed(_) => Self::AudioPlayed,
                VoiceSpeechInbound::AbortRequest => Self::AbortRequest,
                VoiceSpeechInbound::SetVoiceMode(_) => Self::SetVoiceMode,
                VoiceSpeechInbound::DictationStreamStart(_) => Self::DictationStreamStart,
                VoiceSpeechInbound::DictationStreamChunk(_) => Self::DictationStreamChunk,
                VoiceSpeechInbound::DictationStreamFinish(_) => Self::DictationStreamFinish,
                VoiceSpeechInbound::DictationStreamCancel(_) => Self::DictationStreamCancel,
                VoiceSpeechInbound::SpeechLocalModelsListRequest(_) => {
                    Self::SpeechLocalModelsListRequest
                }
                VoiceSpeechInbound::SpeechLocalModelsDownloadRequest(_) => {
                    Self::SpeechLocalModelsDownloadRequest
                }
                VoiceSpeechInbound::SpeechLocalModelsDeleteRequest(_) => {
                    Self::SpeechLocalModelsDeleteRequest
                }
            },
            SessionInboundMessage::Workspaces(inner) => match inner.as_ref() {
                WorkspacesInbound::FetchWorkspacesRequest(_) => Self::FetchWorkspacesRequest,
                WorkspacesInbound::FetchWorkspaceRequest(_) => Self::FetchWorkspaceRequest,
                WorkspacesInbound::CloseItemsRequest(_) => Self::CloseItemsRequest,
                WorkspacesInbound::WorkspaceTitleSetRequest(_) => Self::WorkspaceTitleSetRequest,
                WorkspacesInbound::WorkspaceMetadataUpdateRequest(_) => {
                    Self::WorkspaceMetadataUpdateRequest
                }
                WorkspacesInbound::WorkspacePinSetRequest(_) => Self::WorkspacePinSetRequest,
                WorkspacesInbound::WorkspaceBaseBranchSetRequest(_) => {
                    Self::WorkspaceBaseBranchSetRequest
                }
                WorkspacesInbound::WorkspaceLabelListRequest(_) => Self::WorkspaceLabelListRequest,
                WorkspacesInbound::WorkspaceLabelAssignmentSetRequest(_) => {
                    Self::WorkspaceLabelAssignmentSetRequest
                }
                WorkspacesInbound::WorkspaceLabelUpdateRequest(_) => {
                    Self::WorkspaceLabelUpdateRequest
                }
                WorkspacesInbound::WorkspaceLabelDeleteRequest(_) => {
                    Self::WorkspaceLabelDeleteRequest
                }
                WorkspacesInbound::WorkspaceLabelDeleteInspectRequest(_) => {
                    Self::WorkspaceLabelDeleteInspectRequest
                }
                WorkspacesInbound::WorkspaceRecoveryInspectRequest(_) => {
                    Self::WorkspaceRecoveryInspectRequest
                }
                WorkspacesInbound::WorkspaceRecoveryRestoreRequest(_) => {
                    Self::WorkspaceRecoveryRestoreRequest
                }
                WorkspacesInbound::WorkspaceArchiveListRequest(_) => {
                    Self::WorkspaceArchiveListRequest
                }
                WorkspacesInbound::WorkspaceArchiveUndoRequest(_) => {
                    Self::WorkspaceArchiveUndoRequest
                }
                WorkspacesInbound::WorkspaceArchiveInspectRequest(_) => {
                    Self::WorkspaceArchiveInspectRequest
                }
                WorkspacesInbound::WorkspaceSetupStatusRequest(_) => {
                    Self::WorkspaceSetupStatusRequest
                }
                WorkspacesInbound::WorkspaceSetupSubscribeRequest(_) => {
                    Self::WorkspaceSetupSubscribeRequest
                }
                WorkspacesInbound::WorkspaceSetupRunRequest(_) => Self::WorkspaceSetupRunRequest,
                WorkspacesInbound::WorkspaceGithubSearchRepositoriesRequest(_) => {
                    Self::WorkspaceGithubSearchRepositoriesRequest
                }
                WorkspacesInbound::ArchiveWorkspaceRequest(_) => Self::ArchiveWorkspaceRequest,
                WorkspacesInbound::WorkspaceCreateRequest(_) => Self::WorkspaceCreateRequest,
                WorkspacesInbound::CreationSubscribeRequest(_) => Self::CreationSubscribeRequest,
                WorkspacesInbound::WorkspaceClearAttentionRequest(_) => {
                    Self::WorkspaceClearAttentionRequest
                }
                WorkspacesInbound::WorkspaceMarkUnreadRequest(_) => {
                    Self::WorkspaceMarkUnreadRequest
                }
                WorkspacesInbound::StartWorkspaceScriptRequest(_) => {
                    Self::StartWorkspaceScriptRequest
                }
                WorkspacesInbound::WorkspaceScriptListRequest(_) => {
                    Self::WorkspaceScriptListRequest
                }
                WorkspacesInbound::WorkspaceScriptStartRequest(_) => {
                    Self::WorkspaceScriptStartRequest
                }
                WorkspacesInbound::WorkspaceScriptStopRequest(_) => {
                    Self::WorkspaceScriptStopRequest
                }
                WorkspacesInbound::WorkspaceScriptTunnelOpenRequest(_) => {
                    Self::WorkspaceScriptTunnelOpenRequest
                }
                WorkspacesInbound::WorkspaceScriptTunnelCloseRequest(_) => {
                    Self::WorkspaceScriptTunnelCloseRequest
                }
            },
        }
    }
}

/// Closed domain operation enum covering every outbound Session RPC variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboundOperation {
    // Access (15)
    AccessStatusGetResponse,
    AccessPolicySetResponse,
    AccessAccountsListResponse,
    AccessAccountsChanged,
    AccessAccountUpdateResponse,
    AccessAccountAvatarSetResponse,
    AccessAccountAvatarGetResponse,
    AccessAccountRevokeResponse,
    AccessAccountUpsertExternalResponse,
    AccessCredentialRevokeResponse,
    AccessInvitationCreateResponse,
    AccessInvitationListResponse,
    AccessInvitationRevokeResponse,
    AccessSessionEvictResponse,
    AccessSessionSetScopeResponse,
    // Agents & Timeline (51)
    AgentTimelineAppendResponse,
    AgentSkillsGetStatusResponse,
    AgentSkillsReconcileResponse,
    AgentSkillsUninstallResponse,
    AgentSkillsSaveSelectionResponse,
    AgentSkillsImportLegacySelectionResponse,
    AgentUpdate,
    AgentStream,
    AgentStatus,
    FetchAgentsResponse,
    FetchAgentHistoryResponse,
    FetchRecentProviderSessionsResponse,
    FetchAgentResponse,
    FetchAgentTimelineResponse,
    AgentTimelineReplacement,
    AgentTimelineRewind,
    AgentTimelineSearchResponse,
    AgentTimelineListPromptsResponse,
    ProviderSubagentListResponse,
    ProviderSubagentsArchiveResponse,
    ProviderSubagentTimelineResponse,
    ProviderSubagentUpdate,
    AgentBackgroundWorkListResponse,
    AgentBackgroundWorkStopResponse,
    AgentBackgroundWorkUpdate,
    AgentQueueWithdrawResponse,
    AgentQueuePromoteResponse,
    SetAgentTimelineSubscriptionResponse,
    AgentAttentionRequired,
    AgentForkContextResponse,
    CancelAgentResponse,
    ClearAgentAttentionResponse,
    AgentCreateResponse,
    AgentCreateUpdate,
    SendAgentMessageResponse,
    AgentProviderSwitchResponse,
    SetAgentModeResponse,
    SetAgentModelResponse,
    SetAgentThinkingResponse,
    SetAgentFeatureResponse,
    AgentConfigApplyResponse,
    AgentDetachResponse,
    AgentRewindResponse,
    UpdateAgentResponse,
    AgentMetadataUpdateResponse,
    WaitForFinishResponse,
    AgentPermissionRequest,
    AgentPermissionResolved,
    AgentDeleted,
    AgentArchived,
    AgentUnarchiveResponse,
    // Authentication (9)
    AuthListSourcesResponse,
    AuthStartResponse,
    AuthObserveAttemptResponse,
    AuthInputResponse,
    AuthCancelResponse,
    AuthDisconnectResponse,
    AuthRevokeResponse,
    AuthSourcesUpdate,
    AuthAttemptUpdate,
    // Browser Automation (2)
    BrowserHostRegisterResponse,
    BrowserAutomationExecuteRequest,
    // Checkout & Forge (37)
    DiffSubscribeResponse,
    CheckoutStatusResponse,
    CheckoutStatusUpdate,
    CheckoutDiffGetResponse,
    SubscribeCheckoutDiffResponse,
    CheckoutDiffUpdate,
    CheckoutCommitResponse,
    CheckoutMergeResponse,
    CheckoutMergeFromBaseResponse,
    CheckoutPullResponse,
    CheckoutPushResponse,
    CheckoutRefreshResponse,
    CheckoutDiscardChangesResponse,
    CheckoutPrCreateResponse,
    CheckoutPrMergeResponse,
    CheckoutForgeSetAutoMergeResponse,
    CheckoutGithubSetAutoMergeResponse,
    CheckoutCommitsListResponse,
    CheckoutWorktreesListResponse,
    CheckoutCommitFileDiffResponse,
    CheckoutForgeGetCheckDetailsResponse,
    CheckoutGithubGetCheckDetailsResponse,
    CheckoutPrStatusResponse,
    PullRequestTimelineResponse,
    CheckoutSwitchBranchResponse,
    CheckoutRenameBranchResponse,
    StashSaveResponse,
    StashPopResponse,
    StashListResponse,
    ValidateBranchResponse,
    BranchSuggestionsResponse,
    ForgeSearchResponse,
    GithubSearchResponse,
    DirectorySuggestionsResponse,
    PaseoWorktreeListResponse,
    PaseoWorktreeArchiveResponse,
    CreatePaseoWorktreeResponse,
    // Daemon (23)
    DaemonClientsListResponse,
    DaemonClientsChanged,
    SubscriptionReleaseResponse,
    SessionEventsSetSubscriptionResponse,
    ActivityLog,
    Status(LegacyStatusKind),
    Pong,
    PushUnregisterResponse,
    RpcError,
    Artifact,
    ListAvailableEditorsResponse,
    OpenInEditorResponse,
    DaemonGetStatusResponse,
    DaemonTailscaleSetResponse,
    DaemonGetPairingOfferResponse,
    DaemonConfigReloadResponse,
    DaemonAuthPasswordSetResponse,
    DiagnosticsResponse,
    GetDaemonConfigResponse,
    SetDaemonConfigResponse,
    ListCommandsResponse,
    DaemonUpdateProgress,
    DaemonUpdateResponse,
    // Fs (11)
    FileExplorerResponse,
    FileSubscribeResponse,
    FileUnsubscribeResponse,
    FileWriteResponse,
    FileEntryCreateResponse,
    FileEntryRenameResponse,
    FileEntryDuplicateResponse,
    FileEntryDeleteResponse,
    FileUpdate,
    FileDownloadTokenResponse,
    FileUploadResponse,
    // Hosts & Hub (18)
    HostsListResponse,
    HostsChanged,
    HostsAddResponse,
    HostsUpdateResponse,
    HostsRemoveResponse,
    HostsLinkOpenResponse,
    HostsRouteOpenResponse,
    HostsRouteFrame,
    HostsRouteClosed,
    HubExecutionAgentCreateResponse,
    HubExecutionAgentValidateResponse,
    HubExecutionControlResponse,
    HubExecutionAgentUpdate,
    HubExecutionAgentStream,
    HubManagementDaemonConnectResponse,
    HubManagementDaemonGetStatusResponse,
    HubManagementDaemonDisconnectResponse,
    HubManagementDaemonPermissionsUpdateResponse,
    // Legacy Slash (21)
    ChatCreateResponse,
    ChatListResponse,
    ChatInspectResponse,
    ChatDeleteResponse,
    ChatPostResponse,
    ChatReadResponse,
    ChatWaitResponse,
    ScheduleCreateResponse,
    ScheduleListResponse,
    ScheduleInspectResponse,
    ScheduleLogsResponse,
    SchedulePauseResponse,
    ScheduleResumeResponse,
    ScheduleDeleteResponse,
    ScheduleRunOnceResponse,
    ScheduleUpdateResponse,
    LoopRunResponse,
    LoopListResponse,
    LoopInspectResponse,
    LoopLogsResponse,
    LoopStopResponse,
    // McpServer (9)
    McpServerGetStatusResponse,
    McpServerStatusChanged,
    McpServerConfigureResponse,
    McpServerAccessListResponse,
    McpServerAccessChanged,
    McpServerTokensCreateResponse,
    McpServerCredentialsRevokeResponse,
    McpServerApprovalsDecideResponse,
    McpServerApprovalCodesCreateResponse,
    // Plugins (22)
    PluginCatalogGetResponse,
    PluginListResponse,
    PluginLogsGetResponse,
    DirectoryInstallResponse,
    DirectoryInspectResponse,
    SourceInstallResponse,
    SourceStatusResponse,
    RegistryListResponse,
    RegistryGetResponse,
    SourceUpdateResponse,
    SourceUpdatePreviewResponse,
    SourceUpdateApplyResponse,
    PluginReloadResponse,
    PluginEnableResponse,
    PluginDisableResponse,
    PluginSetRequiredResponse,
    PluginRemoveResponse,
    PluginRpcInvokeResponse,
    PluginRpcSubscribeResponse,
    PluginRpcEvent,
    PluginRpcClosed,
    PluginNotification,
    // Projects (14)
    ProjectUpdate,
    ProjectListResponse,
    ProjectSuggestionsResponse,
    ProjectAddResponse,
    ProjectCreateDirectoryResponse,
    OpenProjectResponse,
    ProjectGithubCloneResponse,
    ReadProjectConfigResponse,
    WriteProjectConfigResponse,
    ProjectRenameResponse,
    ProjectIconSetResponse,
    ProjectRemoveResponse,
    ProjectIconResponse,
    ProjectIconGetResponse,
    // Providers & Usage (19)
    ListProviderModelsResponse,
    ListProviderModesResponse,
    ListProviderFeaturesResponse,
    ProviderControlsListResponse,
    ListAvailableProvidersResponse,
    GetProvidersSnapshotResponse,
    ProvidersSnapshotUpdate,
    RefreshProvidersSnapshotResponse,
    ProviderDiagnosticResponse,
    ProviderInstallationInspectResponse,
    ProviderInstallationCheckUpdatesResponse,
    ProviderInstallationUpdateResponse,
    ProviderInstallationUpdateSubscribeResponse,
    ProviderInstanceSecretsSetResponse,
    ProviderInstallationUpdateProgress,
    ProviderInstallationUpdateCleared,
    ProviderUsageListResponse,
    UsageListReportsUpdate,
    UsageListReportsResponse,
    // Sync (6)
    AgentQueueSyncResponse,
    AgentQueueUpdate,
    WorkspaceArchiveSyncResponse,
    WorkspaceArchiveUpdate,
    AgentArchiveSyncResponse,
    AgentArchiveUpdate,
    // Terminals (9)
    ListTerminalsResponse,
    TerminalsChanged,
    CreateTerminalResponse,
    RenameTerminalResponse,
    SubscribeTerminalResponse,
    KillTerminalResponse,
    CaptureTerminalResponse,
    TerminalStreamExit,
    TerminalAttentionRequired,
    // Tunnels (6)
    ProvidersListResponse,
    ExposuresListResponse,
    ExposureChanged,
    ExposureOpenResponse,
    ExposureCloseResponse,
    NetworkTunnelCreateTicketResponse,
    // Voice & Speech (13)
    AssistantChunk,
    AudioOutput,
    TranscriptionResult,
    VoiceInputState,
    DictationStreamAck,
    DictationStreamFinishAccepted,
    DictationStreamPartial,
    DictationStreamFinal,
    DictationStreamError,
    SetVoiceModeResponse,
    SpeechLocalModelsListResponse,
    SpeechLocalModelsDownloadResponse,
    SpeechLocalModelsDeleteResponse,
    // Workspaces (37)
    WorkspaceUpdate,
    WorkspaceLabelListResponse,
    WorkspaceLabelUpdate,
    WorkspaceLabelAssignmentSetResponse,
    WorkspaceLabelUpdateResponse,
    WorkspaceLabelDeleteResponse,
    WorkspaceLabelDeleteInspectResponse,
    ScriptStatusUpdate,
    WorkspaceSetupProgress,
    WorkspaceSetupStatusResponse,
    WorkspaceSetupSubscribeResponse,
    WorkspaceSetupRunResponse,
    FetchWorkspacesResponse,
    FetchWorkspaceResponse,
    WorkspaceGithubSearchRepositoriesResponse,
    StartWorkspaceScriptResponse,
    WorkspaceScriptListResponse,
    WorkspaceScriptStartResponse,
    WorkspaceScriptStopResponse,
    WorkspaceScriptTunnelOpenResponse,
    WorkspaceScriptTunnelCloseResponse,
    ArchiveWorkspaceResponse,
    WorkspaceCreateResponse,
    WorkspaceCreateUpdate,
    CreationSubscribeResponse,
    WorkspaceClearAttentionResponse,
    WorkspaceMarkUnreadResponse,
    WorkspaceTitleSetResponse,
    WorkspaceMetadataUpdateResponse,
    WorkspacePinSetResponse,
    WorkspaceBaseBranchSetResponse,
    WorkspaceRecoveryInspectResponse,
    WorkspaceRecoveryRestoreResponse,
    WorkspaceArchiveListResponse,
    WorkspaceArchiveUndoResponse,
    WorkspaceArchiveInspectResponse,
    CloseItemsResponse,
}

impl From<&SessionOutboundMessage> for OutboundOperation {
    fn from(msg: &SessionOutboundMessage) -> Self {
        match msg {
            SessionOutboundMessage::Access(inner) => match inner.as_ref() {
                AccessOutbound::StatusGetResponse { .. } => Self::AccessStatusGetResponse,
                AccessOutbound::PolicySetResponse { .. } => Self::AccessPolicySetResponse,
                AccessOutbound::AccountsListResponse { .. } => Self::AccessAccountsListResponse,
                AccessOutbound::AccountsChanged { .. } => Self::AccessAccountsChanged,
                AccessOutbound::AccountUpdateResponse { .. } => Self::AccessAccountUpdateResponse,
                AccessOutbound::AccountAvatarSetResponse { .. } => {
                    Self::AccessAccountAvatarSetResponse
                }
                AccessOutbound::AccountAvatarGetResponse { .. } => {
                    Self::AccessAccountAvatarGetResponse
                }
                AccessOutbound::AccountRevokeResponse { .. } => Self::AccessAccountRevokeResponse,
                AccessOutbound::AccountUpsertExternalResponse { .. } => {
                    Self::AccessAccountUpsertExternalResponse
                }
                AccessOutbound::CredentialRevokeResponse { .. } => {
                    Self::AccessCredentialRevokeResponse
                }
                AccessOutbound::InvitationCreateResponse { .. } => {
                    Self::AccessInvitationCreateResponse
                }
                AccessOutbound::InvitationListResponse { .. } => Self::AccessInvitationListResponse,
                AccessOutbound::InvitationRevokeResponse { .. } => {
                    Self::AccessInvitationRevokeResponse
                }
                AccessOutbound::SessionEvictResponse { .. } => Self::AccessSessionEvictResponse,
                AccessOutbound::SessionSetScopeResponse { .. } => {
                    Self::AccessSessionSetScopeResponse
                }
            },
            SessionOutboundMessage::AgentsTimeline(inner) => match inner.as_ref() {
                AgentsTimelineOutbound::AgentTimelineAppendResponse { .. } => {
                    Self::AgentTimelineAppendResponse
                }
                AgentsTimelineOutbound::AgentSkillsGetStatusResponse { .. } => {
                    Self::AgentSkillsGetStatusResponse
                }
                AgentsTimelineOutbound::AgentSkillsReconcileResponse { .. } => {
                    Self::AgentSkillsReconcileResponse
                }
                AgentsTimelineOutbound::AgentSkillsUninstallResponse { .. } => {
                    Self::AgentSkillsUninstallResponse
                }
                AgentsTimelineOutbound::AgentSkillsSaveSelectionResponse { .. } => {
                    Self::AgentSkillsSaveSelectionResponse
                }
                AgentsTimelineOutbound::AgentSkillsImportLegacySelectionResponse { .. } => {
                    Self::AgentSkillsImportLegacySelectionResponse
                }
                AgentsTimelineOutbound::AgentUpdate { .. } => Self::AgentUpdate,
                AgentsTimelineOutbound::AgentStream { .. } => Self::AgentStream,
                AgentsTimelineOutbound::AgentStatus { .. } => Self::AgentStatus,
                AgentsTimelineOutbound::FetchAgentsResponse { .. } => Self::FetchAgentsResponse,
                AgentsTimelineOutbound::FetchAgentHistoryResponse { .. } => {
                    Self::FetchAgentHistoryResponse
                }
                AgentsTimelineOutbound::FetchRecentProviderSessionsResponse { .. } => {
                    Self::FetchRecentProviderSessionsResponse
                }
                AgentsTimelineOutbound::FetchAgentResponse { .. } => Self::FetchAgentResponse,
                AgentsTimelineOutbound::FetchAgentTimelineResponse { .. } => {
                    Self::FetchAgentTimelineResponse
                }
                AgentsTimelineOutbound::AgentTimelineReplacement { .. } => {
                    Self::AgentTimelineReplacement
                }
                AgentsTimelineOutbound::AgentTimelineRewind { .. } => Self::AgentTimelineRewind,
                AgentsTimelineOutbound::AgentTimelineSearchResponse { .. } => {
                    Self::AgentTimelineSearchResponse
                }
                AgentsTimelineOutbound::AgentTimelineListPromptsResponse { .. } => {
                    Self::AgentTimelineListPromptsResponse
                }
                AgentsTimelineOutbound::ProviderSubagentListResponse { .. } => {
                    Self::ProviderSubagentListResponse
                }
                AgentsTimelineOutbound::ProviderSubagentsArchiveResponse { .. } => {
                    Self::ProviderSubagentsArchiveResponse
                }
                AgentsTimelineOutbound::ProviderSubagentTimelineResponse { .. } => {
                    Self::ProviderSubagentTimelineResponse
                }
                AgentsTimelineOutbound::ProviderSubagentUpdate { .. } => {
                    Self::ProviderSubagentUpdate
                }
                AgentsTimelineOutbound::AgentBackgroundWorkListResponse { .. } => {
                    Self::AgentBackgroundWorkListResponse
                }
                AgentsTimelineOutbound::AgentBackgroundWorkStopResponse { .. } => {
                    Self::AgentBackgroundWorkStopResponse
                }
                AgentsTimelineOutbound::AgentBackgroundWorkUpdate { .. } => {
                    Self::AgentBackgroundWorkUpdate
                }
                AgentsTimelineOutbound::AgentQueueWithdrawResponse { .. } => {
                    Self::AgentQueueWithdrawResponse
                }
                AgentsTimelineOutbound::AgentQueuePromoteResponse { .. } => {
                    Self::AgentQueuePromoteResponse
                }
                AgentsTimelineOutbound::SetAgentTimelineSubscriptionResponse { .. } => {
                    Self::SetAgentTimelineSubscriptionResponse
                }
                AgentsTimelineOutbound::AgentAttentionRequired { .. } => {
                    Self::AgentAttentionRequired
                }
                AgentsTimelineOutbound::AgentForkContextResponse { .. } => {
                    Self::AgentForkContextResponse
                }
                AgentsTimelineOutbound::CancelAgentResponse { .. } => Self::CancelAgentResponse,
                AgentsTimelineOutbound::ClearAgentAttentionResponse { .. } => {
                    Self::ClearAgentAttentionResponse
                }
                AgentsTimelineOutbound::AgentCreateResponse { .. } => Self::AgentCreateResponse,
                AgentsTimelineOutbound::AgentCreateUpdate { .. } => Self::AgentCreateUpdate,
                AgentsTimelineOutbound::SendAgentMessageResponse { .. } => {
                    Self::SendAgentMessageResponse
                }
                AgentsTimelineOutbound::AgentProviderSwitchResponse { .. } => {
                    Self::AgentProviderSwitchResponse
                }
                AgentsTimelineOutbound::SetAgentModeResponse { .. } => Self::SetAgentModeResponse,
                AgentsTimelineOutbound::SetAgentModelResponse { .. } => Self::SetAgentModelResponse,
                AgentsTimelineOutbound::SetAgentThinkingResponse { .. } => {
                    Self::SetAgentThinkingResponse
                }
                AgentsTimelineOutbound::SetAgentFeatureResponse { .. } => {
                    Self::SetAgentFeatureResponse
                }
                AgentsTimelineOutbound::AgentConfigApplyResponse { .. } => {
                    Self::AgentConfigApplyResponse
                }
                AgentsTimelineOutbound::AgentDetachResponse { .. } => Self::AgentDetachResponse,
                AgentsTimelineOutbound::AgentRewindResponse { .. } => Self::AgentRewindResponse,
                AgentsTimelineOutbound::UpdateAgentResponse { .. } => Self::UpdateAgentResponse,
                AgentsTimelineOutbound::AgentMetadataUpdateResponse { .. } => {
                    Self::AgentMetadataUpdateResponse
                }
                AgentsTimelineOutbound::WaitForFinishResponse { .. } => Self::WaitForFinishResponse,
                AgentsTimelineOutbound::AgentPermissionRequest { .. } => {
                    Self::AgentPermissionRequest
                }
                AgentsTimelineOutbound::AgentPermissionResolved { .. } => {
                    Self::AgentPermissionResolved
                }
                AgentsTimelineOutbound::AgentDeleted { .. } => Self::AgentDeleted,
                AgentsTimelineOutbound::AgentArchived { .. } => Self::AgentArchived,
                AgentsTimelineOutbound::AgentUnarchiveResponse { .. } => {
                    Self::AgentUnarchiveResponse
                }
            },
            SessionOutboundMessage::Authentication(inner) => match inner.as_ref() {
                AuthenticationOutbound::ListSourcesResponse { .. } => Self::AuthListSourcesResponse,
                AuthenticationOutbound::StartResponse { .. } => Self::AuthStartResponse,
                AuthenticationOutbound::ObserveAttemptResponse { .. } => {
                    Self::AuthObserveAttemptResponse
                }
                AuthenticationOutbound::InputResponse { .. } => Self::AuthInputResponse,
                AuthenticationOutbound::CancelResponse { .. } => Self::AuthCancelResponse,
                AuthenticationOutbound::DisconnectResponse { .. } => Self::AuthDisconnectResponse,
                AuthenticationOutbound::RevokeResponse { .. } => Self::AuthRevokeResponse,
                AuthenticationOutbound::SourcesUpdate { .. } => Self::AuthSourcesUpdate,
                AuthenticationOutbound::AttemptUpdate { .. } => Self::AuthAttemptUpdate,
            },
            SessionOutboundMessage::BrowserAutomation(inner) => match inner.as_ref() {
                BrowserAutomationOutbound::HostRegisterResponse { .. } => {
                    Self::BrowserHostRegisterResponse
                }
                BrowserAutomationOutbound::ExecuteRequest { .. } => {
                    Self::BrowserAutomationExecuteRequest
                }
            },
            SessionOutboundMessage::CheckoutForge(inner) => match inner.as_ref() {
                CheckoutForgeOutbound::DiffSubscribeResponse { .. } => Self::DiffSubscribeResponse,
                CheckoutForgeOutbound::CheckoutStatusResponse { .. } => {
                    Self::CheckoutStatusResponse
                }
                CheckoutForgeOutbound::CheckoutStatusUpdate { .. } => Self::CheckoutStatusUpdate,
                CheckoutForgeOutbound::CheckoutDiffGetResponse { .. } => {
                    Self::CheckoutDiffGetResponse
                }
                CheckoutForgeOutbound::SubscribeCheckoutDiffResponse { .. } => {
                    Self::SubscribeCheckoutDiffResponse
                }
                CheckoutForgeOutbound::CheckoutDiffUpdate { .. } => Self::CheckoutDiffUpdate,
                CheckoutForgeOutbound::CheckoutCommitResponse { .. } => {
                    Self::CheckoutCommitResponse
                }
                CheckoutForgeOutbound::CheckoutMergeResponse { .. } => Self::CheckoutMergeResponse,
                CheckoutForgeOutbound::CheckoutMergeFromBaseResponse { .. } => {
                    Self::CheckoutMergeFromBaseResponse
                }
                CheckoutForgeOutbound::CheckoutPullResponse { .. } => Self::CheckoutPullResponse,
                CheckoutForgeOutbound::CheckoutPushResponse { .. } => Self::CheckoutPushResponse,
                CheckoutForgeOutbound::CheckoutRefreshResponse { .. } => {
                    Self::CheckoutRefreshResponse
                }
                CheckoutForgeOutbound::CheckoutDiscardChangesResponse { .. } => {
                    Self::CheckoutDiscardChangesResponse
                }
                CheckoutForgeOutbound::CheckoutPrCreateResponse { .. } => {
                    Self::CheckoutPrCreateResponse
                }
                CheckoutForgeOutbound::CheckoutPrMergeResponse { .. } => {
                    Self::CheckoutPrMergeResponse
                }
                CheckoutForgeOutbound::CheckoutForgeSetAutoMergeResponse { .. } => {
                    Self::CheckoutForgeSetAutoMergeResponse
                }
                CheckoutForgeOutbound::CheckoutGithubSetAutoMergeResponse { .. } => {
                    Self::CheckoutGithubSetAutoMergeResponse
                }
                CheckoutForgeOutbound::CheckoutCommitsListResponse { .. } => {
                    Self::CheckoutCommitsListResponse
                }
                CheckoutForgeOutbound::CheckoutWorktreesListResponse { .. } => {
                    Self::CheckoutWorktreesListResponse
                }
                CheckoutForgeOutbound::CheckoutCommitFileDiffResponse { .. } => {
                    Self::CheckoutCommitFileDiffResponse
                }
                CheckoutForgeOutbound::CheckoutForgeGetCheckDetailsResponse { .. } => {
                    Self::CheckoutForgeGetCheckDetailsResponse
                }
                CheckoutForgeOutbound::CheckoutGithubGetCheckDetailsResponse { .. } => {
                    Self::CheckoutGithubGetCheckDetailsResponse
                }
                CheckoutForgeOutbound::CheckoutPrStatusResponse { .. } => {
                    Self::CheckoutPrStatusResponse
                }
                CheckoutForgeOutbound::PullRequestTimelineResponse { .. } => {
                    Self::PullRequestTimelineResponse
                }
                CheckoutForgeOutbound::CheckoutSwitchBranchResponse { .. } => {
                    Self::CheckoutSwitchBranchResponse
                }
                CheckoutForgeOutbound::CheckoutRenameBranchResponse { .. } => {
                    Self::CheckoutRenameBranchResponse
                }
                CheckoutForgeOutbound::StashSaveResponse { .. } => Self::StashSaveResponse,
                CheckoutForgeOutbound::StashPopResponse { .. } => Self::StashPopResponse,
                CheckoutForgeOutbound::StashListResponse { .. } => Self::StashListResponse,
                CheckoutForgeOutbound::ValidateBranchResponse { .. } => {
                    Self::ValidateBranchResponse
                }
                CheckoutForgeOutbound::BranchSuggestionsResponse { .. } => {
                    Self::BranchSuggestionsResponse
                }
                CheckoutForgeOutbound::ForgeSearchResponse { .. } => Self::ForgeSearchResponse,
                CheckoutForgeOutbound::GithubSearchResponse { .. } => Self::GithubSearchResponse,
                CheckoutForgeOutbound::DirectorySuggestionsResponse { .. } => {
                    Self::DirectorySuggestionsResponse
                }
                CheckoutForgeOutbound::PaseoWorktreeListResponse { .. } => {
                    Self::PaseoWorktreeListResponse
                }
                CheckoutForgeOutbound::PaseoWorktreeArchiveResponse { .. } => {
                    Self::PaseoWorktreeArchiveResponse
                }
                CheckoutForgeOutbound::CreatePaseoWorktreeResponse { .. } => {
                    Self::CreatePaseoWorktreeResponse
                }
            },
            SessionOutboundMessage::Daemon(inner) => match inner.as_ref() {
                DaemonOutbound::DaemonClientsListResponse { .. } => Self::DaemonClientsListResponse,
                DaemonOutbound::DaemonClientsChanged { .. } => Self::DaemonClientsChanged,
                DaemonOutbound::SubscriptionReleaseResponse { .. } => {
                    Self::SubscriptionReleaseResponse
                }
                DaemonOutbound::SessionEventsSetSubscriptionResponse { .. } => {
                    Self::SessionEventsSetSubscriptionResponse
                }
                DaemonOutbound::ActivityLog { .. } => Self::ActivityLog,
                DaemonOutbound::Status { payload } => {
                    Self::Status(LegacyStatusKind::from_parsed_status(&payload.status))
                }
                DaemonOutbound::Pong(_) => Self::Pong,
                DaemonOutbound::PushUnregisterResponse { .. } => Self::PushUnregisterResponse,
                DaemonOutbound::RpcError { .. } => Self::RpcError,
                DaemonOutbound::Artifact { .. } => Self::Artifact,
                DaemonOutbound::ListAvailableEditorsResponse { .. } => {
                    Self::ListAvailableEditorsResponse
                }
                DaemonOutbound::OpenInEditorResponse { .. } => Self::OpenInEditorResponse,
                DaemonOutbound::DaemonGetStatusResponse { .. } => Self::DaemonGetStatusResponse,
                DaemonOutbound::DaemonTailscaleSetResponse { .. } => {
                    Self::DaemonTailscaleSetResponse
                }
                DaemonOutbound::DaemonGetPairingOfferResponse { .. } => {
                    Self::DaemonGetPairingOfferResponse
                }
                DaemonOutbound::DaemonConfigReloadResponse { .. } => {
                    Self::DaemonConfigReloadResponse
                }
                DaemonOutbound::DaemonAuthPasswordSetResponse { .. } => {
                    Self::DaemonAuthPasswordSetResponse
                }
                DaemonOutbound::DiagnosticsResponse { .. } => Self::DiagnosticsResponse,
                DaemonOutbound::GetDaemonConfigResponse { .. } => Self::GetDaemonConfigResponse,
                DaemonOutbound::SetDaemonConfigResponse { .. } => Self::SetDaemonConfigResponse,
                DaemonOutbound::ListCommandsResponse { .. } => Self::ListCommandsResponse,
                DaemonOutbound::DaemonUpdateProgress { .. } => Self::DaemonUpdateProgress,
                DaemonOutbound::DaemonUpdateResponse { .. } => Self::DaemonUpdateResponse,
            },
            SessionOutboundMessage::Fs(inner) => match inner.as_ref() {
                FsOutbound::FileExplorerResponse { .. } => Self::FileExplorerResponse,
                FsOutbound::FileSubscribeResponse { .. } => Self::FileSubscribeResponse,
                FsOutbound::FileUnsubscribeResponse { .. } => Self::FileUnsubscribeResponse,
                FsOutbound::FileWriteResponse { .. } => Self::FileWriteResponse,
                FsOutbound::FileEntryCreateResponse { .. } => Self::FileEntryCreateResponse,
                FsOutbound::FileEntryRenameResponse { .. } => Self::FileEntryRenameResponse,
                FsOutbound::FileEntryDuplicateResponse { .. } => Self::FileEntryDuplicateResponse,
                FsOutbound::FileEntryDeleteResponse { .. } => Self::FileEntryDeleteResponse,
                FsOutbound::FileUpdate { .. } => Self::FileUpdate,
                FsOutbound::FileDownloadTokenResponse { .. } => Self::FileDownloadTokenResponse,
                FsOutbound::FileUploadResponse { .. } => Self::FileUploadResponse,
            },
            SessionOutboundMessage::HostsHub(inner) => match inner.as_ref() {
                HostsHubOutbound::HostsListResponse { .. } => Self::HostsListResponse,
                HostsHubOutbound::HostsChanged { .. } => Self::HostsChanged,
                HostsHubOutbound::HostsAddResponse { .. } => Self::HostsAddResponse,
                HostsHubOutbound::HostsUpdateResponse { .. } => Self::HostsUpdateResponse,
                HostsHubOutbound::HostsRemoveResponse { .. } => Self::HostsRemoveResponse,
                HostsHubOutbound::HostsLinkOpenResponse { .. } => Self::HostsLinkOpenResponse,
                HostsHubOutbound::HostsRouteOpenResponse { .. } => Self::HostsRouteOpenResponse,
                HostsHubOutbound::HostsRouteFrame { .. } => Self::HostsRouteFrame,
                HostsHubOutbound::HostsRouteClosed { .. } => Self::HostsRouteClosed,
                HostsHubOutbound::HubExecutionAgentCreateResponse { .. } => {
                    Self::HubExecutionAgentCreateResponse
                }
                HostsHubOutbound::HubExecutionAgentValidateResponse { .. } => {
                    Self::HubExecutionAgentValidateResponse
                }
                HostsHubOutbound::HubExecutionControlResponse { .. } => {
                    Self::HubExecutionControlResponse
                }
                HostsHubOutbound::HubExecutionAgentUpdate { .. } => Self::HubExecutionAgentUpdate,
                HostsHubOutbound::HubExecutionAgentStream { .. } => Self::HubExecutionAgentStream,
                HostsHubOutbound::HubManagementDaemonConnectResponse { .. } => {
                    Self::HubManagementDaemonConnectResponse
                }
                HostsHubOutbound::HubManagementDaemonGetStatusResponse { .. } => {
                    Self::HubManagementDaemonGetStatusResponse
                }
                HostsHubOutbound::HubManagementDaemonDisconnectResponse { .. } => {
                    Self::HubManagementDaemonDisconnectResponse
                }
                HostsHubOutbound::HubManagementDaemonPermissionsUpdateResponse { .. } => {
                    Self::HubManagementDaemonPermissionsUpdateResponse
                }
            },
            SessionOutboundMessage::LegacySlash(inner) => match inner.as_ref() {
                LegacySlashOutbound::ChatCreateResponse { .. } => Self::ChatCreateResponse,
                LegacySlashOutbound::ChatListResponse { .. } => Self::ChatListResponse,
                LegacySlashOutbound::ChatInspectResponse { .. } => Self::ChatInspectResponse,
                LegacySlashOutbound::ChatDeleteResponse { .. } => Self::ChatDeleteResponse,
                LegacySlashOutbound::ChatPostResponse { .. } => Self::ChatPostResponse,
                LegacySlashOutbound::ChatReadResponse { .. } => Self::ChatReadResponse,
                LegacySlashOutbound::ChatWaitResponse { .. } => Self::ChatWaitResponse,
                LegacySlashOutbound::ScheduleCreateResponse { .. } => Self::ScheduleCreateResponse,
                LegacySlashOutbound::ScheduleListResponse { .. } => Self::ScheduleListResponse,
                LegacySlashOutbound::ScheduleInspectResponse { .. } => {
                    Self::ScheduleInspectResponse
                }
                LegacySlashOutbound::ScheduleLogsResponse { .. } => Self::ScheduleLogsResponse,
                LegacySlashOutbound::SchedulePauseResponse { .. } => Self::SchedulePauseResponse,
                LegacySlashOutbound::ScheduleResumeResponse { .. } => Self::ScheduleResumeResponse,
                LegacySlashOutbound::ScheduleDeleteResponse { .. } => Self::ScheduleDeleteResponse,
                LegacySlashOutbound::ScheduleRunOnceResponse { .. } => {
                    Self::ScheduleRunOnceResponse
                }
                LegacySlashOutbound::ScheduleUpdateResponse { .. } => Self::ScheduleUpdateResponse,
                LegacySlashOutbound::LoopRunResponse { .. } => Self::LoopRunResponse,
                LegacySlashOutbound::LoopListResponse { .. } => Self::LoopListResponse,
                LegacySlashOutbound::LoopInspectResponse { .. } => Self::LoopInspectResponse,
                LegacySlashOutbound::LoopLogsResponse { .. } => Self::LoopLogsResponse,
                LegacySlashOutbound::LoopStopResponse { .. } => Self::LoopStopResponse,
            },
            SessionOutboundMessage::McpServer(inner) => match inner.as_ref() {
                McpServerOutbound::GetStatusResponse { .. } => Self::McpServerGetStatusResponse,
                McpServerOutbound::StatusChanged { .. } => Self::McpServerStatusChanged,
                McpServerOutbound::ConfigureResponse { .. } => Self::McpServerConfigureResponse,
                McpServerOutbound::AccessListResponse { .. } => Self::McpServerAccessListResponse,
                McpServerOutbound::AccessChanged { .. } => Self::McpServerAccessChanged,
                McpServerOutbound::TokensCreateResponse { .. } => {
                    Self::McpServerTokensCreateResponse
                }
                McpServerOutbound::CredentialsRevokeResponse { .. } => {
                    Self::McpServerCredentialsRevokeResponse
                }
                McpServerOutbound::ApprovalsDecideResponse { .. } => {
                    Self::McpServerApprovalsDecideResponse
                }
                McpServerOutbound::ApprovalCodesCreateResponse { .. } => {
                    Self::McpServerApprovalCodesCreateResponse
                }
            },
            SessionOutboundMessage::Plugins(inner) => match inner.as_ref() {
                PluginsOutbound::CatalogGetResponse { .. } => Self::PluginCatalogGetResponse,
                PluginsOutbound::ListResponse { .. } => Self::PluginListResponse,
                PluginsOutbound::LogsGetResponse { .. } => Self::PluginLogsGetResponse,
                PluginsOutbound::DirectoryInstallResponse { .. } => Self::DirectoryInstallResponse,
                PluginsOutbound::DirectoryInspectResponse { .. } => Self::DirectoryInspectResponse,
                PluginsOutbound::SourceInstallResponse { .. } => Self::SourceInstallResponse,
                PluginsOutbound::SourceStatusResponse { .. } => Self::SourceStatusResponse,
                PluginsOutbound::RegistryListResponse { .. } => Self::RegistryListResponse,
                PluginsOutbound::RegistryGetResponse { .. } => Self::RegistryGetResponse,
                PluginsOutbound::SourceUpdateResponse { .. } => Self::SourceUpdateResponse,
                PluginsOutbound::SourceUpdatePreviewResponse { .. } => {
                    Self::SourceUpdatePreviewResponse
                }
                PluginsOutbound::SourceUpdateApplyResponse { .. } => {
                    Self::SourceUpdateApplyResponse
                }
                PluginsOutbound::ReloadResponse { .. } => Self::PluginReloadResponse,
                PluginsOutbound::EnableResponse { .. } => Self::PluginEnableResponse,
                PluginsOutbound::DisableResponse { .. } => Self::PluginDisableResponse,
                PluginsOutbound::SetRequiredResponse { .. } => Self::PluginSetRequiredResponse,
                PluginsOutbound::RemoveResponse { .. } => Self::PluginRemoveResponse,
                PluginsOutbound::RpcInvokeResponse { .. } => Self::PluginRpcInvokeResponse,
                PluginsOutbound::RpcSubscribeResponse { .. } => Self::PluginRpcSubscribeResponse,
                PluginsOutbound::RpcEvent { .. } => Self::PluginRpcEvent,
                PluginsOutbound::RpcClosed { .. } => Self::PluginRpcClosed,
                PluginsOutbound::Notification { .. } => Self::PluginNotification,
            },
            SessionOutboundMessage::Projects(inner) => match inner.as_ref() {
                ProjectsOutbound::ProjectUpdate { .. } => Self::ProjectUpdate,
                ProjectsOutbound::ProjectListResponse { .. } => Self::ProjectListResponse,
                ProjectsOutbound::ProjectSuggestionsResponse { .. } => {
                    Self::ProjectSuggestionsResponse
                }
                ProjectsOutbound::ProjectAddResponse { .. } => Self::ProjectAddResponse,
                ProjectsOutbound::ProjectCreateDirectoryResponse { .. } => {
                    Self::ProjectCreateDirectoryResponse
                }
                ProjectsOutbound::OpenProjectResponse { .. } => Self::OpenProjectResponse,
                ProjectsOutbound::ProjectGithubCloneResponse { .. } => {
                    Self::ProjectGithubCloneResponse
                }
                ProjectsOutbound::ReadProjectConfigResponse { .. } => {
                    Self::ReadProjectConfigResponse
                }
                ProjectsOutbound::WriteProjectConfigResponse { .. } => {
                    Self::WriteProjectConfigResponse
                }
                ProjectsOutbound::ProjectRenameResponse { .. } => Self::ProjectRenameResponse,
                ProjectsOutbound::ProjectIconSetResponse { .. } => Self::ProjectIconSetResponse,
                ProjectsOutbound::ProjectRemoveResponse { .. } => Self::ProjectRemoveResponse,
                ProjectsOutbound::ProjectIconResponse { .. } => Self::ProjectIconResponse,
                ProjectsOutbound::ProjectIconGetResponse { .. } => Self::ProjectIconGetResponse,
            },
            SessionOutboundMessage::ProvidersUsage(inner) => match inner.as_ref() {
                ProvidersUsageOutbound::ListProviderModelsResponse { .. } => {
                    Self::ListProviderModelsResponse
                }
                ProvidersUsageOutbound::ListProviderModesResponse { .. } => {
                    Self::ListProviderModesResponse
                }
                ProvidersUsageOutbound::ListProviderFeaturesResponse { .. } => {
                    Self::ListProviderFeaturesResponse
                }
                ProvidersUsageOutbound::ProviderControlsListResponse { .. } => {
                    Self::ProviderControlsListResponse
                }
                ProvidersUsageOutbound::ListAvailableProvidersResponse { .. } => {
                    Self::ListAvailableProvidersResponse
                }
                ProvidersUsageOutbound::GetProvidersSnapshotResponse { .. } => {
                    Self::GetProvidersSnapshotResponse
                }
                ProvidersUsageOutbound::ProvidersSnapshotUpdate { .. } => {
                    Self::ProvidersSnapshotUpdate
                }
                ProvidersUsageOutbound::RefreshProvidersSnapshotResponse { .. } => {
                    Self::RefreshProvidersSnapshotResponse
                }
                ProvidersUsageOutbound::ProviderDiagnosticResponse { .. } => {
                    Self::ProviderDiagnosticResponse
                }
                ProvidersUsageOutbound::ProviderInstallationInspectResponse { .. } => {
                    Self::ProviderInstallationInspectResponse
                }
                ProvidersUsageOutbound::ProviderInstallationCheckUpdatesResponse { .. } => {
                    Self::ProviderInstallationCheckUpdatesResponse
                }
                ProvidersUsageOutbound::ProviderInstallationUpdateResponse { .. } => {
                    Self::ProviderInstallationUpdateResponse
                }
                ProvidersUsageOutbound::ProviderInstallationUpdateSubscribeResponse { .. } => {
                    Self::ProviderInstallationUpdateSubscribeResponse
                }
                ProvidersUsageOutbound::ProviderInstanceSecretsSetResponse { .. } => {
                    Self::ProviderInstanceSecretsSetResponse
                }
                ProvidersUsageOutbound::ProviderInstallationUpdateProgress { .. } => {
                    Self::ProviderInstallationUpdateProgress
                }
                ProvidersUsageOutbound::ProviderInstallationUpdateCleared { .. } => {
                    Self::ProviderInstallationUpdateCleared
                }
                ProvidersUsageOutbound::ProviderUsageListResponse { .. } => {
                    Self::ProviderUsageListResponse
                }
                ProvidersUsageOutbound::UsageListReportsUpdate { .. } => {
                    Self::UsageListReportsUpdate
                }
                ProvidersUsageOutbound::UsageListReportsResponse { .. } => {
                    Self::UsageListReportsResponse
                }
            },
            SessionOutboundMessage::Sync(inner) => match inner.as_ref() {
                SyncOutbound::AgentQueueSyncResponse { .. } => Self::AgentQueueSyncResponse,
                SyncOutbound::AgentQueueUpdate { .. } => Self::AgentQueueUpdate,
                SyncOutbound::WorkspaceArchiveSyncResponse { .. } => {
                    Self::WorkspaceArchiveSyncResponse
                }
                SyncOutbound::WorkspaceArchiveUpdate { .. } => Self::WorkspaceArchiveUpdate,
                SyncOutbound::AgentArchiveSyncResponse { .. } => Self::AgentArchiveSyncResponse,
                SyncOutbound::AgentArchiveUpdate { .. } => Self::AgentArchiveUpdate,
            },
            SessionOutboundMessage::Terminals(inner) => match inner.as_ref() {
                TerminalsOutbound::ListTerminalsResponse { .. } => Self::ListTerminalsResponse,
                TerminalsOutbound::TerminalsChanged { .. } => Self::TerminalsChanged,
                TerminalsOutbound::CreateTerminalResponse { .. } => Self::CreateTerminalResponse,
                TerminalsOutbound::RenameTerminalResponse { .. } => Self::RenameTerminalResponse,
                TerminalsOutbound::SubscribeTerminalResponse { .. } => {
                    Self::SubscribeTerminalResponse
                }
                TerminalsOutbound::KillTerminalResponse { .. } => Self::KillTerminalResponse,
                TerminalsOutbound::CaptureTerminalResponse { .. } => Self::CaptureTerminalResponse,
                TerminalsOutbound::TerminalStreamExit { .. } => Self::TerminalStreamExit,
                TerminalsOutbound::TerminalAttentionRequired { .. } => {
                    Self::TerminalAttentionRequired
                }
            },
            SessionOutboundMessage::Tunnels(inner) => match inner.as_ref() {
                TunnelsOutbound::ProvidersListResponse { .. } => Self::ProvidersListResponse,
                TunnelsOutbound::ExposuresListResponse { .. } => Self::ExposuresListResponse,
                TunnelsOutbound::ExposureChanged { .. } => Self::ExposureChanged,
                TunnelsOutbound::ExposureOpenResponse { .. } => Self::ExposureOpenResponse,
                TunnelsOutbound::ExposureCloseResponse { .. } => Self::ExposureCloseResponse,
                TunnelsOutbound::NetworkTunnelCreateTicketResponse { .. } => {
                    Self::NetworkTunnelCreateTicketResponse
                }
            },
            SessionOutboundMessage::VoiceSpeech(inner) => match inner.as_ref() {
                VoiceSpeechOutbound::AssistantChunk { .. } => Self::AssistantChunk,
                VoiceSpeechOutbound::AudioOutput { .. } => Self::AudioOutput,
                VoiceSpeechOutbound::TranscriptionResult { .. } => Self::TranscriptionResult,
                VoiceSpeechOutbound::VoiceInputState { .. } => Self::VoiceInputState,
                VoiceSpeechOutbound::DictationStreamAck { .. } => Self::DictationStreamAck,
                VoiceSpeechOutbound::DictationStreamFinishAccepted { .. } => {
                    Self::DictationStreamFinishAccepted
                }
                VoiceSpeechOutbound::DictationStreamPartial { .. } => Self::DictationStreamPartial,
                VoiceSpeechOutbound::DictationStreamFinal { .. } => Self::DictationStreamFinal,
                VoiceSpeechOutbound::DictationStreamError { .. } => Self::DictationStreamError,
                VoiceSpeechOutbound::SetVoiceModeResponse { .. } => Self::SetVoiceModeResponse,
                VoiceSpeechOutbound::SpeechLocalModelsListResponse { .. } => {
                    Self::SpeechLocalModelsListResponse
                }
                VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse { .. } => {
                    Self::SpeechLocalModelsDownloadResponse
                }
                VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse { .. } => {
                    Self::SpeechLocalModelsDeleteResponse
                }
            },
            SessionOutboundMessage::Workspaces(inner) => match inner.as_ref() {
                WorkspacesOutbound::WorkspaceUpdate { .. } => Self::WorkspaceUpdate,
                WorkspacesOutbound::WorkspaceLabelListResponse { .. } => {
                    Self::WorkspaceLabelListResponse
                }
                WorkspacesOutbound::WorkspaceLabelUpdate { .. } => Self::WorkspaceLabelUpdate,
                WorkspacesOutbound::WorkspaceLabelAssignmentSetResponse { .. } => {
                    Self::WorkspaceLabelAssignmentSetResponse
                }
                WorkspacesOutbound::WorkspaceLabelUpdateResponse { .. } => {
                    Self::WorkspaceLabelUpdateResponse
                }
                WorkspacesOutbound::WorkspaceLabelDeleteResponse { .. } => {
                    Self::WorkspaceLabelDeleteResponse
                }
                WorkspacesOutbound::WorkspaceLabelDeleteInspectResponse { .. } => {
                    Self::WorkspaceLabelDeleteInspectResponse
                }
                WorkspacesOutbound::ScriptStatusUpdate { .. } => Self::ScriptStatusUpdate,
                WorkspacesOutbound::WorkspaceSetupProgress { .. } => Self::WorkspaceSetupProgress,
                WorkspacesOutbound::WorkspaceSetupStatusResponse { .. } => {
                    Self::WorkspaceSetupStatusResponse
                }
                WorkspacesOutbound::WorkspaceSetupSubscribeResponse { .. } => {
                    Self::WorkspaceSetupSubscribeResponse
                }
                WorkspacesOutbound::WorkspaceSetupRunResponse { .. } => {
                    Self::WorkspaceSetupRunResponse
                }
                WorkspacesOutbound::FetchWorkspacesResponse { .. } => Self::FetchWorkspacesResponse,
                WorkspacesOutbound::FetchWorkspaceResponse { .. } => Self::FetchWorkspaceResponse,
                WorkspacesOutbound::WorkspaceGithubSearchRepositoriesResponse { .. } => {
                    Self::WorkspaceGithubSearchRepositoriesResponse
                }
                WorkspacesOutbound::StartWorkspaceScriptResponse { .. } => {
                    Self::StartWorkspaceScriptResponse
                }
                WorkspacesOutbound::WorkspaceScriptListResponse { .. } => {
                    Self::WorkspaceScriptListResponse
                }
                WorkspacesOutbound::WorkspaceScriptStartResponse { .. } => {
                    Self::WorkspaceScriptStartResponse
                }
                WorkspacesOutbound::WorkspaceScriptStopResponse { .. } => {
                    Self::WorkspaceScriptStopResponse
                }
                WorkspacesOutbound::WorkspaceScriptTunnelOpenResponse { .. } => {
                    Self::WorkspaceScriptTunnelOpenResponse
                }
                WorkspacesOutbound::WorkspaceScriptTunnelCloseResponse { .. } => {
                    Self::WorkspaceScriptTunnelCloseResponse
                }
                WorkspacesOutbound::ArchiveWorkspaceResponse { .. } => {
                    Self::ArchiveWorkspaceResponse
                }
                WorkspacesOutbound::WorkspaceCreateResponse { .. } => Self::WorkspaceCreateResponse,
                WorkspacesOutbound::WorkspaceCreateUpdate { .. } => Self::WorkspaceCreateUpdate,
                WorkspacesOutbound::CreationSubscribeResponse { .. } => {
                    Self::CreationSubscribeResponse
                }
                WorkspacesOutbound::WorkspaceClearAttentionResponse { .. } => {
                    Self::WorkspaceClearAttentionResponse
                }
                WorkspacesOutbound::WorkspaceMarkUnreadResponse { .. } => {
                    Self::WorkspaceMarkUnreadResponse
                }
                WorkspacesOutbound::WorkspaceTitleSetResponse { .. } => {
                    Self::WorkspaceTitleSetResponse
                }
                WorkspacesOutbound::WorkspaceMetadataUpdateResponse { .. } => {
                    Self::WorkspaceMetadataUpdateResponse
                }
                WorkspacesOutbound::WorkspacePinSetResponse { .. } => Self::WorkspacePinSetResponse,
                WorkspacesOutbound::WorkspaceBaseBranchSetResponse { .. } => {
                    Self::WorkspaceBaseBranchSetResponse
                }
                WorkspacesOutbound::WorkspaceRecoveryInspectResponse { .. } => {
                    Self::WorkspaceRecoveryInspectResponse
                }
                WorkspacesOutbound::WorkspaceRecoveryRestoreResponse { .. } => {
                    Self::WorkspaceRecoveryRestoreResponse
                }
                WorkspacesOutbound::WorkspaceArchiveListResponse { .. } => {
                    Self::WorkspaceArchiveListResponse
                }
                WorkspacesOutbound::WorkspaceArchiveUndoResponse { .. } => {
                    Self::WorkspaceArchiveUndoResponse
                }
                WorkspacesOutbound::WorkspaceArchiveInspectResponse { .. } => {
                    Self::WorkspaceArchiveInspectResponse
                }
                WorkspacesOutbound::CloseItemsResponse { .. } => Self::CloseItemsResponse,
            },
        }
    }
}

const READ_OR_TUNNEL: &[DaemonPermission] =
    &[DaemonPermission::DaemonRead, DaemonPermission::TunnelManage];
const TUNNEL_OR_ACCESS: &[DaemonPermission] = &[
    DaemonPermission::TunnelManage,
    DaemonPermission::AccessManage,
];
const TUNNEL_AND_WORKSPACE_WRITE: &[DaemonPermission] = &[
    DaemonPermission::TunnelManage,
    DaemonPermission::WorkspaceWrite,
];
const WS_READ_OR_HUB: &[DaemonPermission] = &[
    DaemonPermission::WorkspaceRead,
    DaemonPermission::HubExecute,
];
const WS_WRITE_OR_HUB: &[DaemonPermission] = &[
    DaemonPermission::WorkspaceWrite,
    DaemonPermission::HubExecute,
];
const WS_MANAGE_OR_HUB: &[DaemonPermission] = &[
    DaemonPermission::WorkspaceManage,
    DaemonPermission::HubExecute,
];
const DAEMON_READ_OR_HUB: &[DaemonPermission] =
    &[DaemonPermission::DaemonRead, DaemonPermission::HubExecute];
const DAEMON_READ_OR_MANAGE: &[DaemonPermission] =
    &[DaemonPermission::DaemonRead, DaemonPermission::DaemonManage];
const EVENTS_SUB_PERMS: &[DaemonPermission] = &[
    DaemonPermission::WorkspaceRead,
    DaemonPermission::DaemonRead,
    DaemonPermission::HubExecute,
];
const PASSWORD_SET_ALL: &[DaemonPermission] = &[
    DaemonPermission::DaemonManage,
    DaemonPermission::AccessManage,
];

/// Single centralized authorization evaluator for parsed domain operations.
#[derive(Debug, Clone, Copy, Default)]
pub struct AuthorizationService;

impl AuthorizationService {
    /// Creates a new [`AuthorizationService`].
    pub const fn new() -> Self {
        Self
    }

    /// Returns the exact [`PermissionRequirement`] for an inbound domain operation.
    pub const fn required_inbound(&self, op: InboundOperation) -> PermissionRequirement {
        use DaemonPermission as P;
        use InboundOperation as O;
        use PermissionRequirement as R;

        match op {
            // Zero-permission operations
            O::HostsLinkOpenRequest
            | O::HostsLinkAckRequest
            | O::HostsRouteOpenRequest
            | O::HostsRouteFrameRequest
            | O::HostsRouteCloseRequest
            | O::SubscriptionReleaseRequest => R::None,

            // Dual AND requirement
            O::DaemonAuthPasswordSetRequest => R::All(PASSWORD_SET_ALL),

            // Non-Hub client permissions
            O::AccessStatusGetRequest
            | O::AccessAccountsListRequest
            | O::AccessAccountUpdateRequest
            | O::AccessAccountAvatarSetRequest
            | O::AccessAccountAvatarGetRequest
            | O::AccessCredentialRevokeRequest
            | O::PluginRpcInvokeRequest
            | O::PluginRpcSubscribeRequest => R::Any(&NON_HUB_CLIENT_PERMISSIONS),

            // Access
            O::AccessPolicySetRequest
            | O::AccessAccountRevokeRequest
            | O::AccessAccountUpsertExternalRequest
            | O::AccessInvitationCreateRequest
            | O::AccessInvitationListRequest
            | O::AccessInvitationRevokeRequest
            | O::AccessSessionEvictRequest
            | O::AccessSessionSetScopeRequest
            | O::DaemonClientsListRequest
            | O::DaemonGetPairingOfferRequest
            | O::HubManagementDaemonPermissionsUpdateRequest
            | O::McpServerAccessListRequest
            | O::McpServerTokensCreateRequest
            | O::McpServerCredentialsRevokeRequest
            | O::McpServerApprovalsDecideRequest
            | O::McpServerApprovalCodesCreateRequest => R::One(P::AccessManage),

            // Daemon read
            O::HostsListRequest
            | O::AuthListSourcesRequest
            | O::AgentSkillsGetStatusRequest
            | O::DaemonGetStatusRequest
            | O::DiagnosticsRequest
            | O::GetDaemonConfigRequest
            | O::ListAvailableProvidersRequest
            | O::ListCommandsRequest
            | O::ListProviderFeaturesRequest
            | O::ListProviderModelsRequest
            | O::ListProviderModesRequest
            | O::Ping
            | O::ProviderInstallationInspectRequest
            | O::ProviderInstallationCheckUpdatesRequest
            | O::ProviderInstallationUpdateSubscribeRequest
            | O::ProviderUsageListRequest
            | O::UsageListReportsRequest
            | O::ProviderDiagnosticRequest
            | O::SpeechLocalModelsListRequest => R::One(P::DaemonRead),

            // Daemon read OR manage
            O::PluginCatalogGetRequest | O::PluginListRequest => R::Any(DAEMON_READ_OR_MANAGE),

            // Daemon read OR tunnel
            O::TunnelProvidersListRequest
            | O::TunnelExposuresListRequest
            | O::McpServerGetStatusRequest => R::Any(READ_OR_TUNNEL),

            // Daemon read OR hub
            O::GetProvidersSnapshotRequest
            | O::ProviderControlsListRequest
            | O::RefreshProvidersSnapshotRequest => R::Any(DAEMON_READ_OR_HUB),

            // Daemon manage
            O::AuthStartRequest
            | O::AuthObserveAttemptRequest
            | O::AuthInputRequest
            | O::AuthCancelRequest
            | O::AuthDisconnectRequest
            | O::AuthRevokeRequest
            | O::AgentSkillsImportLegacySelectionRequest
            | O::AgentSkillsReconcileRequest
            | O::AgentSkillsSaveSelectionRequest
            | O::AgentSkillsUninstallRequest
            | O::DaemonConfigReloadRequest
            | O::DaemonTailscaleSetRequest
            | O::DaemonUpdateRequest
            | O::PluginDirectoryInspectRequest
            | O::PluginDirectoryInstallRequest
            | O::PluginDisableRequest
            | O::PluginEnableRequest
            | O::PluginLogsGetRequest
            | O::PluginReloadRequest
            | O::PluginRemoveRequest
            | O::PluginSetRequiredRequest
            | O::PluginSourceInstallRequest
            | O::PluginSourceStatusRequest
            | O::PluginRegistryListRequest
            | O::PluginRegistryGetRequest
            | O::PluginSourceUpdateRequest
            | O::PluginSourceUpdatePreviewRequest
            | O::PluginSourceUpdateApplyRequest
            | O::ProviderInstallationUpdateRequest
            | O::ProviderInstanceSecretsSetRequest
            | O::RestartServerRequest
            | O::SetDaemonConfigRequest
            | O::ShutdownServerRequest
            | O::SpeechLocalModelsDownloadRequest
            | O::SpeechLocalModelsDeleteRequest => R::One(P::DaemonManage),

            // Tunnel manage
            O::HostsAddRequest
            | O::HostsUpdateRequest
            | O::HostsRemoveRequest
            | O::TunnelExposureOpenRequest
            | O::TunnelExposureCloseRequest
            | O::HubManagementDaemonConnectRequest
            | O::HubManagementDaemonDisconnectRequest
            | O::HubManagementDaemonGetStatusRequest => R::One(P::TunnelManage),

            // Tunnel AND workspace write (service public tunnels)
            O::WorkspaceScriptTunnelOpenRequest | O::WorkspaceScriptTunnelCloseRequest => {
                R::All(TUNNEL_AND_WORKSPACE_WRITE)
            }

            // Tunnel OR access
            O::McpServerConfigureRequest => R::Any(TUNNEL_OR_ACCESS),

            // Hub execute
            O::HubExecutionAgentCreateRequest
            | O::HubExecutionAgentValidateRequest
            | O::HubExecutionControlRequest => R::One(P::HubExecute),

            // Automation manage
            O::LoopInspect
            | O::LoopList
            | O::LoopLogs
            | O::LoopRun
            | O::LoopStop
            | O::ScheduleCreate
            | O::ScheduleDelete
            | O::ScheduleInspect
            | O::ScheduleList
            | O::ScheduleLogs
            | O::SchedulePause
            | O::ScheduleResume
            | O::ScheduleRunOnce
            | O::ScheduleUpdate => R::One(P::AutomationManage),

            // Session event subscription
            O::SessionEventsSetSubscriptionRequest => R::Any(EVENTS_SUB_PERMS),

            // Workspace read OR hub
            O::FetchAgentRequest
            | O::FetchAgentTimelineRequest
            | O::FetchAgentsRequest
            | O::FetchWorkspaceRequest
            | O::FetchWorkspacesRequest
            | O::ProjectListRequest
            | O::SetAgentTimelineSubscriptionRequest
            | O::WorkspaceRecoveryInspectRequest
            | O::WorkspaceArchiveInspectRequest
            | O::WorkspaceArchiveListRequest
            | O::WorkspaceArchiveSyncRequest => R::Any(WS_READ_OR_HUB),

            // Workspace write OR hub
            O::AgentConfigApplyRequest
            | O::AgentBackgroundWorkStopRequest
            | O::AgentQueueWithdrawRequest
            | O::AgentQueuePromoteRequest
            | O::AgentUnarchiveRequest
            | O::ArchiveAgentRequest
            | O::CancelAgentRequest
            | O::CreateAgentRequest
            | O::AgentCreateRequest
            | O::SendAgentMessageRequest => R::Any(WS_WRITE_OR_HUB),

            // Workspace manage OR hub
            O::ArchiveWorkspaceRequest
            | O::WorkspaceRecoveryRestoreRequest
            | O::WorkspaceArchiveUndoRequest
            | O::WorkspaceTitleSetRequest => R::Any(WS_MANAGE_OR_HUB),

            // Workspace manage
            O::CloseItemsRequest
            | O::CreatePaseoWorktreeRequest
            | O::OpenProjectRequest
            | O::PaseoWorktreeArchiveRequest
            | O::ProjectAddRequest
            | O::ProjectCreateDirectoryRequest
            | O::ProjectGithubCloneRequest
            | O::ProjectIconSetRequest
            | O::ProjectRemoveRequest
            | O::ProjectRenameRequest
            | O::WorkspaceCreateRequest
            | O::WorkspaceLabelAssignmentSetRequest
            | O::WorkspaceLabelDeleteRequest
            | O::WorkspaceLabelUpdateRequest
            | O::WorkspaceMetadataUpdateRequest
            | O::WorkspacePinSetRequest => R::One(P::WorkspaceManage),

            // Workspace write
            O::AbortRequest
            | O::AgentDetachRequest
            | O::ProviderSubagentsArchiveRequest
            | O::AgentProviderSwitchRequest
            | O::AgentRewindRequest
            | O::AgentTimelineAppendRequest
            | O::BrowserHostRegisterRequest
            | O::BrowserAutomationExecuteResponse
            | O::AgentPermissionResponse
            | O::AudioPlayed
            | O::ChatCreate
            | O::ChatDelete
            | O::ChatPost
            | O::CheckoutDiscardChangesRequest
            | O::CheckoutForgeSetAutoMergeRequest
            | O::CheckoutGithubSetAutoMergeRequest
            | O::CheckoutRenameBranchRequest
            | O::CheckoutCommitRequest
            | O::CheckoutMergeFromBaseRequest
            | O::CheckoutMergeRequest
            | O::CheckoutPrCreateRequest
            | O::CheckoutPrMergeRequest
            | O::CheckoutPullRequest
            | O::CheckoutPushRequest
            | O::CheckoutSwitchBranchRequest
            | O::ClearAgentAttention
            | O::CreateTerminalRequest
            | O::DeleteAgentRequest
            | O::DictationStreamCancel
            | O::DictationStreamChunk
            | O::DictationStreamFinish
            | O::DictationStreamStart
            | O::FileUploadRequest
            | O::FileEntryCreateRequest
            | O::FileEntryDeleteRequest
            | O::FileEntryDuplicateRequest
            | O::FileEntryRenameRequest
            | O::FileWriteRequest
            | O::ImportAgentRequest
            | O::KillTerminalRequest
            | O::NetworkTunnelCreateTicketRequest
            | O::OpenInEditorRequest
            | O::RefreshAgentRequest
            | O::ResumeAgentRequest
            | O::SetAgentFeatureRequest
            | O::SetAgentModeRequest
            | O::SetAgentModelRequest
            | O::SetAgentThinkingRequest
            | O::SetVoiceMode
            | O::StartWorkspaceScriptRequest
            | O::StashPopRequest
            | O::StashSaveRequest
            | O::RenameTerminalRequest
            | O::TerminalInput
            | O::UpdateAgentRequest
            | O::AgentMetadataUpdateRequest
            | O::VoiceAudioChunk
            | O::WorkspaceClearAttentionRequest
            | O::WorkspaceMarkUnreadRequest
            | O::WorkspaceBaseBranchSetRequest
            | O::WorkspaceScriptStartRequest
            | O::WorkspaceScriptStopRequest
            | O::WorkspaceSetupRunRequest
            | O::WriteProjectConfigRequest => R::One(P::WorkspaceWrite),

            // Workspace read (remaining read/query/subscribe ops)
            O::AgentForkContextRequest
            | O::ProviderSubagentListRequest
            | O::AgentBackgroundWorkListRequest
            | O::AgentQueueSyncRequest
            | O::AgentArchiveSyncRequest
            | O::ProviderSubagentTimelineRequest
            | O::AgentTimelineSearchRequest
            | O::AgentTimelineListPromptsRequest
            | O::BranchSuggestionsRequest
            | O::CaptureTerminalRequest
            | O::ChatInspect
            | O::ChatList
            | O::ChatRead
            | O::ChatWait
            | O::CheckoutCommitFileDiffRequest
            | O::CheckoutCommitsListRequest
            | O::CheckoutWorktreesListRequest
            | O::CheckoutForgeGetCheckDetailsRequest
            | O::CheckoutGithubGetCheckDetailsRequest
            | O::CheckoutRefreshRequest
            | O::CheckoutPrStatusRequest
            | O::CheckoutStatusRequest
            | O::ClientHeartbeat
            | O::CreationSubscribeRequest
            | O::DirectorySuggestionsRequest
            | O::FetchAgentHistoryRequest
            | O::FetchRecentProviderSessionsRequest
            | O::FileDownloadTokenRequest
            | O::FileExplorerRequest
            | O::ForgeSearchRequest
            | O::FileSubscribeRequest
            | O::FileUnsubscribeRequest
            | O::GithubSearchRequest
            | O::ListAvailableEditorsRequest
            | O::ListTerminalsRequest
            | O::PaseoWorktreeListRequest
            | O::ProjectIconGetRequest
            | O::ProjectSuggestionsRequest
            | O::ProjectIconRequest
            | O::PullRequestTimelineRequest
            | O::PushUnregisterRequest
            | O::ReadProjectConfigRequest
            | O::RegisterPushToken
            | O::StashListRequest
            | O::CheckoutDiffGetRequest
            | O::DiffSubscribeRequest
            | O::DiffUnsubscribeRequest
            | O::SubscribeCheckoutDiffRequest
            | O::SubscribeTerminalRequest
            | O::SubscribeTerminalsRequest
            | O::UnsubscribeCheckoutDiffRequest
            | O::UnsubscribeTerminalRequest
            | O::UnsubscribeTerminalsRequest
            | O::ValidateBranchRequest
            | O::WaitForFinishRequest
            | O::WorkspaceGithubSearchRepositoriesRequest
            | O::WorkspaceLabelDeleteInspectRequest
            | O::WorkspaceLabelListRequest
            | O::WorkspaceScriptListRequest
            | O::WorkspaceSetupStatusRequest
            | O::WorkspaceSetupSubscribeRequest => R::One(P::WorkspaceRead),
        }
    }

    /// Returns the exact [`PermissionRequirement`] for an outbound domain operation.
    pub const fn required_outbound(&self, op: OutboundOperation) -> PermissionRequirement {
        use DaemonPermission as P;
        use OutboundOperation as O;
        use PermissionRequirement as R;

        match op {
            // Zero-permission operations
            O::HostsLinkOpenResponse
            | O::HostsRouteOpenResponse
            | O::HostsRouteFrame
            | O::HostsRouteClosed
            | O::SubscriptionReleaseResponse
            | O::RpcError => R::None,

            // Dual AND requirement
            O::DaemonAuthPasswordSetResponse => R::All(PASSWORD_SET_ALL),

            // Non-Hub client permissions
            O::AccessStatusGetResponse
            | O::AccessAccountsListResponse
            | O::AccessAccountsChanged
            | O::AccessAccountUpdateResponse
            | O::AccessAccountAvatarSetResponse
            | O::AccessAccountAvatarGetResponse
            | O::AccessCredentialRevokeResponse
            | O::PluginRpcInvokeResponse
            | O::PluginRpcSubscribeResponse
            | O::PluginRpcEvent
            | O::PluginRpcClosed => R::Any(&NON_HUB_CLIENT_PERMISSIONS),

            // Legacy `status` payload branching
            O::Status(LegacyStatusKind::AgentCreated | LegacyStatusKind::AgentCreateFailed) => {
                R::Any(WS_WRITE_OR_HUB)
            }
            O::Status(LegacyStatusKind::AgentResumed) => R::One(P::WorkspaceWrite),
            O::Status(LegacyStatusKind::Other) => R::One(P::DaemonRead),

            // Access
            O::AccessPolicySetResponse
            | O::AccessAccountRevokeResponse
            | O::AccessAccountUpsertExternalResponse
            | O::AccessInvitationCreateResponse
            | O::AccessInvitationListResponse
            | O::AccessInvitationRevokeResponse
            | O::AccessSessionEvictResponse
            | O::AccessSessionSetScopeResponse
            | O::DaemonClientsListResponse
            | O::DaemonClientsChanged
            | O::DaemonGetPairingOfferResponse
            | O::HubManagementDaemonPermissionsUpdateResponse
            | O::McpServerAccessListResponse
            | O::McpServerAccessChanged
            | O::McpServerTokensCreateResponse
            | O::McpServerCredentialsRevokeResponse
            | O::McpServerApprovalsDecideResponse
            | O::McpServerApprovalCodesCreateResponse => R::One(P::AccessManage),

            // Daemon read
            O::HostsListResponse
            | O::HostsChanged
            | O::AuthListSourcesResponse
            | O::AuthSourcesUpdate
            | O::AgentSkillsGetStatusResponse
            | O::DaemonGetStatusResponse
            | O::DiagnosticsResponse
            | O::GetDaemonConfigResponse
            | O::ListAvailableProvidersResponse
            | O::ListCommandsResponse
            | O::ListProviderFeaturesResponse
            | O::ListProviderModelsResponse
            | O::ListProviderModesResponse
            | O::Pong
            | O::ProviderInstallationInspectResponse
            | O::ProviderInstallationCheckUpdatesResponse
            | O::ProviderInstallationUpdateSubscribeResponse
            | O::ProviderInstallationUpdateProgress
            | O::ProviderInstallationUpdateCleared
            | O::ProviderUsageListResponse
            | O::UsageListReportsUpdate
            | O::UsageListReportsResponse
            | O::ProviderDiagnosticResponse
            | O::SpeechLocalModelsListResponse => R::One(P::DaemonRead),

            // Daemon read OR manage
            O::PluginCatalogGetResponse | O::PluginListResponse => R::Any(DAEMON_READ_OR_MANAGE),

            // Daemon read OR tunnel
            O::ProvidersListResponse
            | O::ExposuresListResponse
            | O::ExposureChanged
            | O::McpServerGetStatusResponse
            | O::McpServerStatusChanged => R::Any(READ_OR_TUNNEL),

            // Daemon read OR hub
            O::GetProvidersSnapshotResponse
            | O::ProvidersSnapshotUpdate
            | O::ProviderControlsListResponse
            | O::RefreshProvidersSnapshotResponse => R::Any(DAEMON_READ_OR_HUB),

            // Daemon manage
            O::AuthStartResponse
            | O::AuthObserveAttemptResponse
            | O::AuthInputResponse
            | O::AuthCancelResponse
            | O::AuthDisconnectResponse
            | O::AuthRevokeResponse
            | O::AuthAttemptUpdate
            | O::AgentSkillsImportLegacySelectionResponse
            | O::AgentSkillsReconcileResponse
            | O::AgentSkillsSaveSelectionResponse
            | O::AgentSkillsUninstallResponse
            | O::DaemonConfigReloadResponse
            | O::DaemonTailscaleSetResponse
            | O::DaemonUpdateProgress
            | O::DaemonUpdateResponse
            | O::DirectoryInstallResponse
            | O::DirectoryInspectResponse
            | O::SourceInstallResponse
            | O::SourceStatusResponse
            | O::RegistryListResponse
            | O::RegistryGetResponse
            | O::SourceUpdateResponse
            | O::SourceUpdatePreviewResponse
            | O::SourceUpdateApplyResponse
            | O::PluginReloadResponse
            | O::PluginEnableResponse
            | O::PluginDisableResponse
            | O::PluginSetRequiredResponse
            | O::PluginRemoveResponse
            | O::PluginLogsGetResponse
            | O::ProviderInstallationUpdateResponse
            | O::ProviderInstanceSecretsSetResponse
            | O::SetDaemonConfigResponse
            | O::SpeechLocalModelsDownloadResponse
            | O::SpeechLocalModelsDeleteResponse => R::One(P::DaemonManage),

            // Tunnel manage
            O::HostsAddResponse
            | O::HostsUpdateResponse
            | O::HostsRemoveResponse
            | O::ExposureOpenResponse
            | O::ExposureCloseResponse
            | O::HubManagementDaemonConnectResponse
            | O::HubManagementDaemonDisconnectResponse
            | O::HubManagementDaemonGetStatusResponse => R::One(P::TunnelManage),

            // Tunnel AND workspace write (service public tunnels)
            O::WorkspaceScriptTunnelOpenResponse | O::WorkspaceScriptTunnelCloseResponse => {
                R::All(TUNNEL_AND_WORKSPACE_WRITE)
            }

            // Tunnel OR access
            O::McpServerConfigureResponse => R::Any(TUNNEL_OR_ACCESS),

            // Hub execute
            O::HubExecutionAgentCreateResponse
            | O::HubExecutionAgentValidateResponse
            | O::HubExecutionControlResponse
            | O::HubExecutionAgentUpdate
            | O::HubExecutionAgentStream => R::One(P::HubExecute),

            // Automation manage
            O::LoopInspectResponse
            | O::LoopListResponse
            | O::LoopLogsResponse
            | O::LoopRunResponse
            | O::LoopStopResponse
            | O::ScheduleCreateResponse
            | O::ScheduleDeleteResponse
            | O::ScheduleInspectResponse
            | O::ScheduleListResponse
            | O::ScheduleLogsResponse
            | O::SchedulePauseResponse
            | O::ScheduleResumeResponse
            | O::ScheduleRunOnceResponse
            | O::ScheduleUpdateResponse => R::One(P::AutomationManage),

            // Events sub
            O::SessionEventsSetSubscriptionResponse => R::Any(EVENTS_SUB_PERMS),

            // Workspace read OR hub
            O::AgentUnarchiveResponse
            | O::AgentArchived
            | O::AgentAttentionRequired
            | O::AgentDeleted
            | O::AgentPermissionRequest
            | O::AgentStatus
            | O::AgentStream
            | O::AgentUpdate
            | O::AgentTimelineReplacement
            | O::AgentTimelineRewind
            | O::FetchAgentResponse
            | O::FetchAgentTimelineResponse
            | O::FetchAgentsResponse
            | O::FetchWorkspaceResponse
            | O::FetchWorkspacesResponse
            | O::ProjectListResponse
            | O::SetAgentTimelineSubscriptionResponse
            | O::WorkspaceRecoveryInspectResponse
            | O::WorkspaceArchiveInspectResponse
            | O::WorkspaceArchiveListResponse
            | O::WorkspaceArchiveSyncResponse
            | O::WorkspaceArchiveUpdate
            | O::WorkspaceUpdate => R::Any(WS_READ_OR_HUB),

            // Workspace write OR hub
            O::AgentConfigApplyResponse
            | O::AgentCreateResponse
            | O::AgentCreateUpdate
            | O::AgentBackgroundWorkStopResponse
            | O::AgentQueueWithdrawResponse
            | O::AgentQueuePromoteResponse
            | O::AgentPermissionResolved
            | O::CancelAgentResponse
            | O::SendAgentMessageResponse => R::Any(WS_WRITE_OR_HUB),

            // Workspace manage OR hub
            O::ArchiveWorkspaceResponse
            | O::WorkspaceRecoveryRestoreResponse
            | O::WorkspaceArchiveUndoResponse
            | O::WorkspaceTitleSetResponse => R::Any(WS_MANAGE_OR_HUB),

            // Workspace manage
            O::CloseItemsResponse
            | O::CreatePaseoWorktreeResponse
            | O::OpenProjectResponse
            | O::PaseoWorktreeArchiveResponse
            | O::ProjectAddResponse
            | O::ProjectCreateDirectoryResponse
            | O::ProjectGithubCloneResponse
            | O::ProjectIconSetResponse
            | O::ProjectRemoveResponse
            | O::ProjectRenameResponse
            | O::WorkspaceCreateResponse
            | O::WorkspaceCreateUpdate
            | O::WorkspaceLabelAssignmentSetResponse
            | O::WorkspaceLabelDeleteResponse
            | O::WorkspaceLabelUpdateResponse
            | O::WorkspaceMetadataUpdateResponse
            | O::WorkspacePinSetResponse => R::One(P::WorkspaceManage),

            // Workspace write
            O::AgentDetachResponse
            | O::ProviderSubagentsArchiveResponse
            | O::AgentProviderSwitchResponse
            | O::AgentRewindResponse
            | O::AgentTimelineAppendResponse
            | O::AudioOutput
            | O::BrowserHostRegisterResponse
            | O::BrowserAutomationExecuteRequest
            | O::ChatCreateResponse
            | O::ChatDeleteResponse
            | O::ChatPostResponse
            | O::CheckoutCommitResponse
            | O::CheckoutDiscardChangesResponse
            | O::CheckoutForgeSetAutoMergeResponse
            | O::CheckoutGithubSetAutoMergeResponse
            | O::CheckoutMergeFromBaseResponse
            | O::CheckoutMergeResponse
            | O::CheckoutPrCreateResponse
            | O::CheckoutPrMergeResponse
            | O::CheckoutPullResponse
            | O::CheckoutPushResponse
            | O::CheckoutRenameBranchResponse
            | O::CheckoutSwitchBranchResponse
            | O::ClearAgentAttentionResponse
            | O::CreateTerminalResponse
            | O::DictationStreamAck
            | O::DictationStreamError
            | O::DictationStreamFinal
            | O::DictationStreamFinishAccepted
            | O::DictationStreamPartial
            | O::FileEntryCreateResponse
            | O::FileEntryDeleteResponse
            | O::FileEntryDuplicateResponse
            | O::FileEntryRenameResponse
            | O::FileUploadResponse
            | O::FileWriteResponse
            | O::KillTerminalResponse
            | O::NetworkTunnelCreateTicketResponse
            | O::RenameTerminalResponse
            | O::SetAgentFeatureResponse
            | O::SetAgentModeResponse
            | O::SetAgentModelResponse
            | O::SetAgentThinkingResponse
            | O::SetVoiceModeResponse
            | O::StartWorkspaceScriptResponse
            | O::TranscriptionResult
            | O::UpdateAgentResponse
            | O::AgentMetadataUpdateResponse
            | O::VoiceInputState
            | O::WorkspaceBaseBranchSetResponse
            | O::WorkspaceClearAttentionResponse
            | O::WorkspaceMarkUnreadResponse
            | O::WorkspaceScriptStartResponse
            | O::WorkspaceScriptStopResponse
            | O::WorkspaceSetupRunResponse
            | O::WriteProjectConfigResponse => R::One(P::WorkspaceWrite),

            // Workspace read
            O::ActivityLog
            | O::AgentArchiveSyncResponse
            | O::AgentArchiveUpdate
            | O::AgentBackgroundWorkListResponse
            | O::AgentBackgroundWorkUpdate
            | O::AgentForkContextResponse
            | O::AgentQueueSyncResponse
            | O::AgentQueueUpdate
            | O::AgentTimelineListPromptsResponse
            | O::AgentTimelineSearchResponse
            | O::Artifact
            | O::AssistantChunk
            | O::BranchSuggestionsResponse
            | O::CaptureTerminalResponse
            | O::ChatInspectResponse
            | O::ChatListResponse
            | O::ChatReadResponse
            | O::ChatWaitResponse
            | O::CheckoutCommitFileDiffResponse
            | O::CheckoutCommitsListResponse
            | O::CheckoutDiffGetResponse
            | O::CheckoutDiffUpdate
            | O::CheckoutForgeGetCheckDetailsResponse
            | O::CheckoutGithubGetCheckDetailsResponse
            | O::CheckoutPrStatusResponse
            | O::CheckoutRefreshResponse
            | O::CheckoutStatusResponse
            | O::CheckoutStatusUpdate
            | O::CheckoutWorktreesListResponse
            | O::CreationSubscribeResponse
            | O::DiffSubscribeResponse
            | O::DirectorySuggestionsResponse
            | O::FetchAgentHistoryResponse
            | O::FetchRecentProviderSessionsResponse
            | O::FileDownloadTokenResponse
            | O::FileExplorerResponse
            | O::FileSubscribeResponse
            | O::FileUnsubscribeResponse
            | O::FileUpdate
            | O::ForgeSearchResponse
            | O::GithubSearchResponse
            | O::ListAvailableEditorsResponse
            | O::ListTerminalsResponse
            | O::OpenInEditorResponse
            | O::PaseoWorktreeListResponse
            | O::PluginNotification
            | O::ProjectIconGetResponse
            | O::ProjectIconResponse
            | O::ProjectSuggestionsResponse
            | O::ProjectUpdate
            | O::ProviderSubagentListResponse
            | O::ProviderSubagentTimelineResponse
            | O::ProviderSubagentUpdate
            | O::PullRequestTimelineResponse
            | O::PushUnregisterResponse
            | O::ReadProjectConfigResponse
            | O::ScriptStatusUpdate
            | O::StashListResponse
            | O::StashPopResponse
            | O::StashSaveResponse
            | O::SubscribeCheckoutDiffResponse
            | O::SubscribeTerminalResponse
            | O::TerminalAttentionRequired
            | O::TerminalStreamExit
            | O::TerminalsChanged
            | O::ValidateBranchResponse
            | O::WaitForFinishResponse
            | O::WorkspaceGithubSearchRepositoriesResponse
            | O::WorkspaceLabelDeleteInspectResponse
            | O::WorkspaceLabelListResponse
            | O::WorkspaceLabelUpdate
            | O::WorkspaceScriptListResponse
            | O::WorkspaceSetupProgress
            | O::WorkspaceSetupStatusResponse
            | O::WorkspaceSetupSubscribeResponse => R::One(P::WorkspaceRead),
        }
    }

    /// Evaluates an inbound domain operation against `auth` globally.
    pub fn check_inbound(
        &self,
        auth: &SessionAuthorization,
        op: InboundOperation,
    ) -> Result<(), AuthorizationError> {
        self.check_inbound_target(auth, op, &ResourceTarget::Global)
    }

    /// Evaluates an inbound domain operation against `auth` for a specific resource target.
    pub fn check_inbound_target(
        &self,
        auth: &SessionAuthorization,
        op: InboundOperation,
        target: &ResourceTarget<'_>,
    ) -> Result<(), AuthorizationError> {
        let requirement = self.required_inbound(op);
        if auth.allows_requirement(requirement, target) {
            Ok(())
        } else {
            Err(AuthorizationError {
                code: "permission_denied",
                operation: format!("{op:?}"),
                requirement,
            })
        }
    }

    /// Evaluates an outbound domain operation against `auth` globally.
    pub fn check_outbound(
        &self,
        auth: &SessionAuthorization,
        op: OutboundOperation,
    ) -> Result<(), AuthorizationError> {
        self.check_outbound_target(auth, op, &ResourceTarget::Global)
    }

    /// Evaluates an outbound domain operation against `auth` for a specific resource target.
    pub fn check_outbound_target(
        &self,
        auth: &SessionAuthorization,
        op: OutboundOperation,
        target: &ResourceTarget<'_>,
    ) -> Result<(), AuthorizationError> {
        let requirement = self.required_outbound(op);
        if auth.allows_requirement(requirement, target) {
            Ok(())
        } else {
            Err(AuthorizationError {
                code: "permission_denied",
                operation: format!("{op:?}"),
                requirement,
            })
        }
    }

    /// Converts a parsed [`SessionInboundMessage`] to [`InboundOperation`] and evaluates it.
    pub fn allows_inbound_message(
        &self,
        auth: &SessionAuthorization,
        msg: &SessionInboundMessage,
    ) -> Result<(), AuthorizationError> {
        self.check_inbound(auth, InboundOperation::from(msg))
    }

    /// Converts a parsed [`SessionOutboundMessage`] to [`OutboundOperation`] and evaluates it.
    pub fn allows_outbound_message(
        &self,
        auth: &SessionAuthorization,
        msg: &SessionOutboundMessage,
    ) -> Result<(), AuthorizationError> {
        self.check_outbound(auth, OutboundOperation::from(msg))
    }

    /// Returns the exact [`PermissionRequirement`] for a `lyrel.provider.*` extension RPC.
    pub fn required_lyrel_provider_extension(&self, tag: &str) -> Option<PermissionRequirement> {
        match tag {
            "lyrel.provider.preferences_get.request" => {
                Some(PermissionRequirement::Any(DAEMON_READ_OR_MANAGE))
            }
            "lyrel.provider.set_enabled.request"
            | "lyrel.provider.preferences_set.request"
            | "lyrel.provider.order_set.request" => {
                Some(PermissionRequirement::One(DaemonPermission::DaemonManage))
            }
            _ => None,
        }
    }

    /// Evaluates authorization for a `lyrel.provider.*` extension RPC.
    pub fn check_lyrel_provider_extension(
        &self,
        auth: &SessionAuthorization,
        tag: &str,
    ) -> Result<(), AuthorizationError> {
        let requirement = self
            .required_lyrel_provider_extension(tag)
            .unwrap_or(PermissionRequirement::One(DaemonPermission::DaemonManage));
        if auth.allows_requirement(requirement, &ResourceTarget::Global) {
            Ok(())
        } else {
            Err(AuthorizationError {
                code: "permission_denied",
                operation: tag.to_owned(),
                requirement,
            })
        }
    }

    /// Evaluates authorization for a `lyrel.fs.directory.*` extension RPC.
    pub fn check_lyrel_directory_watch_extension(
        &self,
        auth: &SessionAuthorization,
        tag: &str,
    ) -> Result<(), AuthorizationError> {
        let requirement = PermissionRequirement::One(DaemonPermission::WorkspaceRead);
        if auth.allows_requirement(requirement, &ResourceTarget::Global) {
            Ok(())
        } else {
            Err(AuthorizationError {
                code: "permission_denied",
                operation: tag.to_owned(),
                requirement,
            })
        }
    }
}
