//! Worktree lifecycle, ownership markers (`lyrel/worktree.json` with `paseo/worktree.json`
//! read-compat), 3-class `WorkspaceBacking` safe archiving, kept-commit protection
//! (`refs/lyrel/kept-commits/<sha>`), and recovery/undo transactions.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::file_guard::{relative_inside_root, resolve_best_effort};
use crate::git_cli::{
    GitError, GitRunOptions, GitWorktreeEntry, SAFE_INSPECT_CONFIG, absolute_git_dir,
    commit_exists, current_branch, find_kept_commit_ref, head_commit, inspect_git_directory,
    is_worktree_untrusted, list_worktrees, local_branch_exists, normalize_path_key, run_git,
    run_git_checked, update_kept_commit_ref, validate_branch_name,
};
use crate::project_config::{
    HookCommandResult, run_worktree_setup_commands, run_worktree_teardown_commands,
};
use crate::workspaces::{
    WorkspaceError, WorkspaceKind, WorkspaceRecord, WorkspaceRecoveryMeta, WorkspaceRegistry,
};
use crate::worktree_include::{
    RejectedIncludeFile, WORKTREE_INCLUDE_FILENAME, WorktreeIncludeReport, apply_worktree_include,
};

/// Maximum number of untracked files inspected during non-force dirty checks.
pub const MAX_UNTRACKED_SCAN_FILES: usize = 500;

/// Maximum per-file byte size inspected for non-binary untracked content (`512 KiB`).
pub const MAX_UNTRACKED_FILE_BYTES: u64 = 512 * 1024;

/// Relative path inside a worktree's git dir for Lyrel's atomic ownership marker.
pub const LYREL_WORKTREE_MARKER_REL: &str = "lyrel/worktree.json";

/// Legacy Paseo ownership marker relative path supported for read compatibility.
pub const PASEO_WORKTREE_MARKER_REL: &str = "paseo/worktree.json";

/// Backing string constants stored on [`WorkspaceRecord::backing`].
pub const BACKING_EXTERNAL_DIRECTORY: &str = "external_directory";
pub const BACKING_EXTERNAL_WORKTREE: &str = "external_worktree";
pub const BACKING_MANAGED_DIRECTORY: &str = "managed_directory";
pub const BACKING_MANAGED_WORKTREE: &str = "worktree";

/// Action taken when creating a new worktree from a chosen base branch/ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchAction {
    /// Start a new branch off the base ref (`git worktree add -b <new_branch> <path> <base_ref>`).
    BranchOff,
    /// Check out an existing branch directly (`git worktree add <path> <branch>`).
    CheckOut,
}

/// Create-time **Isolation** choice (strictly decoupled from persistent [`WorkspaceKind`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceIsolation {
    /// Work directly in the chosen project directory (auto-detects `directory` / `local_checkout` / `worktree`).
    ProjectDirectory { cwd: PathBuf },
    /// Create a managed Git worktree under `$LYREL_HOME/worktrees/`.
    NewWorktree {
        repo_root: PathBuf,
        base_ref: String,
        branch_action: BranchAction,
        branch_name: Option<String>,
    },
    /// Attach an existing external (or previously created) Git worktree. Never deleted on archive.
    ExistingWorktree {
        worktree_path: PathBuf,
        repo_root: Option<PathBuf>,
    },
}

/// Three-class safe archive backing model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceBacking {
    /// External directory, local checkout, or external worktree — disk dir is NEVER deleted.
    ExternalDirectoryBacking { path: PathBuf },
    /// Managed directory strictly matching `$LYREL_HOME/workspaces/<workspace_id>`.
    ManagedDirectoryBacking { path: PathBuf },
    /// Managed Git worktree under `$LYREL_HOME/worktrees/` with ownership verification.
    WorktreeBacking {
        path: PathBuf,
        repo_root: Option<PathBuf>,
        owned_marker: Option<Box<WorktreeOwnershipMarker>>,
    },
}

/// Atomic ownership marker stored at `<worktree-git-dir>/lyrel/worktree.json`
/// (read-compatible with `paseo/worktree.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeOwnershipMarker {
    /// Marker schema version.
    #[serde(default = "default_marker_version")]
    pub schema_version: u32,
    /// Managed worktree identifier.
    pub worktree_id: String,
    /// Owning workspace identifier, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Owning project identifier, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Main repository root owning the object database.
    pub repo_root: String,
    /// Absolute worktree directory path.
    pub worktree_path: String,
    /// Checked-out branch name at creation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Base ref selected at creation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// Owner identifier (`"lyrel"` or `"paseo"` when loaded from legacy marker).
    #[serde(default)]
    pub managed_by: String,
}

fn default_marker_version() -> u32 {
    1
}

/// Result of inspecting a worktree's dirty status for safe archiving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDirtyReport {
    /// `true` if any tracked or untracked changes exist.
    pub dirty: bool,
    /// `true` when HEAD is unborn (initial commit has not been made yet).
    pub unborn_head: bool,
    /// Shortstat summary from `git diff --shortstat HEAD` (or combined staged+unstaged for unborn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked_shortstat: Option<String>,
    /// Number of tracked files changed (parsed from shortstat).
    pub tracked_files_changed: usize,
    /// Total untracked files reported by `git ls-files --others --exclude-standard -z`.
    pub untracked_total: usize,
    /// Number of untracked files inspected (capped at `500`).
    pub untracked_scanned: usize,
    /// Number of non-binary untracked files `<= 512 KiB` inspected.
    pub untracked_text_files: usize,
    /// Number of untracked files skipped because binary or `> 512 KiB`.
    pub untracked_skipped_binary_or_large: usize,
    /// `true` if untracked file count exceeded [`MAX_UNTRACKED_SCAN_FILES`].
    pub untracked_truncated: bool,
    /// Sample of up to 20 untracked relative paths.
    pub untracked_sample: Vec<String>,
    /// Paths of nested linked worktrees strictly inside this worktree path.
    pub nested_worktrees: Vec<String>,
}

/// Result of creating a workspace across any [`WorkspaceIsolation`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkspaceOutcome {
    /// Persisted workspace record.
    pub workspace: WorkspaceRecord,
    /// Report from `.worktreeinclude` copy hook (when creating a managed worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_include: Option<WorktreeIncludeReport>,
    /// Results from `worktree.setup` commands (when creating a managed worktree).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_results: Vec<HookCommandResult>,
}

/// Result of archiving a workspace safely.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveWorkspaceOutcome {
    /// Updated archived workspace record.
    pub workspace: WorkspaceRecord,
    /// Whether the physical directory was actually deleted.
    pub directory_removed: bool,
    /// Whether a managed directory/worktree was intentionally left behind on disk.
    pub directory_left_behind: bool,
    /// Stable reason code when `directory_left_behind` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_behind_reason: Option<String>,
    /// Kept-commit ref written before removal (`refs/lyrel/kept-commits/<sha>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_ref: Option<String>,
    /// Results from `worktree.teardown` commands, if executed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teardown_results: Vec<HookCommandResult>,
}

/// Archive preflight inspection payload for `workspace.archive.inspect`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInspectEntry {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Persisted workspace kind.
    pub kind: WorkspaceKind,
    /// Backing classification string.
    pub backing: String,
    /// Whether archiving will attempt to remove the directory.
    pub will_remove_directory: bool,
    /// Warning code if non-force archive would be blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_code: Option<String>,
    /// Dirty inspection summary for worktrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty: Option<WorktreeDirtyReport>,
    /// Active sibling workspaces referencing the same directory.
    pub shared_by_active_workspaces: Vec<String>,
}

/// Recovery inspection result for `workspace.recovery.inspect`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryInspectResult {
    /// Workspace identifier.
    pub workspace_id: String,
    /// Whether the workspace is currently archived.
    pub archived: bool,
    /// Original workspace directory path.
    pub cwd: String,
    /// Whether the original directory still exists on disk.
    pub directory_exists: bool,
    /// Main repository root, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    /// Kept commit SHA recorded at archive time, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_commit_sha: Option<String>,
    /// Live kept-commit ref found (`refs/lyrel/kept-commits/` or `refs/paseo/kept-commits/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_ref: Option<String>,
    /// Whether the recorded branch still exists locally.
    pub branch_exists: bool,
    /// Whether recovery/restore is possible.
    pub can_restore: bool,
    /// Recovery strategy (`"unarchive_only"`, `"recreate_worktree"`, or `"unavailable"`).
    pub restore_mode: String,
    /// Whether a managed directory was left behind during archive.
    pub directory_left_behind: bool,
}

/// Discovered Git worktree entry enriched with Lyrel/Paseo ownership state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredWorktree {
    /// Absolute worktree path.
    pub path: String,
    /// Checked-out commit SHA, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Short branch name, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `true` when HEAD is detached.
    pub detached: bool,
    /// `true` when locked.
    pub locked: bool,
    /// `true` when prunable.
    pub prunable: bool,
    /// `true` when this is the main checkout rather than a linked worktree.
    pub is_main: bool,
    /// `true` when managed by Lyrel (strictly inside `$LYREL_HOME/worktrees/` with valid marker).
    pub managed: bool,
    /// Ownership marker source (`"lyrel"` or `"paseo"`), when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    /// Owning workspace ID from marker, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Errors produced by worktree lifecycle operations.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// Workspace not found.
    #[error("workspace not found: {0}")]
    NotFound(String),
    /// Invalid directory or non-Git repository.
    #[error("invalid directory or repository: {0}")]
    InvalidDirectory(String),
    /// Invalid project identifier (must match `prj_<16 lowercase hex>`).
    #[error("invalid project id: {0}")]
    InvalidProjectId(String),
    /// Invalid branch name or missing target ref.
    #[error("invalid branch or ref: {0}")]
    InvalidBranch(String),
    /// Existing worktree path is not a linked Git worktree.
    #[error("path is not an existing git worktree: {0}")]
    NotAWorktree(String),
    /// Managed directory is non-empty and `force` was not specified.
    #[error("managed directory is not empty: {0}")]
    DirectoryNotEmpty(String),
    /// Managed worktree has uncommitted or untracked changes and `force` was not specified.
    #[error("worktree has uncommitted or untracked changes")]
    WorktreeDirty(WorktreeDirtyReport),
    /// Force archive refused because nested linked worktrees exist inside this worktree.
    #[error("cannot remove worktree containing nested linked worktrees: {0:?}")]
    NestedWorktreeExists(Vec<String>),
    /// Recovery cannot restore because neither directory nor kept commit/branch exists.
    #[error("workspace cannot be restored: {0}")]
    Unrecoverable(String),
    /// Git operation failed.
    #[error(transparent)]
    Git(#[from] GitError),
    /// Workspace registry error.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// Filesystem/atomic storage error.
    #[error("worktree storage error: {0}")]
    Storage(String),
}

