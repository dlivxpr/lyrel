//! Narrow typed DTOs and pure JSON parsers for Slice 2 Worktree, Archive/Recovery,
//! Project Config optimistic locking, Multi-Provider, Provider Instances, and CLI lifecycle.

use nsh_core::prelude::*;
use serde_json::Value;

/// Action taken when creating a managed **Worktree** from a chosen base **Branch**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum WorktreeBranchAction {
    /// Start a new branch from `base_ref` (`git worktree add -b <branch> <path> <base_ref>`).
    BranchOff,
    /// Check out an existing branch directly (`git worktree add <path> <branch>`).
    CheckOut,
}

impl WorktreeBranchAction {
    /// Returns the daemon wire string (`"branch_off"` or `"check_out"`).
    pub const fn wire_str(self) -> &'static str {
        match self {
            Self::BranchOff => "branch_off",
            Self::CheckOut => "check_out",
        }
    }
}

/// Branch suggestions returned by `branch_suggestions_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct BranchSuggestionsDto {
    /// Matching local/remote branch names.
    pub branches: Vec<String>,
}

/// Branch name validation result returned by `validate_branch_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ValidateBranchDto {
    /// Evaluated branch name.
    pub branch: String,
    /// Whether the branch name is valid for Git.
    pub valid: bool,
}

/// Discovered Git **Worktree** entry returned by `checkout.worktrees.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiscoveredWorktreeDto {
    /// Absolute worktree directory path.
    pub path: String,
    /// Checked-out commit SHA, when present.
    pub head: Option<String>,
    /// Attached short branch name, when present.
    pub branch: Option<String>,
    /// `true` when HEAD is detached.
    pub detached: bool,
    /// `true` when locked in Git.
    pub locked: bool,
    /// `true` when prunable by Git.
    pub prunable: bool,
    /// `true` when this is the main repository checkout.
    pub is_main: bool,
    /// `true` when managed by Lyrel inside `$LYREL_HOME/worktrees/`.
    pub managed: bool,
    /// Ownership marker source (`"lyrel"` or `"paseo"`), when present.
    pub owned_by: Option<String>,
    /// Owning workspace ID recorded in the marker, when present.
    pub workspace_id: Option<String>,
}

/// Input DTO for creating a new managed **Worktree** **Workspace**.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CreateWorktreeWorkspaceInputDto {
    /// Main repository root directory path.
    pub repo_root: String,
    /// Optional owning project ID.
    pub project_id: Option<String>,
    /// Optional custom workspace title.
    pub title: Option<String>,
    /// Base branch or ref (`"HEAD"` if omitted).
    pub base_ref: String,
    /// Whether to **Branch off** a new branch or **Check out** the selected branch.
    pub branch_action: WorktreeBranchAction,
    /// Optional new branch name (for `branchOff`).
    pub branch_name: Option<String>,
    /// Optional idempotency key preventing duplicate worktree creation.
    pub idempotency_key: Option<String>,
}

/// Input DTO for attaching an **Existing worktree** as a **Workspace**.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AttachWorktreeWorkspaceInputDto {
    /// Absolute path to the existing linked Git worktree.
    pub worktree_path: String,
    /// Optional main repository root path.
    pub repo_root: Option<String>,
    /// Optional owning project ID.
    pub project_id: Option<String>,
    /// Optional custom workspace title.
    pub title: Option<String>,
    /// Optional idempotency key preventing duplicate attachment.
    pub idempotency_key: Option<String>,
}

/// Dirty-state summary returned inside archive inspection results.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct WorktreeDirtyReportDto {
    /// `true` when tracked or untracked changes exist.
    pub dirty: bool,
    /// `true` when HEAD is unborn (no initial commit yet).
    pub unborn_head: bool,
    /// Shortstat summary of tracked changes, when present.
    pub tracked_shortstat: Option<String>,
    /// Count of modified tracked files.
    pub tracked_files_changed: u32,
    /// Total untracked files discovered.
    pub untracked_total: u32,
    /// Number of untracked files scanned.
    pub untracked_scanned: u32,
    /// Number of non-binary untracked files inspected.
    pub untracked_text_files: u32,
    /// Number of untracked files skipped as binary or oversized.
    pub untracked_skipped_binary_or_large: u32,
    /// `true` if untracked count exceeded the inspection cap.
    pub untracked_truncated: bool,
    /// Sample of up to 20 untracked relative paths.
    pub untracked_sample: Vec<String>,
    /// Paths of nested linked worktrees inside this directory.
    pub nested_worktrees: Vec<String>,
}

