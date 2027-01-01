//! The app's Rust, an nshm of its own (`nsh.json` `"dependencies"`): what
//! `App.tsx` imports from `lyrel-native`. Their TypeScript declarations are
//! generated from these types into `.nsh/types/lyrel-native.d.ts`.

use nsh_base::theme;
use nsh_core::prelude::*;

pub mod audio_engine;
pub mod browser_profiles;
pub mod browser_proxy;
pub mod browser_rpc;
pub mod browser_webview;
pub mod crypto_dto;
pub mod desktop_daemon;
pub mod diagnostics_export;
pub mod editor_targets;
pub mod diff_assembler;
pub mod error;
pub mod file_transfer_client;
pub mod git_fixture;
pub mod host_runtime;
pub mod keep_awake;
pub mod keepalive;
pub mod plugin_bridge;
pub mod plugin_bundle_cache;
pub mod protocol_dto;
pub mod push_bridge;
pub mod qr_codec;
pub mod qr_scanner;
pub mod replica_cache;
pub mod secure_store;
pub mod slice2_dto;
pub mod slice3_dto;
pub mod slice4_dto;
pub mod slice5_dto;
pub mod slice6_dto;
pub mod slice7_dto;
pub mod slice8_dto;
pub mod ssh_tunnel;
pub mod svg_sanitize;
pub mod terminal_bridge;
pub mod timeline_reducer;
pub mod transport;
pub mod voice_bridge;
pub mod wasm_transport;