impl WorktreeError {
    /// Stable wire error code for RPC responses.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "workspace_not_found",
            Self::InvalidDirectory(_) => "invalid_directory",
            Self::InvalidProjectId(_) => "invalid_project_id",
            Self::InvalidBranch(_) => "invalid_branch",
            Self::NotAWorktree(_) => "not_a_worktree",
            Self::DirectoryNotEmpty(_) => "directory.not_empty",
            Self::WorktreeDirty(_) => "worktree_dirty",
            Self::NestedWorktreeExists(_) => "nested_worktree_exists",
            Self::Unrecoverable(_) => "workspace_unrecoverable",
            Self::Git(_) => "git_error",
            Self::Workspace(err) => err.code(),
            Self::Storage(_) => "worktree_storage_error",
        }
    }
}

/// Returns `$LYREL_HOME/worktrees`.
pub fn managed_worktrees_root(lyrel_home: &Path) -> PathBuf {
    lyrel_home.join("worktrees")
}

/// Returns `$LYREL_HOME/workspaces`.
pub fn managed_workspaces_root(lyrel_home: &Path) -> PathBuf {
    lyrel_home.join("workspaces")
}

/// Strips the Windows `\\?\` extended-length/verbatim prefix while preserving UNC shares.
pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(raw) = path.to_str() {
            if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(local) = raw.strip_prefix(r"\\?\") {
                return PathBuf::from(local);
            }
        }
    }
    path.to_path_buf()
}

fn normalize_worktree_path(path: &Path) -> PathBuf {
    let stripped = strip_verbatim_prefix(path);
    strip_verbatim_prefix(&resolve_best_effort(&stripped))
}

fn normalize_rel_slashes(raw: &str) -> String {
    raw.replace('\\', "/").trim_start_matches("./").to_owned()
}

/// Checks whether `path` strictly equals `$LYREL_HOME/workspaces/<workspace_id>`.
pub fn is_managed_directory_path(lyrel_home: &Path, workspace_id: &str, path: &Path) -> bool {
    if workspace_id.is_empty()
        || workspace_id.contains('/')
        || workspace_id.contains('\\')
        || workspace_id == "."
        || workspace_id == ".."
    {
        return false;
    }
    let expected = normalize_worktree_path(&managed_workspaces_root(lyrel_home).join(workspace_id));
    let actual = normalize_worktree_path(path);
    normalize_path_key(&expected) == normalize_path_key(&actual)
}

/// Checks whether `path` is strictly inside `$LYREL_HOME/worktrees/`.
pub fn is_inside_managed_worktrees_root(lyrel_home: &Path, path: &Path) -> bool {
    let root = normalize_worktree_path(&managed_worktrees_root(lyrel_home));
    let target = normalize_worktree_path(path);
    relative_inside_root(&root, &target).is_some_and(|rel| !rel.is_empty())
}

/// Writes `<worktree-git-dir>/lyrel/worktree.json` atomically.
pub fn write_worktree_ownership_marker(
    worktree_path: &Path,
    marker: &WorktreeOwnershipMarker,
) -> Result<PathBuf, WorktreeError> {
    let git_dir = absolute_git_dir(worktree_path)?;
    let marker_path = git_dir.join(LYREL_WORKTREE_MARKER_REL);
    write_json_atomic(&marker_path, marker).map_err(|e| WorktreeError::Storage(e.to_string()))?;
    Ok(marker_path)
}

/// Reads `<worktree-git-dir>/lyrel/worktree.json` (fallback: `paseo/worktree.json`).
pub fn read_worktree_ownership_marker(worktree_path: &Path) -> Option<WorktreeOwnershipMarker> {
    let git_dir = absolute_git_dir(worktree_path).ok()?;
    for (rel, default_owner) in [
        (LYREL_WORKTREE_MARKER_REL, "lyrel"),
        (PASEO_WORKTREE_MARKER_REL, "paseo"),
    ] {
        let candidate = git_dir.join(rel);
        if let Ok(bytes) = read_file_with_retry(&candidate)
            && let Ok(mut marker) = serde_json::from_slice::<WorktreeOwnershipMarker>(&bytes)
        {
            if marker.managed_by.trim().is_empty() {
                marker.managed_by = default_owner.to_owned();
            }
            return Some(marker);
        }
    }
    None
}

/// Returns `true` only if `worktree_path` is strictly under `$LYREL_HOME/worktrees/` AND carries
/// a valid ownership marker (`lyrel/worktree.json` or `paseo/worktree.json`) matching its path.
pub fn verify_managed_worktree_ownership(
    lyrel_home: &Path,
    worktree_path: &Path,
) -> Option<WorktreeOwnershipMarker> {
    let clean_wt = normalize_worktree_path(worktree_path);
    if !is_inside_managed_worktrees_root(lyrel_home, &clean_wt) {
        return None;
    }
    let marker = read_worktree_ownership_marker(&clean_wt)?;
    let actual_key = normalize_path_key(&clean_wt);
    let recorded_key = normalize_path_key(&strip_verbatim_prefix(Path::new(&marker.worktree_path)));
    if actual_key == recorded_key {
        Some(marker)
    } else {
        None
    }
}

/// Classifies a persisted workspace record into one of the 3 safe-archive [`WorkspaceBacking`] classes.
pub fn classify_workspace_backing(lyrel_home: &Path, rec: &WorkspaceRecord) -> WorkspaceBacking {
    let path = strip_verbatim_prefix(Path::new(&rec.cwd));
    if rec.backing == BACKING_MANAGED_DIRECTORY
        && is_managed_directory_path(lyrel_home, &rec.workspace_id, &path)
    {
        return WorkspaceBacking::ManagedDirectoryBacking { path };
    }
    if rec.backing == BACKING_MANAGED_WORKTREE
        || (rec.kind == WorkspaceKind::Worktree
            && is_inside_managed_worktrees_root(lyrel_home, &path))
    {
        let owned_marker = verify_managed_worktree_ownership(lyrel_home, &path).map(Box::new);
        return WorkspaceBacking::WorktreeBacking {
            path,
            repo_root: rec
                .repo_root
                .as_ref()
                .map(|r| strip_verbatim_prefix(Path::new(r))),
            owned_marker,
        };
    }
    WorkspaceBacking::ExternalDirectoryBacking { path }
}

/// Derives the persisted [`WorkspaceKind`] strictly from actual filesystem Git state.
pub fn derive_workspace_kind(dir: &Path) -> (WorkspaceKind, Option<String>, Option<String>) {
    let clean_dir = normalize_worktree_path(dir);
    if let Some(info) = inspect_git_directory(&clean_dir) {
        if info.is_linked_worktree {
            let repo_root = info
                .main_repo_root
                .map(|p| normalize_worktree_path(&p).to_string_lossy().into_owned());
            (WorkspaceKind::Worktree, repo_root, info.branch)
        } else {
            let repo_root = Some(
                normalize_worktree_path(&info.top_level)
                    .to_string_lossy()
                    .into_owned(),
            );
            (WorkspaceKind::LocalCheckout, repo_root, info.branch)
        }
    } else {
        (WorkspaceKind::Directory, None, None)
    }
}

/// Discovers all worktrees known to `repo_root`, marking which ones are Lyrel-managed.
pub fn discover_worktrees(
    lyrel_home: &Path,
    repo_root: &Path,
) -> Result<Vec<DiscoveredWorktree>, WorktreeError> {
    let clean_repo = normalize_worktree_path(repo_root);
    if !clean_repo.is_dir() {
        return Err(WorktreeError::InvalidDirectory(
            clean_repo.display().to_string(),
        ));
    }
    let entries = list_worktrees(&clean_repo)?;
    let mut out = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.into_iter().enumerate() {
        let is_main = idx == 0;
        let entry_path = normalize_worktree_path(&entry.path);
        let marker = if !is_main {
            verify_managed_worktree_ownership(lyrel_home, &entry_path)
        } else {
            None
        };
        let managed = marker.is_some();
        let (owned_by, workspace_id) = match marker {
            Some(m) => (Some(m.managed_by), m.workspace_id),
            None => (None, None),
        };
        out.push(DiscoveredWorktree {
            path: entry_path.to_string_lossy().into_owned(),
            head: entry.head,
            branch: entry.branch,
            detached: entry.detached,
            locked: entry.locked,
            prunable: entry.prunable,
            is_main,
            managed,
            owned_by,
            workspace_id,
        });
    }
    Ok(out)
}

