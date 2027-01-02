//! Permission requirement policy mapping for [`InboundOperation`] and [`OutboundOperation`].

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::{SessionInboundMessage, SessionOutboundMessage};

use super::{
    AuthorizationError, InboundOperation, LegacyStatusKind, NON_HUB_CLIENT_PERMISSIONS,
    OutboundOperation, PermissionRequirement, ResourceTarget, SessionAuthorization,
};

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