/// Preflight archive consequence summary returned by `workspace.archive.inspect.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ArchiveInspectEntryDto {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Persisted **Workspace kind** (`"directory"`, `"local_checkout"`, `"worktree"`).
    pub kind: String,
    /// Backing class (`"external_directory"`, `"external_worktree"`, `"managed_directory"`, `"worktree"`).
    pub backing: String,
    /// `true` when archiving will attempt to remove the physical directory.
    pub will_remove_directory: bool,
    /// Optional warning code (`"worktree_dirty"`, `"directory.not_empty"`, `"nested_worktree_exists"`).
    pub warning_code: Option<String>,
    /// Dirty inspection summary for worktree backings.
    pub dirty: Option<WorktreeDirtyReportDto>,
    /// Active sibling workspace IDs sharing the same directory.
    pub shared_by_active_workspaces: Vec<String>,
}

/// Result DTO returned by `archive_workspace_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ArchiveWorkspaceResultDto {
    /// Archived workspace identifier.
    pub workspace_id: String,
    /// Archive timestamp (ISO-8601), when recorded.
    pub archived_at: Option<String>,
    /// `true` if the backing directory was removed from disk.
    pub directory_removed: bool,
    /// `true` if a managed directory/worktree was intentionally left behind.
    pub directory_left_behind: bool,
    /// Stable reason code when `directory_left_behind == true`.
    pub left_behind_reason: Option<String>,
    /// Kept-commit Git ref (`refs/lyrel/kept-commits/<sha>`) written prior to removal.
    pub kept_ref: Option<String>,
    /// Count of teardown hook commands that succeeded.
    pub teardown_ok_count: u32,
    /// Count of teardown hook commands that failed.
    pub teardown_failed_count: u32,
}

/// Archived workspace summary entry returned by `workspace.archive.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ArchivedWorkspaceSummaryDto {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Display name or custom title.
    pub display_name: String,
    /// Custom workspace title, when set.
    pub title: Option<String>,
    /// Original directory path.
    pub cwd: String,
    /// Persisted **Workspace kind**.
    pub kind: String,
    /// Backing classification string.
    pub backing: String,
    /// Checked-out branch name, when recorded.
    pub branch: Option<String>,
    /// Archive timestamp (ISO-8601), when recorded.
    pub archived_at: Option<String>,
    /// Whether the managed directory was left behind on archive.
    pub directory_left_behind: bool,
    /// Kept-commit ref recorded during archive, when present.
    pub kept_ref: Option<String>,
}

/// Recovery inspection result returned by `workspace.recovery.inspect.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RecoveryInspectResultDto {
    /// Workspace identifier.
    pub workspace_id: String,
    /// `true` if currently archived.
    pub archived: bool,
    /// Original workspace directory path.
    pub cwd: String,
    /// `true` if the original directory still exists on disk.
    pub directory_exists: bool,
    /// Main repository root path, when known.
    pub repo_root: Option<String>,
    /// Kept commit SHA recorded at archive time, when present.
    pub kept_commit_sha: Option<String>,
    /// Live kept-commit ref (`refs/lyrel/kept-commits/` or `refs/paseo/kept-commits/`).
    pub kept_ref: Option<String>,
    /// `true` if the recorded branch still exists locally.
    pub branch_exists: bool,
    /// `true` if undo/restore can succeed.
    pub can_restore: bool,
    /// Strategy (`"unarchive_only"`, `"recreate_worktree"`, or `"unavailable"`).
    pub restore_mode: String,
    /// `true` if the managed directory was left behind during archive.
    pub directory_left_behind: bool,
}

/// Optimistic concurrency revision token for `lyrel.json` / `paseo.json`.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ProjectConfigRevisionDto {
    /// Modification timestamp in epoch milliseconds.
    pub mtime_ms: f64,
    /// File length in bytes.
    pub size: u64,
}

/// Result DTO returned by `read_project_config_request`.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ProjectConfigReadResultDto {
    /// Repository root path echoed by daemon.
    pub repo_root: String,
    /// `true` when the config read succeeded.
    pub ok: bool,
    /// JSON-serialized raw project config object (`null` if no config file exists).
    pub config_json: Option<String>,
    /// Revision token for optimistic locking on subsequent writes.
    pub revision: Option<ProjectConfigRevisionDto>,
    /// Whether the config file has uncommitted git modifications affecting worktree setup.
    pub has_uncommitted_worktree_setup_changes: bool,
    /// Structured daemon error code when `ok == false`.
    pub error_code: Option<String>,
}

