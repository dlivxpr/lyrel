//! Client capabilities (`CLIENT_CAPS`), server features (`server_info.features`),
//! and immutable socket-bound [`NegotiatedSessionCaps`].

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical wire keys for all 34 `CLIENT_CAPS` entries from Paseo `v0.22.4`.
pub const ALL_CLIENT_CAP_KEYS: [&str; 34] = [
    "terminal_chunked_replay",
    "binary_chunking_v1",
    "frame_codecs",
    "hello_rejection",
    "evolvable_hello_rejection",
    "owned_subscriptions",
    "explicit_event_subscriptions",
    "all_providers",
    "selective_agent_timeline",
    "reasoning_merge_enum",
    "custom_mode_icons",
    "terminal_reflowable_snapshot",
    "provider_subagents",
    "provider_subagent_archive",
    "projected_subagent_timeline",
    "project_updates",
    "compact_provider_snapshots",
    "provider_snapshot_references",
    "timeline_replacement_invalidation",
    "timeline_rewind_operations",
    "timeline_notifications",
    "plugin_timeline_items",
    "timeline_provider_switches",
    "workspace_setup_observation",
    "plugin_binary_payloads",
    "workspace_setup_blocked",
    "background_agents",
    "browser_host",
    "agent_active_turn_behaviors",
    "workspace_waiting_status",
    "projectless_workspaces",
    "workspace_archive_warnings",
    "device_auth",
    "keeps_host_password",
];

/// Canonical wire keys for all 159 `server_info.features` entries from Paseo `v0.22.4`.
pub const ALL_SERVER_FEATURE_KEYS: [&str; 159] = [
    "agentRequestReceipts",
    "workspaceRequestReceipts",
    "creationLifecycle",
    "hubAgentRpc",
    "toolPolicyEvaluation",
    "internalAgents",
    "internalWorkspaces",
    "backgroundWorkspaces",
    "backgroundAgents",
    "providersSnapshot",
    "connectedHosts",
    "hostMultiplexing",
    "usageSetting",
    "usageSources",
    "daemonToolsConfig",
    "providerInstallation",
    "pluginAuthentication",
    "providerInstances",
    "providerOrder",
    "providersSnapshotCwd",
    "directorySync",
    "workspaceLabels",
    "archivedAgentsFilter",
    "terminalCollection",
    "workspaceBaseBranch",
    "checkoutWorktreeList",
    "worktreeRefActions",
    "workspaceSetupRun",
    "workspaceTerminals",
    "checkoutForgeSetAutoMerge",
    "checkoutGithubSetAutoMerge",
    "githubCheckDetails",
    "forgeCheckDetails",
    "forgeSearch",
    "daemonStatusRpc",
    "tailscale",
    "connectedClients",
    "daemonConfigReload",
    "daemonPasswordManagement",
    "speechSettings",
    "relayConfig",
    "pushTokenRevocation",
    "pushNotificationPreferences",
    "pushNotificationHidePreviews",
    "plugins",
    "pluginManagement",
    "pluginRequired",
    "pluginLogs",
    "pluginGitManagement",
    "pluginSourceInstallation",
    "pluginSourceUpdates",
    "pluginRegistry",
    "pluginRegistryScorecards",
    "pluginThemes",
    "pluginSettings",
    "pluginTimelineItems",
    "pluginSubscriptions",
    "pluginNotifications",
    "tunnelProviders",
    "mcpServer",
    "mcpServerOAuth",
    "workspaceScriptTunnels",
    "usageReportUpdates",
    "skillManagement",
    "idleRuntimeCleanupSetting",
    "resumeOnStartupSetting",
    "metadataGenerationInstructions",
    "terminal-restore-modes",
    "terminal-input-mode-replay",
    "terminal-size-ownership",
    "terminal-palette-ownership",
    "discoveryQuery",
    "terminal-grapheme-widths",
    "rewind",
    "timelineRewindOperations",
    "providerSwitching",
    "agentTimelinePromptIndex",
    "agentHistorySearch",
    "checkoutRefresh",
    "workspaceMultiplicity",
    "projectRemove",
    "projectAdd",
    "worktreeRestore",
    "workspaceRecovery",
    "workspaceArchiveUndo",
    "workspaceArchiveList",
    "archiveHeads",
    "workspaceFileEditing",
    "fileByteWrites",
    "providerUsageList",
    "agentDetach",
    "agentThinkingUpdate",
    "daemonDiagnostics",
    "daemonSelfUpdate",
    "terminalsSurviveRestart",
    "agentForkContext",
    "agentForkContextCursor",
    "providerSubagents",
    "agentBackgroundWork",
    "agentBackgroundWorkStop",
    "projectedSubagentTimeline",
    "wholeTurnTimeline",
    "providerSubagentNesting",
    "workspacePinning",
    "workspaceMarkUnread",
    "hubRelationship",
    "relayProtectedSecurity",
    "projectGithubClone",
    "workspaceGithubRepositorySearch",
    "projectCreateDirectory",
    "projectList",
    "projectSuggestions",
    "commitsList",
    "commitBaseClassification",
    "providerRemoval",
    "hopliteProvider",
    "fxProvider",
    "gooseProvider",
    "hermesProvider",
    "importSessionWorkspaceTarget",
    "importSessionSearch",
    "forgeProviders",
    "selectiveAgentTimeline",
    "timelineFreshnessCheck",
    "explicitEventSubscriptions",
    "ownedSubscriptions",
    "providerOptionControls",
    "entityMetadata",
    "diffSubscription",
    "binaryChunkingV1",
    "frameCodecs",
    "workspaceSetupObservation",
    "workspaceSortTimes",
    "canonicalSubmittedPrompts",
    "agentMessageProvenance",
    "agentMessageBatching",
    "agentActiveTurnBehaviors",
    "nonAgentMessageQueue",
    "agentMessageQueue",
    "agentTurnIdentity",
    "projectlessWorkspaces",
    "workspaceArchiveWarnings",
    "stableProjectIdentity",
    "workspaceScriptManagement",
    "projectCustomIcon",
    "unarchiveAgent",
    "providerSubagentArchive",
    "fsEntryOps",
    "fsEntryDuplicate",
    "checkoutDiscardChanges",
    "checkoutDiffAll",
    "agentProfiles",
    "agentConfigApply",
    "networkTunnel",
    "routedNetworkTunnel",
    "providerShownModels",
    "uploadedImageAttachments",
    "daemonAccounts",
    "independentHostPassword",
];