pub use audio_engine::{
    AudioDeviceDto, AudioEngine, AudioEngineStatusDto, AudioLevelDto, AudioProcessingConfigDto,
};
pub use crypto_dto::{CryptoContract, ProtectedRecordConstantsDto};
pub use desktop_daemon::{
    DaemonExitPolicy, DesktopDaemon, LocalDaemonProbeDto, SidecarResolutionDto,
    SidecarUpdateCoordinationDto, StartManagedDaemonInputDto, TerminalWorkerCopyDto,
    VersionReplaceResultDto,
};
pub use diagnostics_export::{
    DiagnosticsExportInputDto, DiagnosticsExportResultDto, DiagnosticsExporter,
    DiagnosticsFileExportResultDto, DiagnosticsScrubResultDto,
};
pub use editor_targets::{EditorTargetDto, EditorTargets};
pub use diff_assembler::{
    DiffEntryDto, DiffFileBodyDto, DiffHighlightRunDto, DiffHunkDto, DiffLineDto, DiffSnapshotDto,
    DiffStreamEventDto,
};
pub use git_fixture::{TempGitRepoDto, TestGitFixture};
pub use host_runtime::{
    AddHostInputDto, CacheStatsDto, HostApi, HostConnectionState, HostListSnapshot, HostRuntime,
    HostSummaryDto, HostTransportKind, MergedWorkspaceLabelDto, RemoveHostResultDto,
    ResumeProbeResultDto, RuntimeEventDto, UpdateHostInputDto,
};
pub use keep_awake::KeepAwake;
pub use plugin_bundle_cache::PluginBundleCache;
pub use protocol_dto::{
    CloseCodeInfoDto, NegotiatedCapabilitiesDto, ProtocolContract, ProtocolHelloRejectionMode,
    ProtocolLimitsDto, ProtocolSubscriptionOwnership, ProtocolTerminalReplayMode,
    ProtocolTransportLocality,
};
pub use push_bridge::{
    PushBridge, PushBridgeAvailability, PushBridgeStatusDto, PushProviderKind,
    PushTokenChangeEventDto, PushTokenRecordDto,
};
pub use qr_codec::{ParsedPairingLinkDto, QrCodec};
pub use qr_scanner::QrScanner;
pub use secure_store::SecureStore;
pub use slice2_dto::{
    ApplyAgentConfigInputDto, ArchiveInspectEntryDto, ArchiveWorkspaceResultDto,
    ArchivedWorkspaceSummaryDto, AttachWorktreeWorkspaceInputDto, AvailableProviderDto,
    BranchSuggestionsDto, CreateProviderInstanceInputDto, CreateWorktreeWorkspaceInputDto,
    DiscoveredWorktreeDto, ProjectConfigReadResultDto, ProjectConfigRevisionDto,
    ProjectConfigWriteResultDto, ProviderDiagnosticDto, ProviderInstallationInfoDto,
    ProviderInstanceDto, ProviderPreferencesDto, ProviderUpdateCheckResultDto,
    ProviderUpdateOutcomeDto, RecoveryInspectResultDto, SetProviderPreferencesInputDto,
    SwitchAgentProviderInputDto, UpdateProviderInstanceInputDto, ValidateBranchDto,
    WorktreeBranchAction, WorktreeDirtyReportDto,
};
pub use slice3_dto::{
    AgentAttentionEventDto, CheckoutStatusUpdateEventDto, CreateWorktreeFromForgeInputDto,
    DiffSubscribeInputDto, DiffSubscribeResultDto, DirectorySubscribeResultDto,
    DirectoryWatchUpdateEventDto, FileDownloadTokenDto, FileUploadResultDto, ForgeDefinitionDto,
    ForgeSignInRecipeDto, FsEntryDto, FsFileReadResultDto, FsFileSubscribeResultDto,
    FsFileWriteInputDto, FsFileWriteResultDto, FsListResultDto, LocalFileReadDto,
    TerminalAttentionEventDto,
};
pub use slice4_dto::{
    AccessAccountDto, AccessAccountRevokeResultDto, AccessAccountUpdateInputDto,
    AccessAccountsListResultDto, AccessCredentialDto, AccessCredentialRevokeResultDto,
    AccessCurrentAccountDto, AccessInvitationCreateInputDto, AccessInvitationCreateResultDto,
    AccessInvitationListResultDto, AccessInvitationRevokeResultDto, AccessInvitationSummaryDto,
    AccessInviteLinksDto, AccessPolicyDto, AccessPolicySetInputDto, AccessPolicySetResultDto,
    AccessSessionEvictInputDto, AccessSessionEvictResultDto, AccessSessionScopeInputDto,
    AccessSessionSetScopeResultDto, AccessStatusDto, ConnectedHostAddInputDto,
    ConnectedHostDirectoryDto, ConnectedHostRemoveResultDto, ConnectedHostSelfDto,
    ConnectedHostSummaryDto, ConnectedHostUpdateInputDto, HubConnectInputDto,
    HubDisconnectResultDto, HubPermissionsUpdateInputDto, HubStatusDto, NetworkTunnelTicketDto,
    PairAndConnectResultDto, ProjectTriggersValidationDto, RelayConfigInputDto, RelayStatusDto,
    TriggerDiagnosticDto, TriggerValidationItemDto,
};
pub use slice5_dto::{
    DaemonUsageSettingDto, HostServerFeaturesDto, McpServerAccessSnapshotDto,
    McpServerApprovalCodeCreateResultDto, McpServerApprovalDecideInputDto,
    McpServerApprovalDecideResultDto, McpServerApprovalDto, McpServerAuthPatchDto,
    McpServerAuthSettingsDto, McpServerConfigureInputDto, McpServerCredentialDto,
    McpServerCredentialRevokeResultDto, McpServerStatusDto, McpServerTokenCreateInputDto,
    McpServerTokenCreateResultDto, McpServerTunnelStatusDto, TunnelExposureCloseResultDto,
    TunnelExposureDto, TunnelExposureOpenInputDto, TunnelExposureTargetDto,
    TunnelProviderAvailabilityDto, TunnelProviderInfoDto, UsageBalanceDto, UsageDetailDto,
    UsageLastSuccessfulDto, UsageListReportsInputDto, UsageListReportsResultDto,
    UsageLoginErrorDto, UsageProblemDto, UsageProviderInstanceRefDto, UsageRefreshDeferredDto,
    UsageReportEntryDto, UsageStreamEventDto, UsageWindowDto,
};
pub use slice6_dto::{
    BrowserAutomationEventDto, BrowserHostRegistrationDto, BrowserProfileDto,
    BrowserProxyStatusDto, ScheduleActionResultDto, ScheduleCreateInputDto,
    ScheduleInspectResultDto, ScheduleListResultDto, ScheduleLogsResultDto, ScheduleRecordDto,
    ScheduleRunLogEntryDto, ScheduleUpdateInputDto, ScriptActionResultDto, ScriptOutputDto,
    ScriptOutputUpdateDto, ScriptStatusEntryDto, ScriptStatusUpdateDto, ScriptTunnelResultDto,
    ScriptTunnelSummaryDto,
    WorkflowDefinitionDto, WorkflowDiagnosticDto, WorkflowGateChoiceDto,
    WorkflowGateResolveInputDto, WorkflowGateResolveResultDto, WorkflowGateSummaryDto,
    WorkflowRunSummaryDto, WorkflowStepAttemptDto, WorkflowTriggerInputDto,
    WorkflowTriggerResultDto, WorkflowValidator, WorkflowYamlValidationDto,
};
pub use slice7_dto::{
    DictationChunkResultDto, DictationStartInputDto, DictationStateDto,
    LocalSpeechModelActionResultDto, LocalSpeechModelDto, LocalSpeechModelsListResultDto,
    SpeechConfigDto, SpeechConfigPatchInputDto, VoiceCapabilitiesDto, VoiceModeResultDto,
    VoiceSessionStateDto, VoiceSpeechEventDto,
};
pub use slice8_dto::{
    AuthenticationAttemptDto, AuthenticationAttemptUpdateDto, AuthenticationCancelResultDto,
    AuthenticationDisconnectResultDto, AuthenticationInputDto, AuthenticationInputResultDto,
    AuthenticationListSourcesResultDto, AuthenticationMethodDto,
    AuthenticationObserveAttemptResultDto, AuthenticationPromptDto, AuthenticationRevokeResultDto,
    AuthenticationSourceDto, AuthenticationSourcesUpdateDto, AuthenticationStartInputDto,
    AuthenticationStartResultDto, AuthenticationWireErrorDto, PluginActionResultDto,
    PluginBundleCacheEntryDto, PluginCatalogEntryDto, PluginCatalogGetResultDto,
    PluginClientBundleRefDto, PluginDirectoryInspectResultDto, PluginDirectoryInspectionDto,
    PluginDirectoryInstallInputDto, PluginListResultDto, PluginLogEntryDto, PluginLogsGetResultDto,
    PluginNotificationDto, PluginRegistryDetailDto, PluginRegistryGetResultDto,
    PluginRegistryItemDto, PluginRegistryListResultDto, PluginRegistrySummaryDto,
    PluginRemoveResultDto, PluginRpcClosedDto, PluginRpcEventDto, PluginRpcInvokeInputDto,
    PluginRpcInvokeResultDto, PluginRpcSubscribeResultDto, PluginSetRequiredResultDto,
    PluginSourceInstallInputDto, PluginSourceStatusDto, PluginSourceStatusResultDto,
    PluginSourceUpdateApplyInputDto, PluginSourceUpdateApplyResultDto,
    PluginSourceUpdatePreviewInputDto, PluginSourceUpdatePreviewResultDto,
    PluginSourceUpdateResultDto, PluginSummaryDto, PluginSvgValidationResultDto,
    PluginUpdateOutcomeDto, PluginUpdateProposalDto, PluginWireErrorDto,
};
pub use svg_sanitize::{PluginSvgCache, SvgIcon};
pub use terminal_bridge::{
    CreateTerminalInputDto, TerminalActivityDto, TerminalInfoDto, TerminalProfileDto,
    TerminalResizeIntentKind, TerminalStreamEventDto, TerminalSubscribeResultDto,
};
pub use timeline_reducer::{
    PaneFindMatchDto, PaneFindResultDto, TimelineBatchDto, TimelineItemDto, TimelineReducer,
};