/// Result DTO returned by `write_project_config_request` (surfaces `stale_project_config`).
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ProjectConfigWriteResultDto {
    /// Repository root path echoed by daemon.
    pub repo_root: String,
    /// `true` when the atomic write succeeded.
    pub ok: bool,
    /// `true` when rejected with a **Stale-write conflict** (`stale_project_config`).
    pub stale_conflict: bool,
    /// JSON-serialized saved config object when `ok == true`.
    pub config_json: Option<String>,
    /// Updated revision token when `ok == true`.
    pub revision: Option<ProjectConfigRevisionDto>,
    /// Current revision on disk when rejected with `stale_project_config`.
    pub current_revision: Option<ProjectConfigRevisionDto>,
    /// Structured daemon error code when `ok == false`.
    pub error_code: Option<String>,
}

/// Registered **Provider** (or **Provider instance**) summary returned by `list_available_providers_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AvailableProviderDto {
    /// Provider or instance identifier.
    pub provider: String,
    /// Human-readable display label.
    pub label: Option<String>,
    /// Short provider description.
    pub description: Option<String>,
    /// Setup/troubleshooting documentation URL.
    pub docs_url: Option<String>,
    /// Default mode ID for new sessions, when applicable.
    pub default_mode_id: Option<String>,
    /// Whether the provider reports itself as available right now.
    pub available: bool,
    /// Parent provider ID when derived (`extends`) or `"acp"` for custom command providers.
    pub extends: Option<String>,
    /// Optional human-readable display name.
    pub display_name: Option<String>,
    /// Snapshot refresh policy (`"background"` or `"on_demand"`).
    pub catalog_refresh: Option<String>,
    /// Whether the provider supports native Lyrel tool injection.
    pub supports_native_paseo_tools: bool,
    /// Whether the provider exposes CLI `inspect` / `checkForUpdates` / `update` hooks.
    pub has_installation_hooks: bool,
    /// Whether explicit configuration is required before starting sessions.
    pub requires_configuration: bool,
    /// Whether this built-in provider is disabled by default and requires explicit opt-in.
    pub requires_opt_in: bool,
    /// Whether this provider is currently enabled in configuration.
    pub enabled: bool,
    /// Whether the provider's binary/runtime is installed on the host, independent of opt-in.
    pub installed: bool,
    /// Provider readiness status (`"ready" | "loading" | "error" | "unavailable"`).
    pub status: Option<String>,
    /// Diagnostic summary when unavailable or errored.
    pub diagnostic: Option<String>,
}

/// Input DTO for switching an existing agent session to another provider (`agent.provider.switch.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SwitchAgentProviderInputDto {
    /// Target agent session identifier.
    pub agent_id: String,
    /// Target provider identifier.
    pub provider: String,
    /// Optional target model identifier.
    pub model: Option<String>,
    /// Optional target mode identifier.
    pub mode_id: Option<String>,
    /// Optional target thinking option identifier.
    pub thinking_option_id: Option<String>,
    /// Optional JSON-serialized provider options object.
    pub provider_options_json: Option<String>,
    /// Active turn handling (`"reject" | "interrupt"`).
    pub active_turn_behavior: Option<String>,
    /// Whether pending permissions may be auto-denied when interrupting.
    pub clear_pending_permissions: Option<bool>,
}

/// Input DTO for applying bundled agent configuration (`agent.config.apply.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ApplyAgentConfigInputDto {
    /// Target agent session identifier.
    pub agent_id: String,
    /// Optional model identifier (`""` or omitted leaves unchanged; pass `clear_model: true` to clear).
    pub model_id: Option<String>,
    /// When `true`, explicitly sends `"modelId": null`.
    pub clear_model: Option<bool>,
    /// Optional mode identifier.
    pub mode_id: Option<String>,
    /// Optional thinking option identifier.
    pub thinking_option_id: Option<String>,
    /// When `true`, explicitly sends `"thinkingOptionId": null`.
    pub clear_thinking: Option<bool>,
    /// Optional JSON-serialized provider options object.
    pub options_json: Option<String>,
    /// Optional expected current provider ID guard.
    pub expected_provider: Option<String>,
}

/// Diagnostic response DTO returned by `provider_diagnostic_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderDiagnosticDto {
    /// Provider identifier.
    pub provider: String,
    /// Diagnostic text for troubleshooting.
    pub diagnostic: String,
}

/// Persisted provider ordering & per-provider preferences (`lyrel.provider.preferences_*`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderPreferencesDto {
    /// Explicit provider display order.
    pub order: Vec<String>,
    /// JSON-serialized map of provider ID -> preference entry.
    pub overrides_json: String,
}