fn default_browser_host_kind() -> String {
    "browser host".to_owned()
}

/// Optional `browser_host` capability advertised inside `hello.capabilities`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAutomationHostCapability {
    /// Browser automation command names supported by this client host.
    pub supported_commands: Vec<String>,
    /// Human-oriented host classification (defaults to `"browser host"`).
    #[serde(default = "default_browser_host_kind")]
    pub host_kind: String,
    /// Optional host label shown in UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional stable instance UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Forward-compatible unknown fields preserved verbatim.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// All 34 `CLIENT_CAPS` entries plus Paseo's 2 legacy capability flags and unknown extras.
///
/// Ten capabilities that previously relied on Zod `.passthrough()` in Paseo `v0.22.4` are
/// explicitly typed here so nothing depends on untyped map lookups.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ClientCapabilities {
    /// Supports chunked terminal replay (`0x06`–`0x08`). *(Previously passthrough-only.)*
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_chunked_replay: Option<bool>,
    /// Supports `FrameTransport` (`0x31`) multi-frame chunking. *(Previously passthrough-only.)*
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_chunking_v1: Option<bool>,
    /// Advertised frame compression codecs in client preference order.
    // COMPAT(frameCodecs): added in v0.20.0, keep negotiation for codec evolvability (2027-06-05).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_codecs: Option<Vec<String>>,
    /// Accepts `hello.rejected` frames instead of bare WS close codes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hello_rejection: Option<bool>,
    /// Accepts open/evolvable `hello.rejected` reason, accepts, message, and action fields.
    // COMPAT(evolvableHelloRejection): added in v0.20.0, remove after 2027-06-03.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evolvable_hello_rejection: Option<bool>,
    /// Uses connection-owned subscription lifecycle. *(Previously passthrough-only.)*
    // COMPAT(ownedSubscriptions): added in v0.8.0, remove legacy ownership after 2027-03-09.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_subscriptions: Option<bool>,
    /// Opts into explicit event subscription registration.
    // COMPAT(explicitEventSubscriptions): added in v0.8.0, remove legacy broadcasts after 2027-03-08.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_event_subscriptions: Option<bool>,
    /// Accepts all providers including plugin-provided ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_providers: Option<bool>,
    /// Subscribes selectively to viewed agent timelines.
    // COMPAT(selectiveAgentTimeline): added in v0.1.106, remove after 2027-01-12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selective_agent_timeline: Option<bool>,
    /// Supports reasoning merge enum values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_merge_enum: Option<bool>,
    /// Supports custom agent mode icon names.
    // COMPAT(customModeIcons): added in v0.1.84, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_mode_icons: Option<bool>,
    /// Accepts reflowable soft-wrap terminal snapshot flags.
    // COMPAT(terminalReflowableSnapshot): added in v0.1.88, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_reflowable_snapshot: Option<bool>,
    /// Accepts provider-owned subagent descriptors and timelines.
    // COMPAT(providerSubagents): added in v0.1.107, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_subagents: Option<bool>,
    /// Accepts `archivedAt` on provider subagent upserts. *(Previously passthrough-only.)*
    // COMPAT(providerSubagentArchive): added in v0.23.0, remove after 2027-06-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_subagent_archive: Option<bool>,
    /// Accepts projected subagent timeline streams. *(Previously passthrough-only.)*
    // COMPAT(projectedSubagentTimeline): added after v0.8.0, remove gates after 2027-03-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_subagent_timeline: Option<bool>,
    /// Accepts incremental project update events.
    // COMPAT(projectUpdates): added in v0.1.109, remove gate after 2027-01-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_updates: Option<bool>,
    /// Accepts compact provider catalog snapshots with shared thinking sets.
    // COMPAT(compactProviderSnapshots): remove legacy snapshot encoding after 2027-02-04.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_provider_snapshots: Option<bool>,
    /// Supports hash-based provider snapshot references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_snapshot_references: Option<bool>,
    /// Supports timeline replacement invalidation events.
    // COMPAT(timelineReplacementInvalidation): added in v0.5.0, remove after 2027-02-21.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_replacement_invalidation: Option<bool>,
    /// Supports timeline rewind operations.
    // COMPAT(timelineRewindOperations): added in v0.18.0, remove after 2027-05-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_rewind_operations: Option<bool>,
    /// Accepts notification timeline items.
    // COMPAT(timelineNotifications): added in v0.7.2, remove after 2027-03-03.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_notifications: Option<bool>,
    /// Accepts plugin timeline items.
    // COMPAT(pluginTimelineItems): added in v0.8.0, remove after 2027-03-07.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_timeline_items: Option<bool>,
    /// Accepts `provider_switch` timeline items.
    // COMPAT(timelineProviderSwitches): added in v0.18.0, remove after 2027-05-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_provider_switches: Option<bool>,
    /// Supports workspace setup observation events. *(Previously passthrough-only.)*
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_setup_observation: Option<bool>,
    /// Decodes plugin RPC binary frames (`0x21`). *(Previously passthrough-only.)*
    // COMPAT(pluginBinaryPayloads): added in v0.15.0, remove after 2027-05-02.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_binary_payloads: Option<bool>,
    /// Supports blocked workspace setup state. *(Previously passthrough-only.)*
    // COMPAT(workspaceSetupBlocked): added in v0.8.0, remove after 2027-03-07.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_setup_blocked: Option<bool>,
    /// Accepts background agents in inclusive lists and subscriptions.
    // COMPAT(backgroundAgents): added in v0.15.0, remove after 2027-05-03.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_agents: Option<bool>,
    /// Advertises browser automation host support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_host: Option<BrowserAutomationHostCapability>,
    /// Distinguishes steer vs queue active-turn behaviors. *(Previously passthrough-only.)*
    // COMPAT(agentActiveTurnBehaviors): added in v0.17.2, remove after 2027-05-22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_active_turn_behaviors: Option<bool>,
    /// Accepts workspace `"waiting"` status value. *(Previously passthrough-only.)*
    // COMPAT(workspaceWaitingStatus): added in v0.21.0, remove after 2027-06-06.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_waiting_status: Option<bool>,
    /// Accepts workspaces without an associated project.
    // COMPAT(projectlessWorkspaces): added in v0.22.0, remove after 2027-06-10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectless_workspaces: Option<bool>,
    /// Handles blocked archive warnings and forced re-send.
    // COMPAT(workspaceArchiveWarnings): added in v0.22.0, remove after 2027-06-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_warnings: Option<bool>,
    /// Supports Ed25519 device challenge/proof authentication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_auth: Option<bool>,
    /// Indicates client stores the host password locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeps_host_password: Option<bool>,
    /// Legacy voice capability flag retained from `WSHelloMessageSchema`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<bool>,
    /// Legacy push notification capability flag retained from `WSHelloMessageSchema`.
    #[serde(
        default,
        rename = "pushNotifications",
        skip_serializing_if = "Option::is_none"
    )]
    pub push_notifications: Option<bool>,
    /// Forward-compatible unknown client capability keys preserved verbatim.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// All 159 `server_info.features` flags from Paseo `v0.22.4` plus unknown extras.
