//! Worktree lifecycle, ownership markers (`lyrel/worktree.json` with `paseo/worktree.json`
//! read-compat), 3-class `WorkspaceBacking` safe archiving, kept-commit protection
//! (`refs/lyrel/kept-commits/<sha>`), and recovery/undo transactions.

mod archive_recovery;
mod dirty_audit;
mod discovery;
mod lifecycle;

use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::file_guard::resolve_best_effort;
use crate::git_cli::GitError;
use crate::project_config::HookCommandResult;
use crate::workspaces::{WorkspaceError, WorkspaceKind, WorkspaceRecord};
use crate::worktree_include::WorktreeIncludeReport;

pub use self::archive_recovery::{
    archive_workspace_safe, inspect_workspace_recovery, restore_workspace_recovery,
};
pub use self::dirty_audit::{inspect_archive, inspect_worktree_dirty};
pub use self::discovery::{
    classify_workspace_backing, derive_workspace_kind, discover_worktrees,
    is_inside_managed_worktrees_root, is_managed_directory_path, managed_workspaces_root,
    managed_worktrees_root, read_worktree_ownership_marker, verify_managed_worktree_ownership,
    write_worktree_ownership_marker,
};
pub use self::lifecycle::create_workspace;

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

pub(super) fn normalize_worktree_path(path: &Path) -> PathBuf {
    let stripped = strip_verbatim_prefix(path);
    strip_verbatim_prefix(&resolve_best_effort(&stripped))
}

pub(super) fn normalize_rel_slashes(raw: &str) -> String {
    raw.replace('\\', "/").trim_start_matches("./").to_owned()
}

pub(super) fn dir_display_name(resolved: &Path, fallback: &str) -> String {
    resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

pub(super) fn normalize_optional_text(input: Option<String>) -> Option<String> {
    input.and_then(|s| {
        let t = s.trim().to_owned();
        if t.is_empty() { None } else { Some(t) }
    })
}

pub(super) fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::archive_recovery::{
        is_partial_worktree_gone, remove_worktree_with_windows_hardening,
    };
    use super::*;
    use crate::git_cli::{
        GitRunOptions, SAFE_INSPECT_CONFIG, absolute_git_dir, commit_exists, head_commit,
        run_git_checked, update_kept_commit_ref,
    };
    use crate::workspaces::{WorkspaceRecoveryMeta, WorkspaceRegistry};
    use std::fs;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;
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
        assert_eq!(
            normalize_rel_slashes(r".\src\git\policy.ts"),
            "src/git/policy.ts"
        );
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
        assert!(
            archived.directory_removed,
            "directory should be removed after clearing readonly"
        );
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
            elapsed < Duration::from_secs(6),
            "expected fast fallback without hitting retry backoff, took {elapsed:?}"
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
        let listed = list_out
            .stdout_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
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
