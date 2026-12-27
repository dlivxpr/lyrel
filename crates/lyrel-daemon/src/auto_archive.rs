//! `auto-archive-on-merge` coordinator enforcing all five safety gates simultaneously before
//! auto-archiving a Lyrel-managed **Worktree** via Slice 2's safe archive and
//! `refs/lyrel/kept-commits/` preservation pipeline.
//!
//! All five gates must pass simultaneously:
//! 1. Observed `open -> merged` transition AND no `forge.error`;
//! 2. `snapshot.git.headSha == pullRequest.headSha` (exact commit SHA match);
//! 3. `!isDirty && aheadOfOrigin == 0 && behindOfOrigin == 0` (with `None`/null treated as 0);
//! 4. Target directory validated as a Lyrel-managed **Worktree** (`allowed`, unshared);
//! 5. Workspace has NOT previously been auto-archived for this **Change request** URL.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};
use crate::workspaces::WorkspaceRegistry;
use crate::worktrees::{
    ArchiveWorkspaceOutcome, WorkspaceBacking, WorktreeError, archive_workspace_safe,
    classify_workspace_backing,
};

/// Persisted history file tracking `(workspace_id, normalized_cr_url)` pairs already auto-archived.
const AUTO_ARCHIVE_HISTORY_REL: &str = "forge/auto-archive-history.json";

/// Maximum persisted auto-archive deduplication entries to bound file growth.
const MAX_HISTORY_ENTRIES: usize = 10_000;

/// Specific safety gate that blocked an `auto-archive-on-merge` attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoArchiveGateFailure {
    /// Gate 1 failed: no observed `open -> merged` transition, or `forge.error` was present.
    NotOpenToMergedOrForgeError,
    /// Gate 2 failed: `snapshot.git.headSha` did not exactly match `pullRequest.headSha`.
    HeadShaMismatch,
    /// Gate 3 failed: worktree is dirty or out of sync with origin (`ahead != 0` or `behind != 0`).
    DirtyOrUnsynced,
    /// Gate 4 failed: target is not an unshared Lyrel-managed **Worktree**.
    NotManagedWorktree,
    /// Gate 5 failed: this workspace was already auto-archived for this **Change request** URL.
    AlreadyAutoArchivedForPr,
}

impl AutoArchiveGateFailure {
    /// Stable programmatic gate identifier.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::NotOpenToMergedOrForgeError => "gate1_open_to_merged_or_error",
            Self::HeadShaMismatch => "gate2_head_sha_mismatch",
            Self::DirtyOrUnsynced => "gate3_dirty_or_unsynced",
            Self::NotManagedWorktree => "gate4_not_managed_worktree",
            Self::AlreadyAutoArchivedForPr => "gate5_already_auto_archived",
        }
    }
}

/// Inputs evaluated by the five `auto-archive-on-merge` safety gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoArchiveInput {
    /// Target workspace identifier.
    pub workspace_id: String,
    /// Previously observed **Change request** state (must be `"open"`).
    pub previous_pr_state: Option<String>,
    /// Newly observed **Change request** state (must be `"merged"`).
    pub current_pr_state: Option<String>,
    /// Canonical **Change request** URL used for Gate 5 deduplication.
    pub pr_url: Option<String>,
    /// Head commit SHA reported by the **Change request**.
    pub pr_head_sha: Option<String>,
    /// Optional `forge.error` reported during the refresh (any non-empty error blocks Gate 1).
    pub forge_error: Option<String>,
    /// Head commit SHA observed in the local Git snapshot.
    pub git_head_sha: Option<String>,
    /// Whether the local Git working tree has staged, unstaged, untracked, or conflicted changes.
    pub is_dirty: bool,
    /// Commits ahead of origin (`None` treated as `0`).
    pub ahead_of_origin: Option<u64>,
    /// Commits behind origin (`None` treated as `0`).
    pub behind_of_origin: Option<u64>,
}