///
/// Includes the 5 `kebab-case` terminal keys and the 3 optional compatibility keys
/// (`internalAgents`, `internalWorkspaces`, `agentTurnIdentity`) that Paseo `v0.22.4`
/// declares in its schema without emitting by default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFeatures {
    // COMPAT(agentRequestReceipts): added in v0.8.0; remove gate after 2027-03-05.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_request_receipts: Option<bool>,
    // COMPAT(workspaceRequestReceipts): added in v0.8.0; remove gate after 2027-03-07.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_request_receipts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_lifecycle: Option<bool>,
    // COMPAT(hubAgentRpc): added in v0.8.0; remove gate after 2027-03-05.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_agent_rpc: Option<bool>,
    // COMPAT(toolPolicyEvaluation): added in v0.21.0; remove gate after 2027-06-08.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_policy_evaluation: Option<bool>,
    /// Schema-declared optional compat flag not emitted by Paseo `v0.22.4` daemon.
    // COMPAT(internalAgents): added in v0.9.0; remove gate after 2027-03-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_agents: Option<bool>,
    /// Schema-declared optional compat flag not emitted by Paseo `v0.22.4` daemon.
    // COMPAT(internalWorkspaces): added in v0.9.0; remove gate after 2027-03-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_workspaces: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_workspaces: Option<bool>,
    // COMPAT(backgroundAgents): added in v0.15.0; remove gate after 2027-05-03.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_agents: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers_snapshot: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_hosts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_multiplexing: Option<bool>,
    // COMPAT(usageSetting): added in v0.14, remove after 2027-05-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_setting: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_sources: Option<bool>,
    // COMPAT(daemonToolsConfig): added in v0.18.2, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_tools_config: Option<bool>,
    // COMPAT(providerInstallation): added in v0.17.0, remove gate after 2027-05-13.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_installation: Option<bool>,
    // COMPAT(pluginAuthentication): added in v0.21.4, remove gate after 2027-06-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_authentication: Option<bool>,
    // COMPAT(providerInstances): added in v0.23.0, remove gate after 2027-06-22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instances: Option<bool>,
    // COMPAT(providerOrder): added in v0.23.0, remove gate after 2027-06-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_order: Option<bool>,
    // COMPAT(providersSnapshotCwd): added in v0.3.2, remove gate after 2027-02-10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers_snapshot_cwd: Option<bool>,
    // COMPAT(directorySync): added in v0.3.x, remove gate after 2027-02-12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_sync: Option<bool>,
    // COMPAT(workspaceLabels): added in v0.5.0, remove after 2027-08-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_labels: Option<bool>,
    // COMPAT(archivedAgentsFilter): added in v0.21.0, remove gate after 2027-06-08.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_agents_filter: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_collection: Option<bool>,
    // COMPAT(workspaceBaseBranch): added after v0.11.2, remove gate after 2027-10-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_base_branch: Option<bool>,
    // COMPAT(checkoutWorktreeList): added after v0.16.2, remove gate after 2027-11-19.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_worktree_list: Option<bool>,
    // COMPAT(worktreeRefActions): added after v0.16.2, remove gate after 2027-11-19.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_ref_actions: Option<bool>,
    // COMPAT(workspaceSetupRun): added in v0.8.0, remove gate after 2027-09-02.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_setup_run: Option<bool>,
    // COMPAT(workspaceTerminals): added in v0.8.0, remove gate after 2027-09-05.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_terminals: Option<bool>,
    // COMPAT(checkoutForgeSetAutoMerge): added in v0.2.0-beta.1, remove after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_forge_set_auto_merge: Option<bool>,
    // COMPAT(checkoutGithubSetAutoMerge): added in v0.1.75, remove after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_github_set_auto_merge: Option<bool>,
    // COMPAT(githubCheckDetails): added in v0.1.92, remove after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_check_details: Option<bool>,
    // COMPAT(forgeCheckDetails): added in v0.2.0-beta.1, remove after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_check_details: Option<bool>,
    // COMPAT(forgeSearch): added in v0.2.0-beta.1, remove after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_search: Option<bool>,
    // COMPAT(daemonStatusRpc): added in v0.1.76, remove gate after 2026-11-18.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_status_rpc: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale: Option<bool>,
    // COMPAT(connectedClients): added in v0.19.0, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_clients: Option<bool>,
    // COMPAT(daemonConfigReload): added in v0.4.0, remove gate after 2027-02-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_config_reload: Option<bool>,
    // COMPAT(daemonPasswordManagement): added in v0.19.x, remove gate after 2027-06-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_password_management: Option<bool>,
    // COMPAT(speechSettings): added in v0.12.0, remove gate after 2027-04-18.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_settings: Option<bool>,
    // COMPAT(relayConfig): added in v0.2.6, remove gate after 2027-01-31.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_config: Option<bool>,
    // COMPAT(pushTokenRevocation): added in v0.3.2, remove gate after 2027-02-10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_token_revocation: Option<bool>,
    // COMPAT(pushNotificationPreferences): added in v0.18.0, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_notification_preferences: Option<bool>,
    // COMPAT(pushNotificationHidePreviews): added in v0.22.0, remove gate after 2027-06-18.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_notification_hide_previews: Option<bool>,
    // COMPAT(plugins): added in v0.3.0, remove gate after 2027-08-07.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<bool>,
    // COMPAT(pluginManagement): added in v0.4.0, remove gate after 2027-08-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_management: Option<bool>,
    // COMPAT(pluginRequired): added in v0.20.4, remove gate after 2027-06-09.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_required: Option<bool>,
    // COMPAT(pluginLogs): added in v0.4.0, remove gate after 2027-08-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_logs: Option<bool>,
    // COMPAT(pluginGitManagement): added in v0.7.0, remove gate after 2027-08-26.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_git_management: Option<bool>,
    // COMPAT(pluginSourceInstallation): added in v0.8.0, remove gate after 2027-03-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_source_installation: Option<bool>,
    // COMPAT(pluginSourceUpdates): added in v0.8.0, remove gate after 2027-03-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_source_updates: Option<bool>,
    // COMPAT(pluginRegistry): added in v0.16.0, remove gate after 2027-05-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_registry: Option<bool>,
    // COMPAT(pluginRegistryScorecards): added in v0.18.2, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_registry_scorecards: Option<bool>,
    // COMPAT(pluginThemes): added in v0.5.0, remove gate after 2027-08-20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_themes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_settings: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_timeline_items: Option<bool>,
    // COMPAT(pluginSubscriptions): added in v0.15.0, remove gate after 2027-05-02.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_subscriptions: Option<bool>,
    // COMPAT(pluginNotifications): added in v0.18.0, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_notifications: Option<bool>,
    // COMPAT(tunnelProviders): added in v0.18.0, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_providers: Option<bool>,
    // COMPAT(mcpServer): added in v0.21.4, remove gate after 2027-06-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server: Option<bool>,
    // COMPAT(mcpServerOAuth): added in v0.21.4, remove gate after 2027-06-14.
    #[serde(
        default,
        rename = "mcpServerOAuth",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcp_server_oauth: Option<bool>,
    // COMPAT(workspaceScriptTunnels): added in v0.19.0, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_script_tunnels: Option<bool>,
    // COMPAT(usageReportUpdates): added in v0.18.2, remove gate after 2027-05-27.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_report_updates: Option<bool>,
    // COMPAT(skillManagement): added in v0.4.0, remove gate after 2027-08-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_management: Option<bool>,
    // COMPAT(idleRuntimeCleanupSetting): added in v0.13.0, remove gate after 2027-04-26.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_runtime_cleanup_setting: Option<bool>,
    // COMPAT(restartRecovery): added in v0.14.0, remove gate after 2027-04-28.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_on_startup_setting: Option<bool>,
    // COMPAT(metadataGenerationInstructions): added in v0.18.0, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_generation_instructions: Option<bool>,
    // COMPAT(terminalRestoreModes): added in v0.1.81, remove gate after 2026-11-23.
    #[serde(
        default,
        rename = "terminal-restore-modes",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_restore_modes: Option<bool>,
    // COMPAT(terminalInputModeReplay): added in v0.2.6, remove gate after 2027-02-02.
    #[serde(
        default,
        rename = "terminal-input-mode-replay",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_input_mode_replay: Option<bool>,
    // COMPAT(terminalSizeOwnership): added in v0.2.6, remove gate after 2027-02-02.
    #[serde(
        default,
        rename = "terminal-size-ownership",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_size_ownership: Option<bool>,
    // COMPAT(terminalPaletteOwnership): added in v0.18.0, remove gate after 2027-06-01.
    #[serde(
        default,
        rename = "terminal-palette-ownership",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_palette_ownership: Option<bool>,
    // COMPAT(discoveryQuery): added in v0.20.x, remove gate after 2027-06-06.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_query: Option<bool>,
    // COMPAT(terminalGraphemeWidths): added in v0.15.0, remove gate after 2027-05-01.
    #[serde(
        default,
        rename = "terminal-grapheme-widths",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_grapheme_widths: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewind: Option<bool>,
    // COMPAT(timelineRewindOperations): added in v0.18.0, remove gate after 2027-05-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_rewind_operations: Option<bool>,
    // COMPAT(providerSwitching): added in v0.18.0, remove gate after 2027-05-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_switching: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_timeline_prompt_index: Option<bool>,
    // COMPAT(agentHistorySearch): added in v0.3.0, remove gate after 2027-02-07.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_history_search: Option<bool>,
    // COMPAT(checkoutRefresh): added in v0.1.86, remove gate after 2026-11-29.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_refresh: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_multiplicity: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_remove: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_add: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_restore: Option<bool>,
    // COMPAT(workspaceRecovery): added in v0.1.105, remove after 2027-01-11.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_recovery: Option<bool>,
    // COMPAT(workspaceArchiveUndo): added in v0.15.3, remove gate after 2027-05-06.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_undo: Option<bool>,
    // COMPAT(workspaceArchiveList): added in v0.21.0, remove gate after 2027-06-07.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_list: Option<bool>,
    // COMPAT(archiveHeads): added in v0.21.3, remove gate after 2027-06-13.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_heads: Option<bool>,
    // COMPAT(workspaceFileEditing): added in v0.2.0, remove after 2027-01-18.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_file_editing: Option<bool>,
    // COMPAT(fileByteWrites): added in v0.13.0, remove gate after 2027-04-20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_byte_writes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_usage_list: Option<bool>,
    // COMPAT(agentDetach): added in v0.1.98, remove gate after 2026-12-19.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_detach: Option<bool>,
    // COMPAT(agentThinkingUpdate): added in v0.2.4, remove gate after 2027-01-28.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_thinking_update: Option<bool>,
    // COMPAT(daemonDiagnostics): added in v0.1.100, remove gate after 2026-12-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_diagnostics: Option<bool>,
    // COMPAT(daemonSelfUpdate): added in v0.1.93, remove gate after 2026-12-13.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_self_update: Option<bool>,
    // COMPAT(terminalsSurviveRestart): added in v0.12.0, remove gate after 2027-04-21.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals_survive_restart: Option<bool>,
    // COMPAT(agentForkContext): added in v0.1.102, remove gate after 2026-12-28.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_fork_context: Option<bool>,
    // COMPAT(agentForkContextCursor): added in v0.1.108, remove gate after 2027-01-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_fork_context_cursor: Option<bool>,
    // COMPAT(providerSubagents): added in v0.1.107, remove gate after 2027-01-12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_subagents: Option<bool>,
    // COMPAT(agentBackgroundWork): added after v0.11.0-beta.5, remove gate after 2027-04-06.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_background_work: Option<bool>,
    // COMPAT(agentBackgroundWorkStop): added after v0.15.0, remove after 2027-05-03.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_background_work_stop: Option<bool>,
    // COMPAT(projectedSubagentTimeline): added after v0.8.0, remove gates after 2027-03-14.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_subagent_timeline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_turn_timeline: Option<bool>,
    // COMPAT(providerSubagentNesting): added in v0.7, remove gate after 2027-03-04.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_subagent_nesting: Option<bool>,
    // COMPAT(workspacePinning): added in v0.1.107, remove gate after 2027-01-12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_pinning: Option<bool>,
    // COMPAT(workspaceMarkUnread): added in v0.5.0, remove after 2027-08-20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_mark_unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_relationship: Option<bool>,
    // COMPAT(relayProtectedSecurity): added in v0.13.0, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_protected_security: Option<bool>,
    // COMPAT(projectGithubClone): added in v0.1.108, remove gate after 2027-01-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_github_clone: Option<bool>,
    // COMPAT(workspaceGithubRepositorySearch): added in v0.1.108, remove gate after 2027-01-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_github_repository_search: Option<bool>,
    // COMPAT(projectCreateDirectory): added in v0.1.108, remove gate after 2027-01-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_create_directory: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_list: Option<bool>,
    // COMPAT(projectSuggestions): added in v0.14.1, remove gate after 2027-05-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_suggestions: Option<bool>,
    // COMPAT(commitsList): added in v0.1.110, remove gate after 2027-01-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits_list: Option<bool>,
    // COMPAT(commitBaseClassification): added in v0.2.0, remove gate after 2027-01-23.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_base_classification: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_removal: Option<bool>,
    // COMPAT(hopliteProvider): added after v0.11.2, remove after 2027-04-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hoplite_provider: Option<bool>,
    // COMPAT(fxProvider): added after v0.15.3, remove after 2027-05-09.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_provider: Option<bool>,
    // COMPAT(gooseProvider): added in v0.17.0, remove after 2027-05-20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goose_provider: Option<bool>,
    // COMPAT(hermesProvider): added in v0.17.4, remove after 2027-05-23.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hermes_provider: Option<bool>,
    // COMPAT(importSessionWorkspaceTarget): added in v0.1.110, remove gate after 2027-01-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_session_workspace_target: Option<bool>,
    // COMPAT(importSessionSearch): added in v0.8.0, remove gate after 2027-03-02.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_session_search: Option<bool>,
    // COMPAT(forgeProviders): added in v0.2.0-beta.1, remove gate after 2027-01-17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_providers: Option<bool>,
    // COMPAT(selectiveAgentTimeline): added in v0.1.106, remove after 2027-01-12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selective_agent_timeline: Option<bool>,
    // COMPAT(timelineFreshnessCheck): added after v0.15.3, remove after 2027-05-09.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_freshness_check: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_event_subscriptions: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_subscriptions: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_option_controls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_metadata: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_subscription: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_chunking_v1: Option<bool>,
    // COMPAT(frameCodecs): added in v0.20.0, keep optional while older daemons omit frame codecs, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_codecs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_setup_observation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_sort_times: Option<bool>,
    // COMPAT(canonicalSubmittedPrompts): added in v0.2.6, remove gate after 2027-01-30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_submitted_prompts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_message_provenance: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_message_batching: Option<bool>,
    // COMPAT(agentActiveTurnBehaviors): added in v0.17.2, remove gate after 2027-05-22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_active_turn_behaviors: Option<bool>,
    // COMPAT(nonAgentMessageQueue): added in v0.18.2, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_agent_message_queue: Option<bool>,
    // COMPAT(agentMessageQueue): added in v0.18.2, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_message_queue: Option<bool>,
    /// Schema-declared optional compat flag not emitted by Paseo `v0.22.4` daemon.
    // COMPAT(agentTurnIdentity): accept pre-release v0.2.6 observers through 2027-01-31.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_turn_identity: Option<bool>,
    // COMPAT(projectlessWorkspaces): added in v0.22.0, remove gate after 2027-06-10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectless_workspaces: Option<bool>,
    // COMPAT(workspaceArchiveWarnings): added in v0.22.0, remove gate after 2027-06-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_archive_warnings: Option<bool>,
    // COMPAT(stableProjectIdentity): added in v0.1.109, remove gate after 2027-01-15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_project_identity: Option<bool>,
    // COMPAT(workspaceScriptManagement): added in v0.1.105, remove gate after 2027-01-10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_script_management: Option<bool>,
    // COMPAT(projectCustomIcon): added in v0.2.0, remove after 2027-01-20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_custom_icon: Option<bool>,
    // COMPAT(unarchiveAgent): added in v0.23.0, remove gate after 2027-06-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unarchive_agent: Option<bool>,
    // COMPAT(providerSubagentArchive): added in v0.23.0, remove gate after 2027-06-16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_subagent_archive: Option<bool>,
    // COMPAT(fsEntryOps): added in v0.3.0, remove gate after 2027-02-08.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_entry_ops: Option<bool>,
    // COMPAT(fsEntryDuplicate): added in v0.3.0, remove gate after 2027-02-09.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_entry_duplicate: Option<bool>,
    // COMPAT(checkoutDiscardChanges): added in v0.3.0, remove gate after 2027-02-08.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_discard_changes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_diff_all: Option<bool>,
    // COMPAT(agentProfiles): added in v0.3.2, remove gate after 2027-02-11.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profiles: Option<bool>,
    // COMPAT(agentConfigApply): added in v0.3.2, remove gate after 2027-02-11.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_config_apply: Option<bool>,
    // COMPAT(networkTunnel): added in v0.17.6, remove gate after 2027-05-26.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_tunnel: Option<bool>,
    // COMPAT(routedNetworkTunnel): added in v0.18.3, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routed_network_tunnel: Option<bool>,
    // COMPAT(providerShownModels): added in v0.18.1, remove gate after 2027-05-28.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_shown_models: Option<bool>,
    // COMPAT(uploadedImageAttachments): added in v0.18.2, remove gate after 2027-06-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploaded_image_attachments: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_accounts: Option<bool>,
    // COMPAT(independentHostPassword): added in v0.23.0, remove gate after 2027-06-25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub independent_host_password: Option<bool>,
    /// Whether the host supports `lyrel.workflow.*` durable workflow RPCs (ADR-0001).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflows: Option<bool>,
    /// Forward-compatible unknown server feature keys preserved verbatim.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Voice and dictation runtime capabilities advertised inside `server_info.capabilities.voice`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCapabilities {
    /// Whether dictation streaming is available on this daemon.
    pub dictation: bool,
    /// Whether realtime voice mode is available on this daemon.
    pub voice: bool,
}

