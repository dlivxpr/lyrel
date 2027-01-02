//! Single #[class] pub struct HostApi thin facade delegating to domain submodules.
//!
//! NSH requires exactly one #[class] impl HostApi block per exported class; every method
//! forwards in one line to a plain impl HostApi helper inside its owning domain submodule.

mod access_hosts;
mod agents;
mod browser_automation;
mod git_forge;
mod mcp_usage_daemon;
mod plugins_auth;
mod projects_workspaces;
mod providers;
mod speech_voice;
mod terminals_fs;

use nsh_core::prelude::*;
use serde_json::Value;

use crate::diff_assembler::{DiffSnapshotDto, DiffStreamEventDto};
use crate::dto::access_pairing::{
    AccessAccountDto, AccessAccountRevokeResultDto, AccessAccountUpdateInputDto,
    AccessAccountsListResultDto, AccessCredentialRevokeResultDto, AccessInvitationCreateInputDto,
    AccessInvitationCreateResultDto, AccessInvitationListResultDto,
    AccessInvitationRevokeResultDto, AccessPolicySetInputDto, AccessPolicySetResultDto,
    AccessSessionEvictInputDto, AccessSessionEvictResultDto, AccessSessionScopeInputDto,
    AccessSessionSetScopeResultDto, AccessStatusDto, RelayConfigInputDto, RelayStatusDto,
};
use crate::dto::automation::{
    ScheduleActionResultDto, ScheduleCreateInputDto, ScheduleListResultDto, ScheduleLogsResultDto,
    ScheduleUpdateInputDto, ScriptActionResultDto, ScriptOutputDto, ScriptOutputUpdateDto,
    ScriptStatusEntryDto, ScriptStatusUpdateDto, ScriptTunnelResultDto, WorkflowDefinitionDto,
    WorkflowGateResolveInputDto, WorkflowGateResolveResultDto, WorkflowRunSummaryDto,
    WorkflowTriggerInputDto, WorkflowTriggerResultDto,
};
use crate::dto::browser::{
    BrowserAutomationEventDto, BrowserHostRegistrationDto, BrowserProfileDto, BrowserProxyStatusDto,
};
use crate::dto::fs_transfer::{
    DirectorySubscribeResultDto, FileDownloadTokenDto, FileUploadResultDto, FsFileReadResultDto,
    FsFileSubscribeResultDto, FsFileWriteInputDto, FsFileWriteResultDto, FsListResultDto,
    LocalFileReadDto,
};
use crate::dto::git_forge::{
    CreateWorktreeFromForgeInputDto, DiffSubscribeInputDto, DiffSubscribeResultDto,
    ForgeDefinitionDto,
};
use crate::dto::hosts_hub::{
    ConnectedHostAddInputDto, ConnectedHostDirectoryDto, ConnectedHostRemoveResultDto,
    ConnectedHostSummaryDto, ConnectedHostUpdateInputDto, HubConnectInputDto,
    HubDisconnectResultDto, HubPermissionsUpdateInputDto, HubStatusDto, NetworkTunnelTicketDto,
    ProjectTriggersValidationDto,
};
use crate::dto::mcp_tunnels::{
    McpServerAccessSnapshotDto, McpServerApprovalCodeCreateResultDto,
    McpServerApprovalDecideInputDto, McpServerApprovalDecideResultDto, McpServerConfigureInputDto,
    McpServerCredentialRevokeResultDto, McpServerStatusDto, McpServerTokenCreateInputDto,
    McpServerTokenCreateResultDto, TunnelExposureDto, TunnelProviderInfoDto,
};
use crate::dto::plugins_auth::{
    AuthenticationAttemptUpdateDto, AuthenticationCancelResultDto,
    AuthenticationDisconnectResultDto, AuthenticationInputDto, AuthenticationInputResultDto,
    AuthenticationListSourcesResultDto, AuthenticationObserveAttemptResultDto,
    AuthenticationSourceDto, AuthenticationSourcesUpdateDto, AuthenticationStartInputDto,
    AuthenticationStartResultDto, PluginActionResultDto, PluginCatalogGetResultDto,
    PluginDirectoryInspectResultDto, PluginDirectoryInstallInputDto, PluginListResultDto,
    PluginLogsGetResultDto, PluginNotificationDto, PluginRegistryGetResultDto,
    PluginRegistryListResultDto, PluginRemoveResultDto, PluginRpcClosedDto, PluginRpcEventDto,
    PluginRpcInvokeInputDto, PluginRpcInvokeResultDto, PluginRpcSubscribeResultDto,
    PluginSetRequiredResultDto, PluginSourceInstallInputDto, PluginSourceStatusResultDto,
    PluginSourceUpdateApplyInputDto, PluginSourceUpdateApplyResultDto,
    PluginSourceUpdatePreviewInputDto, PluginSourceUpdatePreviewResultDto, PluginSummaryDto,
};
use crate::dto::projects_workspaces::{
    ArchiveInspectEntryDto, ArchiveWorkspaceResultDto, ArchivedWorkspaceSummaryDto,
    AttachWorktreeWorkspaceInputDto, BranchSuggestionsDto, CreateWorktreeWorkspaceInputDto,
    DiscoveredWorktreeDto, ProjectConfigReadResultDto, ProjectConfigRevisionDto,
    ProjectConfigWriteResultDto, RecoveryInspectResultDto, ValidateBranchDto,
};
use crate::dto::providers::{
    ApplyAgentConfigInputDto, AvailableProviderDto, CreateProviderInstanceInputDto,
    ProviderDiagnosticDto, ProviderInstallationInfoDto, ProviderInstanceDto,
    ProviderPreferencesDto, ProviderUpdateCheckResultDto, ProviderUpdateOutcomeDto,
    SetProviderPreferencesInputDto, SwitchAgentProviderInputDto, UpdateProviderInstanceInputDto,
};
use crate::dto::speech_voice::{
    DictationStartInputDto, DictationStateDto, LocalSpeechModelActionResultDto,
    LocalSpeechModelsListResultDto, SpeechConfigDto, SpeechConfigPatchInputDto,
    VoiceCapabilitiesDto, VoiceModeResultDto, VoiceSessionStateDto, VoiceSpeechEventDto,
};
use crate::dto::usage_daemon::{
    DaemonClientsListResultDto, DaemonPasswordSetResultDto, DaemonStatusDto, DaemonUsageSettingDto,
    HostServerFeaturesDto, RestartServerResultDto, TailscaleSetResultDto, UsageListReportsInputDto,
    UsageListReportsResultDto,
};
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::host_registry::core;
use crate::terminal_bridge::{
    CreateTerminalInputDto, TerminalActivityDto, TerminalCommandOutputDto, TerminalInfoDto,
    TerminalProfileDto, TerminalResizeIntentKind, TerminalStreamEventDto,
    TerminalSubscribeResultDto,
};
use crate::timeline_reducer::{PaneFindResultDto, TimelineBatchDto};
use crate::workflow_validator::WorkflowYamlValidationDto;

/// Pure LyrelApi capability handle bound to one host (NO connection lifecycle methods!).
#[class]
pub struct HostApi {
    pub(crate) host_id: String,
}

impl HostApi {
    pub(crate) fn new(host_id: String) -> Self {
        Self { host_id }
    }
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

