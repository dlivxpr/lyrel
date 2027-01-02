//! Exhaustive mapping from parsed `SessionInboundMessage` variants to [`InboundOperation`].

use lyrel_protocol::session::SessionInboundMessage;
use lyrel_protocol::session::access::AccessInbound;
use lyrel_protocol::session::agents_timeline::AgentsTimelineInbound;
use lyrel_protocol::session::authentication::AuthenticationInbound;
use lyrel_protocol::session::browser_automation::BrowserAutomationInbound;
use lyrel_protocol::session::checkout_forge::CheckoutForgeInbound;
use lyrel_protocol::session::daemon::DaemonInbound;
use lyrel_protocol::session::deprecated_slash_compat::DeprecatedSlashCompatInbound;
use lyrel_protocol::session::fs::FsInbound;
use lyrel_protocol::session::hosts_hub::HostsHubInbound;
use lyrel_protocol::session::mcp_server::McpServerInbound;
use lyrel_protocol::session::plugins::PluginsInbound;
use lyrel_protocol::session::projects::ProjectsInbound;
use lyrel_protocol::session::providers_usage::ProvidersUsageInbound;
use lyrel_protocol::session::schedules::SchedulesInbound;
use lyrel_protocol::session::sync::SyncInbound;
use lyrel_protocol::session::terminals::TerminalsInbound;
use lyrel_protocol::session::tunnels::TunnelsInbound;
use lyrel_protocol::session::voice_speech::VoiceSpeechInbound;
use lyrel_protocol::session::workspaces::WorkspacesInbound;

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
            SessionInboundMessage::Schedules(inner) => match inner.as_ref() {
                SchedulesInbound::ScheduleCreate(_) => Self::ScheduleCreate,
                SchedulesInbound::ScheduleList(_) => Self::ScheduleList,
                SchedulesInbound::ScheduleInspect(_) => Self::ScheduleInspect,
                SchedulesInbound::ScheduleLogs(_) => Self::ScheduleLogs,
                SchedulesInbound::SchedulePause(_) => Self::SchedulePause,
                SchedulesInbound::ScheduleResume(_) => Self::ScheduleResume,
                SchedulesInbound::ScheduleDelete(_) => Self::ScheduleDelete,
                SchedulesInbound::ScheduleRunOnce(_) => Self::ScheduleRunOnce,
                SchedulesInbound::ScheduleUpdate(_) => Self::ScheduleUpdate,
            },
            SessionInboundMessage::DeprecatedSlashCompat(inner) => match inner.as_ref() {
                DeprecatedSlashCompatInbound::ChatCreate(_) => Self::ChatCreate,
                DeprecatedSlashCompatInbound::ChatList(_) => Self::ChatList,
                DeprecatedSlashCompatInbound::ChatInspect(_) => Self::ChatInspect,
                DeprecatedSlashCompatInbound::ChatDelete(_) => Self::ChatDelete,
                DeprecatedSlashCompatInbound::ChatPost(_) => Self::ChatPost,
                DeprecatedSlashCompatInbound::ChatRead(_) => Self::ChatRead,
                DeprecatedSlashCompatInbound::ChatWait(_) => Self::ChatWait,
                DeprecatedSlashCompatInbound::LoopRun(_) => Self::LoopRun,
                DeprecatedSlashCompatInbound::LoopList(_) => Self::LoopList,
                DeprecatedSlashCompatInbound::LoopInspect(_) => Self::LoopInspect,
                DeprecatedSlashCompatInbound::LoopLogs(_) => Self::LoopLogs,
                DeprecatedSlashCompatInbound::LoopStop(_) => Self::LoopStop,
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