/// Top-level `server_info.capabilities` object advertised during handshake.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    /// Optional voice and dictation availability flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceCapabilities>,
    /// Forward-compatible unknown server capability keys preserved verbatim.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Physical source socket identifier bound to a negotiated session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceSocketId(pub u64);

/// Whether a negotiated capability set applies directly to the socket or to a routed remote host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RouteScope {
    /// Direct session on the physical socket.
    Direct,
    /// Remote **Connected host** forwarded over `host-route` (`0x30`) on the physical socket.
    HostRoute {
        /// Route ID identifying the forwarded remote host channel.
        route_id: String,
    },
}

/// Locality of the session transport, governing default compression behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportLocality {
    /// Local loopback/IPC transport; compression is skipped unless explicitly overridden.
    Local,
    /// Remote transport (direct TCP, SSH, relay, or routed remote host).
    Remote,
}

/// Negotiated `hello.rejected` response behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HelloRejectionMode {
    /// Client accepts open `reason`, `accepts`, `message`, and `action`.
    Evolvable,
    /// Client accepts legacy `hello.rejected` frames only.
    Legacy,
    /// Client receives bare WebSocket close codes only.
    CloseOnly,
}

/// Negotiated subscription ownership model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubscriptionOwnership {
    /// Connection-owned explicit subscriptions.
    Modern,
    /// Legacy broadcast subscription behavior.
    Legacy,
}