/// Parameters for creating a workspace via [`create_workspace`].
#[derive(Debug, Clone)]
pub struct CreateWorkspaceOptions {
    /// Optional explicit workspace ID (e.g. from creation receipt reservation).
    pub explicit_id: Option<String>,
    /// Owning project ID (`prj_<16 hex>`), when attached to a project.
    pub project_id: Option<String>,
    /// Create-time isolation strategy.
    pub isolation: WorkspaceIsolation,
    /// Optional custom title.
    pub title: Option<String>,
    /// Whether this workspace is hidden from default lists.
    pub background: bool,
    /// Whether this workspace is internal.
    pub internal: bool,
}

/// Creates a workspace according to [`WorkspaceIsolation`], strictly decoupling persisted
/// [`WorkspaceKind`] from create-time isolation.
pub fn create_workspace(
    lyrel_home: &Path,
    registry: &WorkspaceRegistry,
    opts: CreateWorkspaceOptions,
) -> Result<CreateWorkspaceOutcome, WorktreeError> {
    let CreateWorkspaceOptions {
        explicit_id,
        project_id,
        isolation,
        title,
        background,
        internal,
    } = opts;
    if let Some(ref pid) = project_id
        && !pid.trim().is_empty()
        && !crate::projects::is_valid_project_id(pid)
    {
        return Err(WorktreeError::InvalidProjectId(pid.clone()));
    }
    let workspace_id = explicit_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("ws_{}", Uuid::new_v4().simple()));

    match isolation {
        WorkspaceIsolation::ProjectDirectory { cwd } => {
            let clean_cwd = strip_verbatim_prefix(&cwd);
            if !clean_cwd.is_dir() {
                return Err(WorktreeError::InvalidDirectory(
                    clean_cwd.display().to_string(),
                ));
            }
            let resolved = normalize_worktree_path(&clean_cwd);
            let (kind, repo_root, branch) = derive_workspace_kind(&resolved);
            let backing = if is_managed_directory_path(lyrel_home, &workspace_id, &resolved) {
                BACKING_MANAGED_DIRECTORY
            } else if kind == WorkspaceKind::Worktree {
                if verify_managed_worktree_ownership(lyrel_home, &resolved).is_some() {
                    BACKING_MANAGED_WORKTREE
                } else {
                    BACKING_EXTERNAL_WORKTREE
                }
            } else {
                BACKING_EXTERNAL_DIRECTORY
            };
            let cwd_str = resolved.to_string_lossy().into_owned();
            let display_name = dir_display_name(&resolved, &cwd_str);
            let now = now_iso();
            let rec = WorkspaceRecord {
                workspace_id,
                project_id,
                kind,
                backing: backing.to_owned(),
                cwd: cwd_str,
                display_name,
                title: normalize_optional_text(title),
                labels: None,
                pinned: false,
                unread: false,
                background,
                internal,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
                last_user_message_at: None,
                repo_root,
                branch,
                base_ref: None,
                directory_left_behind: None,
                worktree_manager_plugin_id: None,
                recovery: None,
            };
            let saved = registry.insert_record(rec)?;
            Ok(CreateWorkspaceOutcome {
                workspace: saved,
                worktree_include: None,
                setup_results: Vec::new(),
            })
        }
        WorkspaceIsolation::ExistingWorktree {
            worktree_path,
            repo_root: hint_repo_root,
        } => {
            let clean_wt = strip_verbatim_prefix(&worktree_path);
            if !clean_wt.is_dir() {
                return Err(WorktreeError::InvalidDirectory(
                    clean_wt.display().to_string(),
                ));
            }
            let resolved = normalize_worktree_path(&clean_wt);
            let Some(info) = inspect_git_directory(&resolved) else {
                return Err(WorktreeError::NotAWorktree(resolved.display().to_string()));
            };
            if !info.is_linked_worktree {
                return Err(WorktreeError::NotAWorktree(resolved.display().to_string()));
            }
            let repo_root = hint_repo_root
                .map(|p| normalize_worktree_path(&p))
                .or(info.main_repo_root)
                .map(|p| normalize_worktree_path(&p).to_string_lossy().into_owned());
            // External worktrees attached via `existing_worktree` are NEVER deleted by Lyrel.
            let backing = if verify_managed_worktree_ownership(lyrel_home, &resolved).is_some() {
                BACKING_MANAGED_WORKTREE
            } else {
                BACKING_EXTERNAL_WORKTREE
            };
            let cwd_str = resolved.to_string_lossy().into_owned();
            let display_name = dir_display_name(&resolved, &cwd_str);
            let now = now_iso();
            let rec = WorkspaceRecord {
                workspace_id,
                project_id,
                kind: WorkspaceKind::Worktree,
                backing: backing.to_owned(),
                cwd: cwd_str,
                display_name,
                title: normalize_optional_text(title),
                labels: None,
                pinned: false,
                unread: false,
                background,
                internal,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
                last_user_message_at: None,
                repo_root,
                branch: info.branch,
                base_ref: None,
                directory_left_behind: None,
                worktree_manager_plugin_id: None,
                recovery: None,
            };
            let saved = registry.insert_record(rec)?;
            Ok(CreateWorkspaceOutcome {
                workspace: saved,
                worktree_include: None,
                setup_results: Vec::new(),
            })
        }
        WorkspaceIsolation::NewWorktree {
            repo_root,
            base_ref,
            branch_action,
            branch_name,
        } => {
            let clean_repo = strip_verbatim_prefix(&repo_root);
            if !clean_repo.is_dir() {
                return Err(WorktreeError::InvalidDirectory(
                    clean_repo.display().to_string(),
                ));
            }
            let resolved_repo = normalize_worktree_path(&clean_repo);
            let base = base_ref.trim();
            if base.is_empty() || base.starts_with('-') {
                return Err(WorktreeError::InvalidBranch(if base.is_empty() {
                    "base_ref is empty".to_owned()
                } else {
                    base.to_owned()
                }));
            }
            let worktree_id = format!("wt_{}", &Uuid::new_v4().simple().to_string()[..12]);
            let bucket = project_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("default");
            let wt_parent = strip_verbatim_prefix(&managed_worktrees_root(lyrel_home)).join(bucket);
            fs::create_dir_all(&wt_parent).map_err(|e| WorktreeError::Storage(e.to_string()))?;
            let wt_path = wt_parent.join(&worktree_id);

            let effective_branch = match branch_action {
                BranchAction::BranchOff => {
                    let name = branch_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("lyrel/{worktree_id}"));
                    if !validate_branch_name(&resolved_repo, &name)? {
                        return Err(WorktreeError::InvalidBranch(name));
                    }
                    run_git_checked(
                        [
                            "worktree",
                            "add",
                            "-b",
                            &name,
                            &wt_path.to_string_lossy(),
                            base,
                        ],
                        GitRunOptions {
                            cwd: Some(&resolved_repo),
                            ..Default::default()
                        },
                    )?;
                    Some(name)
                }
                BranchAction::CheckOut => {
                    let target = branch_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(base);
                    if !validate_branch_name(&resolved_repo, target)? {
                        return Err(WorktreeError::InvalidBranch(target.to_owned()));
                    }
                    run_git_checked(
                        ["worktree", "add", &wt_path.to_string_lossy(), target],
                        GitRunOptions {
                            cwd: Some(&resolved_repo),
                            ..Default::default()
                        },
                    )?;
                    Some(target.to_owned())
                }
            };

            let resolved_wt = normalize_worktree_path(&wt_path);
            let now = now_iso();
            let marker = WorktreeOwnershipMarker {
                schema_version: 1,
                worktree_id,
                workspace_id: Some(workspace_id.clone()),
                project_id: project_id.clone(),
                repo_root: resolved_repo.to_string_lossy().into_owned(),
                worktree_path: resolved_wt.to_string_lossy().into_owned(),
                branch: effective_branch.clone(),
                base_ref: Some(base.to_owned()),
                created_at: now.clone(),
                managed_by: "lyrel".to_owned(),
            };
            if let Err(err) = write_worktree_ownership_marker(&resolved_wt, &marker) {
                // Roll back newly created worktree if ownership marker could not be persisted.
                let _ = run_git(
                    [
                        "worktree",
                        "remove",
                        "--force",
                        &resolved_wt.to_string_lossy(),
                    ],
                    GitRunOptions {
                        cwd: Some(&resolved_repo),
                        ..Default::default()
                    },
                );
                return Err(err);
            }

            // Built-in pure-Rust `.worktreeinclude` copy hook (ADR-0004).
            let include_report = match apply_worktree_include(&resolved_repo, &resolved_wt, false) {
                Ok(report) => Some(report),
                Err(err) => Some(WorktreeIncludeReport {
                    rejected: vec![RejectedIncludeFile {
                        relative_path: WORKTREE_INCLUDE_FILENAME.to_owned(),
                        reason: format!("hook_failed:{err}"),
                    }],
                    ..Default::default()
                }),
            };

            // Run configured `worktree.setup` commands on creation boundary unless repo is untrusted.
            let setup_results =
                if is_worktree_untrusted(&resolved_repo) || is_worktree_untrusted(&resolved_wt) {
                    Vec::new()
                } else {
                    run_worktree_setup_commands(&resolved_repo, &resolved_wt, &workspace_id)
                };

            let cwd_str = resolved_wt.to_string_lossy().into_owned();
            let display_name = effective_branch
                .clone()
                .unwrap_or_else(|| dir_display_name(&resolved_wt, &cwd_str));
            let rec = WorkspaceRecord {
                workspace_id,
                project_id,
                kind: WorkspaceKind::Worktree,
                backing: BACKING_MANAGED_WORKTREE.to_owned(),
                cwd: cwd_str,
                display_name,
                title: normalize_optional_text(title),
                labels: None,
                pinned: false,
                unread: false,
                background,
                internal,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
                last_user_message_at: None,
                repo_root: Some(resolved_repo.to_string_lossy().into_owned()),
                branch: effective_branch,
                base_ref: Some(base.to_owned()),
                directory_left_behind: None,
                worktree_manager_plugin_id: None,
                recovery: None,
            };
            let saved = registry.insert_record(rec)?;
            Ok(CreateWorkspaceOutcome {
                workspace: saved,
                worktree_include: include_report,
                setup_results,
            })
        }
    }
}

