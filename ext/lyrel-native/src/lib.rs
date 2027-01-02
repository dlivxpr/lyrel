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
pub mod diff_assembler;
pub mod dto;
pub mod editor_targets;
pub mod error;
pub mod file_transfer_client;
pub mod git_fixture;
pub mod host_api;
pub mod keep_awake;
pub mod keepalive;
pub mod plugin_bridge;
pub mod plugin_bundle_cache;
pub mod protocol_dto;
pub mod push_bridge;
pub mod qr_codec;
pub mod qr_scanner;
pub mod replica_cache;
pub mod rio_terminal;
pub mod runtime;
pub mod secure_store;
pub mod ssh_tunnel;
pub mod svg_sanitize;
pub mod terminal_bridge;
pub mod timeline_reducer;
pub mod transport;
pub mod voice_bridge;
pub mod wasm_transport;
pub mod workflow_validator;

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
    DiagnosticsFileExportResultDto,
};
pub use diff_assembler::{
    DiffEntryDto, DiffFileBodyDto, DiffHighlightRunDto, DiffHunkDto, DiffLineDto, DiffSnapshotDto,
    DiffStreamEventDto,
};
pub use dto::access_pairing::{
    AccessAccountDto, AccessAccountRevokeResultDto, AccessAccountUpdateInputDto,
    AccessAccountsListResultDto, AccessCredentialDto, AccessCredentialRevokeResultDto,
    AccessCurrentAccountDto, AccessInvitationCreateInputDto, AccessInvitationCreateResultDto,
    AccessInvitationListResultDto, AccessInvitationRevokeResultDto, AccessInvitationSummaryDto,
    AccessInviteLinksDto, AccessPolicyDto, AccessPolicySetInputDto, AccessPolicySetResultDto,
    AccessSessionEvictInputDto, AccessSessionEvictResultDto, AccessSessionScopeInputDto,
    AccessSessionSetScopeResultDto, AccessStatusDto, PairAndConnectResultDto, RelayConfigInputDto,
    RelayStatusDto,
};
pub use dto::automation::{
    ScheduleActionResultDto, ScheduleCreateInputDto, ScheduleInspectResultDto,
    ScheduleListResultDto, ScheduleLogsResultDto, ScheduleRecordDto, ScheduleRunLogEntryDto,
    ScheduleUpdateInputDto, ScriptActionResultDto, ScriptOutputDto, ScriptOutputUpdateDto,
    ScriptStatusEntryDto, ScriptStatusUpdateDto, ScriptTunnelResultDto, ScriptTunnelSummaryDto,
    WorkflowDefinitionDto, WorkflowGateChoiceDto, WorkflowGateResolveInputDto,
    WorkflowGateResolveResultDto, WorkflowGateSummaryDto, WorkflowRunSummaryDto,
    WorkflowStepAttemptDto, WorkflowTriggerInputDto, WorkflowTriggerResultDto,
};
pub use dto::browser::{
    BrowserAutomationEventDto, BrowserHostRegistrationDto, BrowserProfileDto, BrowserProxyStatusDto,
};
pub use dto::fs_transfer::{
    AgentAttentionEventDto, DirectorySubscribeResultDto, DirectoryWatchUpdateEventDto,
    FileDownloadTokenDto, FileUploadResultDto, FsEntryDto, FsFileReadResultDto,
    FsFileSubscribeResultDto, FsFileWriteInputDto, FsFileWriteResultDto, FsListResultDto,
    LocalFileReadDto, TerminalAttentionEventDto,
};
pub use dto::git_forge::{
    CheckoutStatusUpdateEventDto, CreateWorktreeFromForgeInputDto, DiffSubscribeInputDto,
    DiffSubscribeResultDto, ForgeDefinitionDto, ForgeSignInRecipeDto,
};
pub use dto::hosts_hub::{
    ConnectedHostAddInputDto, ConnectedHostDirectoryDto, ConnectedHostRemoveResultDto,
    ConnectedHostSelfDto, ConnectedHostSummaryDto, ConnectedHostUpdateInputDto, HubConnectInputDto,
    HubDisconnectResultDto, HubPermissionsUpdateInputDto, HubStatusDto, NetworkTunnelTicketDto,
    ProjectTriggersValidationDto, TriggerDiagnosticDto, TriggerValidationItemDto,
};
pub use dto::mcp_tunnels::{
    McpServerAccessSnapshotDto, McpServerApprovalCodeCreateResultDto,
    McpServerApprovalDecideInputDto, McpServerApprovalDecideResultDto, McpServerApprovalDto,
    McpServerAuthPatchDto, McpServerAuthSettingsDto, McpServerConfigureInputDto,
    McpServerCredentialDto, McpServerCredentialRevokeResultDto, McpServerStatusDto,
    McpServerTokenCreateInputDto, McpServerTokenCreateResultDto, McpServerTunnelStatusDto,
    TunnelExposureDto, TunnelExposureTargetDto, TunnelProviderAvailabilityDto,
    TunnelProviderInfoDto,
};
pub use dto::plugins_auth::{
    AuthenticationAttemptDto, AuthenticationAttemptUpdateDto, AuthenticationCancelResultDto,
    AuthenticationDisconnectResultDto, AuthenticationInputDto, AuthenticationInputResultDto,
    AuthenticationListSourcesResultDto, AuthenticationMethodDto,
    AuthenticationObserveAttemptResultDto, AuthenticationPromptDto, AuthenticationSourceDto,
    AuthenticationSourcesUpdateDto, AuthenticationStartInputDto, AuthenticationStartResultDto,
    AuthenticationWireErrorDto, PluginActionResultDto, PluginBundleCacheEntryDto,
    PluginCatalogEntryDto, PluginCatalogGetResultDto, PluginClientBundleRefDto,
    PluginDirectoryInspectResultDto, PluginDirectoryInspectionDto, PluginDirectoryInstallInputDto,
    PluginListResultDto, PluginLogEntryDto, PluginLogsGetResultDto, PluginNotificationDto,
    PluginRegistryDetailDto, PluginRegistryGetResultDto, PluginRegistryItemDto,
    PluginRegistryListResultDto, PluginRegistrySummaryDto, PluginRemoveResultDto,
    PluginRpcClosedDto, PluginRpcEventDto, PluginRpcInvokeInputDto, PluginRpcInvokeResultDto,
    PluginRpcSubscribeResultDto, PluginSetRequiredResultDto, PluginSourceInstallInputDto,
    PluginSourceStatusDto, PluginSourceStatusResultDto, PluginSourceUpdateApplyInputDto,
    PluginSourceUpdateApplyResultDto, PluginSourceUpdatePreviewInputDto,
    PluginSourceUpdatePreviewResultDto, PluginSummaryDto, PluginSvgValidationResultDto,
    PluginUpdateOutcomeDto, PluginUpdateProposalDto, PluginWireErrorDto,
};
pub use dto::projects_workspaces::{
    ArchiveInspectEntryDto, ArchiveWorkspaceResultDto, ArchivedWorkspaceSummaryDto,
    AttachWorktreeWorkspaceInputDto, BranchSuggestionsDto, CreateWorktreeWorkspaceInputDto,
    DiscoveredWorktreeDto, ProjectConfigReadResultDto, ProjectConfigRevisionDto,
    ProjectConfigWriteResultDto, RecoveryInspectResultDto, ValidateBranchDto, WorktreeBranchAction,
    WorktreeDirtyReportDto,
};
pub use dto::providers::{
    ApplyAgentConfigInputDto, AvailableProviderDto, CreateProviderInstanceInputDto,
    ProviderDiagnosticDto, ProviderInstallationInfoDto, ProviderInstanceDto,
    ProviderPreferencesDto, ProviderUpdateCheckResultDto, ProviderUpdateOutcomeDto,
    SetProviderPreferencesInputDto, SwitchAgentProviderInputDto, UpdateProviderInstanceInputDto,
};
pub use dto::speech_voice::{
    DictationStartInputDto, DictationStateDto, LocalSpeechModelActionResultDto,
    LocalSpeechModelDto, LocalSpeechModelsListResultDto, SpeechConfigDto,
    SpeechConfigPatchInputDto, VoiceCapabilitiesDto, VoiceModeResultDto, VoiceSessionStateDto,
    VoiceSpeechEventDto,
};
pub use dto::usage_daemon::{
    DaemonUsageSettingDto, HostServerFeaturesDto, UsageBalanceDto, UsageDetailDto,
    UsageLastSuccessfulDto, UsageListReportsInputDto, UsageListReportsResultDto,
    UsageLoginErrorDto, UsageProblemDto, UsageProviderInstanceRefDto, UsageRefreshDeferredDto,
    UsageReportEntryDto, UsageStreamEventDto, UsageWindowDto,
};
pub use editor_targets::{EditorTargetDto, EditorTargets};
pub use git_fixture::{TempGitRepoDto, TestGitFixture};
pub use host_api::HostApi;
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
pub use rio_terminal::{
    RioTerminalSurface, RioTerminalSurfaceApi, RioTerminalSurfaceEvent, RioTerminalSurfaceProps,
};
pub use runtime::{
    AddHostInputDto, CacheStatsDto, HostConnectionState, HostListSnapshot, HostRuntime,
    HostSummaryDto, HostTransportKind, MergedWorkspaceLabelDto, RemoveHostResultDto,
    ResumeProbeResultDto, RuntimeEventDto, UpdateHostInputDto,
};
pub use secure_store::SecureStore;
pub use svg_sanitize::{PluginSvgCache, SvgIcon};
pub use terminal_bridge::{
    CreateTerminalInputDto, TerminalActivityDto, TerminalCommandOutputDto, TerminalInfoDto,
    TerminalProfileDto, TerminalResizeIntentKind, TerminalStreamEventDto,
    TerminalSubscribeResultDto,
};
pub use timeline_reducer::{
    PaneFindMatchDto, PaneFindResultDto, TimelineBatchDto, TimelineItemDto, TimelineReducer,
};
pub use workflow_validator::{WorkflowDiagnosticDto, WorkflowValidator, WorkflowYamlValidationDto};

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
        .register::<RioTerminalSurface>()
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