/// Outcome of evaluating (and optionally executing) `auto-archive-on-merge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoArchiveDecision {
    /// `true` if all five gates passed and the workspace was archived.
    pub archived: bool,
    /// Evaluated workspace identifier.
    pub workspace_id: String,
    /// Normalized **Change request** URL, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    /// List of safety gates that blocked archiving (empty when `archived == true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<AutoArchiveGateFailure>,
    /// Whether the managed worktree directory was removed from disk.
    pub directory_removed: bool,
    /// Whether the managed worktree directory was left behind on disk.
    pub directory_left_behind: bool,
    /// Kept-commit ref written by Slice 2 safe archive (`refs/lyrel/kept-commits/<sha>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_ref: Option<String>,
    /// Optional archive outcome when `archived == true`.
    #[serde(skip)]
    pub outcome: Option<ArchiveWorkspaceOutcome>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryFile {
    /// FIFO-ordered list of `"<workspace_id>\n<normalized_pr_url>"` deduplication keys.
    entries: Vec<String>,
}

struct HistoryState {
    order: VecDeque<String>,
    index: BTreeSet<String>,
    uncertain: bool,
    in_flight: BTreeSet<String>,
}

impl HistoryState {
    fn insert_fifo(&mut self, key: String, max_entries: usize) {
        if self.index.insert(key.clone()) {
            self.order.push_back(key);
        }
        while self.order.len() > max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.index.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

struct InFlightGuard<'a> {
    history: &'a Mutex<HistoryState>,
    workspace_id: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.history.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight.remove(&self.workspace_id);
    }
}

/// Thread-safe coordinator enforcing all five `auto-archive-on-merge` safety gates.
pub struct AutoArchiveCoordinator {
    lyrel_home: PathBuf,
    history_path: PathBuf,
    history: Mutex<HistoryState>,
}

impl AutoArchiveCoordinator {
    /// Creates a new [`AutoArchiveCoordinator`] backed by `$LYREL_HOME/forge/auto-archive-history.json`.
    pub fn new(lyrel_home: PathBuf) -> Self {
        let history_path = lyrel_home.join(AUTO_ARCHIVE_HISTORY_REL);
        let loaded = load_history(&history_path);
        Self {
            lyrel_home,
            history_path,
            history: Mutex::new(loaded),
        }
    }

