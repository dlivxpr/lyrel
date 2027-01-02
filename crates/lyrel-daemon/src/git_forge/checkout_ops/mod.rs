//! Checkout & Git Session helpers backed strictly by the host `git` CLI.
//!
//! All repository queries and mutations enforce `shell: false`, `GIT_OPTIONAL_LOCKS=0`, and
//! `LC_ALL=C` via [`crate::git_cli`], and run inside `tokio::task::spawn_blocking` when invoked
//! from async WebSocket handlers. All mutating and status reads stay synchronized with
//! [`crate::workspace_git_runtime::WorkspaceGitRuntimeStore`], clearing `staleCwds` **only** when
//! `meta.refreshed == true` and no concurrent invalidation bumped `stale_epoch`.

mod commit_message_heuristics;
mod operations;
mod repo_locks;
mod status_parser;

use serde::{Deserialize, Serialize};

use crate::git_cli::GitError;

pub use self::commit_message_heuristics::generate_commit_message_for_repo;
pub(crate) use self::operations::{
    commit_changes_sync, list_stashes_sync, resolve_default_base_branch, run_merge_sync,
    stage_or_unstage_paths_sync, validate_git_ref_arg, validate_repo_relative_path,
    validate_stash_selector,
};
pub use self::operations::{
    empty_tree_sha, get_commit_file_diff, list_commits, refresh_and_broadcast_checkout_status,
    refresh_checkout_status_in_store,
};
pub use self::repo_locks::validate_checkout_cwd;
pub(crate) use self::repo_locks::{
    lock_repo_mutation, run_git_checked_with_lock_retry, run_git_with_lock_retry,
};
pub use self::status_parser::{
    collect_checkout_status, list_conflict_files, parse_status_porcelain_z,
};

/// Default maximum bytes returned by `checkout.commits.file_diff.request` (`256 KiB`).
pub const DEFAULT_COMMIT_FILE_DIFF_MAX_BYTES: usize = 256 * 1024;
/// Hard ceiling for `maxBytes` accepted by `checkout.commits.file_diff.request` (`4 MiB`).
pub const HARD_MAX_COMMIT_FILE_DIFF_BYTES: usize = 4 * 1024 * 1024;
/// Default number of commits returned by `checkout.commits.list.request`.
pub const DEFAULT_COMMITS_LIST_LIMIT: usize = 100;

/// Structured error returned by [`checkout_ops`](self) helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutOpError {
    /// Stable programmatic error code.
    pub code: &'static str,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional conflict file list when a merge/pull/stash-pop encounters conflicts.
    pub conflict_files: Vec<String>,
}

impl CheckoutOpError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            conflict_files: Vec::new(),
        }
    }

    pub(crate) fn from_git(err: GitError) -> Self {
        match err {
            GitError::Timeout { .. } => Self::new("git_timeout", err.to_string()),
            GitError::Spawn(_) => Self::new("git_unavailable", err.to_string()),
            GitError::CommandFailed { stderr, .. } => Self::new(
                "git_error",
                if stderr.is_empty() {
                    "git command failed".to_owned()
                } else {
                    stderr
                },
            ),
        }
    }
}

/// One changed file entry reported by `checkout_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutStatusFile {
    /// Forward-slash relative path inside the repository.
    pub path: String,
    /// Previous path when renamed or copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Index (staged) porcelain code.
    pub index_status: String,
    /// Worktree (unstaged) porcelain code.
    pub worktree_status: String,
    /// Coarse status category (`added`/`modified`/`deleted`/`renamed`/`untracked`/`conflicted`).
    pub status: String,
    /// Whether this file has staged changes in the index.
    pub staged: bool,
    /// Whether this file has unstaged changes in the working tree.
    pub unstaged: bool,
    /// Whether this file is untracked.
    pub untracked: bool,
    /// Whether this file has an unresolved merge conflict.
    pub conflicted: bool,
}

/// Complete Git status snapshot produced by [`collect_checkout_status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutStatusSnapshot {
    /// Whether `cwd` belongs to a Git repository.
    pub is_git: bool,
    /// Repository working tree top-level path.
    pub repo_root: String,
    /// Requested working directory path.
    pub cwd: String,
    /// Current short branch name (`None` when detached or unborn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Current `HEAD` commit SHA (`None` when unborn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// Whether `HEAD` is detached.
    pub detached: bool,
    /// Whether the repository has no commits yet.
    pub unborn: bool,
    /// Whether there are any staged, unstaged, untracked, or conflicted files.
    pub is_dirty: bool,
    /// Configured upstream tracking branch, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// Commits ahead of upstream/origin when resolvable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead_of_origin: Option<u64>,
    /// Commits behind upstream/origin when resolvable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind_of_origin: Option<u64>,
    /// Detected default branch ref, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Merge-base SHA with `default_branch`, if resolvable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_base: Option<String>,
    /// Whether this directory is a linked Git worktree.
    pub is_worktree: bool,
    /// Active ref storage backend (`"files"` or `"reftable"`).
    pub ref_backend: String,
    /// Whether merge conflicts are currently present.
    pub has_conflicts: bool,
    /// Exact sorted list of conflicted file paths.
    pub conflict_files: Vec<String>,
    /// All status file entries.
    pub files: Vec<CheckoutStatusFile>,
    /// Paths with staged changes.
    pub staged: Vec<String>,
    /// Paths with unstaged changes.
    pub unstaged: Vec<String>,
    /// Untracked paths.
    pub untracked: Vec<String>,
    /// Remote names configured on the repository.
    pub remotes: Vec<String>,
}

/// One stash entry returned by `stash_list_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashEntry {
    /// Git stash selector (e.g. `stash@{0}`).
    pub r#ref: String,
    /// Zero-based stash index.
    pub index: usize,
    /// Stash commit SHA.
    pub sha: String,
    /// Parent commit SHA string (space-separated for merge stashes).
    pub parents: String,
    /// Unix epoch timestamp in seconds when created.
    pub timestamp: i64,
    /// Stash subject message.
    pub message: String,
}

/// One commit summary returned by `checkout.commits.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitSummary {
    /// Full commit SHA.
    pub sha: String,
    /// Short 7-char commit SHA.
    pub short_sha: String,
    /// Parent commit SHAs (`empty` for root commits).
    pub parents: Vec<String>,
    /// Author display name.
    pub author_name: String,
    /// Author email address.
    pub author_email: String,
    /// ISO-8601 committer timestamp.
    pub committed_at: String,
    /// Commit subject line.
    pub subject: String,
}

/// Per-file diff entry returned by `checkout.commits.file_diff.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFileDiffEntry {
    /// Relative path inside the repository.
    pub path: String,
    /// `true` when Git classified this file as binary and skipped its diff body.
    pub is_binary: bool,
    /// Unified diff patch text (`""` when binary or truncated away).
    pub diff: String,
    /// Added line count (`None` for binary files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u64>,
    /// Deleted line count (`None` for binary files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    /// `true` when omitted/truncated by `maxBytes`.
    pub truncated: bool,
}

pub(crate) struct CommitSyncOutcome {
    pub(crate) sha: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) message: String,
    pub(crate) generated_message: bool,
    pub(crate) metadata_instructions: Option<String>,
}