/// Negotiated terminal replay strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalReplayMode {
    /// Chunked replay frames (`0x06`–`0x08`).
    Chunked,
    /// Mode-aware restore snapshot (`terminal-restore-modes`).
    Restore,
    /// Neither chunked replay nor mode restore is available.
    Unsupported,
}

/// Error returned when attempting to renegotiate an already-bound socket capability set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegotiationError {
    /// Capabilities were already negotiated and locked for this physical socket.
    AlreadyNegotiated {
        /// The physical socket whose capabilities are locked.
        socket_id: SourceSocketId,
    },
}

impl fmt::Display for NegotiationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyNegotiated { socket_id } => {
                write!(
                    f,
                    "session capabilities already negotiated for socket {}",
                    socket_id.0
                )
            }
        }
    }
}

impl std::error::Error for NegotiationError {}

/// Immutable, source-socket-bound capability negotiation result.
///
/// All fields are private and exposed only through read-only accessors so a negotiated
/// session cannot mutate or renegotiate semantics mid-connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedSessionCaps {
    socket_id: SourceSocketId,
    route_scope: RouteScope,
    locality: TransportLocality,
    frame_codec: Option<String>,
    binary_chunking_v1: bool,
    hello_rejection_mode: HelloRejectionMode,
    subscription_ownership: SubscriptionOwnership,
    terminal_replay_mode: TerminalReplayMode,
}