    /// Evaluates all five gates without mutating disk or workspace state.
    pub fn evaluate_gates(
        &self,
        workspaces: &WorkspaceRegistry,
        input: &AutoArchiveInput,
    ) -> Vec<AutoArchiveGateFailure> {
        let mut failures = Vec::new();

        // Gate 1: Observed `open -> merged` transition AND no `forge.error`.
        let prev_open = input
            .previous_pr_state
            .as_deref()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("open"));
        let curr_merged = input
            .current_pr_state
            .as_deref()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("merged"));
        let has_forge_error = input
            .forge_error
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !(prev_open && curr_merged && !has_forge_error) {
            failures.push(AutoArchiveGateFailure::NotOpenToMergedOrForgeError);
        }

        // Gate 2: `snapshot.git.headSha == pullRequest.headSha` (exact match).
        if !shas_match(input.git_head_sha.as_deref(), input.pr_head_sha.as_deref()) {
            failures.push(AutoArchiveGateFailure::HeadShaMismatch);
        }

        // Gate 3: `!isDirty && aheadOfOrigin == 0 && behindOfOrigin == 0` (None treated as 0).
        let ahead = input.ahead_of_origin.unwrap_or(0);
        let behind = input.behind_of_origin.unwrap_or(0);
        if input.is_dirty || ahead != 0 || behind != 0 {
            failures.push(AutoArchiveGateFailure::DirtyOrUnsynced);
        }

        // Gate 4: Target directory validated as an unshared Lyrel-managed Worktree (`allowed`).
        let managed_allowed = match workspaces.get(&input.workspace_id) {
            Ok(Some(rec)) if rec.archived_at.is_none() => {
                let is_managed_worktree = matches!(
                    classify_workspace_backing(&self.lyrel_home, &rec),
                    WorkspaceBacking::WorktreeBacking {
                        owned_marker: Some(_),
                        ..
                    }
                );
                let unshared = workspaces
                    .active_workspaces_sharing_cwd(Path::new(&rec.cwd), &rec.workspace_id)
                    .is_ok_and(|siblings| siblings.is_empty());
                is_managed_worktree && unshared
            }
            _ => false,
        };
        if !managed_allowed {
            failures.push(AutoArchiveGateFailure::NotManagedWorktree);
        }

        // Gate 5: Workspace has NOT previously been auto-archived for this Change request URL.
        // Fail closed when persisted history is corrupt/unreadable (`history_uncertain`).
        if let Some(norm_url) = normalize_pr_url(input.pr_url.as_deref()) {
            let key = history_key(&input.workspace_id, &norm_url);
            let guard = self.history.lock().unwrap_or_else(|e| e.into_inner());
            if guard.uncertain || guard.index.contains(&key) {
                failures.push(AutoArchiveGateFailure::AlreadyAutoArchivedForPr);
            }
        } else {
            // Without a canonical Change request URL we cannot guarantee deduplication.
            failures.push(AutoArchiveGateFailure::AlreadyAutoArchivedForPr);
        }

        failures
    }

    /// Evaluates all five gates and, if every single gate passes, archives the workspace via
    /// [`archive_workspace_safe`] (non-force) with `refs/lyrel/kept-commits/` preservation.
    pub fn evaluate_and_archive(
        &self,
        workspaces: &WorkspaceRegistry,
        input: &AutoArchiveInput,
    ) -> Result<AutoArchiveDecision, WorktreeError> {
        let norm_url = normalize_pr_url(input.pr_url.as_deref());

        // Acquire per-workspace in-flight guard to eliminate TOCTOU races between Gate 5 check
        // and persisting the deduplication entry after archiving.
        let _in_flight_guard = {
            let mut guard = self.history.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.in_flight.insert(input.workspace_id.clone()) {
                return Ok(AutoArchiveDecision {
                    archived: false,
                    workspace_id: input.workspace_id.clone(),
                    pr_url: norm_url,
                    blocked_by: vec![AutoArchiveGateFailure::AlreadyAutoArchivedForPr],
                    directory_removed: false,
                    directory_left_behind: false,
                    kept_ref: None,
                    outcome: None,
                });
            }
            InFlightGuard {
                history: &self.history,
                workspace_id: input.workspace_id.clone(),
            }
        };

        let failures = self.evaluate_gates(workspaces, input);
        if !failures.is_empty() {
            return Ok(AutoArchiveDecision {
                archived: false,
                workspace_id: input.workspace_id.clone(),
                pr_url: norm_url,
                blocked_by: failures,
                directory_removed: false,
                directory_left_behind: false,
                kept_ref: None,
                outcome: None,
            });
        }

        let Some(url_key) = norm_url.clone() else {
            return Ok(AutoArchiveDecision {
                archived: false,
                workspace_id: input.workspace_id.clone(),
                pr_url: None,
                blocked_by: vec![AutoArchiveGateFailure::AlreadyAutoArchivedForPr],
                directory_removed: false,
                directory_left_behind: false,
                kept_ref: None,
                outcome: None,
            });
        };

        // Delegate to Slice 2 safe archive (force = false) so dirty/nested/kept-commits rules apply.
        let outcome =
            archive_workspace_safe(&self.lyrel_home, workspaces, &input.workspace_id, false)?;

        // Persist Gate 5 deduplication record atomically; keep in-memory entry on failure and
        // surface the storage error honestly.
        if let Err(err) = self.record_archived(&input.workspace_id, &url_key) {
            eprintln!(
                "auto-archive: failed to persist history at {}: {err}",
                self.history_path.display()
            );
            return Err(WorktreeError::Storage(format!(
                "auto-archive history persist failed: {err}"
            )));
        }

        Ok(AutoArchiveDecision {
            archived: true,
            workspace_id: input.workspace_id.clone(),
            pr_url: Some(url_key),
            blocked_by: Vec::new(),
            directory_removed: outcome.directory_removed,
            directory_left_behind: outcome.directory_left_behind,
            kept_ref: outcome.kept_ref.clone(),
            outcome: Some(outcome),
        })
    }

    /// Returns `true` if `workspace_id` has already been auto-archived for `pr_url`.
    pub fn has_auto_archived(&self, workspace_id: &str, pr_url: &str) -> bool {
        let Some(norm_url) = normalize_pr_url(Some(pr_url)) else {
            return false;
        };
        let key = history_key(workspace_id, &norm_url);
        let guard = self.history.lock().unwrap_or_else(|e| e.into_inner());
        guard.index.contains(&key)
    }

    fn record_archived(
        &self,
        workspace_id: &str,
        normalized_pr_url: &str,
    ) -> Result<(), AtomicFsError> {
        let key = history_key(workspace_id, normalized_pr_url);
        let snapshot: Vec<String> = {
            let mut guard = self.history.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert_fifo(key, MAX_HISTORY_ENTRIES);
            guard.order.iter().cloned().collect()
        };
        let payload = HistoryFile { entries: snapshot };
        write_json_atomic(&self.history_path, &payload)
    }
}

