//! Checkout & Git Session RPC handlers backed strictly by the host `git` CLI.
//!
//! All repository queries and mutations enforce `shell: false`, `GIT_OPTIONAL_LOCKS=0`, and
//! `LC_ALL=C` via [`crate::git_cli`], and run inside `tokio::task::spawn_blocking` when invoked
//! from async WebSocket handlers. All mutating and status reads stay synchronized with
//! [`crate::workspace_git_runtime::WorkspaceGitRuntimeStore`], clearing `staleCwds` **only** when
//! `meta.refreshed == true` and no concurrent invalidation bumped `stale_epoch`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::checkout_forge::{
    CheckoutBranchRequest, CheckoutCommitRequest, CheckoutCwdRequest,
    CheckoutDiscardChangesRequest, CheckoutForgeOutbound, GenericCheckoutRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::file_guard::{CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard};
use crate::git_cli::{
    GitError, GitOutput, GitRunOptions, SAFE_INSPECT_CONFIG, current_branch, head_commit,
    local_branch_exists, normalize_path_key, run_git, run_git_checked, validate_branch_name,
};
use crate::git_meta::{GitRefBackend, read_git_meta_readonly};
use crate::http_server::SharedDaemonState;
use crate::project_config::read_project_config;
use crate::workspace_git_runtime::WorkspaceGitRuntimeStore;
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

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

    fn from_git(err: GitError) -> Self {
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

/// Validates that `cwd` is an existing directory permitted by [`DaemonStateGuard`].
pub fn validate_checkout_cwd(
    raw_cwd: &str,
    file_guard: &DaemonStateGuard,
) -> Result<PathBuf, CheckoutOpError> {
    let trimmed = raw_cwd.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CheckoutOpError::new("invalid_directory", "cwd is required"));
    }
    let stripped = crate::worktrees::strip_verbatim_prefix(Path::new(trimmed));
    if file_guard.is_path_refused(&stripped, false) {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            DAEMON_STATE_ACCESS_MESSAGE,
        ));
    }
    if !stripped.is_dir() {
        return Err(CheckoutOpError::new(
            "invalid_directory",
            format!("directory does not exist: {trimmed}"),
        ));
    }
    Ok(crate::worktrees::strip_verbatim_prefix(
        &crate::file_guard::resolve_best_effort(&stripped),
    ))
}

static REPO_MUTATION_LOCKS: OnceLock<StdMutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

fn repo_mutation_locks() -> &'static StdMutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>> {
    REPO_MUTATION_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn repo_mutation_lock_key(cwd: &Path) -> String {
    let resolved = crate::git_meta::read_git_meta_readonly(cwd)
        .map(|meta| meta.topology.git_common_dir)
        .unwrap_or_else(|_| cwd.to_path_buf());
    normalize_path_key(&crate::worktrees::strip_verbatim_prefix(&resolved))
}

async fn lock_repo_mutation(
    cwd_raw: &str,
    guard: &DaemonStateGuard,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let cwd = validate_checkout_cwd(cwd_raw, guard).ok()?;
    let key = repo_mutation_lock_key(&cwd);
    let mutex = {
        let mut map = repo_mutation_locks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            existing
        } else {
            let fresh = Arc::new(tokio::sync::Mutex::new(()));
            map.insert(key, Arc::downgrade(&fresh));
            fresh
        }
    };
    Some(mutex.lock_owned().await)
}

const GIT_INDEX_LOCK_RETRY_BACKOFF_MS: [u64; 4] = [120, 120, 120, 120];

fn is_transient_git_lock_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("index.lock")
        || lower.contains("another git process")
        || (lower.contains(".lock")
            && (lower.contains("file exists") || lower.contains("unable to create")))
}

fn is_transient_git_lock_error(err: &GitError) -> bool {
    match err {
        GitError::CommandFailed { stderr, stdout, .. } => {
            is_transient_git_lock_message(stderr)
                || is_transient_git_lock_message(&String::from_utf8_lossy(stdout))
        }
        _ => false,
    }
}

fn run_git_with_lock_retry<I, S>(args: I, opts: GitRunOptions<'_>) -> Result<GitOutput, GitError>
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<std::ffi::OsStr>,
{
    let mut attempt = 0usize;
    loop {
        let out = run_git(args.clone(), opts.clone())?;
        if out.success()
            || attempt >= GIT_INDEX_LOCK_RETRY_BACKOFF_MS.len()
            || (!is_transient_git_lock_message(&out.stderr_lossy())
                && !is_transient_git_lock_message(&out.stdout_lossy()))
        {
            return Ok(out);
        }
        std::thread::sleep(std::time::Duration::from_millis(
            GIT_INDEX_LOCK_RETRY_BACKOFF_MS[attempt],
        ));
        attempt += 1;
    }
}

fn run_git_checked_with_lock_retry<I, S>(
    args: I,
    opts: GitRunOptions<'_>,
) -> Result<GitOutput, GitError>
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<std::ffi::OsStr>,
{
    let mut attempt = 0usize;
    loop {
        match run_git_checked(args.clone(), opts.clone()) {
            Ok(out) => return Ok(out),
            Err(err)
                if attempt < GIT_INDEX_LOCK_RETRY_BACKOFF_MS.len()
                    && is_transient_git_lock_error(&err) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(
                    GIT_INDEX_LOCK_RETRY_BACKOFF_MS[attempt],
                ));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Normalizes a repository-relative path to POSIX `/` and validates it against traversal,
/// absolute roots, Windows drive/UNC prefixes, NUL bytes, and `$LYREL_HOME` secret references.
fn validate_repo_relative_path(
    repo_root: &Path,
    raw: &str,
    file_guard: &DaemonStateGuard,
) -> Result<String, CheckoutOpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CheckoutOpError::new(
            "invalid_path",
            "path must be non-empty and contain no NUL bytes",
        ));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            "absolute paths are not permitted",
        ));
    }
    let slashed = trimmed.replace('\\', "/");
    let without_dot = slashed.strip_prefix("./").unwrap_or(&slashed);
    if without_dot.is_empty()
        || without_dot.starts_with('/')
        || (without_dot.len() >= 2
            && without_dot.as_bytes()[0].is_ascii_alphabetic()
            && without_dot.as_bytes()[1] == b':')
    {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            "absolute or drive-prefixed paths are not permitted",
        ));
    }
    let candidate = Path::new(without_dot);
    for comp in candidate.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CheckoutOpError::new(
                    CODE_PATH_FORBIDDEN,
                    "path traversal is not permitted",
                ));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    if file_guard.is_refused(repo_root, Some(without_dot), false) {
        return Err(CheckoutOpError::new(
            CODE_PATH_FORBIDDEN,
            DAEMON_STATE_ACCESS_MESSAGE,
        ));
    }
    Ok(without_dot.to_owned())
}