/// Input DTO for updating provider preferences (`lyrel.provider.preferences_set.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SetProviderPreferencesInputDto {
    /// When set, updates only this provider's preference entry.
    pub provider: Option<String>,
    /// Enablement override for `provider`.
    pub enabled: Option<bool>,
    /// JSON-serialized string-to-string custom env map for `provider`.
    pub custom_env_json: Option<String>,
    /// Custom CLI arguments for `provider`.
    pub custom_args: Option<Vec<String>>,
    /// Default model ID for `provider`.
    pub default_model: Option<String>,
    /// Default mode ID for `provider`.
    pub default_mode: Option<String>,
    /// Default thinking option ID for `provider`.
    pub default_thinking: Option<String>,
    /// JSON-serialized default provider options object for `provider`.
    pub provider_options_json: Option<String>,
    /// Explicit full order list (when updating whole `ProviderPreferences`).
    pub order: Option<Vec<String>>,
    /// JSON-serialized full overrides map (when updating whole `ProviderPreferences`).
    pub overrides_json: Option<String>,
}

/// Persisted **Provider instance** record returned by `lyrel.provider_instance.*`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderInstanceDto {
    /// Unique instance identifier.
    pub instance_id: String,
    /// Parent provider identifier that this instance extends.
    pub extends: String,
    /// Display name shown in **Agent controls** and Settings.
    pub display_name: String,
    /// JSON-serialized provider configuration overrides.
    pub config_json: String,
    /// Optional credentials directory path.
    pub credentials_dir: Option<String>,
    /// `true` when Lyrel created and owns `credentials_dir`.
    pub owns_directory: bool,
    /// `true` when deletion is in progress.
    pub deletion_pending: bool,
    /// Creation timestamp (ISO-8601).
    pub created_at: String,
    /// Last update timestamp (ISO-8601).
    pub updated_at: String,
}

/// Input DTO for creating a **Provider instance** (`lyrel.provider_instance.create.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CreateProviderInstanceInputDto {
    /// Lowercase identifier (`[a-z0-9][a-z0-9_-]{0,63}`).
    pub instance_id: String,
    /// Parent provider identifier (cannot extend another instance).
    pub extends: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Optional JSON object string of configuration overrides.
    pub config_json: Option<String>,
    /// Optional explicit external credentials directory (never deleted by Lyrel).
    pub credentials_dir: Option<String>,
    /// When `true` and `credentials_dir` is omitted, creates an isolated private credentials dir.
    pub isolate_credentials: Option<bool>,
}

/// Patch DTO for updating a **Provider instance** (`lyrel.provider_instance.update.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct UpdateProviderInstanceInputDto {
    /// Optional updated display name.
    pub display_name: Option<String>,
    /// Optional JSON object string replacing configuration overrides.
    pub config_json: Option<String>,
    /// Optional updated external credentials directory path.
    pub credentials_dir: Option<String>,
    /// When `true`, clears `credentials_dir` back to inherited credentials.
    pub clear_credentials_dir: Option<bool>,
    /// When `true` and no credentials dir is set, allocates an isolated private directory.
    pub isolate_credentials: Option<bool>,
}

/// CLI installation inspection result returned by `provider.installation.inspect.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderInstallationInfoDto {
    /// Provider identifier.
    pub provider: String,
    /// `true` if the CLI binary was found and responded cleanly.
    pub installed: bool,
    /// Resolved executable path, when found.
    pub binary_path: Option<String>,
    /// Reported version string, when detected.
    pub version: Option<String>,
    /// Install method hint (e.g. `"npm"`, `"brew"`, `"binary"`), when known.
    pub install_method: Option<String>,
    /// Latest known version, when reported.
    pub latest_version: Option<String>,
}

/// CLI update check result returned by `provider.installation.check_updates.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderUpdateCheckResultDto {
    /// Provider identifier.
    pub provider: String,
    /// Current installed version, when known.
    pub current_version: Option<String>,
    /// Latest available version, when detected.
    pub latest_version: Option<String>,
    /// `true` when an update is available.
    pub update_available: bool,
}

/// CLI update execution outcome returned by `provider.installation.update.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderUpdateOutcomeDto {
    /// Provider identifier.
    pub provider: String,
    /// `true` if update exited with status 0 and was not cancelled.
    pub success: bool,
    /// Process exit code, when available.
    pub exit_code: Option<i32>,
    /// Captured stdout/stderr output (bounded to `64 KiB`).
    pub output: String,
    /// `true` if output exceeded `64 KiB` and was truncated.
    pub truncated: bool,
    /// `true` if cancelled due to daemon shutdown.
    pub cancelled: bool,
    /// Total elapsed duration in milliseconds.
    pub duration_ms: u64,
    /// Error summary when `!success`.
    pub error: Option<String>,
}

// ── Pure JSON Decoders ───────────────────────────────────────────────────────