fn shas_match(git_sha: Option<&str>, pr_sha: Option<&str>) -> bool {
    let (Some(g), Some(p)) = (git_sha, pr_sha) else {
        return false;
    };
    let g_trim = g.trim();
    let p_trim = p.trim();
    if g_trim.is_empty() || p_trim.is_empty() {
        return false;
    }
    g_trim.len() == p_trim.len()
        && g_trim.bytes().all(|b| b.is_ascii_hexdigit())
        && p_trim.bytes().all(|b| b.is_ascii_hexdigit())
        && g_trim.eq_ignore_ascii_case(p_trim)
}

fn normalize_pr_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn history_key(workspace_id: &str, normalized_pr_url: &str) -> String {
    format!("{workspace_id}\n{normalized_pr_url}")
}

fn load_history(path: &Path) -> HistoryState {
    let bytes = match read_file_with_retry(path) {
        Ok(b) => b,
        Err(AtomicFsError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return HistoryState {
                order: VecDeque::new(),
                index: BTreeSet::new(),
                uncertain: false,
                in_flight: BTreeSet::new(),
            };
        }
        Err(err) => {
            eprintln!(
                "auto-archive: failed to read history at {}: {err}; failing closed",
                path.display()
            );
            return HistoryState {
                order: VecDeque::new(),
                index: BTreeSet::new(),
                uncertain: true,
                in_flight: BTreeSet::new(),
            };
        }
    };
    let Ok(parsed) = serde_json::from_slice::<HistoryFile>(&bytes) else {
        eprintln!(
            "auto-archive: corrupt history JSON at {}; failing closed",
            path.display()
        );
        return HistoryState {
            order: VecDeque::new(),
            index: BTreeSet::new(),
            uncertain: true,
            in_flight: BTreeSet::new(),
        };
    };
    let mut state = HistoryState {
        order: VecDeque::new(),
        index: BTreeSet::new(),
        uncertain: false,
        in_flight: BTreeSet::new(),
    };
    for entry in parsed.entries {
        state.insert_fifo(entry, MAX_HISTORY_ENTRIES);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_eviction_removes_oldest_entry_not_lexicographically_smallest() {
        let mut state = HistoryState {
            order: VecDeque::new(),
            index: BTreeSet::new(),
            uncertain: false,
            in_flight: BTreeSet::new(),
        };
        // Insert "zzz" first (lexicographically largest, chronologically oldest), then "aaa", "mmm".
        state.insert_fifo("zzz\nhttps://example.com/1".to_owned(), 3);
        state.insert_fifo("aaa\nhttps://example.com/2".to_owned(), 3);
        state.insert_fifo("mmm\nhttps://example.com/3".to_owned(), 3);
        // Inserting a 4th item must evict "zzz" (oldest), keeping "aaa", "mmm", "bbb".
        state.insert_fifo("bbb\nhttps://example.com/4".to_owned(), 3);

        assert_eq!(state.order.len(), 3);
        assert_eq!(state.index.len(), 3);
        assert!(!state.index.contains("zzz\nhttps://example.com/1"));
        assert!(state.index.contains("aaa\nhttps://example.com/2"));
        assert!(state.index.contains("mmm\nhttps://example.com/3"));
        assert!(state.index.contains("bbb\nhttps://example.com/4"));
        assert_eq!(
            state.order.front().map(String::as_str),
            Some("aaa\nhttps://example.com/2")
        );
        // Re-inserting an existing key must not duplicate it in `order` or evict anything.
        state.insert_fifo("aaa\nhttps://example.com/2".to_owned(), 3);
        assert_eq!(state.order.len(), 3);
        assert!(state.index.contains("bbb\nhttps://example.com/4"));
    }

    #[test]
    fn load_history_fails_closed_on_corrupt_json_and_open_on_missing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let missing = tmp.path().join("missing.json");
        let missing_state = load_history(&missing);
        assert!(!missing_state.uncertain);
        assert!(missing_state.order.is_empty());

        let corrupt = tmp.path().join("corrupt.json");
        std::fs::write(&corrupt, b"{not valid json").unwrap();
        let corrupt_state = load_history(&corrupt);
        assert!(corrupt_state.uncertain);
    }
}