/// Collects a full Git status snapshot via `git` CLI and lightweight read-only metadata.
pub fn collect_checkout_status(cwd: &Path) -> Result<CheckoutStatusSnapshot, CheckoutOpError> {
    let clean_cwd = crate::worktrees::strip_verbatim_prefix(cwd);
    let meta = read_git_meta_readonly(&clean_cwd).map_err(CheckoutOpError::from_git)?;
    let repo_root = crate::worktrees::strip_verbatim_prefix(&meta.topology.top_level);

    let status_out = run_git_checked(
        ["status", "--porcelain=v1", "-z", "-uall"],
        GitRunOptions {
            cwd: Some(&repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let files = parse_status_porcelain_z(&status_out.stdout);
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    let mut conflict_set = BTreeSet::new();

    for f in &files {
        if f.staged {
            staged.push(f.path.clone());
        }
        if f.unstaged {
            unstaged.push(f.path.clone());
        }
        if f.untracked {
            untracked.push(f.path.clone());
        }
        if f.conflicted {
            conflict_set.insert(f.path.clone());
        }
    }

    let conflict_files: Vec<String> = conflict_set.into_iter().collect();
    let has_conflicts = !conflict_files.is_empty();
    let is_dirty = !files.is_empty();

    let (upstream, ahead_of_origin, behind_of_origin) = resolve_ahead_behind(&repo_root);
    let ref_backend = match meta.topology.ref_backend {
        GitRefBackend::Files => "files",
        GitRefBackend::Reftable => "reftable",
    }
    .to_owned();
    let remotes = meta.remotes.into_iter().map(|r| r.name).collect();

    Ok(CheckoutStatusSnapshot {
        is_git: true,
        repo_root: repo_root.to_string_lossy().into_owned(),
        cwd: clean_cwd.to_string_lossy().into_owned(),
        branch: meta.head.branch,
        head_sha: meta.head.head_sha,
        detached: meta.head.detached,
        unborn: meta.head.unborn,
        is_dirty,
        upstream,
        ahead_of_origin,
        behind_of_origin,
        default_branch: meta.default_branch,
        merge_base: meta.merge_base,
        is_worktree: meta.topology.is_linked_worktree,
        ref_backend,
        has_conflicts,
        conflict_files,
        files,
        staged,
        unstaged,
        untracked,
        remotes,
    })
}

/// Refreshes status and stores it in [`WorkspaceGitRuntimeStore`], clearing `staleCwds` **only**
/// when `refreshed == true` and no concurrent invalidation bumped `stale_epoch`.
pub fn refresh_checkout_status_in_store(
    cwd: &Path,
    store: &WorkspaceGitRuntimeStore,
) -> Result<
    (
        CheckoutStatusSnapshot,
        crate::workspace_git_runtime::RuntimeMeta,
    ),
    CheckoutOpError,
> {
    let clean_cwd = crate::worktrees::strip_verbatim_prefix(cwd);
    let observed_epoch = store.stale_epoch(&clean_cwd);
    let snapshot = collect_checkout_status(&clean_cwd)?;
    let git_val = serde_json::to_value(&snapshot)
        .map_err(|e| CheckoutOpError::new("serialize_error", e.to_string()))?;
    let stored = store.upsert_git_snapshot_for_epoch(&clean_cwd, git_val, true, observed_epoch);
    Ok((snapshot, stored.meta))
}

/// Refreshes checkout status after a Git mutation and immediately broadcasts
/// `checkout_status_update` for every active workspace sharing `cwd`.
pub fn refresh_and_broadcast_checkout_status(
    state: &SharedDaemonState,
    cwd: &Path,
) -> Result<
    (
        CheckoutStatusSnapshot,
        crate::workspace_git_runtime::RuntimeMeta,
    ),
    CheckoutOpError,
> {
    let clean_cwd = crate::worktrees::strip_verbatim_prefix(cwd);
    state.git_runtime_store.mark_stale(&clean_cwd);
    let (status, meta) = refresh_checkout_status_in_store(&clean_cwd, &state.git_runtime_store)?;

    let target_key = crate::git_cli::normalize_path_key(&clean_cwd);
    let mut targets: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for (ws_id, resolved_cwd, rev) in state.git_runtime_store.workspaces_for_cwd(&clean_cwd) {
        targets.insert(ws_id, (resolved_cwd, rev.max(meta.revision)));
    }
    if let Ok(active_ws) = state.workspaces.list(true, false) {
        for ws in active_ws {
            if targets.contains_key(&ws.workspace_id) {
                continue;
            }
            if crate::git_cli::normalize_path_key(Path::new(&ws.cwd)) == target_key {
                state
                    .git_runtime_store
                    .register_workspace(&ws.workspace_id, &clean_cwd);
                for (ws_id, resolved_cwd, rev) in
                    state.git_runtime_store.workspaces_for_cwd(&clean_cwd)
                {
                    targets
                        .entry(ws_id)
                        .or_insert((resolved_cwd, rev.max(meta.revision)));
                }
            }
        }
    }

    let summary = json!({
        "branch": status.branch,
        "isDirty": status.is_dirty,
        "hasConflicts": status.has_conflicts,
        "stagedCount": status.staged.len(),
        "unstagedCount": status.unstaged.len(),
        "untrackedCount": status.untracked.len(),
        "source": "checkout_mutation",
    });

    if targets.is_empty() {
        state.broadcast_checkout_status_update("", &status.cwd, meta.revision.max(1), summary);
    } else {
        for (ws_id, (resolved_cwd, rev)) in targets {
            state.broadcast_checkout_status_update(
                &ws_id,
                &resolved_cwd,
                rev.max(1),
                summary.clone(),
            );
        }
    }

    Ok((status, meta))
}

/// Parses NUL-delimited `git status --porcelain=v1 -z -uall` output.
pub fn parse_status_porcelain_z(bytes: &[u8]) -> Vec<CheckoutStatusFile> {
    let mut entries = Vec::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() || raw.len() < 4 {
            continue;
        }
        let x = raw[0] as char;
        let y = raw[1] as char;
        // raw[2] is always ASCII space in porcelain v1.
        let path = String::from_utf8_lossy(&raw[3..]).replace('\\', "/");
        let old_path = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            parts
                .next()
                .filter(|p| !p.is_empty())
                .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
        } else {
            None
        };

        let untracked = x == '?' && y == '?';
        let ignored = x == '!' && y == '!';
        if ignored {
            continue;
        }
        let conflicted = matches!(
            (x, y),
            ('D', 'D')
                | ('A', 'U')
                | ('U', 'D')
                | ('U', 'A')
                | ('D', 'U')
                | ('A', 'A')
                | ('U', 'U')
        );
        let staged = !untracked && !conflicted && x != ' ';
        let unstaged = !untracked && !conflicted && y != ' ';
        let status = if conflicted {
            "conflicted"
        } else if untracked {
            "untracked"
        } else if x == 'R' || y == 'R' {
            "renamed"
        } else if x == 'A' || y == 'A' {
            "added"
        } else if x == 'D' || y == 'D' {
            "deleted"
        } else {
            "modified"
        }
        .to_owned();

        entries.push(CheckoutStatusFile {
            path,
            old_path,
            index_status: x.to_string(),
            worktree_status: y.to_string(),
            status,
            staged,
            unstaged,
            untracked,
            conflicted,
        });
    }
    entries
}

/// Lists exact unmerged/conflicted paths reported by `git diff --name-only --diff-filter=U -z`.
pub fn list_conflict_files(repo_root: &Path) -> Vec<String> {
    let Ok(out) = run_git(
        ["diff", "--name-only", "--diff-filter=U", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    let mut set = BTreeSet::new();
    for part in out.stdout.split(|b| *b == 0) {
        if !part.is_empty() {
            set.insert(String::from_utf8_lossy(part).replace('\\', "/"));
        }
    }
    set.into_iter().collect()
}

fn resolve_ahead_behind(repo_root: &Path) -> (Option<String>, Option<u64>, Option<u64>) {
    let up_out = run_git(
        [
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    );
    let Ok(up) = up_out else {
        return (None, None, None);
    };
    if !up.success() {
        return (None, None, None);
    }
    let upstream = up.stdout_lossy().trim().to_owned();
    if upstream.is_empty() {
        return (None, None, None);
    }
    let count_out = run_git(
        ["rev-list", "--left-right", "--count", "@{upstream}...HEAD"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    );
    let (ahead, behind) = match count_out {
        Ok(out) if out.success() => {
            let text = out.stdout_lossy();
            let mut fields = text.split_whitespace();
            let b = fields.next().and_then(|s| s.parse::<u64>().ok());
            let a = fields.next().and_then(|s| s.parse::<u64>().ok());
            (a, b)
        }
        _ => (None, None),
    };
    (Some(upstream), ahead, behind)
}

/// Synthesizes a commit message from staged changes, honoring `metadataGeneration.commitMessage`
/// from `lyrel.json` / `paseo.json` when configured.
pub fn generate_commit_message_for_repo(
    repo_root: &Path,
) -> Result<(String, Option<String>), CheckoutOpError> {
    let instructions = read_project_config(repo_root)
        .ok()
        .and_then(|loaded| loaded.normalized)
        .and_then(|n| n.metadata_generation)
        .and_then(|m| m.commit_message)
        .and_then(|entry| entry.instructions)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let out = run_git_checked(
        ["diff", "--cached", "--name-status", "-z"],
        GitRunOptions {
            cwd: Some(repo_root),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut deleted = Vec::new();
    let mut renamed = Vec::new();

    let mut parts = out.stdout.split(|b| *b == 0);
    while let Some(code_raw) = parts.next() {
        if code_raw.is_empty() {
            continue;
        }
        let code = String::from_utf8_lossy(code_raw);
        let first_path = parts
            .next()
            .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
            .unwrap_or_default();
        if code.starts_with('R') {
            let new_path = parts
                .next()
                .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
                .unwrap_or(first_path);
            renamed.push(new_path);
        } else if code.starts_with('A') {
            added.push(first_path);
        } else if code.starts_with('D') {
            deleted.push(first_path);
        } else if !first_path.is_empty() {
            modified.push(first_path);
        }
    }

    let total = added.len() + modified.len() + deleted.len() + renamed.len();
    if total == 0 {
        return Err(CheckoutOpError::new(
            "nothing_to_commit",
            "no staged changes available for commit message generation",
        ));
    }

    let use_conventional = instructions.as_deref().is_some_and(|ins| {
        let lower = ins.to_ascii_lowercase();
        lower.contains("conventional")
            || lower.contains("feat:")
            || lower.contains("chore:")
            || lower.contains("fix:")
    });

    let prefix = if use_conventional {
        let lower_ins = instructions.as_deref().unwrap_or("").to_ascii_lowercase();
        if lower_ins.contains("fix") {
            "fix"
        } else if !added.is_empty() && modified.is_empty() && deleted.is_empty() {
            "feat"
        } else if !deleted.is_empty() && added.is_empty() && modified.is_empty() {
            "refactor"
        } else {
            "chore"
        }
    } else if !added.is_empty() && modified.is_empty() && deleted.is_empty() {
        "feat"
    } else {
        "chore"
    };

    let scope_hint = extract_commit_scope(&added, &modified, &deleted, &renamed);
    let summary = if total == 1 {
        let (verb, path) = if let Some(p) = added.first() {
            ("add", p.as_str())
        } else if let Some(p) = deleted.first() {
            ("remove", p.as_str())
        } else if let Some(p) = renamed.first() {
            ("rename", p.as_str())
        } else {
            ("update", modified[0].as_str())
        };
        let file_name = path.rsplit('/').next().unwrap_or(path);
        format!("{verb} {file_name}")
    } else {
        let mut fragments = Vec::new();
        if !added.is_empty() {
            fragments.push(format!("add {}", added.len()));
        }
        if !modified.is_empty() {
            fragments.push(format!("update {}", modified.len()));
        }
        if !deleted.is_empty() {
            fragments.push(format!("remove {}", deleted.len()));
        }
        if !renamed.is_empty() {
            fragments.push(format!("rename {}", renamed.len()));
        }
        format!("{} files ({})", total, fragments.join(", "))
    };

    let message = match scope_hint {
        Some(scope) => format!("{prefix}({scope}): {summary}"),
        None => format!("{prefix}: {summary}"),
    };
    Ok((message, instructions))
}

fn extract_commit_scope(
    added: &[String],
    modified: &[String],
    deleted: &[String],
    renamed: &[String],
) -> Option<String> {
    let mut dirs = BTreeSet::new();
    for p in added
        .iter()
        .chain(modified.iter())
        .chain(deleted.iter())
        .chain(renamed.iter())
    {
        if let Some((first, _)) = p.split_once('/') {
            let clean = first.trim();
            if !clean.is_empty() && clean.len() <= 24 {
                dirs.insert(clean.to_owned());
            }
        } else {
            return None;
        }
    }
    if dirs.len() == 1 {
        dirs.into_iter().next()
    } else {
        None
    }
}

/// Validates a commit SHA or ref argument passed to `git` after `--end-of-options`.
fn validate_git_ref_arg(raw: &str, label: &str) -> Result<String, CheckoutOpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
        return Err(CheckoutOpError::new(
            "invalid_ref",
            format!("invalid {label}"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Resolves the empty tree SHA matching the repository's hash format (SHA-1 or SHA-256).
pub fn empty_tree_sha(repo_root: &Path) -> Result<String, CheckoutOpError> {
    let out = run_git_checked(
        ["hash-object", "-t", "tree", "--stdin"],
        GitRunOptions {
            cwd: Some(repo_root),
            stdin: Some(b""),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;
    let sha = out.stdout_lossy().trim().to_owned();
    if sha.is_empty() {
        return Err(CheckoutOpError::new(
            "git_error",
            "failed to resolve empty tree SHA",
        ));
    }
    Ok(sha)
}

/// Lists recent commits on `HEAD` (returns empty list for unborn repositories).
pub fn list_commits(cwd: &Path, limit: usize) -> Result<Vec<CommitSummary>, CheckoutOpError> {
    if head_commit(cwd)
        .map_err(CheckoutOpError::from_git)?
        .is_none()
    {
        return Ok(Vec::new());
    }
    let clamped = limit.clamp(1, 500);
    let max_arg = format!("-n{clamped}");
    let out = run_git_checked(
        [
            "log",
            &max_arg,
            "--format=%H%x00%P%x00%an%x00%ae%x00%cI%x00%s%x1e",
        ],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let text = out.stdout_lossy();
    let mut commits = Vec::new();
    for rec in text.split('\x1e') {
        let trimmed = rec.trim_matches(['\n', '\r']);
        if trimmed.is_empty() {
            continue;
        }
        let fields: Vec<&str> = trimmed.split('\0').collect();
        if fields.len() < 6 {
            continue;
        }
        let sha = fields[0].trim().to_owned();
        if sha.is_empty() {
            continue;
        }
        let short_sha = sha.chars().take(7).collect();
        let parents = fields[1]
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        commits.push(CommitSummary {
            sha,
            short_sha,
            parents,
            author_name: fields[2].to_owned(),
            author_email: fields[3].to_owned(),
            committed_at: fields[4].to_owned(),
            subject: fields[5].to_owned(),
        });
    }
    Ok(commits)
}

/// Computes single-commit file diff(s) using `git rev-list --parents --max-count=1 --end-of-options <sha>`.
///
/// Root commits compare cleanly against `empty`, binary files are skipped with `isBinary: true`,
/// and output is bounded by `max_bytes`.
pub fn get_commit_file_diff(
    cwd: &Path,
    raw_sha: &str,
    path_filter: Option<&str>,
    max_bytes: usize,
    file_guard: &DaemonStateGuard,
) -> Result<Value, CheckoutOpError> {
    let sha = validate_git_ref_arg(raw_sha, "commit sha")?;
    let validated_path = match path_filter {
        Some(p) if !p.trim().is_empty() => {
            Some(validate_repo_relative_path(cwd, p.trim(), file_guard)?)
        }
        _ => None,
    };

    // Resolve parent strictly via `git rev-list --parents --max-count=1 --end-of-options <sha>`.
    let rev_out = run_git_checked(
        [
            "rev-list",
            "--parents",
            "--max-count=1",
            "--end-of-options",
            &sha,
        ],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let rev_line = rev_out.stdout_lossy();
    let mut rev_tokens = rev_line.split_whitespace();
    let resolved_sha = rev_tokens
        .next()
        .ok_or_else(|| {
            CheckoutOpError::new("commit_not_found", format!("commit not found: {sha}"))
        })?
        .to_owned();
    let parent_sha = rev_tokens.next().map(ToOwned::to_owned);
    let (compare_base, compared_against) = match &parent_sha {
        Some(p) => (p.clone(), p.clone()),
        None => (empty_tree_sha(cwd)?, "empty".to_owned()),
    };

    // Inspect binary/text classification and line stats first via `--numstat -z`.
    let mut numstat_args = vec![
        "diff".to_owned(),
        "--numstat".to_owned(),
        "-z".to_owned(),
        "--no-ext-diff".to_owned(),
        compare_base.clone(),
        resolved_sha.clone(),
    ];
    if let Some(ref p) = validated_path {
        numstat_args.push("--".to_owned());
        numstat_args.push(p.clone());
    }
    let numstat_out = run_git_checked(
        &numstat_args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let stats = parse_numstat_z(&numstat_out.stdout);
    let capped_max = max_bytes.clamp(1, HARD_MAX_COMMIT_FILE_DIFF_BYTES);
    let mut remaining = capped_max;
    let mut truncated_any = false;
    let mut binary_files = Vec::new();
    let mut entries = Vec::with_capacity(stats.len());
    let mut combined_patch = String::new();

    for st in stats {
        if st.is_binary {
            binary_files.push(st.path.clone());
            entries.push(CommitFileDiffEntry {
                path: st.path,
                is_binary: true,
                diff: String::new(),
                additions: None,
                deletions: None,
                truncated: false,
            });
            continue;
        }
        if remaining == 0 {
            truncated_any = true;
            entries.push(CommitFileDiffEntry {
                path: st.path,
                is_binary: false,
                diff: String::new(),
                additions: st.additions,
                deletions: st.deletions,
                truncated: true,
            });
            continue;
        }

        let diff_out = run_git_checked(
            [
                "diff",
                "--no-ext-diff",
                "--no-color",
                "--no-textconv",
                &compare_base,
                &resolved_sha,
                "--",
                &st.path,
            ],
            GitRunOptions {
                cwd: Some(cwd),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )
        .map_err(CheckoutOpError::from_git)?;

        let raw_text = String::from_utf8_lossy(&diff_out.stdout);
        let (diff_text, file_truncated) = if raw_text.len() > remaining {
            truncated_any = true;
            (truncate_utf8_str(&raw_text, remaining).to_owned(), true)
        } else {
            (raw_text.into_owned(), false)
        };
        remaining = remaining.saturating_sub(diff_text.len());
        combined_patch.push_str(&diff_text);

        entries.push(CommitFileDiffEntry {
            path: st.path,
            is_binary: false,
            diff: diff_text,
            additions: st.additions,
            deletions: st.deletions,
            truncated: file_truncated,
        });
    }

    let single_is_binary = validated_path
        .as_ref()
        .is_some_and(|p| binary_files.iter().any(|b| b == p));

    Ok(json!({
        "sha": resolved_sha,
        "parent": parent_sha,
        "comparedAgainst": compared_against,
        "isRootCommit": parent_sha.is_none(),
        "path": validated_path,
        "isBinary": single_is_binary,
        "skippedBinary": !binary_files.is_empty(),
        "binaryFiles": binary_files,
        "truncated": truncated_any,
        "diffTooLarge": truncated_any,
        "maxBytes": capped_max,
        "diff": combined_patch,
        "files": entries,
    }))
}

struct NumstatRow {
    path: String,
    additions: Option<u64>,
    deletions: Option<u64>,
    is_binary: bool,
}

fn parse_numstat_z(bytes: &[u8]) -> Vec<NumstatRow> {
    let mut rows = Vec::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(raw);
        let mut cols = line.splitn(3, '\t');
        let Some(add_s) = cols.next() else { continue };
        let Some(del_s) = cols.next() else { continue };
        let Some(path_part) = cols.next() else {
            continue;
        };
        let is_binary = add_s == "-" || del_s == "-";
        let additions = if is_binary { None } else { add_s.parse().ok() };
        let deletions = if is_binary { None } else { del_s.parse().ok() };
        // In `-z` rename format, `path_part` is empty and the next two NUL items are old, new.
        let path = if path_part.is_empty() {
            let _old = parts.next();
            parts
                .next()
                .map(|p| String::from_utf8_lossy(p).replace('\\', "/"))
                .unwrap_or_default()
        } else {
            path_part.replace('\\', "/")
        };
        if !path.is_empty() {
            rows.push(NumstatRow {
                path,
                additions,
                deletions,
                is_binary,
            });
        }
    }
    rows
}

fn truncate_utf8_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

fn list_stashes_sync(cwd: &Path) -> Result<Vec<StashEntry>, CheckoutOpError> {
    let out = run_git_checked(
        ["stash", "list", "--format=%gd%x00%H%x00%P%x00%ct%x00%s%x1e"],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let text = out.stdout_lossy();
    let mut entries = Vec::new();
    for (idx, rec) in text.split('\x1e').enumerate() {
        let trimmed = rec.trim_matches(['\n', '\r']);
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\0').collect();
        if cols.len() < 5 {
            continue;
        }
        entries.push(StashEntry {
            r#ref: cols[0].trim().to_owned(),
            index: idx,
            sha: cols[1].trim().to_owned(),
            parents: cols[2].trim().to_owned(),
            timestamp: cols[3].trim().parse::<i64>().unwrap_or(0),
            message: cols[4].to_owned(),
        });
    }
    Ok(entries)
}

fn validate_stash_selector(raw: &str) -> Result<String, CheckoutOpError> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("stash@{")
        .and_then(|s| s.strip_suffix('}'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return Ok(trimmed.to_owned());
    }
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(format!("stash@{{{trimmed}}}"));
    }
    Err(CheckoutOpError::new(
        "invalid_stash_ref",
        format!("invalid stash reference: {trimmed}"),
    ))
}

fn resolve_default_base_branch(
    cwd: &Path,
    explicit: Option<&str>,
) -> Result<String, CheckoutOpError> {
    if let Some(name) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return validate_git_ref_arg(name, "base branch");
    }
    for candidate in ["origin/main", "origin/master", "main", "master"] {
        let out = run_git(
            ["rev-parse", "--verify", "--quiet", candidate],
            GitRunOptions {
                cwd: Some(cwd),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        );
        if out.is_ok_and(|o| o.success()) {
            return Ok(candidate.to_owned());
        }
    }
    Err(CheckoutOpError::new(
        "base_branch_not_found",
        "could not resolve default base branch (origin/main, origin/master, main, or master)",
    ))
}

fn run_merge_sync(
    cwd: &Path,
    target: &str,
    no_ff: bool,
    squash: bool,
    message: Option<&str>,
) -> Result<Value, CheckoutOpError> {
    let mut args = vec!["merge".to_owned(), "--no-edit".to_owned()];
    if no_ff {
        args.push("--no-ff".to_owned());
    }
    if squash {
        args.push("--squash".to_owned());
    }
    if let Some(msg) = message.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-m".to_owned());
        args.push(msg.to_owned());
    }
    args.push("--end-of-options".to_owned());
    args.push(target.to_owned());

    let out = run_git_with_lock_retry(
        &args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    let conflicts = list_conflict_files(cwd);
    if !out.success() || !conflicts.is_empty() {
        if !conflicts.is_empty() {
            return Ok(json!({
                "ok": false,
                "merged": false,
                "hasConflicts": true,
                "conflictFiles": conflicts,
                "target": target,
                "code": "merge_conflict",
                "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
            }));
        }
        return Err(CheckoutOpError::new(
            "merge_failed",
            format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
        ));
    }

    let head = head_commit(cwd).ok().flatten();
    Ok(json!({
        "ok": true,
        "merged": true,
        "hasConflicts": false,
        "conflictFiles": Vec::<String>::new(),
        "target": target,
        "headSha": head,
        "output": out.stdout_lossy().trim(),
    }))
}

fn spawn_checkout_error(
    sender: &OutboundSender,
    request_id: &str,
    wire_type: &str,
    err: CheckoutOpError,
) {
    send_rpc_error_pub(sender, request_id, Some(wire_type), err.code, &err.message);
}

/// Handles `checkout_status_request`.
pub fn handle_checkout_status(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let (snapshot, meta) =
                refresh_checkout_status_in_store(&cwd, &state.git_runtime_store)?;
            let is_stale = state.git_runtime_store.is_stale(&cwd);
            Ok::<_, CheckoutOpError>((snapshot, meta, is_stale))
        })
        .await;
        match res {
            Ok(Ok((snapshot, meta, is_stale))) => {
                let mut payload = serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({}));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                    obj.insert(
                        "meta".to_owned(),
                        json!({
                            "refreshed": meta.refreshed,
                            "updatedAt": meta.updated_at,
                            "revision": meta.revision,
                            "isStale": is_stale,
                        }),
                    );
                    obj.insert(
                        "status".to_owned(),
                        serde_json::to_value(&snapshot).unwrap_or_default(),
                    );
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutStatusResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_status_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_status_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.refresh.request` (clears stale only when `meta.refreshed == true`).
pub fn handle_checkout_refresh(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let (snapshot, meta) =
                refresh_checkout_status_in_store(&cwd, &state.git_runtime_store)?;
            let is_stale = state.git_runtime_store.is_stale(&cwd);
            Ok::<_, CheckoutOpError>((snapshot, meta, is_stale))
        })
        .await;
        match res {
            Ok(Ok((snapshot, meta, is_stale))) => {
                let mut payload = serde_json::to_value(&snapshot).unwrap_or_else(|_| json!({}));
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                    obj.insert("refreshed".to_owned(), json!(meta.refreshed));
                    obj.insert(
                        "meta".to_owned(),
                        json!({
                            "refreshed": meta.refreshed,
                            "updatedAt": meta.updated_at,
                            "revision": meta.revision,
                            "isStale": is_stale,
                        }),
                    );
                    obj.insert(
                        "status".to_owned(),
                        serde_json::to_value(&snapshot).unwrap_or_default(),
                    );
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutRefreshResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout.refresh.request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.refresh.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_commit_request` (with optional `metadataGeneration.commitMessage` synthesis).
struct CommitSyncOutcome {
    sha: Option<String>,
    branch: Option<String>,
    message: String,
    generated_message: bool,
    metadata_instructions: Option<String>,
}

fn commit_changes_sync(
    cwd: &Path,
    add_all: bool,
    raw_message: Option<&str>,
) -> Result<CommitSyncOutcome, CheckoutOpError> {
    if add_all {
        run_git_checked_with_lock_retry(
            ["add", "-A"],
            GitRunOptions {
                cwd: Some(cwd),
                ..Default::default()
            },
        )
        .map_err(CheckoutOpError::from_git)?;
    }

    let explicit_msg = raw_message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let (commit_message, generated_message, metadata_instructions) = match explicit_msg {
        Some(m) => (m, false, None),
        None => {
            let (generated, instructions) = generate_commit_message_for_repo(cwd)?;
            (generated, true, instructions)
        }
    };

    run_git_checked_with_lock_retry(
        ["commit", "-m", &commit_message],
        GitRunOptions {
            cwd: Some(cwd),
            ..Default::default()
        },
    )
    .map_err(CheckoutOpError::from_git)?;

    Ok(CommitSyncOutcome {
        sha: head_commit(cwd).ok().flatten(),
        branch: current_branch(cwd),
        message: commit_message,
        generated_message,
        metadata_instructions,
    })
}

pub fn handle_checkout_commit(
    req: CheckoutCommitRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let add_all = req.add_all.unwrap_or(false);
        let raw_message = req.message;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let outcome = commit_changes_sync(&cwd, add_all, raw_message.as_deref())?;
            let (status, meta) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "commitSha": outcome.sha,
                "branch": outcome.branch,
                "message": outcome.message,
                "generatedMessage": outcome.generated_message,
                "metadataInstructions": outcome.metadata_instructions,
                "status": status,
                "meta": {
                    "refreshed": meta.refreshed,
                    "updatedAt": meta.updated_at,
                    "revision": meta.revision,
                },
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutCommitResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_commit_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_commit_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_merge_request`.
pub fn handle_checkout_merge(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let target_raw = req
                .extra
                .get("branch")
                .or_else(|| req.extra.get("source"))
                .or_else(|| req.extra.get("target"))
                .or_else(|| req.extra.get("ref"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CheckoutOpError::new("invalid_ref", "branch or source ref is required")
                })?;
            let target = validate_git_ref_arg(target_raw, "merge target")?;
            let no_ff = req
                .extra
                .get("noFf")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let squash = req
                .extra
                .get("squash")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let message = req.extra.get("message").and_then(Value::as_str);

            let mut payload = run_merge_sync(&cwd, &target, no_ff, squash, message)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "status".to_owned(),
                    serde_json::to_value(&status).unwrap_or_default(),
                );
            }
            Ok::<_, CheckoutOpError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutMergeResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_merge_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_merge_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_merge_from_base_request`.
pub fn handle_checkout_merge_from_base(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let explicit_base = req
                .extra
                .get("baseBranch")
                .or_else(|| req.extra.get("baseRef"))
                .or_else(|| req.extra.get("base"))
                .and_then(Value::as_str);
            let base = resolve_default_base_branch(&cwd, explicit_base)?;
            let mut payload = run_merge_sync(&cwd, &base, false, false, None)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("baseBranch".to_owned(), json!(base));
                obj.insert(
                    "status".to_owned(),
                    serde_json::to_value(&status).unwrap_or_default(),
                );
            }
            Ok::<_, CheckoutOpError>(payload)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutMergeFromBaseResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout_merge_from_base_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_merge_from_base_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_pull_request`.
pub fn handle_checkout_pull(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let out = run_git_with_lock_retry(
                ["pull", "--no-edit"],
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let conflicts = list_conflict_files(&cwd);
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if !conflicts.is_empty() {
                return Ok::<_, CheckoutOpError>(json!({
                    "ok": false,
                    "hasConflicts": true,
                    "conflictFiles": conflicts,
                    "code": "merge_conflict",
                    "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                    "status": status,
                }));
            }
            if !out.success() {
                return Err(CheckoutOpError::new(
                    "pull_failed",
                    format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                ));
            }
            Ok(json!({
                "ok": true,
                "hasConflicts": false,
                "conflictFiles": Vec::<String>::new(),
                "output": out.stdout_lossy().trim(),
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPullResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_pull_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_pull_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_push_request`.
pub fn handle_checkout_push(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let out = run_git_with_lock_retry(
                ["push"],
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            if !out.success() {
                let stderr = out.stderr_lossy();
                let code = if stderr.contains("no upstream branch") {
                    "no_upstream"
                } else {
                    "push_failed"
                };
                return Err(CheckoutOpError::new(
                    code,
                    format!("{}{}", out.stdout_lossy(), stderr).trim(),
                ));
            }
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutPushResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "checkout_push_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_push_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.discard_changes.request`.
pub fn handle_checkout_discard_changes(
    req: CheckoutDiscardChangesRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let raw_paths = req.paths;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            if raw_paths.is_empty() {
                return Err(CheckoutOpError::new(
                    "invalid_paths",
                    "at least one path is required to discard changes",
                ));
            }
            let mut validated = Vec::with_capacity(raw_paths.len());
            for raw in &raw_paths {
                validated.push(validate_repo_relative_path(&cwd, raw, &state.file_guard)?);
            }
            let has_head = head_commit(&cwd)
                .map_err(CheckoutOpError::from_git)?
                .is_some();

            let mut discarded = Vec::with_capacity(validated.len());
            for rel in validated {
                let tracked = run_git(
                    ["ls-files", "--error-unmatch", "--", &rel],
                    GitRunOptions {
                        cwd: Some(&cwd),
                        config_overrides: SAFE_INSPECT_CONFIG,
                        ..Default::default()
                    },
                )
                .is_ok_and(|o| o.success());

                if tracked {
                    if has_head {
                        let exists_in_head = run_git(
                            ["cat-file", "-e", &format!("HEAD:{rel}")],
                            GitRunOptions {
                                cwd: Some(&cwd),
                                config_overrides: SAFE_INSPECT_CONFIG,
                                ..Default::default()
                            },
                        )
                        .is_ok_and(|o| o.success());
                        if exists_in_head {
                            run_git_checked_with_lock_retry(
                                [
                                    "restore",
                                    "--staged",
                                    "--worktree",
                                    "--source=HEAD",
                                    "--",
                                    &rel,
                                ],
                                GitRunOptions {
                                    cwd: Some(&cwd),
                                    ..Default::default()
                                },
                            )
                            .map_err(CheckoutOpError::from_git)?;
                        } else {
                            // Newly staged file not present in HEAD: unstage and clean working copy.
                            run_git_checked_with_lock_retry(
                                ["rm", "--cached", "--force", "--", &rel],
                                GitRunOptions {
                                    cwd: Some(&cwd),
                                    ..Default::default()
                                },
                            )
                            .map_err(CheckoutOpError::from_git)?;
                            let _ = run_git_with_lock_retry(
                                ["clean", "-fd", "--", &rel],
                                GitRunOptions {
                                    cwd: Some(&cwd),
                                    ..Default::default()
                                },
                            );
                        }
                    } else {
                        run_git_checked_with_lock_retry(
                            ["rm", "--cached", "--force", "--", &rel],
                            GitRunOptions {
                                cwd: Some(&cwd),
                                ..Default::default()
                            },
                        )
                        .map_err(CheckoutOpError::from_git)?;
                        let _ = run_git_with_lock_retry(
                            ["clean", "-fd", "--", &rel],
                            GitRunOptions {
                                cwd: Some(&cwd),
                                ..Default::default()
                            },
                        );
                    }
                } else {
                    run_git_checked_with_lock_retry(
                        ["clean", "-fd", "--", &rel],
                        GitRunOptions {
                            cwd: Some(&cwd),
                            ..Default::default()
                        },
                    )
                    .map_err(CheckoutOpError::from_git)?;
                }
                discarded.push(rel);
            }

            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "discarded": discarded,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutDiscardChangesResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.discard_changes.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.discard_changes.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout_switch_branch_request`.
pub fn handle_checkout_switch_branch(
    req: CheckoutBranchRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let branch_raw = req.branch;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let branch = branch_raw.trim();
            if !validate_branch_name(&cwd, branch).map_err(CheckoutOpError::from_git)? {
                return Err(CheckoutOpError::new(
                    "invalid_branch",
                    format!("invalid branch name: {branch}"),
                ));
            }
            let created;
            if local_branch_exists(&cwd, branch) {
                run_git_checked_with_lock_retry(
                    ["switch", "--end-of-options", branch],
                    GitRunOptions {
                        cwd: Some(&cwd),
                        ..Default::default()
                    },
                )
                .map_err(CheckoutOpError::from_git)?;
                created = false;
            } else {
                let remote_ref = format!("refs/remotes/origin/{branch}");
                let has_remote = run_git(
                    ["show-ref", "--verify", "--quiet", &remote_ref],
                    GitRunOptions {
                        cwd: Some(&cwd),
                        config_overrides: SAFE_INSPECT_CONFIG,
                        ..Default::default()
                    },
                )
                .is_ok_and(|o| o.success());
                if has_remote {
                    run_git_checked_with_lock_retry(
                        [
                            "switch",
                            "-c",
                            branch,
                            "--track",
                            &format!("origin/{branch}"),
                        ],
                        GitRunOptions {
                            cwd: Some(&cwd),
                            ..Default::default()
                        },
                    )
                    .map_err(CheckoutOpError::from_git)?;
                    created = false;
                } else {
                    run_git_checked_with_lock_retry(
                        ["switch", "-c", branch],
                        GitRunOptions {
                            cwd: Some(&cwd),
                            ..Default::default()
                        },
                    )
                    .map_err(CheckoutOpError::from_git)?;
                    created = true;
                }
            }
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "branch": branch,
                "created": created,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutSwitchBranchResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout_switch_branch_request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout_switch_branch_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.rename_branch.request`.
pub fn handle_checkout_rename_branch(
    req: CheckoutBranchRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let new_branch_raw = req.branch;
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let new_branch = new_branch_raw.trim();
            if !validate_branch_name(&cwd, new_branch).map_err(CheckoutOpError::from_git)? {
                return Err(CheckoutOpError::new(
                    "invalid_branch",
                    format!("invalid branch name: {new_branch}"),
                ));
            }
            let previous_branch = current_branch(&cwd);
            run_git_checked_with_lock_retry(
                ["branch", "-m", new_branch],
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "previousBranch": previous_branch,
                "branch": new_branch,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutRenameBranchResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.rename_branch.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.rename_branch.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `stash_save_request`.
pub fn handle_stash_save(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let message = req
                .extra
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let include_untracked = req
                .extra
                .get("includeUntracked")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let mut args = vec!["stash".to_owned(), "push".to_owned()];
            if include_untracked {
                args.push("-u".to_owned());
            }
            if let Some(ref msg) = message {
                args.push("-m".to_owned());
                args.push(msg.clone());
            }
            let out = run_git_checked_with_lock_retry(
                &args,
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let output = out.stdout_lossy();
            let saved = !output.contains("No local changes to save");
            let stashes = list_stashes_sync(&cwd)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "ok": true,
                "saved": saved,
                "message": message,
                "output": output.trim(),
                "stashes": stashes,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::StashSaveResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "stash_save_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("stash_save_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `stash_pop_request`.
pub fn handle_stash_pop(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_for_lock = req
            .extra
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let _repo_guard = lock_repo_mutation(&cwd_for_lock, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let selector = if let Some(r) = req.extra.get("ref").and_then(Value::as_str) {
                Some(validate_stash_selector(r)?)
            } else {
                req.extra
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|idx| format!("stash@{{{idx}}}"))
            };

            let mut args = vec!["stash".to_owned(), "pop".to_owned()];
            if let Some(ref sel) = selector {
                args.push(sel.clone());
            }
            let out = run_git_with_lock_retry(
                &args,
                GitRunOptions {
                    cwd: Some(&cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
            let conflicts = list_conflict_files(&cwd);
            let stashes = list_stashes_sync(&cwd)?;
            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            if !conflicts.is_empty() {
                return Ok::<_, CheckoutOpError>(json!({
                    "ok": false,
                    "hasConflicts": true,
                    "conflictFiles": conflicts,
                    "code": "merge_conflict",
                    "output": format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                    "stashes": stashes,
                    "status": status,
                }));
            }
            if !out.success() {
                return Err(CheckoutOpError::new(
                    "stash_pop_failed",
                    format!("{}{}", out.stdout_lossy(), out.stderr_lossy()).trim(),
                ));
            }
            Ok(json!({
                "ok": true,
                "hasConflicts": false,
                "conflictFiles": Vec::<String>::new(),
                "output": out.stdout_lossy().trim(),
                "stashes": stashes,
                "status": status,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::StashPopResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "stash_pop_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("stash_pop_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `stash_list_request`.
pub fn handle_stash_list(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let stashes = list_stashes_sync(&cwd)?;
            Ok::<_, CheckoutOpError>(json!({
                "stashes": stashes,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::StashListResponse { payload },
                );
            }
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id, "stash_list_request", err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("stash_list_request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.commits.list.request`.
pub fn handle_checkout_commits_list(
    req: CheckoutCwdRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let cwd_raw = req.cwd;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            let commits = list_commits(&cwd, DEFAULT_COMMITS_LIST_LIMIT)?;
            Ok::<_, CheckoutOpError>(json!({
                "commits": commits,
            }))
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutCommitsListResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.commits.list.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.commits.list.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

/// Handles `checkout.commits.file_diff.request`.
pub fn handle_checkout_commit_file_diff(
    req: GenericCheckoutRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let req_id = req.request_id;
        let res = tokio::task::spawn_blocking(move || {
            let cwd_raw = req
                .extra
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_directory", "cwd is required"))?;
            let cwd = validate_checkout_cwd(cwd_raw, &state.file_guard)?;
            let sha = req
                .extra
                .get("sha")
                .or_else(|| req.extra.get("commit"))
                .or_else(|| req.extra.get("commitSha"))
                .and_then(Value::as_str)
                .ok_or_else(|| CheckoutOpError::new("invalid_ref", "sha is required"))?;
            let path = req
                .extra
                .get("path")
                .or_else(|| req.extra.get("filePath"))
                .and_then(Value::as_str);
            let max_bytes = req
                .extra
                .get("maxBytes")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(DEFAULT_COMMIT_FILE_DIFF_MAX_BYTES);
            get_commit_file_diff(&cwd, sha, path, max_bytes, &state.file_guard)
        })
        .await;
        match res {
            Ok(Ok(mut payload)) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("requestId".to_owned(), json!(req_id));
                }
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutCommitFileDiffResponse { payload },
                );
            }
            Ok(Err(err)) => {
                spawn_checkout_error(&sender, &req_id, "checkout.commits.file_diff.request", err)
            }
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.commits.file_diff.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

fn stage_or_unstage_paths_sync(
    cwd: &Path,
    is_stage: bool,
    validated: &[String],
) -> Result<(), CheckoutOpError> {
    if is_stage {
        let mut args = vec!["add".to_owned(), "--".to_owned()];
        args.extend(validated.iter().cloned());
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_git_checked_with_lock_retry(
            arg_refs,
            GitRunOptions {
                cwd: Some(cwd),
                ..Default::default()
            },
        )
        .map_err(CheckoutOpError::from_git)?;
    } else {
        let has_head = head_commit(cwd)
            .map_err(CheckoutOpError::from_git)?
            .is_some();
        if has_head {
            let mut args = vec!["reset".to_owned(), "HEAD".to_owned(), "--".to_owned()];
            args.extend(validated.iter().cloned());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_git_checked_with_lock_retry(
                arg_refs,
                GitRunOptions {
                    cwd: Some(cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
        } else {
            let mut args = vec![
                "rm".to_owned(),
                "--cached".to_owned(),
                "--force".to_owned(),
                "--".to_owned(),
            ];
            args.extend(validated.iter().cloned());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            run_git_checked_with_lock_retry(
                arg_refs,
                GitRunOptions {
                    cwd: Some(cwd),
                    ..Default::default()
                },
            )
            .map_err(CheckoutOpError::from_git)?;
        }
    }
    Ok(())
}

/// Handles Lyrel extension Checkout RPCs (`lyrel.checkout.stage.request` and
/// `lyrel.checkout.unstage.request`) without modifying the Paseo baseline
/// `CheckoutForgeInbound` enum.
pub fn try_handle_lyrel_checkout_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    let (is_stage, response_tag) = match tag {
        "lyrel.checkout.stage.request" => (true, "lyrel.checkout.stage.response"),
        "lyrel.checkout.unstage.request" => (false, "lyrel.checkout.unstage.response"),
        _ => return false,
    };

    let req_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    if !authz.allows_permission_for(DaemonPermission::WorkspaceWrite, &ResourceTarget::Global) {
        send_rpc_error_pub(
            sender,
            &req_id,
            Some(tag),
            "permission_denied",
            "Missing workspace write permission",
        );
        return true;
    }

    let cwd_raw = raw_json
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let raw_paths: Vec<String> = raw_json
        .get("paths")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let state = Arc::clone(state);
    let sender = sender.clone();
    let req_tag = tag.to_owned();
    let req_id_err = req_id.clone();
    tokio::spawn(async move {
        let _repo_guard = lock_repo_mutation(&cwd_raw, &state.file_guard).await;
        let res = tokio::task::spawn_blocking(move || {
            let cwd = validate_checkout_cwd(&cwd_raw, &state.file_guard)?;
            if raw_paths.is_empty() {
                return Err(CheckoutOpError::new(
                    "invalid_paths",
                    if is_stage {
                        "at least one path is required to stage"
                    } else {
                        "at least one path is required to unstage"
                    },
                ));
            }
            let mut validated = Vec::with_capacity(raw_paths.len());
            for raw in &raw_paths {
                validated.push(validate_repo_relative_path(&cwd, raw, &state.file_guard)?);
            }

            stage_or_unstage_paths_sync(&cwd, is_stage, &validated)?;

            let (status, _) = refresh_and_broadcast_checkout_status(&state, &cwd)?;
            let key = if is_stage { "staged" } else { "unstaged" };
            Ok::<_, CheckoutOpError>(json!({
                "requestId": req_id,
                "ok": true,
                key: validated,
                "status": status,
            }))
        })
        .await;

        match res {
            Ok(Ok(payload)) => send_session_json_pub(
                &sender,
                &json!({
                    "type": response_tag,
                    "payload": payload,
                }),
            ),
            Ok(Err(err)) => spawn_checkout_error(&sender, &req_id_err, &req_tag, err),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id_err,
                Some(&req_tag),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook};
    use crate::database::DaemonDatabase;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use crate::workspaces::{WorkspaceKind, WorkspaceRecord};
    use std::fs;
    use tempfile::TempDir;

    fn init_repo(dir: &Path) {
        run_git_checked(["init", "-b", "main"], GitRunOptions { cwd: Some(dir), ..Default::default() })
            .expect("git init");
        run_git_checked(["config", "user.name", "Test"], GitRunOptions { cwd: Some(dir), ..Default::default() })
            .expect("user.name");
        run_git_checked(["config", "user.email", "t@local"], GitRunOptions { cwd: Some(dir), ..Default::default() })
            .expect("user.email");
        fs::write(dir.join("README.md"), "# repo\n").expect("write readme");
        run_git_checked(["add", "."], GitRunOptions { cwd: Some(dir), ..Default::default() })
            .expect("add");
        run_git_checked(["commit", "-m", "init"], GitRunOptions { cwd: Some(dir), ..Default::default() })
            .expect("commit");
    }

    #[test]
    fn repo_relative_path_normalizes_windows_separators_and_blocks_traversal() {
        let tmp = TempDir::new().expect("tempdir");
        let guard = DaemonStateGuard::new(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).expect("mkdir repo");

        assert_eq!(
            validate_repo_relative_path(&repo, r"src\git\policy.ts", &guard).expect("valid win rel"),
            "src/git/policy.ts"
        );
        assert_eq!(
            validate_repo_relative_path(&repo, r".\src\app.tsx", &guard).expect("valid dot win rel"),
            "src/app.tsx"
        );
        assert_eq!(
            validate_repo_relative_path(&repo, "../secret", &guard)
                .expect_err("traversal rejected")
                .code,
            CODE_PATH_FORBIDDEN
        );
        assert_eq!(
            validate_repo_relative_path(&repo, r"C:\Windows\System32", &guard)
                .expect_err("drive path rejected")
                .code,
            CODE_PATH_FORBIDDEN
        );
        assert_eq!(
            validate_repo_relative_path(&repo, r"\\?\C:\repo\a.txt", &guard)
                .expect_err("unc verbatim path rejected")
                .code,
            CODE_PATH_FORBIDDEN
        );
    }

    #[test]
    fn parse_status_porcelain_z_normalizes_backslashes() {
        let raw = b" M src\\editor\\BranchSwitcher.tsx\0?? docs\\notes.md\0";
        let parsed = parse_status_porcelain_z(raw);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].path, "src/editor/BranchSwitcher.tsx");
        assert!(parsed[0].unstaged);
        assert_eq!(parsed[1].path, "docs/notes.md");
        assert!(parsed[1].untracked);
    }

    #[tokio::test]
    async fn refresh_and_broadcast_checkout_status_emits_update_for_workspace() {
        let home = TempDir::new().expect("home");
        let repo = TempDir::new().expect("repo");
        init_repo(repo.path());

        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).expect("db"));
        let keypair = DaemonKeyPair::load_or_generate(home.path()).expect("keypair");
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_checkout_test".to_owned(),
            keypair,
            Arc::new(PasswordAttemptLimiter::new(PasswordAttemptLimiterConfig::default())),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize_with_providers(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
                Vec::new(),
            )
            .expect("init state"),
        );

        let now = "2026-12-31T00:00:00.000Z".to_owned();
        state
            .workspaces
            .insert_record(WorkspaceRecord {
                workspace_id: "ws_checkout_broadcast".to_owned(),
                project_id: None,
                kind: WorkspaceKind::LocalCheckout,
                backing: "external_directory".to_owned(),
                cwd: repo.path().to_string_lossy().into_owned(),
                display_name: "repo".to_owned(),
                title: None,
                labels: None,
                pinned: false,
                unread: false,
                background: false,
                internal: false,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
                last_user_message_at: None,
                repo_root: Some(repo.path().to_string_lossy().into_owned()),
                branch: Some("main".to_owned()),
                base_ref: None,
                directory_left_behind: None,
                worktree_manager_plugin_id: None,
                recovery: None,
            })
            .expect("insert ws");

        let mut rx = state.subscribe_checkout_status();
        fs::write(repo.path().join("README.md"), "changed\n").expect("dirty readme");

        let (snap, _meta) =
            refresh_and_broadcast_checkout_status(&state, repo.path()).expect("broadcast");
        assert!(snap.is_dirty);

        let evt = rx.try_recv().expect("checkout_status_update received");
        assert_eq!(evt["workspaceId"], "ws_checkout_broadcast");
        assert_eq!(evt["isDirty"], true);
        assert_eq!(evt["unstagedCount"], 1);
        assert!(evt["revision"].as_u64().unwrap_or(0) >= 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transient_index_lock_retry_recovers_once_lock_clears() {
        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        fs::write(repo.path().join("README.md"), "retry-content\n").expect("modify file");

        let lock_path = repo.path().join(".git").join("index.lock");
        fs::write(&lock_path, "locked").expect("create synthetic index.lock");

        let lock_path_bg = lock_path.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(160));
            let _ = fs::remove_file(lock_path_bg);
        });

        let repo_path = repo.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            stage_or_unstage_paths_sync(&repo_path, true, &["README.md".to_owned()])
        })
        .await
        .expect("join")
        .expect("stage should retry past transient index.lock and succeed");

        let outcome = commit_changes_sync(repo.path(), false, Some("commit after lock clears"))
            .expect("commit after stage");
        assert!(outcome.sha.is_some());
        assert_eq!(outcome.message, "commit after lock clears");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_stage_and_commit_are_serialized_without_index_lock_error() {
        let home = tempfile::tempdir().expect("home");
        let repo = tempfile::tempdir().expect("tempdir");
        init_repo(repo.path());
        fs::write(repo.path().join("a.txt"), "alpha\n").expect("write a");
        fs::write(repo.path().join("b.txt"), "beta\n").expect("write b");

        let guard = Arc::new(DaemonStateGuard::new(home.path().to_path_buf()));
        let cwd_raw = repo.path().to_string_lossy().into_owned();

        let mut tasks = Vec::new();
        for (idx, file) in ["a.txt", "b.txt"].into_iter().enumerate() {
            let guard_ref = Arc::clone(&guard);
            let cwd_task = cwd_raw.clone();
            let repo_path = repo.path().to_path_buf();
            let file_name = file.to_owned();
            tasks.push(tokio::spawn(async move {
                let _lock = lock_repo_mutation(&cwd_task, &guard_ref)
                    .await
                    .expect("repo lock");
                tokio::task::spawn_blocking(move || {
                    stage_or_unstage_paths_sync(&repo_path, true, std::slice::from_ref(&file_name))?;
                    commit_changes_sync(
                        &repo_path,
                        false,
                        Some(&format!("concurrent commit {idx}: {file_name}")),
                    )
                })
                .await
                .expect("join")
            }));
        }

        for task in tasks {
            let outcome = task
                .await
                .expect("join task")
                .expect("serialized stage+commit must not fail with index.lock");
            assert!(outcome.sha.is_some());
        }

        let log_out = run_git_checked(
            ["rev-list", "--count", "HEAD"],
            GitRunOptions {
                cwd: Some(repo.path()),
                config_overrides: SAFE_INSPECT_CONFIG,
                ..Default::default()
            },
        )
        .expect("rev-list");
        assert_eq!(log_out.stdout_lossy().trim(), "3");
    }
}