fn payload_of(resp: &Value) -> &Value {
    resp.get("payload").unwrap_or(resp)
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn req_str(v: &Value, key: &str) -> String {
    opt_str(v, key).unwrap_or_default()
}

fn opt_u32(v: &Value, key: &str) -> u32 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0) as u32
}

fn str_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_branch_suggestions(resp: &Value) -> BranchSuggestionsDto {
    let p = payload_of(resp);
    BranchSuggestionsDto {
        branches: str_vec(p, "branches"),
    }
}

pub fn parse_validate_branch(resp: &Value) -> ValidateBranchDto {
    let p = payload_of(resp);
    ValidateBranchDto {
        branch: req_str(p, "branch"),
        valid: p.get("valid").and_then(Value::as_bool).unwrap_or(false),
    }
}

pub fn parse_discovered_worktrees(resp: &Value) -> Vec<DiscoveredWorktreeDto> {
    let p = payload_of(resp);
    p.get("worktrees")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|w| DiscoveredWorktreeDto {
                    path: req_str(w, "path"),
                    head: opt_str(w, "head"),
                    branch: opt_str(w, "branch"),
                    detached: w.get("detached").and_then(Value::as_bool).unwrap_or(false),
                    locked: w.get("locked").and_then(Value::as_bool).unwrap_or(false),
                    prunable: w.get("prunable").and_then(Value::as_bool).unwrap_or(false),
                    is_main: w.get("isMain").and_then(Value::as_bool).unwrap_or(false),
                    managed: w.get("managed").and_then(Value::as_bool).unwrap_or(false),
                    owned_by: opt_str(w, "ownedBy"),
                    workspace_id: opt_str(w, "workspaceId"),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_dirty_report(v: &Value) -> WorktreeDirtyReportDto {
    WorktreeDirtyReportDto {
        dirty: v.get("dirty").and_then(Value::as_bool).unwrap_or(false),
        unborn_head: v
            .get("unbornHead")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        tracked_shortstat: opt_str(v, "trackedShortstat"),
        tracked_files_changed: opt_u32(v, "trackedFilesChanged"),
        untracked_total: opt_u32(v, "untrackedTotal"),
        untracked_scanned: opt_u32(v, "untrackedScanned"),
        untracked_text_files: opt_u32(v, "untrackedTextFiles"),
        untracked_skipped_binary_or_large: opt_u32(v, "untrackedSkippedBinaryOrLarge"),
        untracked_truncated: v
            .get("untrackedTruncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        untracked_sample: str_vec(v, "untrackedSample"),
        nested_worktrees: str_vec(v, "nestedWorktrees"),
    }
}

pub fn parse_archive_inspect(resp: &Value) -> Vec<ArchiveInspectEntryDto> {
    let p = payload_of(resp);
    p.get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| ArchiveInspectEntryDto {
                    workspace_id: req_str(e, "workspaceId"),
                    kind: req_str(e, "kind"),
                    backing: req_str(e, "backing"),
                    will_remove_directory: e
                        .get("willRemoveDirectory")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    warning_code: opt_str(e, "warningCode"),
                    dirty: e
                        .get("dirty")
                        .filter(|d| d.is_object())
                        .map(parse_dirty_report),
                    shared_by_active_workspaces: str_vec(e, "sharedByActiveWorkspaces"),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_archive_workspace_result(resp: &Value) -> ArchiveWorkspaceResultDto {
    let p = payload_of(resp);
    let ws = p.get("workspace").unwrap_or(&Value::Null);
    let (mut ok_count, mut fail_count) = (0u32, 0u32);
    if let Some(arr) = p.get("teardownResults").and_then(Value::as_array) {
        for r in arr {
            if r.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                ok_count += 1;
            } else {
                fail_count += 1;
            }
        }
    }
    ArchiveWorkspaceResultDto {
        workspace_id: opt_str(ws, "workspaceId")
            .or_else(|| opt_str(p, "workspaceId"))
            .unwrap_or_default(),
        archived_at: opt_str(ws, "archivedAt"),
        directory_removed: p
            .get("directoryRemoved")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        directory_left_behind: p
            .get("directoryLeftBehind")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        left_behind_reason: opt_str(p, "leftBehindReason"),
        kept_ref: opt_str(p, "keptRef")
            .or_else(|| ws.get("recovery").and_then(|r| opt_str(r, "keptRef"))),
        teardown_ok_count: ok_count,
        teardown_failed_count: fail_count,
    }
}

pub fn parse_archived_workspaces(resp: &Value) -> Vec<ArchivedWorkspaceSummaryDto> {
    let p = payload_of(resp);
    p.get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|w| ArchivedWorkspaceSummaryDto {
                    workspace_id: req_str(w, "workspaceId"),
                    display_name: opt_str(w, "title")
                        .or_else(|| opt_str(w, "displayName"))
                        .unwrap_or_else(|| req_str(w, "workspaceId")),
                    title: opt_str(w, "title"),
                    cwd: req_str(w, "cwd"),
                    kind: req_str(w, "kind"),
                    backing: req_str(w, "backing"),
                    branch: opt_str(w, "branch"),
                    archived_at: opt_str(w, "archivedAt"),
                    directory_left_behind: w
                        .get("directoryLeftBehind")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    kept_ref: w.get("recovery").and_then(|r| opt_str(r, "keptRef")),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_recovery_inspect(resp: &Value) -> RecoveryInspectResultDto {
    let p = payload_of(resp);
    let r = p.get("recovery").unwrap_or(p);
    RecoveryInspectResultDto {
        workspace_id: req_str(r, "workspaceId"),
        archived: r.get("archived").and_then(Value::as_bool).unwrap_or(false),
        cwd: req_str(r, "cwd"),
        directory_exists: r
            .get("directoryExists")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        repo_root: opt_str(r, "repoRoot"),
        kept_commit_sha: opt_str(r, "keptCommitSha"),
        kept_ref: opt_str(r, "keptRef"),
        branch_exists: r
            .get("branchExists")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        can_restore: r
            .get("canRestore")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        restore_mode: opt_str(r, "restoreMode").unwrap_or_else(|| "unavailable".to_owned()),
        directory_left_behind: r
            .get("directoryLeftBehind")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn parse_revision(v: &Value) -> Option<ProjectConfigRevisionDto> {
    let obj = v.as_object()?;
    let mtime_ms = obj.get("mtimeMs")?.as_f64()?;
    let size = obj.get("size")?.as_u64()?;
    Some(ProjectConfigRevisionDto { mtime_ms, size })
}

pub fn parse_project_config_read(resp: &Value) -> ProjectConfigReadResultDto {
    let p = payload_of(resp);
    let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let err = p.get("error");
    ProjectConfigReadResultDto {
        repo_root: req_str(p, "repoRoot"),
        ok,
        config_json: p
            .get("config")
            .filter(|c| !c.is_null())
            .and_then(|c| serde_json::to_string(c).ok()),
        revision: p.get("revision").and_then(parse_revision),
        has_uncommitted_worktree_setup_changes: p
            .get("hasUncommittedWorktreeSetupChanges")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        error_code: err.and_then(|e| opt_str(e, "code")),
    }
}

pub fn parse_project_config_write(resp: &Value) -> ProjectConfigWriteResultDto {
    let p = payload_of(resp);
    let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let err = p.get("error");
    let error_code = err.and_then(|e| opt_str(e, "code"));
    let stale_conflict = error_code.as_deref() == Some("stale_project_config");
    let current_revision = err
        .and_then(|e| e.get("currentRevision"))
        .and_then(parse_revision);
    ProjectConfigWriteResultDto {
        repo_root: req_str(p, "repoRoot"),
        ok,
        stale_conflict,
        config_json: p
            .get("config")
            .filter(|c| !c.is_null())
            .and_then(|c| serde_json::to_string(c).ok()),
        revision: p.get("revision").and_then(parse_revision),
        current_revision,
        error_code,
    }
}

pub fn parse_available_providers(resp: &Value) -> Vec<AvailableProviderDto> {
    let p = payload_of(resp);
    p.get("providers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| {
                    let available = item
                        .get("available")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let installed = item
                        .get("installed")
                        .and_then(Value::as_bool)
                        .unwrap_or(available);
                    AvailableProviderDto {
                        provider: req_str(item, "provider"),
                        label: opt_str(item, "label"),
                        description: opt_str(item, "description"),
                        docs_url: opt_str(item, "docsUrl"),
                        default_mode_id: opt_str(item, "defaultModeId"),
                        available,
                        extends: opt_str(item, "extends"),
                        display_name: opt_str(item, "displayName"),
                        catalog_refresh: opt_str(item, "catalogRefresh"),
                        supports_native_paseo_tools: item
                            .get("supportsNativePaseoTools")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        has_installation_hooks: item
                            .get("hasInstallationHooks")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        requires_configuration: item
                            .get("requiresConfiguration")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        requires_opt_in: item
                            .get("requiresOptIn")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        enabled,
                        installed,
                        status: opt_str(item, "status"),
                        diagnostic: opt_str(item, "diagnostic"),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_provider_diagnostic(resp: &Value) -> ProviderDiagnosticDto {
    let p = payload_of(resp);
    ProviderDiagnosticDto {
        provider: req_str(p, "provider"),
        diagnostic: req_str(p, "diagnostic"),
    }
}

pub fn parse_provider_preferences(resp: &Value) -> ProviderPreferencesDto {
    let p = payload_of(resp);
    let prefs = p.get("preferences").unwrap_or(p);
    let order = str_vec(prefs, "order");
    let overrides_json = prefs
        .get("overrides")
        .filter(|v| v.is_object())
        .and_then(|v| serde_json::to_string(v).ok())
        .unwrap_or_else(|| "{}".to_owned());
    ProviderPreferencesDto {
        order,
        overrides_json,
    }
}

pub fn parse_provider_instance_value(v: &Value) -> ProviderInstanceDto {
    let config_json = v
        .get("config")
        .filter(|c| !c.is_null())
        .and_then(|c| serde_json::to_string(c).ok())
        .unwrap_or_else(|| "{}".to_owned());
    ProviderInstanceDto {
        instance_id: req_str(v, "instanceId"),
        extends: req_str(v, "extends"),
        display_name: req_str(v, "displayName"),
        config_json,
        credentials_dir: opt_str(v, "credentialsDir"),
        owns_directory: v
            .get("ownsDirectory")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        deletion_pending: v
            .get("deletionPending")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        created_at: req_str(v, "createdAt"),
        updated_at: req_str(v, "updatedAt"),
    }
}

pub fn parse_provider_instances(resp: &Value) -> Vec<ProviderInstanceDto> {
    let p = payload_of(resp);
    p.get("instances")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_provider_instance_value).collect())
        .unwrap_or_default()
}

pub fn parse_provider_instance_single(resp: &Value) -> ProviderInstanceDto {
    let p = payload_of(resp);
    let inst = p.get("instance").unwrap_or(p);
    parse_provider_instance_value(inst)
}

pub fn parse_installation_info(resp: &Value) -> ProviderInstallationInfoDto {
    let p = payload_of(resp);
    let info = p.get("installation").unwrap_or(p);
    ProviderInstallationInfoDto {
        provider: req_str(info, "provider"),
        installed: info
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        binary_path: opt_str(info, "binaryPath"),
        version: opt_str(info, "version"),
        install_method: opt_str(info, "installMethod"),
        latest_version: opt_str(info, "latestVersion"),
    }
}

pub fn parse_update_check_result(resp: &Value) -> ProviderUpdateCheckResultDto {
    let p = payload_of(resp);
    let res = p.get("result").unwrap_or(p);
    ProviderUpdateCheckResultDto {
        provider: req_str(res, "provider"),
        current_version: opt_str(res, "currentVersion"),
        latest_version: opt_str(res, "latestVersion"),
        update_available: res
            .get("updateAvailable")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

pub fn parse_update_outcome(resp: &Value) -> ProviderUpdateOutcomeDto {
    let p = payload_of(resp);
    let out = p.get("outcome").unwrap_or(p);
    ProviderUpdateOutcomeDto {
        provider: req_str(out, "provider"),
        success: out.get("success").and_then(Value::as_bool).unwrap_or(false),
        exit_code: out
            .get("exitCode")
            .and_then(Value::as_i64)
            .map(|c| c as i32),
        output: req_str(out, "output"),
        truncated: out
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cancelled: out
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        duration_ms: out.get("durationMs").and_then(Value::as_u64).unwrap_or(0),
        error: opt_str(out, "error"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_archive_inspect_and_result_dtos() {
        let inspect = json!({
            "payload": {
                "entries": [{
                    "workspaceId": "ws_1",
                    "kind": "worktree",
                    "backing": "worktree",
                    "willRemoveDirectory": true,
                    "warningCode": "worktree_dirty",
                    "dirty": {
                        "dirty": true,
                        "unbornHead": false,
                        "trackedShortstat": "1 file changed, 2 insertions(+)",
                        "trackedFilesChanged": 1,
                        "untrackedTotal": 2,
                        "untrackedScanned": 2,
                        "untrackedTextFiles": 2,
                        "untrackedSkippedBinaryOrLarge": 0,
                        "untrackedTruncated": false,
                        "untrackedSample": ["notes.txt"],
                        "nestedWorktrees": []
                    },
                    "sharedByActiveWorkspaces": []
                }]
            }
        });
        let entries = parse_archive_inspect(&inspect);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].warning_code.as_deref(), Some("worktree_dirty"));
        assert!(entries[0].dirty.as_ref().unwrap().dirty);

        let archived = json!({
            "payload": {
                "workspace": {
                    "workspaceId": "ws_1",
                    "archivedAt": "2026-12-27T00:00:00.000Z"
                },
                "directoryRemoved": false,
                "directoryLeftBehind": true,
                "leftBehindReason": "referenced_by_active_workspace",
                "keptRef": "refs/lyrel/kept-commits/abc123",
                "teardownResults": [{ "ok": true }, { "ok": false }]
            }
        });
        let res = parse_archive_workspace_result(&archived);
        assert!(res.directory_left_behind);
        assert_eq!(
            res.left_behind_reason.as_deref(),
            Some("referenced_by_active_workspace")
        );
        assert_eq!(
            res.kept_ref.as_deref(),
            Some("refs/lyrel/kept-commits/abc123")
        );
        assert_eq!(res.teardown_ok_count, 1);
        assert_eq!(res.teardown_failed_count, 1);
    }

    #[test]
    fn parses_project_config_stale_conflict() {
        let resp = json!({
            "payload": {
                "repoRoot": "/repo",
                "ok": false,
                "error": {
                    "code": "stale_project_config",
                    "currentRevision": {
                        "mtimeMs": 1700000000.5,
                        "size": 128
                    }
                }
            }
        });
        let parsed = parse_project_config_write(&resp);
        assert!(!parsed.ok);
        assert!(parsed.stale_conflict);
        assert_eq!(parsed.error_code.as_deref(), Some("stale_project_config"));
        assert_eq!(parsed.current_revision.unwrap().size, 128);
    }

    #[test]
    fn parses_provider_instance_and_cli_lifecycle_dtos() {
        let inst_resp = json!({
            "payload": {
                "instances": [{
                    "instanceId": "claude-work",
                    "extends": "claude",
                    "displayName": "Claude Work",
                    "config": { "model": "sonnet" },
                    "credentialsDir": "/tmp/creds",
                    "ownsDirectory": true,
                    "deletionPending": false,
                    "createdAt": "2026-12-27T00:00:00Z",
                    "updatedAt": "2026-12-27T00:00:00Z"
                }]
            }
        });
        let list = parse_provider_instances(&inst_resp);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].instance_id, "claude-work");
        assert!(list[0].owns_directory);

        let upd = json!({
            "payload": {
                "outcome": {
                    "provider": "claude",
                    "success": true,
                    "exitCode": 0,
                    "output": "updated",
                    "truncated": false,
                    "cancelled": false,
                    "durationMs": 420
                }
            }
        });
        let parsed = parse_update_outcome(&upd);
        assert!(parsed.success);
        assert_eq!(parsed.duration_ms, 420);
    }

    #[test]
    fn parses_enriched_available_providers_preferences_and_diagnostics() {
        let avail_resp = json!({
            "payload": {
                "providers": [{
                    "provider": "claude",
                    "name": "Claude Code",
                    "label": "Claude Code",
                    "description": "Anthropic coding agent",
                    "docsUrl": "https://docs.anthropic.com",
                    "defaultModeId": "default",
                    "enabled": true,
                    "requiresOptIn": false,
                    "requiresConfiguration": false,
                    "available": true,
                    "installed": true,
                    "hasInstallationHooks": true,
                    "status": "ready",
                    "modes": [{
                        "id": "bypassPermissions",
                        "label": "Bypass Permissions",
                        "icon": "danger",
                        "colorTier": "danger",
                        "permissionTier": "unattended",
                        "isUnattended": true
                    }]
                }]
            }
        });
        let providers = parse_available_providers(&avail_resp);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].provider, "claude");
        assert_eq!(providers[0].label.as_deref(), Some("Claude Code"));
        assert_eq!(providers[0].default_mode_id.as_deref(), Some("default"));
        assert_eq!(providers[0].status.as_deref(), Some("ready"));
        assert!(providers[0].enabled);
        assert!(providers[0].installed);
        assert!(providers[0].has_installation_hooks);

        let prefs_resp = json!({
            "payload": {
                "preferences": {
                    "order": ["omp", "pi", "kimi"],
                    "overrides": {
                        "kimi": {
                            "enabled": true,
                            "defaultModel": "kimi-k2"
                        }
                    }
                }
            }
        });
        let prefs = parse_provider_preferences(&prefs_resp);
        assert_eq!(prefs.order, vec!["omp", "pi", "kimi"]);
        assert!(prefs.overrides_json.contains("kimi-k2"));

        let diag_resp = json!({
            "payload": {
                "provider": "omp",
                "diagnostic": "omp binary OK"
            }
        });
        let diag = parse_provider_diagnostic(&diag_resp);
        assert_eq!(diag.provider, "omp");
        assert_eq!(diag.diagnostic, "omp binary OK");
    }
}