/// Inspects dirty state and nested linked worktrees for a worktree path.
pub fn inspect_worktree_dirty(worktree_path: &Path) -> Result<WorktreeDirtyReport, WorktreeError> {
    if !worktree_path.is_dir() {
        return Ok(WorktreeDirtyReport {
            dirty: false,
            unborn_head: false,
            tracked_shortstat: None,
            tracked_files_changed: 0,
            untracked_total: 0,
            untracked_scanned: 0,
            untracked_text_files: 0,
            untracked_skipped_binary_or_large: 0,
            untracked_truncated: false,
            untracked_sample: Vec::new(),
            nested_worktrees: Vec::new(),
        });
    }

    let head = head_commit(worktree_path)?;
    let unborn_head = head.is_none();

    let (tracked_shortstat, tracked_files_changed) = if unborn_head {
        // Unborn HEAD fallback: combine staged (`--cached`) + unstaged (`diff`) shortstat sums.
        let cached = run_git_checked(
            ["diff", "--cached", "--shortstat"],
            GitRunOptions {
                cwd: Some(worktree_path),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )?;
        let unstaged = run_git_checked(
            ["diff", "--shortstat"],
            GitRunOptions {
                cwd: Some(worktree_path),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )?;
        let c_str = cached.stdout_lossy().trim().to_owned();
        let u_str = unstaged.stdout_lossy().trim().to_owned();
        let c_count = parse_shortstat_file_count(&c_str);
        let u_count = parse_shortstat_file_count(&u_str);
        let sum = c_count + u_count;
        let combined = match (c_str.is_empty(), u_str.is_empty()) {
            (true, true) => None,
            (false, true) => Some(format!("staged: {c_str}")),
            (true, false) => Some(format!("unstaged: {u_str}")),
            (false, false) => Some(format!("staged: {c_str}; unstaged: {u_str}")),
        };
        (combined, sum)
    } else {
        let out = run_git_checked(
            ["diff", "--shortstat", "HEAD"],
            GitRunOptions {
                cwd: Some(worktree_path),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )?;
        let s = out.stdout_lossy().trim().to_owned();
        let count = parse_shortstat_file_count(&s);
        let opt = if s.is_empty() { None } else { Some(s) };
        (opt, count)
    };

    // Untracked files scan: up to 500 entries, inspecting content only for non-binary <= 512 KiB.
    let untracked_out = run_git_checked(
        ["ls-files", "--others", "--exclude-standard", "-z"],
        GitRunOptions {
            cwd: Some(worktree_path),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )?;
    let mut all_untracked = Vec::new();
    for raw in untracked_out.stdout.split(|b| *b == 0) {
        if !raw.is_empty() {
            all_untracked.push(normalize_rel_slashes(&String::from_utf8_lossy(raw)));
        }
    }
    let untracked_total = all_untracked.len();
    let untracked_truncated = untracked_total > MAX_UNTRACKED_SCAN_FILES;
    let scan_count = untracked_total.min(MAX_UNTRACKED_SCAN_FILES);
    let mut untracked_text_files = 0usize;
    let mut untracked_skipped_binary_or_large = 0usize;
    let mut untracked_sample = Vec::new();

    for rel in all_untracked.iter().take(scan_count) {
        if untracked_sample.len() < 20 {
            untracked_sample.push(rel.clone());
        }
        let full = worktree_path.join(rel);
        match fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_UNTRACKED_FILE_BYTES => {
                if is_probably_binary(&full) {
                    untracked_skipped_binary_or_large += 1;
                } else {
                    untracked_text_files += 1;
                }
            }
            _ => {
                untracked_skipped_binary_or_large += 1;
            }
        }
    }

    let nested_worktrees = find_nested_linked_worktrees(worktree_path)?;
    let dirty = tracked_files_changed > 0 || untracked_total > 0;

    Ok(WorktreeDirtyReport {
        dirty,
        unborn_head,
        tracked_shortstat,
        tracked_files_changed,
        untracked_total,
        untracked_scanned: scan_count,
        untracked_text_files,
        untracked_skipped_binary_or_large,
        untracked_truncated,
        untracked_sample,
        nested_worktrees,
    })
}

/// Inspects archive consequences for a list of workspaces without modifying anything.
pub fn inspect_archive(
    lyrel_home: &Path,
    registry: &WorkspaceRegistry,
    workspace_ids: &[String],
) -> Result<Vec<ArchiveInspectEntry>, WorktreeError> {
    let mut results = Vec::with_capacity(workspace_ids.len());
    for id in workspace_ids {
        let Some(rec) = registry.get(id)? else {
            continue;
        };
        let backing = classify_workspace_backing(lyrel_home, &rec);
        let shared: Vec<String> = registry
            .active_workspaces_sharing_cwd(Path::new(&rec.cwd), &rec.workspace_id)?
            .into_iter()
            .map(|w| w.workspace_id)
            .collect();
        match backing {
            WorkspaceBacking::ExternalDirectoryBacking { .. } => {
                results.push(ArchiveInspectEntry {
                    workspace_id: rec.workspace_id,
                    kind: rec.kind,
                    backing: rec.backing,
                    will_remove_directory: false,
                    warning_code: None,
                    dirty: None,
                    shared_by_active_workspaces: shared,
                });
            }
            WorkspaceBacking::ManagedDirectoryBacking { path } => {
                let non_empty = is_directory_non_empty(&path)?;
                results.push(ArchiveInspectEntry {
                    workspace_id: rec.workspace_id,
                    kind: rec.kind,
                    backing: rec.backing,
                    will_remove_directory: shared.is_empty(),
                    warning_code: if non_empty && shared.is_empty() {
                        Some("directory.not_empty".to_owned())
                    } else {
                        None
                    },
                    dirty: None,
                    shared_by_active_workspaces: shared,
                });
            }
            WorkspaceBacking::WorktreeBacking {
                path, owned_marker, ..
            } => {
                let dirty = Some(inspect_worktree_dirty(&path)?);
                let will_remove = owned_marker.is_some() && shared.is_empty();
                let warning_code = if will_remove {
                    if let Some(ref d) = dirty {
                        if !d.nested_worktrees.is_empty() {
                            Some("nested_worktree_exists".to_owned())
                        } else if d.dirty {
                            Some("worktree_dirty".to_owned())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                results.push(ArchiveInspectEntry {
                    workspace_id: rec.workspace_id,
                    kind: rec.kind,
                    backing: rec.backing,
                    will_remove_directory: will_remove,
                    warning_code,
                    dirty,
                    shared_by_active_workspaces: shared,
                });
            }
        }
    }
    Ok(results)
}

/// Safely archives a workspace according to its 3-class [`WorkspaceBacking`].
pub fn archive_workspace_safe(
    lyrel_home: &Path,
    registry: &WorkspaceRegistry,
    workspace_id: &str,
    force: bool,
) -> Result<ArchiveWorkspaceOutcome, WorktreeError> {
    let rec = registry
        .get(workspace_id)?
        .ok_or_else(|| WorktreeError::NotFound(workspace_id.to_owned()))?;
    if rec.archived_at.is_some() {
        return Ok(ArchiveWorkspaceOutcome {
            directory_left_behind: rec.directory_left_behind.unwrap_or(false),
            left_behind_reason: rec
                .recovery
                .as_ref()
                .and_then(|r| r.left_behind_reason.clone()),
            kept_ref: rec.recovery.as_ref().and_then(|r| r.kept_ref.clone()),
            workspace: rec,
            directory_removed: false,
            teardown_results: Vec::new(),
        });
    }

    let backing = classify_workspace_backing(lyrel_home, &rec);
    let shared = registry.active_workspaces_sharing_cwd(Path::new(&rec.cwd), &rec.workspace_id)?;
    let now = now_iso();

    match backing {
        WorkspaceBacking::ExternalDirectoryBacking { .. } => {
            let archived = registry.update_record(workspace_id, move |r| {
                r.archived_at = Some(now.clone());
                r.updated_at = now;
                r.directory_left_behind = Some(false);
            })?;
            Ok(ArchiveWorkspaceOutcome {
                workspace: archived,
                directory_removed: false,
                directory_left_behind: false,
                left_behind_reason: None,
                kept_ref: None,
                teardown_results: Vec::new(),
            })
        }
        WorkspaceBacking::ManagedDirectoryBacking { path } => {
            if !shared.is_empty() {
                let reason = "referenced_by_active_workspace".to_owned();
                let reason_clone = reason.clone();
                let cwd_str = rec.cwd.clone();
                let archived = registry.update_record(workspace_id, move |r| {
                    r.archived_at = Some(now.clone());
                    r.updated_at = now;
                    r.directory_left_behind = Some(true);
                    r.recovery = Some(WorkspaceRecoveryMeta {
                        repo_root: String::new(),
                        worktree_path: cwd_str,
                        branch: None,
                        base_ref: None,
                        kept_commit_sha: None,
                        kept_ref: None,
                        owned_by: Some("lyrel".to_owned()),
                        left_behind_reason: Some(reason_clone),
                    });
                })?;
                return Ok(ArchiveWorkspaceOutcome {
                    workspace: archived,
                    directory_removed: false,
                    directory_left_behind: true,
                    left_behind_reason: Some(reason),
                    kept_ref: None,
                    teardown_results: Vec::new(),
                });
            }

            if !force && is_directory_non_empty(&path)? {
                return Err(WorktreeError::DirectoryNotEmpty(path.display().to_string()));
            }

            let mut directory_removed = false;
            let mut left_behind = false;
            let mut left_behind_reason = None;
            if path.exists() {
                match remove_dir_all_with_windows_hardening(&path) {
                    Ok(()) => directory_removed = true,
                    Err(err) => {
                        left_behind = true;
                        left_behind_reason = Some(format!("remove_failed:{err}"));
                    }
                }
            }
            let lbr = left_behind_reason.clone();
            let archived = registry.update_record(workspace_id, move |r| {
                r.archived_at = Some(now.clone());
                r.updated_at = now;
                r.directory_left_behind = Some(left_behind);
                if left_behind {
                    r.recovery = Some(WorkspaceRecoveryMeta {
                        repo_root: String::new(),
                        worktree_path: r.cwd.clone(),
                        branch: None,
                        base_ref: None,
                        kept_commit_sha: None,
                        kept_ref: None,
                        owned_by: Some("lyrel".to_owned()),
                        left_behind_reason: lbr,
                    });
                }
            })?;
            Ok(ArchiveWorkspaceOutcome {
                workspace: archived,
                directory_removed,
                directory_left_behind: left_behind,
                left_behind_reason,
                kept_ref: None,
                teardown_results: Vec::new(),
            })
        }
        WorkspaceBacking::WorktreeBacking {
            path,
            repo_root,
            owned_marker,
        } => {
            let resolved_repo = repo_root
                .or_else(|| owned_marker.as_ref().map(|m| PathBuf::from(&m.repo_root)))
                .or_else(|| inspect_git_directory(&path).and_then(|i| i.main_repo_root));
            let head_sha = if path.is_dir() {
                head_commit(&path).ok().flatten()
            } else {
                None
            };
            let branch = rec.branch.clone().or_else(|| {
                if path.is_dir() {
                    current_branch(&path)
                } else {
                    None
                }
            });
            let owned_by = owned_marker.as_ref().map(|m| m.managed_by.clone());

            // Still referenced by another active workspace -> preserve dir & mark directoryLeftBehind.
            if !shared.is_empty() {
                let reason = "referenced_by_active_workspace".to_owned();
                let meta = WorkspaceRecoveryMeta {
                    repo_root: resolved_repo
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    worktree_path: rec.cwd.clone(),
                    branch,
                    base_ref: rec.base_ref.clone(),
                    kept_commit_sha: head_sha,
                    kept_ref: None,
                    owned_by,
                    left_behind_reason: Some(reason.clone()),
                };
                let archived = registry.update_record(workspace_id, move |r| {
                    r.archived_at = Some(now.clone());
                    r.updated_at = now;
                    r.directory_left_behind = Some(true);
                    r.recovery = Some(meta);
                })?;
                return Ok(ArchiveWorkspaceOutcome {
                    workspace: archived,
                    directory_removed: false,
                    directory_left_behind: true,
                    left_behind_reason: Some(reason),
                    kept_ref: None,
                    teardown_results: Vec::new(),
                });
            }

            // Missing ownership proof -> NEVER delete dir; preserve & mark directoryLeftBehind.
            if owned_marker.is_none() {
                let reason = "missing_ownership_proof".to_owned();
                let meta = WorkspaceRecoveryMeta {
                    repo_root: resolved_repo
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    worktree_path: rec.cwd.clone(),
                    branch,
                    base_ref: rec.base_ref.clone(),
                    kept_commit_sha: head_sha,
                    kept_ref: None,
                    owned_by: None,
                    left_behind_reason: Some(reason.clone()),
                };
                let archived = registry.update_record(workspace_id, move |r| {
                    r.archived_at = Some(now.clone());
                    r.updated_at = now;
                    r.directory_left_behind = Some(true);
                    r.recovery = Some(meta);
                })?;
                return Ok(ArchiveWorkspaceOutcome {
                    workspace: archived,
                    directory_removed: false,
                    directory_left_behind: true,
                    left_behind_reason: Some(reason),
                    kept_ref: None,
                    teardown_results: Vec::new(),
                });
            }

            // Inspect dirty state and nested linked worktrees when directory still exists.
            if path.is_dir() {
                let dirty = inspect_worktree_dirty(&path)?;
                if !force && dirty.dirty {
                    return Err(WorktreeError::WorktreeDirty(dirty));
                }
                if !dirty.nested_worktrees.is_empty() {
                    return Err(WorktreeError::NestedWorktreeExists(dirty.nested_worktrees));
                }
            }

            // Run `worktree.teardown` commands on archive boundary unless repo is untrusted.
            let teardown_results = if let Some(ref repo) = resolved_repo
                && path.is_dir()
                && !is_worktree_untrusted(repo)
                && !is_worktree_untrusted(&path)
            {
                run_worktree_teardown_commands(repo, &path, workspace_id)
            } else {
                Vec::new()
            };

            // Refresh HEAD after teardown (fail-closed) so commits created during teardown are
            // protected by `refs/lyrel/kept-commits/<sha>` before removing the managed worktree.
            let head_sha = if path.is_dir() {
                head_commit(&path)?
            } else {
                head_sha
            };

            // MANDATORY commit protection BEFORE deleting ANY managed worktree:
            // write `refs/lyrel/kept-commits/<sha> <sha>` to defeat `git gc`.
            let mut kept_ref = None;
            if let (Some(repo), Some(sha)) = (resolved_repo.as_ref(), head_sha.as_deref()) {
                match update_kept_commit_ref(repo, sha) {
                    Ok(r) => kept_ref = Some(r),
                    Err(err) => {
                        let reason = format!("kept_commit_ref_failed:{err}");
                        let meta = WorkspaceRecoveryMeta {
                            repo_root: repo.to_string_lossy().into_owned(),
                            worktree_path: rec.cwd.clone(),
                            branch,
                            base_ref: rec.base_ref.clone(),
                            kept_commit_sha: Some(sha.to_owned()),
                            kept_ref: None,
                            owned_by,
                            left_behind_reason: Some(reason.clone()),
                        };
                        let archived = registry.update_record(workspace_id, move |r| {
                            r.archived_at = Some(now.clone());
                            r.updated_at = now;
                            r.directory_left_behind = Some(true);
                            r.recovery = Some(meta);
                        })?;
                        return Ok(ArchiveWorkspaceOutcome {
                            workspace: archived,
                            directory_removed: false,
                            directory_left_behind: true,
                            left_behind_reason: Some(reason),
                            kept_ref: None,
                            teardown_results,
                        });
                    }
                }
            }

            // If any teardown command failed or timed out, keep the worktree directory intact
            // (matching Paseo `WorktreeTeardownError` safety) while still recording archive + kept ref.
            if let Some(failed) = teardown_results.iter().find(|r| !r.ok) {
                let reason = if failed.timed_out {
                    format!("teardown_timed_out:{}", failed.command)
                } else {
                    format!(
                        "teardown_failed:{}:{}",
                        failed.command,
                        failed
                            .exit_code
                            .map_or_else(|| failed.stderr.clone(), |c| format!("exit {c}"))
                    )
                };
                let meta = WorkspaceRecoveryMeta {
                    repo_root: resolved_repo
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    worktree_path: rec.cwd.clone(),
                    branch,
                    base_ref: rec.base_ref.clone(),
                    kept_commit_sha: head_sha,
                    kept_ref: kept_ref.clone(),
                    owned_by,
                    left_behind_reason: Some(reason.clone()),
                };
                let archived = registry.update_record(workspace_id, move |r| {
                    r.archived_at = Some(now.clone());
                    r.updated_at = now;
                    r.directory_left_behind = Some(true);
                    r.recovery = Some(meta);
                })?;
                return Ok(ArchiveWorkspaceOutcome {
                    workspace: archived,
                    directory_removed: false,
                    directory_left_behind: true,
                    left_behind_reason: Some(reason),
                    kept_ref,
                    teardown_results,
                });
            }

            // Remove the managed worktree via `git worktree remove --force <path>`.
            let mut directory_removed = false;
            let mut left_behind = false;
            let mut left_behind_reason = None;
            if path.exists() {
                let Some(ref repo) = resolved_repo else {
                    left_behind_reason = Some("missing_repo_root".to_owned());
                    let meta = WorkspaceRecoveryMeta {
                        repo_root: String::new(),
                        worktree_path: rec.cwd.clone(),
                        branch,
                        base_ref: rec.base_ref.clone(),
                        kept_commit_sha: head_sha,
                        kept_ref: kept_ref.clone(),
                        owned_by,
                        left_behind_reason: left_behind_reason.clone(),
                    };
                    let archived = registry.update_record(workspace_id, move |r| {
                        r.archived_at = Some(now.clone());
                        r.updated_at = now;
                        r.directory_left_behind = Some(true);
                        r.recovery = Some(meta);
                    })?;
                    return Ok(ArchiveWorkspaceOutcome {
                        workspace: archived,
                        directory_removed: false,
                        directory_left_behind: true,
                        left_behind_reason,
                        kept_ref,
                        teardown_results,
                    });
                };

                match remove_worktree_with_windows_hardening(repo, &path) {
                    Ok(()) => directory_removed = true,
                    Err(reason) => {
                        eprintln!(
                            "[worktrees] workspace={workspace_id} path={} left_behind_reason={reason}",
                            path.display()
                        );
                        left_behind = true;
                        left_behind_reason = Some(reason);
                    }
                }
            }

            let meta = WorkspaceRecoveryMeta {
                repo_root: resolved_repo
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                worktree_path: rec.cwd.clone(),
                branch,
                base_ref: rec.base_ref.clone(),
                kept_commit_sha: head_sha,
                kept_ref: kept_ref.clone(),
                owned_by,
                left_behind_reason: left_behind_reason.clone(),
            };
            let archived = registry.update_record(workspace_id, move |r| {
                r.archived_at = Some(now.clone());
                r.updated_at = now;
                r.directory_left_behind = Some(left_behind);
                r.recovery = Some(meta);
            })?;

            Ok(ArchiveWorkspaceOutcome {
                workspace: archived,
                directory_removed,
                directory_left_behind: left_behind,
                left_behind_reason,
                kept_ref,
                teardown_results,
            })
        }
    }
}

/// Inspects whether an archived (or left-behind) workspace can be recovered.
pub fn inspect_workspace_recovery(
    registry: &WorkspaceRegistry,
    workspace_id: &str,
) -> Result<RecoveryInspectResult, WorktreeError> {
    let rec = registry
        .get(workspace_id)?
        .ok_or_else(|| WorktreeError::NotFound(workspace_id.to_owned()))?;
    let directory_exists = Path::new(&rec.cwd).is_dir();
    let repo_root = rec
        .recovery
        .as_ref()
        .map(|r| r.repo_root.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| rec.repo_root.clone());
    let kept_commit_sha = rec
        .recovery
        .as_ref()
        .and_then(|r| r.kept_commit_sha.clone());
    let branch = rec
        .recovery
        .as_ref()
        .and_then(|r| r.branch.clone())
        .or_else(|| rec.branch.clone());

    let mut kept_ref = None;
    let mut branch_exists = false;
    let mut commit_available = false;

    if let Some(ref repo) = repo_root {
        let repo_path = Path::new(repo);
        if repo_path.is_dir() {
            if let Some(ref sha) = kept_commit_sha {
                // Recognizes BOTH `refs/lyrel/kept-commits/` and legacy `refs/paseo/kept-commits/`.
                kept_ref = find_kept_commit_ref(repo_path, sha);
                commit_available = kept_ref.is_some() || commit_exists(repo_path, sha);
            }
            if let Some(ref b) = branch {
                branch_exists = local_branch_exists(repo_path, b);
            }
        }
    }

    let (can_restore, restore_mode) = if directory_exists {
        (true, "unarchive_only".to_owned())
    } else if repo_root.is_some() && (commit_available || branch_exists) {
        (true, "recreate_worktree".to_owned())
    } else {
        (false, "unavailable".to_owned())
    };

    Ok(RecoveryInspectResult {
        workspace_id: rec.workspace_id,
        archived: rec.archived_at.is_some(),
        cwd: rec.cwd,
        directory_exists,
        repo_root,
        kept_commit_sha,
        kept_ref,
        branch_exists,
        can_restore,
        restore_mode,
        directory_left_behind: rec.directory_left_behind.unwrap_or(false),
    })
}

/// Restores an archived workspace (recreating a removed managed worktree from its kept commit
/// ref under `refs/lyrel/kept-commits/` or `refs/paseo/kept-commits/` when necessary).
pub fn restore_workspace_recovery(
    lyrel_home: &Path,
    registry: &WorkspaceRegistry,
    workspace_id: &str,
) -> Result<WorkspaceRecord, WorktreeError> {
    let rec = registry
        .get(workspace_id)?
        .ok_or_else(|| WorktreeError::NotFound(workspace_id.to_owned()))?;
    let inspect = inspect_workspace_recovery(registry, workspace_id)?;
    if !inspect.can_restore {
        return Err(WorktreeError::Unrecoverable(format!(
            "directory '{}' is missing and no kept commit or branch is available",
            rec.cwd
        )));
    }

    if inspect.directory_exists {
        let now = now_iso();
        return Ok(registry.update_record(workspace_id, move |r| {
            r.archived_at = None;
            r.directory_left_behind = Some(false);
            r.updated_at = now;
        })?);
    }

    // Recreate the managed worktree from the kept commit ref (preferred) or branch.
    let repo_root_str = inspect
        .repo_root
        .ok_or_else(|| WorktreeError::Unrecoverable("missing repo_root".to_owned()))?;
    let repo_root = PathBuf::from(&repo_root_str);
    let target_path = if is_inside_managed_worktrees_root(lyrel_home, Path::new(&rec.cwd))
        && !Path::new(&rec.cwd).exists()
    {
        PathBuf::from(&rec.cwd)
    } else {
        let wt_id = format!("wt_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let bucket = match rec.project_id.as_deref() {
            Some(pid) if !pid.trim().is_empty() => {
                if !crate::projects::is_valid_project_id(pid) {
                    return Err(WorktreeError::InvalidProjectId(pid.to_owned()));
                }
                pid
            }
            _ => "default",
        };
        managed_worktrees_root(lyrel_home).join(bucket).join(wt_id)
    };
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent).map_err(|e| WorktreeError::Storage(e.to_string()))?;
    }

    let branch = rec
        .recovery
        .as_ref()
        .and_then(|m| m.branch.clone())
        .or_else(|| rec.branch.clone());

    if let Some(ref kept_ref) = inspect.kept_ref {
        run_git_checked(
            [
                "worktree",
                "add",
                "--detach",
                &target_path.to_string_lossy(),
                kept_ref,
            ],
            GitRunOptions {
                cwd: Some(&repo_root),
                ..Default::default()
            },
        )?;
    } else if let Some(ref sha) = inspect.kept_commit_sha
        && commit_exists(&repo_root, sha)
    {
        run_git_checked(
            [
                "worktree",
                "add",
                "--detach",
                &target_path.to_string_lossy(),
                sha,
            ],
            GitRunOptions {
                cwd: Some(&repo_root),
                ..Default::default()
            },
        )?;
    } else if let Some(ref b) = branch {
        run_git_checked(
            ["worktree", "add", &target_path.to_string_lossy(), b],
            GitRunOptions {
                cwd: Some(&repo_root),
                ..Default::default()
            },
        )?;
    } else {
        return Err(WorktreeError::Unrecoverable(
            "no recoverable ref or commit".to_owned(),
        ));
    }

    let resolved_wt = resolve_best_effort(&target_path);
    let now = now_iso();
    let wt_id = resolved_wt
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("wt_{}", &Uuid::new_v4().simple().to_string()[..12]));
    let marker = WorktreeOwnershipMarker {
        schema_version: 1,
        worktree_id: wt_id,
        workspace_id: Some(rec.workspace_id.clone()),
        project_id: rec.project_id.clone(),
        repo_root: repo_root_str,
        worktree_path: resolved_wt.to_string_lossy().into_owned(),
        branch: current_branch(&resolved_wt).or(branch),
        base_ref: rec.base_ref.clone(),
        created_at: now.clone(),
        managed_by: "lyrel".to_owned(),
    };
    write_worktree_ownership_marker(&resolved_wt, &marker)?;

    let new_cwd = resolved_wt.to_string_lossy().into_owned();
    let restored = registry.update_record(workspace_id, move |r| {
        r.cwd = new_cwd;
        r.backing = BACKING_MANAGED_WORKTREE.to_owned();
        r.kind = WorkspaceKind::Worktree;
        r.archived_at = None;
        r.directory_left_behind = Some(false);
        r.updated_at = now;
    })?;
    Ok(restored)
}

/// Finds any linked worktrees strictly nested inside `worktree_path`.
fn find_nested_linked_worktrees(worktree_path: &Path) -> Result<Vec<String>, WorktreeError> {
    let entries: Vec<GitWorktreeEntry> = list_worktrees(worktree_path)?;
    let self_resolved = normalize_worktree_path(worktree_path);
    let self_key = normalize_path_key(&self_resolved);
    let mut nested = Vec::new();
    for entry in entries.into_iter().skip(1) {
        let entry_resolved = normalize_worktree_path(&entry.path);
        let entry_key = normalize_path_key(&entry_resolved);
        if entry_key != self_key
            && relative_inside_root(&self_resolved, &entry_resolved).is_some_and(|r| !r.is_empty())
        {
            nested.push(entry_resolved.to_string_lossy().into_owned());
        }
    }
    Ok(nested)
}

fn parse_shortstat_file_count(shortstat: &str) -> usize {
    let first = shortstat.split_whitespace().next().unwrap_or("");
    first.parse::<usize>().unwrap_or(0)
}

fn is_probably_binary(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return true;
    };
    let mut buf = [0u8; 8192];
    let mut reader = file.take(buf.len() as u64);
    match reader.read(&mut buf) {
        Ok(n) => buf[..n].contains(&0),
        Err(_) => true,
    }
}

fn is_directory_non_empty(path: &Path) -> Result<bool, WorktreeError> {
    match fs::read_dir(path) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(WorktreeError::Storage(format!(
            "failed to read directory '{}': {err}",
            path.display()
        ))),
    }
}

fn dir_display_name(resolved: &Path, fallback: &str) -> String {
    resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn normalize_optional_text(input: Option<String>) -> Option<String> {
    input.and_then(|s| {
        let t = s.trim().to_owned();
        if t.is_empty() { None } else { Some(t) }
    })
}

fn make_path_writable(path: &Path, meta: &fs::Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_mode(perms.mode() | 0o200);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(windows)]
    #[allow(clippy::permissions_set_readonly_false)]
    {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, meta);
    }
}