impl NegotiatedSessionCaps {
    /// Computes an immutable capability negotiation snapshot for a physical socket.
    ///
    /// When `locality` is [`TransportLocality::Local`] and `explicit_compression_override`
    /// is not `Some(true)`, `frame_codec` resolves to `None`. Codec selection otherwise picks
    /// the first server-advertised codec ID supported by both the client and `supported_codecs`.
    pub fn negotiate(
        socket_id: SourceSocketId,
        locality: TransportLocality,
        client_caps: &ClientCapabilities,
        server_features: &ServerFeatures,
        supported_codecs: &[&str],
        explicit_compression_override: Option<bool>,
    ) -> Self {
        Self::negotiate_scoped(
            socket_id,
            RouteScope::Direct,
            locality,
            client_caps,
            server_features,
            supported_codecs,
            explicit_compression_override,
        )
    }

    /// Independently negotiates capabilities for a remote **Connected host** forwarded
    /// over `host-route` (`0x30`) on `self.socket_id()`.
    ///
    /// Even if the outer carrier socket is [`TransportLocality::Local`] with compression
    /// disabled, the routed remote host negotiates with [`TransportLocality::Remote`].
    pub fn negotiate_routed_host(
        &self,
        route_id: String,
        remote_client_caps: &ClientCapabilities,
        remote_server_features: &ServerFeatures,
        supported_codecs: &[&str],
        explicit_compression_override: Option<bool>,
    ) -> Self {
        Self::negotiate_scoped(
            self.socket_id,
            RouteScope::HostRoute { route_id },
            TransportLocality::Remote,
            remote_client_caps,
            remote_server_features,
            supported_codecs,
            explicit_compression_override,
        )
    }