    /// Returns the negotiated server feature flags learned on admission.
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
        self.subscribe_directory_impl(scope, listener)
    }

    /// Subscribes to Rust-coalesced (`16–32ms`) timeline updates for `agent_id`.
    /// Registers an `owned_subscription` so reconnect automatically restores it.
    pub fn subscribe_timeline_reduced(
        &self,
        agent_id: String,
        coalesce_window_ms: Option<u64>,
        #[args(batch)] listener: Callback<TimelineBatchDto>,
    ) -> Result<Stop, String> {
        self.subscribe_timeline_reduced_impl(agent_id, coalesce_window_ms, listener)
    }

    /// Merges a fetched timeline page (`"replace"`, `"prepend"`, or `"resync"`) through
    /// the single Rust-owned `TimelineReducer` for `agent_id`.
    pub fn apply_timeline_page(
        &self,
        agent_id: String,
        page: Value,
        mode: String,
    ) -> Result<TimelineBatchDto, String> {
        self.apply_timeline_page_impl(agent_id, page, mode)
    }

    /// Creates a new agent session on this host.
    pub async fn create_agent(this: Instance<Self>, config: Value) -> Result<Value, String> {
        Self::create_agent_impl(this, config).await
    }

    /// Lists agent sessions on this host.
    pub async fn list_agents(
        this: Instance<Self>,
        include_background: Option<bool>,
        include_internal: Option<bool>,
    ) -> Result<Value, String> {
        Self::list_agents_impl(this, include_background, include_internal).await
    }

    /// Fetches a paginated timeline page for `agent_id` (`tail`, `before`, or `after`).
    pub async fn fetch_timeline(
        this: Instance<Self>,
        agent_id: String,
        options: Option<Value>,
    ) -> Result<Value, String> {
        Self::fetch_timeline_impl(this, agent_id, options).await
    }

    /// Lists registered projects (offline-first cache fallback when disconnected).
    pub async fn list_projects(this: Instance<Self>) -> Result<Value, String> {
        Self::list_projects_impl(this).await
    }

    /// Registers a local directory as a Project.
    pub async fn add_project(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::add_project_impl(this, cwd).await
    }

    /// Renames a Project.
    pub async fn rename_project(
        this: Instance<Self>,
        project_id: String,
        custom_name: Option<String>,
    ) -> Result<Value, String> {
        Self::rename_project_impl(this, project_id, custom_name).await
    }

    /// Removes a Project from the daemon registry.
    pub async fn remove_project(this: Instance<Self>, project_id: String) -> Result<Value, String> {
        Self::remove_project_impl(this, project_id).await
    }

    /// Lists workspaces (offline-first cache fallback when disconnected).
    pub async fn list_workspaces(
        this: Instance<Self>,
        include_background: Option<bool>,
    ) -> Result<Value, String> {
        Self::list_workspaces_impl(this, include_background).await
    }

    /// Creates a pure-directory workspace (non-idempotent without `idempotencyKey` -> never auto-replayed!).
    pub async fn create_directory_workspace(
        this: Instance<Self>,
        cwd: String,
        project_id: Option<String>,
        title: Option<String>,
        idempotency_key: Option<String>,
    ) -> Result<Value, String> {
        Self::create_directory_workspace_impl(this, cwd, project_id, title, idempotency_key).await
    }

    /// Lists Git branch suggestions for a repository (`branch_suggestions_request`).
    pub async fn list_branch_suggestions(
        this: Instance<Self>,
        cwd: String,
        query: Option<String>,
    ) -> Result<BranchSuggestionsDto, String> {
        Self::list_branch_suggestions_impl(this, cwd, query).await
    }

    /// Validates a Git branch name against the target repository (`validate_branch_request`).
    pub async fn validate_branch(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<ValidateBranchDto, String> {
        Self::validate_branch_impl(this, cwd, branch).await
    }

    /// Discovers existing Git worktrees for a repository (`checkout.worktrees.list.request`).
    pub async fn list_worktrees(
        this: Instance<Self>,
        cwd: String,
    ) -> Result<Vec<DiscoveredWorktreeDto>, String> {
        Self::list_worktrees_impl(this, cwd).await
    }

    /// Creates a new managed **Worktree** workspace (`BranchOff` or `CheckOut`).
    pub async fn create_worktree_workspace(
        this: Instance<Self>,
        input: CreateWorktreeWorkspaceInputDto,
    ) -> Result<Value, String> {
        Self::create_worktree_workspace_impl(this, input).await
    }

    /// Attaches an **Existing worktree** as a workspace (external worktrees are never removed).
    pub async fn attach_existing_worktree(
        this: Instance<Self>,
        input: AttachWorktreeWorkspaceInputDto,
    ) -> Result<Value, String> {
        Self::attach_existing_worktree_impl(this, input).await
    }

    /// Inspects safe-archive consequences for one or more workspaces.
    pub async fn inspect_archive(
        this: Instance<Self>,
        workspace_ids: Vec<String>,
    ) -> Result<Vec<ArchiveInspectEntryDto>, String> {
        Self::inspect_archive_impl(this, workspace_ids).await
    }

    /// Archives a workspace safely (pass `force: true` only after explicit user confirmation).
    pub async fn archive_workspace(
        this: Instance<Self>,
        workspace_id: String,
        force: Option<bool>,
    ) -> Result<ArchiveWorkspaceResultDto, String> {
        Self::archive_workspace_impl(this, workspace_id, force).await
    }

    /// Lists archived workspaces for Undo and Recovery flows (`workspace.archive.list.request`).
    pub async fn list_archived_workspaces(
        this: Instance<Self>,
        limit: Option<u32>,
        include_background: Option<bool>,
    ) -> Result<Vec<ArchivedWorkspaceSummaryDto>, String> {
        Self::list_archived_workspaces_impl(this, limit, include_background).await
    }

    /// Unarchives a previously archived workspace (`workspace.archive.undo.request`).
    pub async fn unarchive_workspace(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Value, String> {
        Self::unarchive_workspace_impl(this, workspace_id).await
    }

    /// Inspects whether an archived workspace can be recovered (`refs/lyrel/kept-commits/`).
    pub async fn inspect_workspace_recovery(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<RecoveryInspectResultDto, String> {
        Self::inspect_workspace_recovery_impl(this, workspace_id).await
    }

    /// Restores an archived workspace using its preserved directory or kept-commit ref.
    pub async fn restore_workspace_recovery(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Value, String> {
        Self::restore_workspace_recovery_impl(this, workspace_id).await
    }

    /// Marks a workspace as unread (`workspace.mark_unread.request`).
    pub async fn mark_workspace_unread(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<bool, String> {
        Self::mark_workspace_unread_impl(this, workspace_id).await
    }

    /// Clears a workspace's unread / attention state (`workspace.clear_attention.request`).
    pub async fn clear_workspace_attention(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<bool, String> {
        Self::clear_workspace_attention_impl(this, workspace_id).await
    }

    /// Reads `lyrel.json` (fallback `paseo.json`) and its optimistic-concurrency revision.
    pub async fn read_project_config(
        this: Instance<Self>,
        repo_root: String,
    ) -> Result<ProjectConfigReadResultDto, String> {
        Self::read_project_config_impl(this, repo_root).await
    }

    /// Writes `lyrel.json` (or active `paseo.json`) using `expected_revision` optimistic locking.
    /// Surfaces `stale_project_config` conflicts via `staleConflict` and `currentRevision`.
    pub async fn write_project_config(
        this: Instance<Self>,
        repo_root: String,
        config_json: String,
        expected_revision: Option<ProjectConfigRevisionDto>,
    ) -> Result<ProjectConfigWriteResultDto, String> {
        Self::write_project_config_impl(this, repo_root, config_json, expected_revision).await
    }

    /// Lists all registered **Providers** and **Provider instances** with availability status.
    pub async fn list_available_providers(
        this: Instance<Self>,
    ) -> Result<Vec<AvailableProviderDto>, String> {
        Self::list_available_providers_impl(this).await
    }

    /// Fetches cached or `stat`-validated provider catalog snapshot (`get_providers_snapshot_request`).
    pub async fn get_providers_snapshot(
        this: Instance<Self>,
        cwd: Option<String>,
        if_none_match: Option<String>,
        known_hashes: Option<Vec<String>>,
    ) -> Result<Value, String> {
        Self::get_providers_snapshot_impl(this, cwd, if_none_match, known_hashes).await
    }

    /// Forces a manual refresh of provider catalog snapshots (`refresh_providers_snapshot_request`).
    pub async fn refresh_providers_snapshot(
        this: Instance<Self>,
        cwd: Option<String>,
        providers: Option<Vec<String>>,
    ) -> Result<Value, String> {
        Self::refresh_providers_snapshot_impl(this, cwd, providers).await
    }

    /// Lists configured **Provider instances** (`lyrel.provider_instance.list.request`).
    pub async fn list_provider_instances(
        this: Instance<Self>,
    ) -> Result<Vec<ProviderInstanceDto>, String> {
        Self::list_provider_instances_impl(this).await
    }

    /// Retrieves one **Provider instance** (`lyrel.provider_instance.get.request`).
    pub async fn get_provider_instance(
        this: Instance<Self>,
        instance_id: String,
    ) -> Result<ProviderInstanceDto, String> {
        Self::get_provider_instance_impl(this, instance_id).await
    }

    /// Creates a **Provider instance** extending a base provider (or `"acp"` for custom commands).
    pub async fn create_provider_instance(
        this: Instance<Self>,
        input: CreateProviderInstanceInputDto,
    ) -> Result<ProviderInstanceDto, String> {
        Self::create_provider_instance_impl(this, input).await
    }

    /// Updates an existing **Provider instance** (`lyrel.provider_instance.update.request`).
    pub async fn update_provider_instance(
        this: Instance<Self>,
        instance_id: String,
        patch: UpdateProviderInstanceInputDto,
    ) -> Result<ProviderInstanceDto, String> {
        Self::update_provider_instance_impl(this, instance_id, patch).await
    }

    /// Deletes a **Provider instance** (`lyrel.provider_instance.delete.request`).
    pub async fn delete_provider_instance(
        this: Instance<Self>,
        instance_id: String,
    ) -> Result<bool, String> {
        Self::delete_provider_instance_impl(this, instance_id).await
    }

    /// Inspects CLI installation status (`provider.installation.inspect.request`).
    pub async fn inspect_provider_installation(
        this: Instance<Self>,
        provider: String,
        refresh: Option<bool>,
    ) -> Result<ProviderInstallationInfoDto, String> {
        Self::inspect_provider_installation_impl(this, provider, refresh).await
    }

    /// Checks whether CLI updates are available (`provider.installation.check_updates.request`).
    pub async fn check_provider_updates(
        this: Instance<Self>,
        provider: String,
        refresh: Option<bool>,
    ) -> Result<ProviderUpdateCheckResultDto, String> {
        Self::check_provider_updates_impl(this, provider, refresh).await
    }

    /// Runs a mutually-exclusive provider CLI update (`provider.installation.update.request`).
    pub async fn update_provider_installation(
        this: Instance<Self>,
        provider: String,
    ) -> Result<ProviderUpdateOutcomeDto, String> {
        Self::update_provider_installation_impl(this, provider).await
    }

    /// Switches an existing agent session to another provider (`agent.provider.switch.request`).
    pub async fn switch_agent_provider(
        this: Instance<Self>,
        input: SwitchAgentProviderInputDto,
    ) -> Result<Value, String> {
        Self::switch_agent_provider_impl(this, input).await
    }

    /// Sets an agent session's active model (`set_agent_model_request`).
    pub async fn set_agent_model(
        this: Instance<Self>,
        agent_id: String,
        model_id: Option<String>,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        Self::set_agent_model_impl(this, agent_id, model_id, expected_provider).await
    }

    /// Sets an agent session's active mode (`set_agent_mode_request`).
    pub async fn set_agent_mode(
        this: Instance<Self>,
        agent_id: String,
        mode_id: String,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        Self::set_agent_mode_impl(this, agent_id, mode_id, expected_provider).await
    }

    /// Sets an agent session's active thinking option (`set_agent_thinking_request`).
    pub async fn set_agent_thinking(
        this: Instance<Self>,
        agent_id: String,
        thinking_option_id: Option<String>,
        expected_provider: Option<String>,
    ) -> Result<Value, String> {
        Self::set_agent_thinking_impl(this, agent_id, thinking_option_id, expected_provider).await
    }

    /// Applies bundled model/mode/thinking/options to an agent session (`agent.config.apply.request`).
    pub async fn apply_agent_config(
        this: Instance<Self>,
        input: ApplyAgentConfigInputDto,
    ) -> Result<Value, String> {
        Self::apply_agent_config_impl(this, input).await
    }

    /// Fetches troubleshooting diagnostics for a provider (`provider_diagnostic_request`).
    pub async fn get_provider_diagnostic(
        this: Instance<Self>,
        provider: String,
    ) -> Result<ProviderDiagnosticDto, String> {
        Self::get_provider_diagnostic_impl(this, provider).await
    }

    /// Reads persisted provider ordering and per-provider preferences (`lyrel.provider.preferences_get.request`).
    pub async fn get_provider_preferences(
        this: Instance<Self>,
    ) -> Result<ProviderPreferencesDto, String> {
        Self::get_provider_preferences_impl(this).await
    }

    /// Updates persisted provider preferences (`lyrel.provider.preferences_set.request`).
    pub async fn set_provider_preferences(
        this: Instance<Self>,
        input: SetProviderPreferencesInputDto,
    ) -> Result<ProviderPreferencesDto, String> {
        Self::set_provider_preferences_impl(this, input).await
    }

    /// Persists explicit provider display ordering (`lyrel.provider.order_set.request`).
    pub async fn set_provider_order(
        this: Instance<Self>,
        order: Vec<String>,
    ) -> Result<ProviderPreferencesDto, String> {
        Self::set_provider_order_impl(this, order).await
    }

    /// Sets or clears a workspace's custom title.
    pub async fn set_workspace_title(
        this: Instance<Self>,
        workspace_id: String,
        title: Option<String>,
    ) -> Result<Value, String> {
        Self::set_workspace_title_impl(this, workspace_id, title).await
    }

    /// Pins or unpins a workspace.
    pub async fn set_workspace_pin(
        this: Instance<Self>,
        workspace_id: String,
        pinned: bool,
    ) -> Result<Value, String> {
        Self::set_workspace_pin_impl(this, workspace_id, pinned).await
    }

    /// Lists workspace labels for this host (updates independent per-Host `ReplicaCache` replica).
    pub async fn list_workspace_labels(this: Instance<Self>) -> Result<Value, String> {
        Self::list_workspace_labels_impl(this).await
    }

    /// Assigns or removes a label on a workspace.
    pub async fn set_workspace_label_assignment(
        this: Instance<Self>,
        workspace_id: String,
        label: String,
        assigned: bool,
    ) -> Result<Value, String> {
        Self::set_workspace_label_assignment_impl(this, workspace_id, label, assigned).await
    }

    /// Renames or recolors a workspace label.
    pub async fn update_workspace_label(
        this: Instance<Self>,
        name: String,
        new_name: Option<String>,
        color: Option<String>,
    ) -> Result<Value, String> {
        Self::update_workspace_label_impl(this, name, new_name, color).await
    }

    /// Deletes a workspace label.
    pub async fn delete_workspace_label(
        this: Instance<Self>,
        name: String,
    ) -> Result<Value, String> {
        Self::delete_workspace_label_impl(this, name).await
    }

    /// Sends a prompt to an agent session (canonical Paseo `messageId` + `activeTurnBehavior` + compat fields).
    pub async fn send_prompt(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::send_prompt_impl(this, agent_id, payload).await
    }

    /// Steers an active agent turn (`send_agent_message_request` with `activeTurnBehavior: "steer"` and compat `urgency`).
    pub async fn steer_agent(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::steer_agent_impl(this, agent_id, payload).await
    }

    /// Interrupts the active agent turn.
    pub async fn interrupt_agent(this: Instance<Self>, agent_id: String) -> Result<Value, String> {
        Self::interrupt_agent_impl(this, agent_id).await
    }

    /// Executes an agent message queue operation (`list`, `sync`, `edit`, `reorder`, `resume`, `withdraw`/`remove`, `promote`).
    pub async fn queue_operation(
        this: Instance<Self>,
        agent_id: String,
        action: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::queue_operation_impl(this, agent_id, action, payload).await
    }

    /// Lists read-only provider `child_session` subagent scopes belonging to `agent_id`.
    pub async fn list_subagents(this: Instance<Self>, agent_id: String) -> Result<Value, String> {
        Self::list_subagents_impl(this, agent_id).await
    }

    /// Fetches the read-only timeline page of a provider `child_session` subagent scope.
    pub async fn fetch_subagent_timeline(
        this: Instance<Self>,
        agent_id: String,
        subagent_id: String,
    ) -> Result<Value, String> {
        Self::fetch_subagent_timeline_impl(this, agent_id, subagent_id).await
    }

    /// Replies to a pending permission approval request (`agent_permission_response` wire contract,
    /// carrying both Lyrel flat fields and Paseo-compatible `response.behavior`).
    pub async fn reply_permission(
        this: Instance<Self>,
        agent_id: String,
        request_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::reply_permission_impl(this, agent_id, request_id, payload).await
    }

    /// Replies to a pending structured question prompt (`agent_permission_response` wire contract,
    /// carrying both Lyrel `answers` and Paseo-compatible `response: { behavior, updatedInput }`).
    pub async fn reply_question(
        this: Instance<Self>,
        agent_id: String,
        request_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::reply_question_impl(this, agent_id, request_id, payload).await
    }

    /// Creates a new project directory under `parent_path` and registers it as a project (`project.create_directory.request`).
    pub async fn create_project_directory(
        this: Instance<Self>,
        parent_path: String,
        name: String,
    ) -> Result<Value, String> {
        Self::create_project_directory_impl(this, parent_path, name).await
    }

    /// Clones a GitHub/Git repository into `target_directory` and registers it as a project (`project.github.clone.request`).
    pub async fn clone_github_project(
        this: Instance<Self>,
        repo: String,
        target_directory: String,
        clone_protocol: Option<String>,
    ) -> Result<Value, String> {
        Self::clone_github_project_impl(this, repo, target_directory, clone_protocol).await
    }

    /// Lists recent provider sessions available for import (`fetch_recent_provider_sessions_request`).
    pub async fn fetch_recent_provider_sessions(
        this: Instance<Self>,
        payload: Option<Value>,
    ) -> Result<Value, String> {
        Self::fetch_recent_provider_sessions_impl(this, payload).await
    }

    /// Imports an existing provider session into a workspace (`import_agent_request`).
    pub async fn import_agent(this: Instance<Self>, payload: Value) -> Result<Value, String> {
        Self::import_agent_impl(this, payload).await
    }

    /// Rewinds an agent timeline (append-only retirement via `agent.rewind.request` flat wire contract).
    pub async fn rewind_agent(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::rewind_agent_impl(this, agent_id, payload).await
    }

    /// Forks an agent session into a new tab or workspace (`agent.fork_context.request` flat wire contract).
    /// Completed-turn forks include `boundarySeq`; live mid-run forks omit boundary fields.
    pub async fn fork_agent(
        this: Instance<Self>,
        agent_id: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::fork_agent_impl(this, agent_id, payload).await
    }

    /// Manages a same-session Heartbeat reminder (`lyrel.heartbeat.{list,create,update,delete,trigger}.request` flat contract).
    pub async fn manage_heartbeat(
        this: Instance<Self>,
        agent_id: String,
        action: String,
        payload: Value,
    ) -> Result<Value, String> {
        Self::manage_heartbeat_impl(this, agent_id, action, payload).await
    }

    /// Requests filesystem directory suggestions (`@` mentions & remote Add Project).
    pub async fn directory_suggestions(
        this: Instance<Self>,
        cwd: String,
        query: String,
        options: Option<Value>,
    ) -> Result<Value, String> {
        Self::directory_suggestions_impl(this, cwd, query, options).await
    }

    /// Uploads a binary attachment over the daemon's `file-transfer` (`0x10..=0x12`) frames.
    pub async fn upload_attachment(
        this: Instance<Self>,
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        Self::upload_attachment_impl(this, file_name, mime_type, bytes).await
    }

    /// Stores an exact `TextView.plainText` string for `item_id` inside the Rust-owned
    /// `TimelineReducer` so `findInPane` emits exact UTF-16 offsets for rendered Markdown.
    pub fn set_pane_find_plain_text(&self, agent_id: String, item_id: String, plain_text: String) {
        self.set_pane_find_plain_text_impl(agent_id, item_id, plain_text)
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
        Self::find_in_pane_impl(this, agent_id, query, active_index).await
    }

    /// Lists active **Terminals** on this host, optionally filtered by `cwd` or `workspace_id`.
    pub async fn list_terminals(
        this: Instance<Self>,
        cwd: Option<String>,
        workspace_id: Option<String>,
    ) -> Result<Vec<TerminalInfoDto>, String> {
        Self::list_terminals_impl(this, cwd, workspace_id).await
    }

    /// Creates a new managed **Terminal** on the host (supporting **Terminal profile** selection).
    pub async fn create_terminal(
        this: Instance<Self>,
        input: CreateTerminalInputDto,
    ) -> Result<TerminalInfoDto, String> {
        Self::create_terminal_impl(this, input).await
    }

    /// Renames a managed **Terminal** (`terminal.rename.request`).
    pub async fn rename_terminal(
        this: Instance<Self>,
        terminal_id: String,
        title: String,
    ) -> Result<TerminalInfoDto, String> {
        Self::rename_terminal_impl(this, terminal_id, title).await
    }

    /// Subscribes this connection to a **Terminal**'s multiplexed binary stream (`0x01`–`0x08`).
    /// Register `onTerminalEvent(terminalId, ...)` first so replay frames are never missed.
    pub async fn subscribe_terminal(
        this: Instance<Self>,
        terminal_id: String,
        max_history_lines: Option<u32>,
    ) -> Result<TerminalSubscribeResultDto, String> {
        Self::subscribe_terminal_impl(this, terminal_id, max_history_lines).await
    }

    /// Unsubscribes from a **Terminal** binary stream slot and releases client-side replay state.
    pub async fn unsubscribe_terminal(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<(), String> {
        Self::unsubscribe_terminal_impl(this, terminal_id).await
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
        self.on_terminal_event_impl(terminal_id, listener)
    }

    /// Sends raw keyboard/paste bytes over binary `Input (0x02)` frame on the subscribed slot.
    pub async fn send_terminal_input(
        this: Instance<Self>,
        terminal_id: String,
        data: String,
    ) -> Result<(), String> {
        Self::send_terminal_input_impl(this, terminal_id, data).await
    }

    /// Sends a binary `Resize (0x03)` frame with explicit `intent: "claim" | "update"`.
    pub async fn resize_terminal(
        this: Instance<Self>,
        terminal_id: String,
        rows: u32,
        cols: u32,
        intent: TerminalResizeIntentKind,
    ) -> Result<(), String> {
        Self::resize_terminal_impl(this, terminal_id, rows, cols, intent).await
    }

    /// Synchronizes the active semantic terminal color palette (`TerminalClientMessage::Palette`)
    /// so the backend **Terminal worker** answers `OSC 10/11/12` queries with live theme colors.
    pub async fn send_terminal_palette(
        this: Instance<Self>,
        terminal_id: String,
        default_colors: Value,
        intent: Option<String>,
    ) -> Result<(), String> {
        Self::send_terminal_palette_impl(this, terminal_id, default_colors, intent).await
    }

    /// Kills a managed **Terminal** (`kill_terminal_request`).
    pub async fn kill_terminal(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalInfoDto, String> {
        Self::kill_terminal_impl(this, terminal_id).await
    }

    /// Captures rendered terminal text/scrollback (`capture_terminal_request`).
    pub async fn capture_terminal(
        this: Instance<Self>,
        terminal_id: String,
        start: Option<i64>,
        end: Option<i64>,
        strip_ansi: Option<bool>,
    ) -> Result<String, String> {
        Self::capture_terminal_impl(this, terminal_id, start, end, strip_ansi).await
    }

    /// Retrieves the clean output, exit code, running flag, and truncation status of the most
    /// recent OSC 133 **Command zone** (`lyrel.terminal.command_output.request`).
    pub async fn get_terminal_command_output(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalCommandOutputDto, String> {
        Self::get_terminal_command_output_impl(this, terminal_id).await
    }

    /// Lists available **Terminal profiles** (`lyrel.terminal_profile.list.request`).
    pub async fn list_terminal_profiles(
        this: Instance<Self>,
    ) -> Result<Vec<TerminalProfileDto>, String> {
        Self::list_terminal_profiles_impl(this).await
    }

    /// Creates or updates a **Terminal profile** (`lyrel.terminal_profile.upsert.request`).
    pub async fn upsert_terminal_profile(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        Self::upsert_terminal_profile_impl(this, payload).await
    }

    /// Deletes a custom **Terminal profile** (`lyrel.terminal_profile.delete.request`).
    pub async fn delete_terminal_profile(
        this: Instance<Self>,
        profile_id: String,
    ) -> Result<Value, String> {
        Self::delete_terminal_profile_impl(this, profile_id).await
    }

    /// Updates the host's persisted **Terminal profile** defaults (`lyrel.terminal_profile.config.set.request`).
    pub async fn set_terminal_profile_config(
        this: Instance<Self>,
        payload: Value,
    ) -> Result<Value, String> {
        Self::set_terminal_profile_config_impl(this, payload).await
    }

    /// Reads the host's persisted daemon config JSON (`get_daemon_config_request`).
    pub async fn get_daemon_config(this: Instance<Self>) -> Result<Value, String> {
        Self::get_daemon_config_impl(this).await
    }

    /// Patches the host's persisted daemon config JSON (`set_daemon_config_request`).
    pub async fn set_daemon_config(this: Instance<Self>, config: Value) -> Result<Value, String> {
        Self::set_daemon_config_impl(this, config).await
    }

    /// Marks a **Terminal** focused, clearing any `finished` or `needs_input` attention state.
    pub async fn focus_terminal(
        this: Instance<Self>,
        terminal_id: String,
    ) -> Result<TerminalActivityDto, String> {
        Self::focus_terminal_impl(this, terminal_id).await
    }

    /// Returns the static 5-brand **Forge** manifest from `lyrel-protocol::forge_manifest`.
    pub fn forge_definitions(&self) -> Vec<ForgeDefinitionDto> {
        self.forge_definitions_impl()
    }

    /// Lists entries inside a directory via `file_explorer_request` (`mode: "list"`).
    pub async fn file_explorer_list(
        this: Instance<Self>,
        cwd: String,
        path: Option<String>,
    ) -> Result<FsListResultDto, String> {
        Self::file_explorer_list_impl(this, cwd, path).await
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
        Self::file_explorer_read_impl(this, cwd, path, accept_binary, max_bytes, if_revision).await
    }

    /// Writes a file atomically with optimistic concurrency locking (`fs.file.write.request`).
    pub async fn fs_file_write(
        this: Instance<Self>,
        input: FsFileWriteInputDto,
    ) -> Result<FsFileWriteResultDto, String> {
        Self::fs_file_write_impl(this, input).await
    }

    /// Subscribes to live disk updates for `path` inside `(serverId, cwd)`, multiplexing sibling
    /// workspaces sharing the same `(serverId, cwd, path)` onto one daemon subscription.
    pub async fn fs_file_subscribe(
        this: Instance<Self>,
        cwd: String,
        path: String,
        consumer_id: Option<String>,
    ) -> Result<FsFileSubscribeResultDto, String> {
        Self::fs_file_subscribe_impl(this, cwd, path, consumer_id).await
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
        Self::fs_file_unsubscribe_impl(this, cwd, path, consumer_id, subscription_id).await
    }

    /// Creates a new file or directory via `fs.entry.create.request`.
    pub async fn fs_entry_create(
        this: Instance<Self>,
        cwd: String,
        parent_path: String,
        name: String,
        kind: String,
    ) -> Result<Value, String> {
        Self::fs_entry_create_impl(this, cwd, parent_path, name, kind).await
    }

    /// Renames a file or directory via `fs.entry.rename.request`.
    pub async fn fs_entry_rename(
        this: Instance<Self>,
        cwd: String,
        path: String,
        name: String,
    ) -> Result<Value, String> {
        Self::fs_entry_rename_impl(this, cwd, path, name).await
    }

    /// Duplicates a file or directory via `fs.entry.duplicate.request`.
    pub async fn fs_entry_duplicate(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<Value, String> {
        Self::fs_entry_duplicate_impl(this, cwd, path).await
    }

    /// Deletes a file or directory via `fs.entry.delete.request`.
    pub async fn fs_entry_delete(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<Value, String> {
        Self::fs_entry_delete_impl(this, cwd, path).await
    }

    /// Subscribes to live directory-tree change notifications via `lyrel.fs.directory.subscribe.request`.
    pub async fn subscribe_directory_watch(
        this: Instance<Self>,
        cwd: String,
        path: String,
        subscription_id: Option<String>,
    ) -> Result<DirectorySubscribeResultDto, String> {
        Self::subscribe_directory_watch_impl(this, cwd, path, subscription_id).await
    }

    /// Unsubscribes from live directory-tree change notifications via `lyrel.fs.directory.unsubscribe.request`.
    pub async fn unsubscribe_directory_watch(
        this: Instance<Self>,
        subscription_id: String,
    ) -> Result<(), String> {
        Self::unsubscribe_directory_watch_impl(this, subscription_id).await
    }

    /// Reads local file bytes from a local filesystem path or `file://` URI (20 MiB cap).
    pub async fn read_local_file_bytes(
        this: Instance<Self>,
        uri_or_path: String,
    ) -> Result<LocalFileReadDto, String> {
        Self::read_local_file_bytes_impl(this, uri_or_path).await
    }

    /// Issues a short-lived one-shot HTTP download token (`file_download_token_request`).
    pub async fn file_download_token(
        this: Instance<Self>,
        cwd: String,
        path: String,
    ) -> Result<FileDownloadTokenDto, String> {
        Self::file_download_token_impl(this, cwd, path).await
    }

    /// Uploads a file via `256 KiB` sequential binary `file-transfer` (`0x10`–`0x12`) frames.
    pub async fn file_upload(
        this: Instance<Self>,
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<FileUploadResultDto, String> {
        Self::file_upload_impl(this, file_name, mime_type, bytes).await
    }

    /// Registers a listener for reassembled binary diff snapshots (`0x40`–`0x42`) scoped to
    /// `cwd` (or `"*"` for all directories on this host).
    pub fn on_diff_event(
        &self,
        cwd: String,
        #[args(event)] listener: Callback<DiffStreamEventDto>,
    ) -> Result<Stop, String> {
        self.on_diff_event_impl(cwd, listener)
    }

    /// Subscribes to binary `diff` frames (`0x40`–`0x42`) multiplexed by `(serverId, cwd, compare)`.
    pub async fn diff_subscribe(
        this: Instance<Self>,
        input: DiffSubscribeInputDto,
    ) -> Result<DiffSubscribeResultDto, String> {
        Self::diff_subscribe_impl(this, input).await
    }

    /// Releases one consumer reference on a multiplexed `(serverId, cwd, compare)` diff
    /// subscription; sends `diff.unsubscribe.request` only when the last consumer detaches.
    pub async fn diff_unsubscribe(
        this: Instance<Self>,
        subscription_id: String,
        consumer_id: Option<String>,
    ) -> Result<bool, String> {
        Self::diff_unsubscribe_impl(this, subscription_id, consumer_id).await
    }

    /// Fetches a one-shot diff snapshot via `checkout.diff.get.request`.
    pub async fn checkout_diff_get(
        this: Instance<Self>,
        cwd: String,
        compare: Value,
    ) -> Result<DiffSnapshotDto, String> {
        Self::checkout_diff_get_impl(this, cwd, compare).await
    }

    /// Fetches directory-backed Git status (`checkout_status_request`).
    pub async fn checkout_status(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::checkout_status_impl(this, cwd).await
    }

    /// Forces a fresh Git status refresh (`checkout.refresh.request`).
    pub async fn checkout_refresh(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::checkout_refresh_impl(this, cwd).await
    }

    /// Commits staged (or all) changes via `checkout_commit_request` (synthesizes commit message
    /// when `message` is omitted).
    pub async fn checkout_commit(
        this: Instance<Self>,
        cwd: String,
        message: Option<String>,
        add_all: Option<bool>,
    ) -> Result<Value, String> {
        Self::checkout_commit_impl(this, cwd, message, add_all).await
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
        Self::checkout_merge_impl(this, cwd, branch, no_ff, squash, message).await
    }

    /// Merges the repository base branch into the current checkout (`checkout_merge_from_base_request`).
    pub async fn checkout_merge_from_base(
        this: Instance<Self>,
        cwd: String,
        base_branch: Option<String>,
    ) -> Result<Value, String> {
        Self::checkout_merge_from_base_impl(this, cwd, base_branch).await
    }

    /// Pulls upstream changes (`checkout_pull_request`).
    pub async fn checkout_pull(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::checkout_pull_impl(this, cwd).await
    }

    /// Pushes current branch upstream (`checkout_push_request`).
    pub async fn checkout_push(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::checkout_push_impl(this, cwd).await
    }

    /// Discards working tree / staged changes for `paths` (`checkout.discard_changes.request`).
    pub async fn checkout_discard_changes(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        Self::checkout_discard_changes_impl(this, cwd, paths).await
    }

    /// Stages working tree / untracked paths via `lyrel.checkout.stage.request`.
    pub async fn checkout_stage(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        Self::checkout_stage_impl(this, cwd, paths).await
    }

    /// Unstages indexed paths via `lyrel.checkout.unstage.request`.
    pub async fn checkout_unstage(
        this: Instance<Self>,
        cwd: String,
        paths: Vec<String>,
    ) -> Result<Value, String> {
        Self::checkout_unstage_impl(this, cwd, paths).await
    }

    /// Switches or creates a branch (`checkout_switch_branch_request`).
    pub async fn checkout_switch_branch(
        this: Instance<Self>,
        cwd: String,
        branch: String,
    ) -> Result<Value, String> {
        Self::checkout_switch_branch_impl(this, cwd, branch).await
    }

    /// Saves working tree changes to Git stash (`stash_save_request`).
    pub async fn stash_save(
        this: Instance<Self>,
        cwd: String,
        message: Option<String>,
        include_untracked: Option<bool>,
    ) -> Result<Value, String> {
        Self::stash_save_impl(this, cwd, message, include_untracked).await
    }

    /// Pops a Git stash entry (`stash_pop_request`).
    pub async fn stash_pop(
        this: Instance<Self>,
        cwd: String,
        stash_ref: Option<String>,
        index: Option<u32>,
    ) -> Result<Value, String> {
        Self::stash_pop_impl(this, cwd, stash_ref, index).await
    }

    /// Lists Git stash entries (`stash_list_request`).
    pub async fn stash_list(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::stash_list_impl(this, cwd).await
    }

    /// Lists recent commits on the current branch (`checkout.commits.list.request`).
    pub async fn checkout_commits_list(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::checkout_commits_list_impl(this, cwd).await
    }

    /// Fetches single-commit file diff(s) (`checkout.commits.file_diff.request`).
    pub async fn checkout_commit_file_diff(
        this: Instance<Self>,
        cwd: String,
        sha: String,
        path: Option<String>,
        max_bytes: Option<u64>,
    ) -> Result<Value, String> {
        Self::checkout_commit_file_diff_impl(this, cwd, sha, path, max_bytes).await
    }

    /// Fetches directory-backed **Change request** status (`checkout_pr_status_request`).
    pub async fn checkout_pr_status(this: Instance<Self>, cwd: String) -> Result<Value, String> {
        Self::checkout_pr_status_impl(this, cwd).await
    }

    /// Fetches **Change request** review/comment timeline (`pull_request_timeline_request`).
    pub async fn pull_request_timeline(
        this: Instance<Self>,
        cwd: String,
        number: u64,
        remote: Option<String>,
    ) -> Result<Value, String> {
        Self::pull_request_timeline_impl(this, cwd, number, remote).await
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
        Self::checkout_pr_create_impl(this, cwd, title, body, base, head, draft, remote).await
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
        Self::checkout_pr_merge_impl(this, cwd, number, method, delete_branch, remote).await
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
        Self::forge_set_auto_merge_impl(this, cwd, number, enabled, method, remote).await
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
        Self::forge_get_check_details_impl(
            this, cwd, number, head_sha, check_id, check_name, remote,
        )
        .await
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
        Self::forge_search_impl(this, cwd, query, state, limit, remote).await
    }

    /// Creates a managed **Worktree** from a **Forge** **Change request**
    /// (`create_paseo_worktree_request` with `forgeCheckout`).
    pub async fn create_worktree_from_forge_checkout(
        this: Instance<Self>,
        input: CreateWorktreeFromForgeInputDto,
    ) -> Result<Value, String> {
        Self::create_worktree_from_forge_checkout_impl(this, input).await
    }

    /// Opens a file/directory with the host OS default application (desktop only; returns
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android).
    pub async fn open_path(_this: Instance<Self>, path: String) -> Result<bool, String> {
        Self::open_path_impl(_this, path).await
    }

    /// Reveals a file/directory in the host OS file manager (desktop only; returns
    /// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web / iOS / Android).
    pub async fn reveal_path(_this: Instance<Self>, path: String) -> Result<bool, String> {
        Self::reveal_path_impl(_this, path).await
    }

    /// Sends a session-layer RTT `ping` (isolated from the top-level keepalive `ping`),
    /// updating `HostSummaryDto.latencyMs` when connected.
    pub async fn ping_rtt(this: Instance<Self>) -> Result<Value, String> {
        Self::ping_rtt_impl(this).await
    }

    /// Fetches the host's orchestration skills status snapshot (`agent.skills.get_status.request`).
    pub async fn get_agent_skills_status(this: Instance<Self>) -> Result<Value, String> {
        Self::get_agent_skills_status_impl(this).await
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
        Self::save_agent_skills_selection_impl(this, selection, confirmed_removals).await
    }

    /// Imports a legacy client-side skill selection only if unset on the host
    /// (`agent.skills.import_legacy_selection.request`).
    pub async fn import_legacy_agent_skills_selection(
        this: Instance<Self>,
        selection: Value,
    ) -> Result<Value, String> {
        Self::import_legacy_agent_skills_selection_impl(this, selection).await
    }

    /// Reads the daemon's opt-in **Relay** configuration and live connection state
    /// (`lyrel.relay.status.get.request`; requires `access.manage`).
    pub async fn get_relay_status(this: Instance<Self>) -> Result<RelayStatusDto, String> {
        Self::get_relay_status_impl(this).await
    }

    /// Updates and atomically persists the daemon's opt-in **Relay** configuration
    /// (`lyrel.relay.config.update.request`; requires `access.manage`).
    ///
    /// Supports independent `useTls` (actual outbound WS) and `publicUseTls` (advertised offer).
    pub async fn update_relay_config(
        this: Instance<Self>,
        input: RelayConfigInputDto,
    ) -> Result<RelayStatusDto, String> {
        Self::update_relay_config_impl(this, input).await
    }

    /// Queries the host's access policy and the calling principal (`access.status.get.request`).
    pub async fn access_status_get(this: Instance<Self>) -> Result<AccessStatusDto, String> {
        Self::access_status_get_impl(this).await
    }

    /// Updates the host's access policy (`access.policy.set.request`; requires `access.manage`).
    pub async fn access_policy_set(
        this: Instance<Self>,
        input: AccessPolicySetInputDto,
    ) -> Result<AccessPolicySetResultDto, String> {
        Self::access_policy_set_impl(this, input).await
    }

    /// Lists active accounts and credentials (`access.accounts.list.request`).
    pub async fn access_accounts_list(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<AccessAccountsListResultDto, String> {
        Self::access_accounts_list_impl(this, observe).await
    }

    /// Updates an account's label, explicit additive permissions, or metadata
    /// (`access.account.update.request`).
    pub async fn access_account_update(
        this: Instance<Self>,
        input: AccessAccountUpdateInputDto,
    ) -> Result<AccessAccountDto, String> {
        Self::access_account_update_impl(this, input).await
    }

    /// Revokes an account and immediately disconnects its active sessions and tunnels
    /// (`access.account.revoke.request`; requires `access.manage`).
    pub async fn access_account_revoke(
        this: Instance<Self>,
        account_id: String,
    ) -> Result<AccessAccountRevokeResultDto, String> {
        Self::access_account_revoke_impl(this, account_id).await
    }

    /// Revokes an enrolled device credential and immediately disconnects its active sessions
    /// (`access.credential.revoke.request`).
    pub async fn access_credential_revoke(
        this: Instance<Self>,
        credential_id: String,
    ) -> Result<AccessCredentialRevokeResultDto, String> {
        Self::access_credential_revoke_impl(this, credential_id).await
    }

    /// Creates a single-use **Pairing invitation** (`access.invitation.create.request`) and
    /// includes a self-contained SVG QR code data URL when a pairing link is available.
    pub async fn access_invitation_create(
        this: Instance<Self>,
        input: AccessInvitationCreateInputDto,
    ) -> Result<AccessInvitationCreateResultDto, String> {
        Self::access_invitation_create_impl(this, input).await
    }

    /// Lists active unconsumed **Pairing invitation** entries (`access.invitation.list.request`).
    pub async fn access_invitation_list(
        this: Instance<Self>,
    ) -> Result<AccessInvitationListResultDto, String> {
        Self::access_invitation_list_impl(this).await
    }

    /// Revokes an active **Pairing invitation** (`access.invitation.revoke.request`).
    pub async fn access_invitation_revoke(
        this: Instance<Self>,
        invitation_id: String,
    ) -> Result<AccessInvitationRevokeResultDto, String> {
        Self::access_invitation_revoke_impl(this, invitation_id).await
    }

    /// Immediately evicts one live session or all sessions for an account
    /// (`access.session.evict.request`).
    pub async fn access_session_evict(
        this: Instance<Self>,
        input: AccessSessionEvictInputDto,
    ) -> Result<AccessSessionEvictResultDto, String> {
        Self::access_session_evict_impl(this, input).await
    }

    /// Restricts or clears the project/workspace/path scope for an active session
    /// (`access.session.set_scope.request`).
    pub async fn access_session_set_scope(
        this: Instance<Self>,
        input: AccessSessionScopeInputDto,
    ) -> Result<AccessSessionSetScopeResultDto, String> {
        Self::access_session_set_scope_impl(this, input).await
    }

    /// Lists the daemon's **Connected host** directory (`hosts.list.request`).
    pub async fn hosts_list(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<ConnectedHostDirectoryDto, String> {
        Self::hosts_list_impl(this, observe).await
    }

    /// Registers a new remote **Connected host** on the daemon (`hosts.add.request`).
    pub async fn hosts_add(
        this: Instance<Self>,
        input: ConnectedHostAddInputDto,
    ) -> Result<ConnectedHostSummaryDto, String> {
        Self::hosts_add_impl(this, input).await
    }

    /// Updates an existing **Connected host** registration, optionally confirming
    /// `replaceIdentity: true` to replace a pinned remote daemon identity (`hosts.update.request`).
    pub async fn hosts_update(
        this: Instance<Self>,
        input: ConnectedHostUpdateInputDto,
    ) -> Result<ConnectedHostSummaryDto, String> {
        Self::hosts_update_impl(this, input).await
    }

    /// Removes a **Connected host** registration (`hosts.remove.request`).
    pub async fn hosts_remove(
        this: Instance<Self>,
        registration_id: String,
    ) -> Result<ConnectedHostRemoveResultDto, String> {
        Self::hosts_remove_impl(this, registration_id).await
    }

    /// Queries the daemon's outbound **Hub** relationship status
    /// (`hub.management.daemon.get_status.request`).
    pub async fn hub_get_status(this: Instance<Self>) -> Result<HubStatusDto, String> {
        Self::hub_get_status_impl(this).await
    }

    /// Initiates a pure-outbound **Hub** relationship (`hub.management.daemon.connect.request`).
    pub async fn hub_connect(
        this: Instance<Self>,
        input: HubConnectInputDto,
    ) -> Result<HubStatusDto, String> {
        Self::hub_connect_impl(this, input).await
    }

    /// Disconnects the daemon's outbound **Hub** relationship
    /// (`hub.management.daemon.disconnect.request`).
    pub async fn hub_disconnect(
        this: Instance<Self>,
        force: Option<bool>,
    ) -> Result<HubDisconnectResultDto, String> {
        Self::hub_disconnect_impl(this, force).await
    }

    /// Explicitly grants or revokes **Hub** permissions (such as `"hub.execute"`)
    /// (`hub.management.daemon.permissions.update.request`).
    pub async fn hub_update_permissions(
        this: Instance<Self>,
        input: HubPermissionsUpdateInputDto,
    ) -> Result<HubStatusDto, String> {
        Self::hub_update_permissions_impl(this, input).await
    }

    /// Validates declarative YAML triggers under `<projectRoot>/.lyrel/triggers/` (falling back
    /// to `.paseo/triggers/`) via `lyrel-workflows` (`lyrel.triggers.validate.request`).
    pub async fn validate_project_triggers(
        this: Instance<Self>,
        project_root: String,
    ) -> Result<ProjectTriggersValidationDto, String> {
        Self::validate_project_triggers_impl(this, project_root).await
    }

    /// Issues a one-time, short-lived ticket for the binary `network-tunnel` WebSocket endpoint
    /// (`network.tunnel.create_ticket.request`).
    pub async fn network_tunnel_create_ticket(
        this: Instance<Self>,
    ) -> Result<NetworkTunnelTicketDto, String> {
        Self::network_tunnel_create_ticket_impl(this).await
    }

    /// Queries the daemon's external MCP server status (`mcp_server.get_status.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "mcpServerStatusChanged"`.
    pub async fn mcp_server_get_status(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<McpServerStatusDto, String> {
        Self::mcp_server_get_status_impl(this, observe).await
    }

    /// Updates the daemon's external MCP server settings (`mcp_server.configure.request`).
    ///
    /// Set `clearTunnelProviderId: true` or `clearPublicUrl: true` to transmit explicit JSON
    /// `null` clears; omit both value and clear flag to leave a field unchanged.
    pub async fn mcp_server_configure(
        this: Instance<Self>,
        input: McpServerConfigureInputDto,
    ) -> Result<McpServerStatusDto, String> {
        Self::mcp_server_configure_impl(this, input).await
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
        Self::mcp_server_list_access_impl(this, observe).await
    }

    /// Creates a static `pmcp_` bearer token (`mcp_server.tokens.create.request`).
    ///
    /// The plaintext `token` is returned **once** and is never logged or persisted in client cache.
    pub async fn mcp_server_create_token(
        this: Instance<Self>,
        input: McpServerTokenCreateInputDto,
    ) -> Result<McpServerTokenCreateResultDto, String> {
        Self::mcp_server_create_token_impl(this, input).await
    }

    /// Revokes a static or OAuth external MCP credential (`mcp_server.credentials.revoke.request`).
    pub async fn mcp_server_revoke_credential(
        this: Instance<Self>,
        credential_id: String,
    ) -> Result<McpServerCredentialRevokeResultDto, String> {
        Self::mcp_server_revoke_credential_impl(this, credential_id).await
    }

    /// Approves or denies a pending OAuth 2.1 browser authorization request
    /// (`mcp_server.approvals.decide.request`).
    pub async fn mcp_server_decide_approval(
        this: Instance<Self>,
        input: McpServerApprovalDecideInputDto,
    ) -> Result<McpServerApprovalDecideResultDto, String> {
        Self::mcp_server_decide_approval_impl(this, input).await
    }

    /// Generates a one-time pre-authorized approval code (`XXXXX-XXXXX`)
    /// (`mcp_server.approval_codes.create.request`). The code is never logged.
    pub async fn mcp_server_create_approval_code(
        this: Instance<Self>,
        permissions: Vec<String>,
    ) -> Result<McpServerApprovalCodeCreateResultDto, String> {
        Self::mcp_server_create_approval_code_impl(this, permissions).await
    }

    /// Lists registered built-in tunnel providers and their availability
    /// (`tunnel.providers.list.request`).
    pub async fn tunnel_list_providers(
        this: Instance<Self>,
    ) -> Result<Vec<TunnelProviderInfoDto>, String> {
        Self::tunnel_list_providers_impl(this).await
    }

    /// Lists active and recently closed tunnel exposures (`tunnel.exposures.list.request`).
    ///
    /// When `observe` is `true`, subsequent updates arrive via `HostRuntime.onEvent`
    /// with `kind: "tunnelExposureChanged"`.
    pub async fn tunnel_list_exposures(
        this: Instance<Self>,
        observe: Option<bool>,
    ) -> Result<Vec<TunnelExposureDto>, String> {
        Self::tunnel_list_exposures_impl(this, observe).await
    }

    /// Streams **Usage reports** (`usage.list_reports.request`).
    ///
    /// Each `usage.list_reports.update` frame is emitted immediately as a `RuntimeEventDto`
    /// (`kind: "usageListReportsUpdate"`, JSON `UsageStreamEventDto` in `detail`) before
    /// the final `usage.list_reports.response` resolves this Promise.
    pub async fn usage_list_reports(
        this: Instance<Self>,
        input: Option<UsageListReportsInputDto>,
    ) -> Result<UsageListReportsResultDto, String> {
        Self::usage_list_reports_impl(this, input).await
    }

    /// Subscribes or unsubscribes live `status.usage_report_changed` events via
    /// `session.events.set_subscription.request` / `subscription.release.request`.
    ///
    /// Live updates arrive on `HostRuntime.onEvent` with `kind: "usageReportChanged"`.
    pub async fn usage_subscribe_reports(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<bool, String> {
        Self::usage_subscribe_reports_impl(this, enabled).await
    }

    /// Reads the host-wide **Check usage** toggle (`get_daemon_config_request`).
    ///
    /// Per `COMPAT(usageSetting)`, returns `{ enabled: true, supported: false }` when the
    /// connected host does not advertise `server_info.features.usageSetting`.
    pub async fn usage_get_enabled(this: Instance<Self>) -> Result<DaemonUsageSettingDto, String> {
        Self::usage_get_enabled_impl(this).await
    }

    /// Updates the host-wide **Check usage** toggle (`set_daemon_config_request` with
    /// `{ usage: { enabled } }`).
    ///
    /// Fails honestly with `unsupported_capability` if the host does not advertise `usageSetting`.
    pub async fn usage_set_enabled(
        this: Instance<Self>,
        enabled: bool,
    ) -> Result<DaemonUsageSettingDto, String> {
        Self::usage_set_enabled_impl(this, enabled).await
    }

    /// Fetches daemon runtime status including version, PID, listen address, password state,
    /// and Tailscale availability (`daemon.get_status.request`).
    pub async fn get_daemon_status(
        this: Instance<Self>,
        include_providers: Option<bool>,
        force_refresh: Option<bool>,
    ) -> Result<DaemonStatusDto, String> {
        Self::get_daemon_status_impl(this, include_providers, force_refresh).await
    }

    /// Enables or disables the Tailscale extra listener on the daemon (`daemon.tailscale.set.request`).
    pub async fn set_tailscale_enabled(
        this: Instance<Self>,
        enabled: bool,
        confirmed: Option<bool>,
    ) -> Result<TailscaleSetResultDto, String> {
        Self::set_tailscale_enabled_impl(this, enabled, confirmed).await
    }

    /// Lists active connected client sessions (`daemon.clients.list.request`).
    /// When `observe` is `true`, updates arrive on `HostRuntime.onEvent` with `kind: "daemonClientsChanged"`.
    pub async fn list_daemon_clients(
        this: Instance<Self>,
        observe: Option<bool>,
        include_internal: Option<bool>,
    ) -> Result<DaemonClientsListResultDto, String> {
        Self::list_daemon_clients_impl(this, observe, include_internal).await
    }

    /// Sets, changes, or clears the daemon host password (`daemon.auth.password.set.request`).
    pub async fn set_daemon_password(
        this: Instance<Self>,
        password: Option<String>,
        current_password: Option<String>,
    ) -> Result<DaemonPasswordSetResultDto, String> {
        Self::set_daemon_password_impl(this, password, current_password).await
    }

    /// Requests a supervised daemon restart (`restart_server_request`).
    pub async fn restart_server(
        this: Instance<Self>,
        reason: Option<String>,
        kill_terminals: Option<bool>,
    ) -> Result<RestartServerResultDto, String> {
        Self::restart_server_impl(this, reason, kill_terminals).await
    }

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
        Self::register_browser_host_impl(
            this,
            host_kind,
            label,
            instance_id,
            host_window,
            workspace_id,
            supported_commands,
        )
        .await
    }

    /// Unregisters a previously registered browser host subscription
    /// (`subscription.release.request`).
    pub async fn unregister_browser_host(
        this: Instance<Self>,
        subscription_id: String,
    ) -> Result<bool, String> {
        Self::unregister_browser_host_impl(this, subscription_id).await
    }

    /// Sends a validated `browser.automation.execute.response` reply back to the daemon.
    pub fn send_browser_automation_response(
        &self,
        raw_response_json: String,
    ) -> Result<(), String> {
        self.send_browser_automation_response_impl(raw_response_json)
    }

    /// Subscribes to inbound `browser.automation.execute.request` reverse RPC commands.
    pub fn on_browser_automation_request(
        &self,
        #[args(event)] listener: Callback<BrowserAutomationEventDto>,
    ) -> Result<Stop, String> {
        self.on_browser_automation_request_impl(listener)
    }

    /// Lists the built-in `Default` and named browser profiles for `route`.
    pub fn browser_list_profiles(&self, route: String) -> Result<Vec<BrowserProfileDto>, String> {
        self.browser_list_profiles_impl(route)
    }

    /// Creates a new isolated named browser profile for `route`.
    pub fn browser_create_profile(
        &self,
        route: String,
        profile_id: String,
        label: Option<String>,
    ) -> Result<BrowserProfileDto, String> {
        self.browser_create_profile_impl(route, profile_id, label)
    }

    /// Clears stored cookies/cache/data inside a browser profile partition without deleting it.
    pub fn browser_clear_profile(&self, route: String, profile_id: String) -> Result<(), String> {
        self.browser_clear_profile_impl(route, profile_id)
    }

    /// Deletes a named browser profile partition (`Default` is strictly protected).
    pub fn browser_delete_profile(&self, route: String, profile_id: String) -> Result<(), String> {
        self.browser_delete_profile_impl(route, profile_id)
    }

    /// Ensures a single shared loopback SOCKS5 proxy exists for this remote host.
    ///
    /// Tickets are minted internally via `network.tunnel.create_ticket.request` and are never
    /// logged or returned to TSX.
    pub async fn browser_ensure_remote_proxy(
        this: Instance<Self>,
        profile_id: String,
    ) -> Result<BrowserProxyStatusDto, String> {
        Self::browser_ensure_remote_proxy_impl(this, profile_id).await
    }

    /// Returns the current loopback SOCKS5 proxy status for this host (ticket-free).
    pub fn browser_get_proxy_status(&self) -> BrowserProxyStatusDto {
        self.browser_get_proxy_status_impl()
    }

    /// Closes the shared loopback SOCKS5 proxy for this host, if active.
    pub async fn browser_close_remote_proxy(
        this: Instance<Self>,
    ) -> Result<BrowserProxyStatusDto, String> {
        Self::browser_close_remote_proxy_impl(this).await
    }

    /// Lists declared workspace scripts and services (`workspace.script.list.request`).
    pub async fn list_workspace_scripts(
        this: Instance<Self>,
        workspace_id: String,
    ) -> Result<Vec<ScriptStatusEntryDto>, String> {
        Self::list_workspace_scripts_impl(this, workspace_id).await
    }

    /// Starts a workspace script or service (`workspace.script.start.request`).
    pub async fn start_workspace_script(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptActionResultDto, String> {
        Self::start_workspace_script_impl(this, workspace_id, script_name).await
    }

    /// Stops a running workspace script or service (`workspace.script.stop.request`).
    pub async fn stop_workspace_script(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptActionResultDto, String> {
        Self::stop_workspace_script_impl(this, workspace_id, script_name).await
    }

    /// Opens a public tunnel for a running service (`workspace.script.tunnel.open.request`).
    pub async fn open_workspace_script_tunnel(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
        provider_id: String,
    ) -> Result<ScriptTunnelResultDto, String> {
        Self::open_workspace_script_tunnel_impl(this, workspace_id, script_name, provider_id).await
    }

    /// Closes a service's public tunnel (`workspace.script.tunnel.close.request`).
    pub async fn close_workspace_script_tunnel(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptTunnelResultDto, String> {
        Self::close_workspace_script_tunnel_impl(this, workspace_id, script_name).await
    }

    /// Subscribes to deduplicated `script_status_update` events (`"*"` matches all workspaces).
    pub fn on_script_status_update(
        &self,
        workspace_id: String,
        #[args(event)] listener: Callback<ScriptStatusUpdateDto>,
    ) -> Result<Stop, String> {
        self.on_script_status_update_impl(workspace_id, listener)
    }

    /// Fetches the bounded ring-buffer output snapshot for a workspace script or service.
    pub async fn get_workspace_script_output(
        this: Instance<Self>,
        workspace_id: String,
        script_name: String,
    ) -> Result<ScriptOutputDto, String> {
        Self::get_workspace_script_output_impl(this, workspace_id, script_name).await
    }

    /// Subscribes to `lyrel.script.output.update` / `script_output_update` events (`"*"` matches all workspaces).
    pub fn on_script_output_update(
        &self,
        workspace_id: String,
        #[args(event)] listener: Callback<ScriptOutputUpdateDto>,
    ) -> Result<Stop, String> {
        self.on_script_output_update_impl(workspace_id, listener)
    }

    /// Lists all persisted schedules (`schedule/list`).
    pub async fn list_schedules(this: Instance<Self>) -> Result<ScheduleListResultDto, String> {
        Self::list_schedules_impl(this).await
    }

    /// Creates a persisted schedule (`schedule/create`).
    pub async fn create_schedule(
        this: Instance<Self>,
        input: ScheduleCreateInputDto,
    ) -> Result<ScheduleActionResultDto, String> {
        Self::create_schedule_impl(this, input).await
    }

    /// Updates a persisted schedule (`schedule/update`).
    pub async fn update_schedule(
        this: Instance<Self>,
        input: ScheduleUpdateInputDto,
    ) -> Result<ScheduleActionResultDto, String> {
        Self::update_schedule_impl(this, input).await
    }

    /// Pauses an active schedule (`schedule/pause`).
    pub async fn pause_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        Self::pause_schedule_impl(this, schedule_id).await
    }

    /// Resumes a paused schedule (`schedule/resume`).
    pub async fn resume_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        Self::resume_schedule_impl(this, schedule_id).await
    }

    /// Deletes a persisted schedule (`schedule/delete`).
    pub async fn delete_schedule(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        Self::delete_schedule_impl(this, schedule_id).await
    }

    /// Executes a schedule immediately once (`schedule/run-once`).
    pub async fn run_schedule_once(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleActionResultDto, String> {
        Self::run_schedule_once_impl(this, schedule_id).await
    }

    /// Lists execution log entries for one schedule (`schedule/logs`).
    pub async fn list_schedule_logs(
        this: Instance<Self>,
        schedule_id: String,
    ) -> Result<ScheduleLogsResultDto, String> {
        Self::list_schedule_logs_impl(this, schedule_id).await
    }

    /// Validates workflow YAML locally using the pure-Rust `lyrel-workflows` engine
    /// (`wasm32`-clean, zero daemon round-trip).
    pub fn validate_workflow_yaml(
        &self,
        yaml: String,
        source_path: Option<String>,
    ) -> WorkflowYamlValidationDto {
        self.validate_workflow_yaml_impl(yaml, source_path)
    }

    /// Toggles enablement for an opt-in built-in provider (e.g. `omp`) via
    /// `lyrel.provider.set_enabled.request`.
    pub async fn set_provider_enabled(
        this: Instance<Self>,
        provider: String,
        enabled: bool,
    ) -> Result<Value, String> {
        Self::set_provider_enabled_impl(this, provider, enabled).await
    }

    /// Lists workflow definitions and project triggers (`lyrel.workflow.definitions.list.request`).
    pub async fn list_workflow_definitions(
        this: Instance<Self>,
        project_root: Option<String>,
    ) -> Result<Vec<WorkflowDefinitionDto>, String> {
        Self::list_workflow_definitions_impl(this, project_root).await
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
        Self::save_workflow_definition_impl(this, project_root, filename, yaml, overwrite).await
    }

    /// Lists durable workflow runs (`lyrel.workflow.runs.list.request`).
    pub async fn list_workflow_runs(
        this: Instance<Self>,
        workflow_id: Option<String>,
        status: Option<String>,
        limit: Option<u32>,
    ) -> Result<Vec<WorkflowRunSummaryDto>, String> {
        Self::list_workflow_runs_impl(this, workflow_id, status, limit).await
    }

    /// Inspects one durable workflow run (`lyrel.workflow.runs.inspect.request`).
    pub async fn inspect_workflow_run(
        this: Instance<Self>,
        run_id: String,
    ) -> Result<WorkflowRunSummaryDto, String> {
        Self::inspect_workflow_run_impl(this, run_id).await
    }

    /// Manually triggers a workflow run (`lyrel.workflow.runs.trigger.request`).
    pub async fn trigger_workflow_run(
        this: Instance<Self>,
        input: WorkflowTriggerInputDto,
    ) -> Result<WorkflowTriggerResultDto, String> {
        Self::trigger_workflow_run_impl(this, input).await
    }

    /// Cancels an active or parked workflow run (`lyrel.workflow.runs.cancel.request`).
    pub async fn cancel_workflow_run(
        this: Instance<Self>,
        run_id: String,
    ) -> Result<WorkflowRunSummaryDto, String> {
        Self::cancel_workflow_run_impl(this, run_id).await
    }

    /// Resolves an open human-in-the-loop workflow **Gate** (`lyrel.workflow.gate.resolve.request`).
    pub async fn resolve_workflow_gate(
        this: Instance<Self>,
        input: WorkflowGateResolveInputDto,
    ) -> Result<WorkflowGateResolveResultDto, String> {
        Self::resolve_workflow_gate_impl(this, input).await
    }

    /// Subscribes to live `lyrel.workflow.run.update` notifications.
    pub fn on_workflow_run_update(
        &self,
        #[args(event)] listener: Callback<WorkflowRunSummaryDto>,
    ) -> Result<Stop, String> {
        self.on_workflow_run_update_impl(listener)
    }

    /// Returns voice capabilities learned from `server_info.capabilities.voice` on admission.
    #[getter]
    pub fn voice_capabilities(&self) -> VoiceCapabilitiesDto {
        self.voice_capabilities_impl()
    }

    /// Reads secret-redacted effective speech settings via `get_daemon_config_request`.
    pub async fn get_speech_config(this: Instance<Self>) -> Result<SpeechConfigDto, String> {
        Self::get_speech_config_impl(this).await
    }

    /// Updates speech settings via `set_daemon_config_request` and returns the redacted snapshot.
    ///
    /// Set `clearOpenaiApiKey: true` to transmit explicit JSON `null` clearing `speech.openai.apiKey`.
    pub async fn update_speech_config(
        this: Instance<Self>,
        patch: SpeechConfigPatchInputDto,
    ) -> Result<SpeechConfigDto, String> {
        Self::update_speech_config_impl(this, patch).await
    }

    /// Lists local `sherpa-onnx` speech models (`speech.local_models.list.request`).
    pub async fn list_local_speech_models(
        this: Instance<Self>,
    ) -> Result<LocalSpeechModelsListResultDto, String> {
        Self::list_local_speech_models_impl(this).await
    }

    /// Downloads a local speech model by catalog ID (`speech.local_models.download.request`).
    pub async fn download_local_speech_model(
        this: Instance<Self>,
        model_id: String,
    ) -> Result<LocalSpeechModelActionResultDto, String> {
        Self::download_local_speech_model_impl(this, model_id).await
    }

    /// Deletes a local speech model by catalog ID (`speech.local_models.delete.request`).
    pub async fn delete_local_speech_model(
        this: Instance<Self>,
        model_id: String,
    ) -> Result<LocalSpeechModelActionResultDto, String> {
        Self::delete_local_speech_model_impl(this, model_id).await
    }

    /// Starts a streaming dictation session (`dictation_stream_start`), opens audio capture
    /// through the OS audio stack (or explicit `useSynthetic: true` synthetic pipeline),
    /// streams 16 kHz PCM16LE mono chunks, and acquires `KeepAwake`.
    pub async fn start_dictation(
        this: Instance<Self>,
        input: DictationStartInputDto,
    ) -> Result<DictationStateDto, String> {
        Self::start_dictation_impl(this, input).await
    }

    /// Injects deterministic base64 PCM16LE audio into the active synthetic dictation capture
    /// pipeline, updating the native RMS level meter immediately.
    pub fn push_synthetic_dictation_pcm_base64(
        &self,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        self.push_synthetic_dictation_pcm_base64_impl(pcm16le_base64, source_rate_hz)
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
        self.push_synthetic_dictation_sine_impl(
            frequency_hz,
            duration_ms,
            amplitude,
            source_rate_hz,
        )
    }

    /// Mutes or unmutes application audio output playback on this host (e.g. while dictating).
    pub fn set_audio_output_muted(&self, muted: bool) {
        self.set_audio_output_muted_impl(muted)
    }

    /// Returns whether application audio output playback is currently muted on this host.
    #[getter]
    pub fn audio_output_muted(&self) -> bool {
        self.audio_output_muted_impl()
    }

    /// Stops capture, flushes any remaining audio chunks, finishes the active dictation stream
    /// (`dictation_stream_finish`), and returns updated state.
    ///
    /// If zero chunks were captured, cancels cleanly and releases `KeepAwake` immediately so the
    /// daemon does not stall waiting for chunk `0`.
    pub async fn finish_dictation(this: Instance<Self>) -> Result<DictationStateDto, String> {
        Self::finish_dictation_impl(this).await
    }

    /// Cancels the active dictation stream (`dictation_stream_cancel`), clears buffers, and
    /// releases its `KeepAwake` lease.
    pub async fn cancel_dictation(this: Instance<Self>) -> Result<(), String> {
        Self::cancel_dictation_impl(this).await
    }

    /// Returns a read-only snapshot of the Rust-owned dictation stream state.
    pub fn dictation_state(&self) -> DictationStateDto {
        self.dictation_state_impl()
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
        Self::set_voice_mode_impl(this, enabled, agent_id, use_synthetic).await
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
        Self::send_voice_pcm_base64_impl(this, pcm16le_base64, source_rate_hz, is_last).await
    }

    /// Mutes or unmutes outbound microphone capture for the active Realtime Voice session.
    pub fn set_voice_muted(&self, muted: bool) {
        self.set_voice_muted_impl(muted)
    }

    /// Aborts the current Realtime Voice assistant turn (`abort_request`) and IMMEDIATELY
    /// flushes the local TTS playback queue.
    pub async fn abort_voice_turn(this: Instance<Self>) -> Result<(), String> {
        Self::abort_voice_turn_impl(this).await
    }

    /// Acknowledges playback completion of an `audio_output` item (`audio_played`).
    pub async fn ack_audio_played(this: Instance<Self>, id: String) -> Result<(), String> {
        Self::ack_audio_played_impl(this, id).await
    }

    /// Suspends active Realtime Voice and Dictation (e.g. background, lock screen, panel close):
    /// flushes local playback queue, stops level metering, releases `KeepAwake`, and notifies the
    /// daemon when still connected.
    pub async fn suspend_voice_session(
        this: Instance<Self>,
        reason: Option<String>,
    ) -> Result<(), String> {
        Self::suspend_voice_session_impl(this, reason).await
    }

    /// Returns a read-only snapshot of the Rust-owned Realtime Voice session state.
    pub fn voice_session_state(&self) -> VoiceSessionStateDto {
        self.voice_session_state_impl()
    }

    /// Runs the native RMS level meter pump, pushing normalized levels (`0.0..=1.0`) directly
    /// into an NSH `AnimatedValue` without per-frame TSX `signal.set()` calls.
    pub async fn run_voice_level_meter(this: Instance<Self>, target: AnimatedRef) {
        Self::run_voice_level_meter_impl(this, target).await
    }

    /// Detaches any bound native `AnimatedValue` voice level meter loop for this host.
    pub fn unbind_voice_level_meter(&self) {
        self.unbind_voice_level_meter_impl()
    }

    /// Subscribes to structured `VoiceSpeech` inbound events (`dictation_stream_*`,
    /// `voice_input_state`, `transcription_result`, `assistant_chunk`, `audio_output`).
    pub fn on_voice_speech_event(
        &self,
        #[args(event)] listener: Callback<VoiceSpeechEventDto>,
    ) -> Result<Stop, String> {
        self.on_voice_speech_event_impl(listener)
    }

    /// Fetches the plugin catalog, attaching local `(pluginId, sha256)` cached bundles
    /// from [`PluginBundleCache`] by default so the daemon skips redundant downloads.
    pub async fn get_plugin_catalog(
        this: Instance<Self>,
        include_cached_bundles: Option<bool>,
    ) -> Result<PluginCatalogGetResultDto, String> {
        Self::get_plugin_catalog_impl(this, include_cached_bundles).await
    }

    /// Lists all installed plugins and updates Rust's single-writer plugin snapshot.
    pub async fn list_plugins(this: Instance<Self>) -> Result<PluginListResultDto, String> {
        Self::list_plugins_impl(this).await
    }

    /// Updates the host-wide third-party **Plugin** trust gate (`set_daemon_config_request`
    /// with `{ pluginsEnabled: enabled }`).
    pub async fn set_plugins_enabled(this: Instance<Self>, enabled: bool) -> Result<bool, String> {
        Self::set_plugins_enabled_impl(this, enabled).await
    }

    /// Reads the bounded redacted tail log ring buffer for one plugin.
    pub async fn get_plugin_logs(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginLogsGetResultDto, String> {
        Self::get_plugin_logs_impl(this, plugin_id).await
    }

    /// Inspects a local plugin directory manifest without installing or running code.
    pub async fn inspect_plugin_directory(
        this: Instance<Self>,
        path: String,
    ) -> Result<PluginDirectoryInspectResultDto, String> {
        Self::inspect_plugin_directory_impl(this, path).await
    }

    /// Installs a plugin from a local directory path (`plugin.directory.install.request`).
    pub async fn install_plugin_directory(
        this: Instance<Self>,
        input: PluginDirectoryInstallInputDto,
    ) -> Result<PluginActionResultDto, String> {
        Self::install_plugin_directory_impl(this, input).await
    }

    /// Installs a plugin from a managed source (`plugin.source.install.request`).
    pub async fn install_plugin_source(
        this: Instance<Self>,
        input: PluginSourceInstallInputDto,
    ) -> Result<PluginActionResultDto, String> {
        Self::install_plugin_source_impl(this, input).await
    }

    /// Checks managed source status for one or all installed plugins.
    pub async fn get_plugin_source_status(
        this: Instance<Self>,
        plugin_id: Option<String>,
    ) -> Result<PluginSourceStatusResultDto, String> {
        Self::get_plugin_source_status_impl(this, plugin_id).await
    }

    /// Lists configured Open Registries (`plugin.registry.list.request`).
    pub async fn list_plugin_registries(
        this: Instance<Self>,
    ) -> Result<PluginRegistryListResultDto, String> {
        Self::list_plugin_registries_impl(this).await
    }

    /// Fetches detailed listings for a configured Open Registry (`plugin.registry.get.request`).
    pub async fn get_plugin_registry(
        this: Instance<Self>,
        id: String,
    ) -> Result<PluginRegistryGetResultDto, String> {
        Self::get_plugin_registry_impl(this, id).await
    }

    /// Generates reviewable managed source update proposals prior to confirmation.
    pub async fn preview_plugin_source_update(
        this: Instance<Self>,
        input: PluginSourceUpdatePreviewInputDto,
    ) -> Result<PluginSourceUpdatePreviewResultDto, String> {
        Self::preview_plugin_source_update_impl(this, input).await
    }

    /// Applies user-confirmed managed source update proposals (`plugin.source.update.apply.request`).
    pub async fn apply_plugin_source_update(
        this: Instance<Self>,
        input: PluginSourceUpdateApplyInputDto,
    ) -> Result<PluginSourceUpdateApplyResultDto, String> {
        Self::apply_plugin_source_update_impl(this, input).await
    }

    /// Reloads a plugin atomically (`plugin.reload.request`), preserving the old instance on failure.
    pub async fn reload_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        Self::reload_plugin_impl(this, plugin_id).await
    }

    /// Enables an installed plugin (`plugin.enable.request`).
    pub async fn enable_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        Self::enable_plugin_impl(this, plugin_id).await
    }

    /// Disables an installed plugin (`plugin.disable.request`).
    pub async fn disable_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginActionResultDto, String> {
        Self::disable_plugin_impl(this, plugin_id).await
    }

    /// Toggles the fail-closed `required` flag for an installed plugin (`plugin.set_required.request`).
    pub async fn set_plugin_required(
        this: Instance<Self>,
        plugin_id: String,
        required: bool,
    ) -> Result<PluginSetRequiredResultDto, String> {
        Self::set_plugin_required_impl(this, plugin_id, required).await
    }

    /// Removes an installed plugin (`plugin.remove.request`), retaining its persistent data dir.
    pub async fn remove_plugin(
        this: Instance<Self>,
        plugin_id: String,
    ) -> Result<PluginRemoveResultDto, String> {
        Self::remove_plugin_impl(this, plugin_id).await
    }

    /// Invokes a plugin RPC method with either JSON input or a top-level-only binary payload.
    ///
    /// Rejects requests supplying both `inputJson` and `binaryBase64` to enforce the
    /// `0x20`–`0x22` top-level-only binary rule before sending.
    pub async fn invoke_plugin_rpc(
        this: Instance<Self>,
        input: PluginRpcInvokeInputDto,
    ) -> Result<PluginRpcInvokeResultDto, String> {
        Self::invoke_plugin_rpc_impl(this, input).await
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
        Self::invoke_plugin_rpc_binary_impl(this, plugin_id, method, payload_base64, timeout_ms)
            .await
    }

    /// Starts a dedicated per-caller plugin RPC subscription (`plugin.rpc.subscribe.request`).
    pub async fn subscribe_plugin_rpc(
        this: Instance<Self>,
        input: PluginRpcInvokeInputDto,
    ) -> Result<PluginRpcSubscribeResultDto, String> {
        Self::subscribe_plugin_rpc_impl(this, input).await
    }

    /// Detaches a tracked plugin RPC subscription from Rust's local registry.
    ///
    /// Note: the `Plugins` wire protocol (`v0.22.4`, 19 inbound) defines no
    /// `plugin.rpc.unsubscribe.request` tag, so this cleans up client-side tracking only.
    pub fn unsubscribe_plugin_rpc(&self, subscription_id: String) -> bool {
        self.unsubscribe_plugin_rpc_impl(subscription_id)
    }

    /// Lists registered authentication sources (`authentication.list_sources.request`).
    pub async fn list_auth_sources(
        this: Instance<Self>,
        subscribe: Option<bool>,
    ) -> Result<AuthenticationListSourcesResultDto, String> {
        Self::list_auth_sources_impl(this, subscribe).await
    }

    /// Starts an interactive authentication attempt (`authentication.start.request`).
    pub async fn start_auth_attempt(
        this: Instance<Self>,
        input: AuthenticationStartInputDto,
    ) -> Result<AuthenticationStartResultDto, String> {
        Self::start_auth_attempt_impl(this, input).await
    }

    /// Observes an active authentication attempt (`authentication.observe_attempt.request`).
    pub async fn observe_auth_attempt(
        this: Instance<Self>,
        attempt_id: String,
    ) -> Result<AuthenticationObserveAttemptResultDto, String> {
        Self::observe_auth_attempt_impl(this, attempt_id).await
    }

    /// Submits interactive prompt input for an authentication attempt without logging secrets.
    pub async fn submit_auth_input(
        this: Instance<Self>,
        input: AuthenticationInputDto,
    ) -> Result<AuthenticationInputResultDto, String> {
        Self::submit_auth_input_impl(this, input).await
    }

    /// Cancels an active authentication attempt (`authentication.cancel.request`).
    pub async fn cancel_auth_attempt(
        this: Instance<Self>,
        attempt_id: String,
    ) -> Result<AuthenticationCancelResultDto, String> {
        Self::cancel_auth_attempt_impl(this, attempt_id).await
    }

    /// Disconnects an authentication source (`authentication.disconnect.request`).
    pub async fn disconnect_auth_source(
        this: Instance<Self>,
        source_id: String,
    ) -> Result<AuthenticationDisconnectResultDto, String> {
        Self::disconnect_auth_source_impl(this, source_id).await
    }

    /// Subscribes to `plugin.rpc.event` and `0x20 Event` binary plugin subscription frames.
    pub fn on_plugin_rpc_event(
        &self,
        #[args(event)] listener: Callback<PluginRpcEventDto>,
    ) -> Result<Stop, String> {
        self.on_plugin_rpc_event_impl(listener)
    }

    /// Subscribes to `plugin.rpc.closed` events.
    pub fn on_plugin_rpc_closed(
        &self,
        #[args(event)] listener: Callback<PluginRpcClosedDto>,
    ) -> Result<Stop, String> {
        self.on_plugin_rpc_closed_impl(listener)
    }

    /// Subscribes to `authentication.sources.update` events.
    pub fn on_auth_sources_update(
        &self,
        #[args(event)] listener: Callback<AuthenticationSourcesUpdateDto>,
    ) -> Result<Stop, String> {
        self.on_auth_sources_update_impl(listener)
    }

    /// Subscribes to `authentication.attempt.update` events.
    pub fn on_auth_attempt_update(
        &self,
        #[args(event)] listener: Callback<AuthenticationAttemptUpdateDto>,
    ) -> Result<Stop, String> {
        self.on_auth_attempt_update_impl(listener)
    }

    /// Returns a read-only snapshot of Rust-owned installed plugin summaries for this host.
    pub fn plugins_snapshot(&self) -> Vec<PluginSummaryDto> {
        self.plugins_snapshot_impl()
    }

    /// Returns a read-only snapshot of recent `plugin.notification` events for this host.
    pub fn plugin_notifications(&self) -> Vec<PluginNotificationDto> {
        self.plugin_notifications_impl()
    }

    /// Returns a read-only snapshot of Rust-owned authentication sources for this host.
    pub fn auth_sources_snapshot(&self) -> Vec<AuthenticationSourceDto> {
        self.auth_sources_snapshot_impl()
    }

    /// Executes a raw session RPC with explicit idempotency and timeout control.
    pub async fn raw_rpc(
        this: Instance<Self>,
        message: Value,
        idempotent: bool,
        timeout_ms: Option<u64>,
    ) -> Result<Value, String> {
        Self::raw_rpc_impl(this, message, idempotent, timeout_ms).await
    }

    /// Sends a reply-less session notification frame (for example `client_heartbeat`
    /// or `register_push_token`) without registering a pending RPC waiter.
    pub fn send_notification(&self, message: Value) -> Result<(), String> {
        self.send_notification_impl(message)
    }
}

pub(crate) fn host_id_from(this: &Instance<HostApi>) -> Result<String, String> {
    if this.is_disposed() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "HostApi is disposed",
            false,
        ));
    }
    Ok(this.with(|s| s.host_id.clone()))
}

pub(super) fn require_workflow_feature(this: &Instance<HostApi>) -> Result<String, String> {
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