/// Registers platform-native browser components on Windows (`nsh-platform-windows`).
#[cfg(target_os = "windows")]
#[native_components(windows)]
fn native_windows_components(components: &nsh_platform_windows::Components) {
    browser_webview::register_windows_components(components);
}

/// What the nshm exports to TSX, imported from `lyrel-native`.
#[native_module("lyrel-native")]
fn native(registry: &mut Registry) {
    registry
        .register::<Badge>()
        .module::<Format>()
        .module::<CryptoContract>()
        .module::<ProtocolContract>()
        .module::<QrCodec>()
        .module::<QrScanner>()
        .module::<SvgIcon>()
        .module::<PluginSvgCache>()
        .module::<PluginBundleCache>()
        .module::<HostRuntime>()
        .module::<DesktopDaemon>()
        .module::<DiagnosticsExporter>()
        .module::<EditorTargets>()
        .module::<PushBridge>()
        .module::<SecureStore>()
        .module::<TestGitFixture>()
        .module::<WorkflowValidator>()
        .module::<KeepAwake>()
        .class::<Counter>()
        .class::<HostApi>()
        .class::<TimelineReducer>()
        .class::<AudioEngine>();
}

// A component: `<Badge label="…" onPress={…} />`. The function's doc comment
// is the component's in TS, the fields' its props'.
/// The props of [`Badge`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct BadgeProps {
    /// The text.
    pub label: Prop<SharedString>,
}

/// The events of a [`Badge`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum BadgeEvent {
    /// The badge was pressed.
    Press,
}

/// A pill with a label; pressing it reports `onPress`.
#[component]
pub fn Badge(props: BadgeProps, cx: Scope<BadgeEvent>) -> impl IntoElement {
    view()
        .px_4()
        .py_2()
        .rounded_full()
        .bg(move || theme().primary)
        .active(|s| s.bg(move || theme().primary.opacity(0.9)))
        .on_press(move || cx.emit(BadgeEvent::Press))
        .child(text(props.label).text_color(move || theme().primary_foreground))
}

/// Text helpers.
#[module]
pub struct Format;

// A module: `Format.times(3)`. The struct's doc comment is the module's in
// TS (`#[module]` on it and on this block).
#[module]
impl Format {
    /// "once", "twice", "3 times".
    pub fn times(count: u32) -> String {
        match count {
            1 => "once".to_owned(),
            2 => "twice".to_owned(),
            n => format!("{n} times"),
        }
    }
}

/// A count kept in Rust.
#[class]
pub struct Counter {
    count: u32,
}

// A class: `new Counter()`, `counter.increment()`, `counter.count`.
#[class]
impl Counter {
    /// A counter at 0.
    pub fn new() -> Self {
        Counter { count: 0 }
    }

    /// Adds one; the new count.
    pub fn increment(&mut self) -> u32 {
        self.count += 1;
        self.count
    }

    /// The count.
    #[getter]
    pub fn count(&self) -> u32 {
        self.count
    }
}

impl Default for Counter {
    fn default() -> Self {
        Self::new()
    }
}