    fn negotiate_scoped(
        socket_id: SourceSocketId,
        route_scope: RouteScope,
        locality: TransportLocality,
        client_caps: &ClientCapabilities,
        server_features: &ServerFeatures,
        supported_codecs: &[&str],
        explicit_compression_override: Option<bool>,
    ) -> Self {
        let compression_allowed = match explicit_compression_override {
            Some(explicit) => explicit,
            None => matches!(locality, TransportLocality::Remote),
        };

        let frame_codec = if compression_allowed {
            select_frame_codec(
                server_features.frame_codecs.as_deref(),
                client_caps.frame_codecs.as_deref(),
                supported_codecs,
            )
            .map(ToOwned::to_owned)
        } else {
            None
        };

        let binary_chunking_v1 = client_caps.binary_chunking_v1 == Some(true)
            && server_features.binary_chunking_v1 == Some(true);

        let hello_rejection_mode = if client_caps.evolvable_hello_rejection == Some(true) {
            HelloRejectionMode::Evolvable
        } else if client_caps.hello_rejection == Some(true) {
            HelloRejectionMode::Legacy
        } else {
            HelloRejectionMode::CloseOnly
        };

        let subscription_ownership = if client_caps.owned_subscriptions == Some(true)
            && server_features.owned_subscriptions == Some(true)
        {
            SubscriptionOwnership::Modern
        } else {
            SubscriptionOwnership::Legacy
        };

        let terminal_replay_mode = if client_caps.terminal_chunked_replay == Some(true) {
            TerminalReplayMode::Chunked
        } else if server_features.terminal_restore_modes == Some(true) {
            TerminalReplayMode::Restore
        } else {
            TerminalReplayMode::Unsupported
        };

        Self {
            socket_id,
            route_scope,
            locality,
            frame_codec,
            binary_chunking_v1,
            hello_rejection_mode,
            subscription_ownership,
            terminal_replay_mode,
        }
    }