/// Clears read-only file/directory attributes inside `root` without following symlinks or
/// Windows junctions, preventing `Access denied` failures during Windows `git worktree remove`.
fn clear_readonly_attributes_recursive(root: &Path) {
    let clean_root = strip_verbatim_prefix(root);
    let Ok(meta) = fs::symlink_metadata(&clean_root) else {
        return;
    };
    if crate::file_guard::is_symlink_or_reparse(&clean_root) {
        return;
    }
    make_path_writable(&clean_root, &meta);
    if !meta.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(&clean_root) else {
        return;
    };
    for entry in entries.flatten() {
        let child = strip_verbatim_prefix(&entry.path());
        if crate::file_guard::is_symlink_or_reparse(&child) {
            continue;
        }
        if let Ok(child_meta) = fs::symlink_metadata(&child) {
            make_path_writable(&child, &child_meta);
            if child_meta.is_dir() {
                clear_readonly_attributes_recursive(&child);
            }
        }
    }
}

fn is_partial_worktree_gone(clean_wt: &Path, err_msg: &str) -> bool {
    err_msg.to_ascii_lowercase().contains("is not a working tree")
        || !clean_wt.join(".git").exists()
}

fn is_windows_sharing_violation_msg(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("os error 32")
        || lower.contains("sharing violation")
        || lower.contains("being used by another process")
        || lower.contains("process cannot access")
        || msg.contains("另一个程序正在使用此文件")
        || msg.contains("进程无法访问")
}

