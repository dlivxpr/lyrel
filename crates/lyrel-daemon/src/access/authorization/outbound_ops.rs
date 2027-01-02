//! Exhaustive mapping from parsed `SessionOutboundMessage` variants to [`OutboundOperation`],
//! including legacy `status` frame classification compatibility.

use lyrel_protocol::session::SessionOutboundMessage;
use lyrel_protocol::session::access::AccessOutbound;
use lyrel_protocol::session::agents_timeline::AgentsTimelineOutbound;
use lyrel_protocol::session::authentication::AuthenticationOutbound;
use lyrel_protocol::session::browser_automation::BrowserAutomationOutbound;
use lyrel_protocol::session::checkout_forge::CheckoutForgeOutbound;
use lyrel_protocol::session::daemon::DaemonOutbound;
use lyrel_protocol::session::deprecated_slash_compat::DeprecatedSlashCompatOutbound;
use lyrel_protocol::session::fs::FsOutbound;
use lyrel_protocol::session::hosts_hub::HostsHubOutbound;
use lyrel_protocol::session::mcp_server::McpServerOutbound;
use lyrel_protocol::session::plugins::PluginsOutbound;
use lyrel_protocol::session::projects::ProjectsOutbound;
use lyrel_protocol::session::providers_usage::ProvidersUsageOutbound;
use lyrel_protocol::session::schedules::SchedulesOutbound;
use lyrel_protocol::session::sync::SyncOutbound;
use lyrel_protocol::session::terminals::TerminalsOutbound;
use lyrel_protocol::session::tunnels::TunnelsOutbound;
use lyrel_protocol::session::voice_speech::VoiceSpeechOutbound;
use lyrel_protocol::session::workspaces::WorkspacesOutbound;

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
            SessionOutboundMessage::Schedules(inner) => match inner.as_ref() {
                SchedulesOutbound::ScheduleCreateResponse { .. } => Self::ScheduleCreateResponse,
                SchedulesOutbound::ScheduleListResponse { .. } => Self::ScheduleListResponse,
                SchedulesOutbound::ScheduleInspectResponse { .. } => Self::ScheduleInspectResponse,
                SchedulesOutbound::ScheduleLogsResponse { .. } => Self::ScheduleLogsResponse,
                SchedulesOutbound::SchedulePauseResponse { .. } => Self::SchedulePauseResponse,
                SchedulesOutbound::ScheduleResumeResponse { .. } => Self::ScheduleResumeResponse,
                SchedulesOutbound::ScheduleDeleteResponse { .. } => Self::ScheduleDeleteResponse,
                SchedulesOutbound::ScheduleRunOnceResponse { .. } => Self::ScheduleRunOnceResponse,
                SchedulesOutbound::ScheduleUpdateResponse { .. } => Self::ScheduleUpdateResponse,
            },
            SessionOutboundMessage::DeprecatedSlashCompat(inner) => match inner.as_ref() {
                DeprecatedSlashCompatOutbound::ChatCreateResponse { .. } => {
                    Self::ChatCreateResponse
                }
                DeprecatedSlashCompatOutbound::ChatListResponse { .. } => Self::ChatListResponse,
                DeprecatedSlashCompatOutbound::ChatInspectResponse { .. } => {
                    Self::ChatInspectResponse
                }
                DeprecatedSlashCompatOutbound::ChatDeleteResponse { .. } => {
                    Self::ChatDeleteResponse
                }
                DeprecatedSlashCompatOutbound::ChatPostResponse { .. } => Self::ChatPostResponse,
                DeprecatedSlashCompatOutbound::ChatReadResponse { .. } => Self::ChatReadResponse,
                DeprecatedSlashCompatOutbound::ChatWaitResponse { .. } => Self::ChatWaitResponse,
                DeprecatedSlashCompatOutbound::LoopRunResponse { .. } => Self::LoopRunResponse,
                DeprecatedSlashCompatOutbound::LoopListResponse { .. } => Self::LoopListResponse,
                DeprecatedSlashCompatOutbound::LoopInspectResponse { .. } => {
                    Self::LoopInspectResponse
                }
                DeprecatedSlashCompatOutbound::LoopLogsResponse { .. } => Self::LoopLogsResponse,
                DeprecatedSlashCompatOutbound::LoopStopResponse { .. } => Self::LoopStopResponse,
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