    /// Physical source socket bound to this capability snapshot.
    pub const fn socket_id(&self) -> SourceSocketId {
        self.socket_id
    }

    /// Scope distinguishing direct connections from `host-route` remote hosts.
    pub const fn route_scope(&self) -> &RouteScope {
        &self.route_scope
    }

    /// Effective transport locality used during negotiation.
    pub const fn locality(&self) -> TransportLocality {
        self.locality
    }

    /// Selected frame compression codec ID, if enabled.
    pub fn frame_codec(&self) -> Option<&str> {
        self.frame_codec.as_deref()
    }

    /// Whether `FrameTransport` (`0x31`) multi-frame chunking is enabled.
    pub const fn binary_chunking_v1(&self) -> bool {
        self.binary_chunking_v1
    }

    /// Negotiated `hello.rejected` response format.
    pub const fn hello_rejection_mode(&self) -> HelloRejectionMode {
        self.hello_rejection_mode
    }

    /// Negotiated subscription ownership model.
    pub const fn subscription_ownership(&self) -> SubscriptionOwnership {
        self.subscription_ownership
    }

    /// Negotiated terminal replay mode.
    pub const fn terminal_replay_mode(&self) -> TerminalReplayMode {
        self.terminal_replay_mode
    }
}

/// Write-once binding enforcing that a socket's capabilities cannot be renegotiated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionCapsBinding(Option<NegotiatedSessionCaps>);

impl SessionCapsBinding {
    /// Creates an unbound slot prior to handshake completion.
    pub const fn new() -> Self {
        Self(None)
    }

    /// Binds negotiated capabilities once; subsequent attempts return [`NegotiationError::AlreadyNegotiated`].
    pub fn bind_once(&mut self, caps: NegotiatedSessionCaps) -> Result<(), NegotiationError> {
        if let Some(existing) = &self.0 {
            return Err(NegotiationError::AlreadyNegotiated {
                socket_id: existing.socket_id(),
            });
        }
        self.0 = Some(caps);
        Ok(())
    }

    /// Returns the bound immutable capabilities, if negotiated.
    pub const fn get(&self) -> Option<&NegotiatedSessionCaps> {
        self.0.as_ref()
    }
}

fn select_frame_codec<'a>(
    server_codecs: Option<&'a [String]>,
    client_codecs: Option<&[String]>,
    supported_codecs: &[&str],
) -> Option<&'a str> {
    let server = server_codecs?;
    let client = client_codecs?;
    for id in server {
        let id_str = id.as_str();
        if client.iter().any(|c| c == id_str) && supported_codecs.contains(&id_str) {
            return Some(id_str);
        }
    }
    None
}