fn is_windows_sharing_violation_io(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(32) || is_windows_sharing_violation_msg(&err.to_string())
}

fn try_remove_dir_or_empty(path: &Path) -> Result<(), std::io::Error> {
    let clean = strip_verbatim_prefix(path);
    if fs::symlink_metadata(&clean).is_err() && !clean.exists() {
        return Ok(());
    }
    match fs::remove_dir_all(&clean) {
        Ok(()) => Ok(()),
        Err(err) => {
            if fs::symlink_metadata(&clean).is_err() && !clean.exists() {
                return Ok(());
            }
            if clean.is_dir()
                && let Ok(mut entries) = fs::read_dir(&clean)
                && entries.next().is_none()
            {
                clear_readonly_attributes_recursive(&clean);
                match fs::remove_dir(&clean) {
                    Ok(()) => return Ok(()),
                    Err(rm_err) => {
                        if !clean.exists() {
                            return Ok(());
                        }
                        return Err(rm_err);
                    }
                }
            }
            Err(err)
        }
    }
}

fn remove_dir_all_with_windows_hardening(path: &Path) -> Result<(), std::io::Error> {
    remove_dir_all_with_windows_hardening_and_prune(path, None)
}

fn remove_dir_all_with_windows_hardening_and_prune(
    path: &Path,
    prune_repo: Option<&Path>,
) -> Result<(), std::io::Error> {
    const RETRY_DELAYS_MS: [u64; 6] = [50, 150, 300, 500, 800, 1200];
    let clean_path = strip_verbatim_prefix(path);
    let clean_repo = prune_repo.map(strip_verbatim_prefix);
    clear_readonly_attributes_recursive(&clean_path);
    let mut last_err = match try_remove_dir_or_empty(&clean_path) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    for delay_ms in RETRY_DELAYS_MS {
        if fs::symlink_metadata(&clean_path).is_err() && !clean_path.exists() {
            return Ok(());
        }
        clear_readonly_attributes_recursive(&clean_path);
        if let Some(ref repo) = clean_repo
            && is_windows_sharing_violation_io(&last_err)
        {
            let _ = run_git(
                ["worktree", "prune"],
                GitRunOptions {
                    cwd: Some(repo),
                    ..Default::default()
                },
            );
        }
        thread::sleep(Duration::from_millis(delay_ms));
        clear_readonly_attributes_recursive(&clean_path);
        match try_remove_dir_or_empty(&clean_path) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn remove_worktree_with_windows_hardening(
    repo: &Path,
    worktree_path: &Path,
) -> Result<(), String> {
    const RETRY_DELAYS_MS: [u64; 6] = [50, 150, 300, 500, 800, 1200];
    let clean_repo = strip_verbatim_prefix(repo);
    let clean_wt = strip_verbatim_prefix(worktree_path);
    let wt_str = clean_wt.to_string_lossy().into_owned();

    let mut last_err = match run_git(
        ["worktree", "remove", "--force", &wt_str],
        GitRunOptions {
            cwd: Some(&clean_repo),
            ..Default::default()
        },
    ) {
        Ok(out) if out.success() && !clean_wt.exists() => return Ok(()),
        Ok(out) => out.stderr_lossy().trim().to_owned(),
        Err(err) => err.to_string(),
    };

    if !is_partial_worktree_gone(&clean_wt, &last_err) {
        for delay_ms in RETRY_DELAYS_MS {
            if !clean_wt.exists() || is_partial_worktree_gone(&clean_wt, &last_err) {
                break;
            }
            clear_readonly_attributes_recursive(&clean_wt);
            if is_windows_sharing_violation_msg(&last_err) {
                let _ = run_git(
                    ["worktree", "prune"],
                    GitRunOptions {
                        cwd: Some(&clean_repo),
                        ..Default::default()
                    },
                );
            }
            thread::sleep(Duration::from_millis(delay_ms));
            match run_git(
                ["worktree", "remove", "--force", &wt_str],
                GitRunOptions {
                    cwd: Some(&clean_repo),
                    ..Default::default()
                },
            ) {
                Ok(out) if out.success() && !clean_wt.exists() => return Ok(()),
                Ok(out) => {
                    let stderr = out.stderr_lossy().trim().to_owned();
                    if !stderr.is_empty() {
                        last_err = stderr;
                    }
                    if is_partial_worktree_gone(&clean_wt, &last_err) {
                        break;
                    }
                }
                Err(err) => last_err = err.to_string(),
            }
        }
    }

    if clean_wt.exists() {
        let _ = run_git(
            ["worktree", "prune"],
            GitRunOptions {
                cwd: Some(&clean_repo),
                ..Default::default()
            },
        );
        if let Err(fs_err) =
            remove_dir_all_with_windows_hardening_and_prune(&clean_wt, Some(&clean_repo))
        {
            last_err = if last_err.is_empty() {
                fs_err.to_string()
            } else {
                format!("{last_err}; fallback_remove_dir_all:{fs_err}")
            };
        }
    }

    if !clean_wt.exists() {
        let _ = run_git(
            ["worktree", "prune"],
            GitRunOptions {
                cwd: Some(&clean_repo),
                ..Default::default()
            },
        );
        return Ok(());
    }

    Err(if last_err.is_empty() {
        "git_worktree_remove_failed:directory_remained".to_owned()
    } else {
        format!("git_worktree_remove_failed:{last_err}")
    })
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn open_test_registry(home: &Path) -> WorkspaceRegistry {
        let db = Arc::new(
            crate::database::DaemonDatabase::open(&home.join("daemon.sqlite"))
                .expect("open daemon db"),
        );
        WorkspaceRegistry::new(db)
    }

    fn init_repo_with_hooks(dir: &Path, untrusted: bool) -> PathBuf {
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        run_git_checked(
            ["init", "-b", "main"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("git init");
        run_git_checked(
            ["config", "user.name", "Test"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("user.name");
        run_git_checked(
            ["config", "user.email", "t@local"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("user.email");
        if untrusted {
            run_git_checked(
                ["config", "worktree.untrusted", "true"],
                GitRunOptions {
                    cwd: Some(&repo),
                    ..Default::default()
                },
            )
            .expect("untrusted");
        }
        let cfg = serde_json::json!({
            "worktree": {
                "setup": ["git --version"],
                "teardown": ["git --version"]
            }
        });
        fs::write(repo.join("lyrel.json"), serde_json::to_vec(&cfg).unwrap())
            .expect("write lyrel.json");
        fs::write(repo.join("README.md"), "# test\n").expect("write README");
        run_git_checked(
            ["add", "."],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("git add");
        run_git_checked(
            ["commit", "-m", "init"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .expect("git commit");
        repo
    }

    #[test]
    fn rejects_path_traversal_project_id_in_create_and_restore() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let registry = open_test_registry(&home);
        let err = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: Some("../escape".to_owned()),
                isolation: WorkspaceIsolation::ProjectDirectory { cwd: home.clone() },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect_err("traversal project_id must be rejected");
        assert_eq!(err.code(), "invalid_project_id");

        let sha = head_commit(&repo).expect("head").expect("sha");
        update_kept_commit_ref(&repo, &sha).expect("keep ref");
        let now = now_iso();
        registry
            .insert_record(WorkspaceRecord {
                workspace_id: "ws_bad_restore".to_owned(),
                project_id: Some("../escape".to_owned()),
                kind: WorkspaceKind::Worktree,
                backing: BACKING_MANAGED_WORKTREE.to_owned(),
                cwd: tmp
                    .path()
                    .join("missing-outside")
                    .to_string_lossy()
                    .into_owned(),
                display_name: "bad".to_owned(),
                title: None,
                labels: None,
                pinned: false,
                unread: false,
                background: false,
                internal: false,
                created_at: now.clone(),
                updated_at: now.clone(),
                archived_at: Some(now),
                last_user_message_at: None,
                repo_root: Some(repo.to_string_lossy().into_owned()),
                branch: Some("main".to_owned()),
                base_ref: Some("main".to_owned()),
                directory_left_behind: Some(false),
                worktree_manager_plugin_id: None,
                recovery: Some(WorkspaceRecoveryMeta {
                    repo_root: repo.to_string_lossy().into_owned(),
                    worktree_path: tmp
                        .path()
                        .join("missing-outside")
                        .to_string_lossy()
                        .into_owned(),
                    branch: Some("main".to_owned()),
                    base_ref: Some("main".to_owned()),
                    kept_commit_sha: Some(sha),
                    kept_ref: Some(format!(
                        "refs/lyrel/kept-commits/{}",
                        head_commit(&repo).unwrap().unwrap()
                    )),
                    owned_by: Some("lyrel".to_owned()),
                    left_behind_reason: None,
                }),
            })
            .expect("insert bad record");
        let restore_err = restore_workspace_recovery(&home, &registry, "ws_bad_restore")
            .expect_err("traversal project_id must be rejected on restore");
        assert_eq!(restore_err.code(), "invalid_project_id");
    }

    #[test]
    fn untrusted_repo_skips_setup_and_teardown_hooks() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), true);
        let registry = open_test_registry(&home);

        let created = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo,
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("feat/untrusted-test".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");
        assert!(
            created.setup_results.is_empty(),
            "setup commands must be skipped when worktree.untrusted = true"
        );

        let archived =
            archive_workspace_safe(&home, &registry, &created.workspace.workspace_id, true)
                .expect("archive managed worktree");
        assert!(
            archived.teardown_results.is_empty(),
            "teardown commands must be skipped when worktree.untrusted = true"
        );
    }

    #[test]
    fn paseo_worktree_marker_missing_managed_by_defaults_to_paseo_not_lyrel() {
        let tmp = TempDir::new().expect("temp dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let git_dir = absolute_git_dir(&repo).expect("git dir");
        let paseo_marker = git_dir.join(PASEO_WORKTREE_MARKER_REL);
        fs::create_dir_all(paseo_marker.parent().unwrap()).expect("mkdir paseo");
        let payload = serde_json::json!({
            "worktreeId": "wt_legacy",
            "repoRoot": repo.to_string_lossy(),
            "worktreePath": repo.to_string_lossy(),
            "createdAt": "2026-01-01T00:00:00Z"
        });
        fs::write(&paseo_marker, serde_json::to_vec(&payload).unwrap()).expect("write marker");

        let loaded = read_worktree_ownership_marker(&repo).expect("read legacy marker");
        assert_eq!(loaded.managed_by, "paseo");
    }

    #[test]
    fn windows_path_normalization_strips_verbatim_and_normalizes_slashes() {
        assert_eq!(normalize_rel_slashes(r".\src\git\policy.ts"), "src/git/policy.ts");
        assert_eq!(normalize_rel_slashes(r"docs\guide.md"), "docs/guide.md");
        #[cfg(windows)]
        {
            assert_eq!(
                strip_verbatim_prefix(Path::new(r"\\?\C:\Users\dev\repo")),
                PathBuf::from(r"C:\Users\dev\repo")
            );
            assert_eq!(
                strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\repo")),
                PathBuf::from(r"\\server\share\repo")
            );
        }
    }

    #[test]
    fn invalid_branch_name_is_rejected_before_creating_worktree() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let registry = open_test_registry(&home);

        let err = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo,
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("bad..branch name".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect_err("invalid branch name must fail");
        assert_eq!(err.code(), "invalid_branch");
    }

    #[test]
    fn readonly_files_in_managed_worktree_are_cleaned_on_archive_with_kept_ref_intact() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let registry = open_test_registry(&home);

        let created = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo.clone(),
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("feat/readonly-archive".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");

        let wt_path = PathBuf::from(&created.workspace.cwd);
        let ro_file = wt_path.join("locked-readonly.txt");
        fs::write(&ro_file, "readonly content\n").expect("write ro file");
        let mut perms = fs::metadata(&ro_file).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).expect("set readonly");

        let archived =
            archive_workspace_safe(&home, &registry, &created.workspace.workspace_id, true)
                .expect("force archive");
        assert!(archived.directory_removed, "directory should be removed after clearing readonly");
        assert!(!archived.directory_left_behind);
        assert!(!wt_path.exists());
        let kept = archived.kept_ref.expect("kept ref recorded");
        assert!(kept.starts_with("refs/lyrel/kept-commits/"));
        let sha = kept.trim_start_matches("refs/lyrel/kept-commits/");
        assert!(commit_exists(&repo, sha));
    }

    #[test]
    fn empty_leftover_worktree_dir_after_git_link_prune_is_removed_cleanly() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let registry = open_test_registry(&home);

        let created = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo.clone(),
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("feat/empty-leftover".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");

        let wt_path = PathBuf::from(&created.workspace.cwd);
        // Simulate partial Windows worktree removal where `.git/worktrees/<id>` was pruned
        // or the `.git` pointer inside the worktree was already deleted, leaving an empty dir.
        for entry in fs::read_dir(&wt_path).expect("read wt") {
            let p = entry.expect("entry").path();
            if p.is_dir() {
                fs::remove_dir_all(&p).expect("rm subdir");
            } else {
                fs::remove_file(&p).expect("rm file");
            }
        }
        assert!(wt_path.is_dir());

        remove_worktree_with_windows_hardening(&repo, &wt_path)
            .expect("fallback pruning + empty dir cleanup should succeed");
        assert!(!wt_path.exists());
    }

    #[test]
    fn partial_worktree_without_dot_git_breaks_loop_fast_prunes_and_cleans_dir() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let registry = open_test_registry(&home);

        let created = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo.clone(),
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("feat/partial-remove".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");

        let wt_path = PathBuf::from(&created.workspace.cwd);
        // Simulate partial Windows `git worktree remove` where `.git` pointer was deleted
        // while subdirectories with readonly files and `.git/worktrees/<id>` still remain.
        fs::remove_file(wt_path.join(".git")).expect("remove .git pointer");
        let nested_dir = wt_path.join("nested").join("sub");
        fs::create_dir_all(&nested_dir).expect("nested dir");
        let nested_file = nested_dir.join("locked.txt");
        fs::write(&nested_file, "leftover\n").expect("write nested file");
        let mut perms = fs::metadata(&nested_file).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&nested_file, perms).expect("set readonly");

        assert!(is_partial_worktree_gone(
            &wt_path,
            "fatal: 'C:/tmp/wt' is not a working tree"
        ));

        let started = std::time::Instant::now();
        remove_worktree_with_windows_hardening(&repo, &wt_path)
            .expect("fast fallback + prune should remove leftover directory cleanly");
        let elapsed = started.elapsed();

        assert!(!wt_path.exists());
        assert!(
            elapsed < Duration::from_secs(2),
            "expected fast fallback without waiting 3.3s retry loop, took {elapsed:?}"
        );

        let list_out = run_git_checked(
            ["worktree", "list", "--porcelain"],
            GitRunOptions {
                cwd: Some(&repo),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )
        .expect("worktree list");
        let normalized_wt = crate::git_cli::normalize_path_key(&wt_path).replace('\\', "/");
        let listed = list_out.stdout_lossy().replace('\\', "/").to_ascii_lowercase();
        assert!(
            !listed.contains(&normalized_wt),
            "stale worktree entry should be pruned: {listed}"
        );
    }

    #[test]
    fn empty_worktree_dir_with_transient_lock_is_removed_on_retry() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = init_repo_with_hooks(tmp.path(), false);
        let registry = open_test_registry(&home);

        let created = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo.clone(),
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("feat/transient-empty-lock".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");

        let wt_path = PathBuf::from(&created.workspace.cwd);
        // Remove worktree contents so `wt_path` is an empty directory, and hold a transient lock
        // on a file/dir inside or on the directory handle briefly before releasing it.
        for entry in fs::read_dir(&wt_path).expect("read wt") {
            let p = entry.expect("entry").path();
            if p.is_dir() {
                fs::remove_dir_all(&p).expect("rm subdir");
            } else {
                fs::remove_file(&p).expect("rm file");
            }
        }
        let mut perms = fs::metadata(&wt_path).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&wt_path, perms).expect("set dir readonly");

        #[cfg(windows)]
        let holder = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            let wt_clone = wt_path.clone();
            let handle = fs::OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&wt_clone)
                .expect("open directory handle without FILE_SHARE_DELETE");
            Some(thread::spawn(move || {
                thread::sleep(Duration::from_millis(180));
                drop(handle);
            }))
        };
        #[cfg(not(windows))]
        let holder: Option<thread::JoinHandle<()>> = None;

        remove_worktree_with_windows_hardening(&repo, &wt_path)
            .expect("retry loop should remove empty directory once handle releases");
        if let Some(h) = holder {
            h.join().expect("join handle holder");
        }
        assert!(!wt_path.exists());
    }

    #[test]
    fn failed_teardown_preserves_directory_left_behind_and_kept_ref() {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).expect("home dir");
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        run_git_checked(
            ["init", "-b", "main"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .unwrap();
        run_git_checked(
            ["config", "user.name", "Test"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .unwrap();
        run_git_checked(
            ["config", "user.email", "t@local"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .unwrap();
        let cfg = serde_json::json!({
            "worktree": {
                "setup": ["git --version"],
                "teardown": ["git --nonexistent-subcommand-for-failure"]
            }
        });
        fs::write(repo.join("lyrel.json"), serde_json::to_vec(&cfg).unwrap()).unwrap();
        fs::write(repo.join("README.md"), "# test\n").unwrap();
        run_git_checked(
            ["add", "."],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .unwrap();
        run_git_checked(
            ["commit", "-m", "init"],
            GitRunOptions {
                cwd: Some(&repo),
                ..Default::default()
            },
        )
        .unwrap();

        let registry = open_test_registry(&home);
        let created = create_workspace(
            &home,
            &registry,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id: None,
                isolation: WorkspaceIsolation::NewWorktree {
                    repo_root: repo,
                    base_ref: "main".to_owned(),
                    branch_action: BranchAction::BranchOff,
                    branch_name: Some("feat/teardown-fail".to_owned()),
                },
                title: None,
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");
        assert_eq!(created.setup_results.len(), 1);
        assert!(created.setup_results[0].ok);

        let wt_path = PathBuf::from(&created.workspace.cwd);
        let archived =
            archive_workspace_safe(&home, &registry, &created.workspace.workspace_id, true)
                .expect("archive with failed teardown");
        assert!(!archived.directory_removed);
        assert!(archived.directory_left_behind);
        assert!(
            archived
                .left_behind_reason
                .as_deref()
                .is_some_and(|r| r.starts_with("teardown_failed:")),
            "{:?}",
            archived.left_behind_reason
        );
        assert!(archived.kept_ref.is_some());
        assert_eq!(archived.teardown_results.len(), 1);
        assert!(!archived.teardown_results[0].ok);
        assert!(wt_path.exists());
    }
}
