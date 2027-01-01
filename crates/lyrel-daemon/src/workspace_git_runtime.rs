//! In-memory Git and **Forge** runtime snapshot cache keyed by `resolvedCwd`.
//!
//! Enables reconnecting clients to render the last known repository snapshot immediately while a
//! background refresh runs. Enforces two strict invariants:
//! 1. `staleCwds` is cleared **only** when `meta.refreshed == true` (and the read was not
//!    superseded by a concurrent invalidation). Forge-only updates never clear `staleCwds`.
//! 2. Cached entries (and their stale markers) are evicted **only** when the last active
//!    **Workspace** referencing that `resolvedCwd` is removed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::file_guard::resolve_best_effort;
use crate::git_cli::normalize_path_key;

/// Metadata accompanying a cached directory-level Git/**Forge** snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMeta {
    /// `true` only when a fresh Git status read completed and may clear `staleCwds`.
    pub refreshed: bool,
    /// ISO-8601 timestamp of the most recent update.
    pub updated_at: String,
    /// Monotonically increasing revision counter for this `resolvedCwd`.
    pub revision: u64,
}

/// Cached Git and **Forge** snapshot for one `resolvedCwd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGitSnapshot {
    /// Canonical resolved working directory path.
    pub resolved_cwd: String,
    /// Latest Git snapshot payload, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<Value>,
    /// Latest **Forge** snapshot payload, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<Value>,
    /// Snapshot freshness metadata.
    pub meta: RuntimeMeta,
}

struct RuntimeEntry {
    resolved_cwd: String,
    active_workspaces: BTreeSet<String>,
    snapshot: Option<WorkspaceGitSnapshot>,
    revision: u64,
    stale_epoch: u64,
}

#[derive(Default)]
struct StoreInner {
    entries: BTreeMap<String, RuntimeEntry>,
    stale_cwds: BTreeSet<String>,
    workspace_to_cwd_key: BTreeMap<String, String>,
}

/// Thread-safe in-memory snapshot store keyed by `resolvedCwd`.
#[derive(Default)]
pub struct WorkspaceGitRuntimeStore {
    inner: Mutex<StoreInner>,
}

impl WorkspaceGitRuntimeStore {
    /// Creates an empty [`WorkspaceGitRuntimeStore`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Associates an active **Workspace** with `cwd`, returning the normalized `resolvedCwd` key.
    ///
    /// If `workspace_id` was previously associated with a different `cwd`, it is detached from the
    /// old directory (evicting the old entry only if it had no remaining active workspaces).
    pub fn register_workspace(&self, workspace_id: &str, cwd: &Path) -> String {
        let resolved = resolve_best_effort(cwd);
        let key = normalize_path_key(&resolved);
        let resolved_str = resolved.to_string_lossy().into_owned();

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev_key) = guard.workspace_to_cwd_key.get(workspace_id).cloned()
            && prev_key != key
        {
            detach_workspace_from_key(&mut guard, workspace_id, &prev_key);
        }

        let entry = guard
            .entries
            .entry(key.clone())
            .or_insert_with(|| RuntimeEntry {
                resolved_cwd: resolved_str,
                active_workspaces: BTreeSet::new(),
                snapshot: None,
                revision: 0,
                stale_epoch: 0,
            });
        entry.active_workspaces.insert(workspace_id.to_owned());
        guard
            .workspace_to_cwd_key
            .insert(workspace_id.to_owned(), key.clone());
        key
    }

    /// Removes `workspace_id` from `cwd`'s active reference set.
    ///
    /// Evicts the cached snapshot and stale marker **only** when this was the last active
    /// **Workspace** pointing to `cwd`. Returns `true` if the directory entry was evicted.
    pub fn unregister_workspace(&self, workspace_id: &str, cwd: &Path) -> bool {
        let key = normalize_path_key(cwd);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let evicted = detach_workspace_from_key(&mut guard, workspace_id, &key);
        if guard
            .workspace_to_cwd_key
            .get(workspace_id)
            .is_some_and(|k| k == &key)
        {
            guard.workspace_to_cwd_key.remove(workspace_id);
        }
        evicted
    }

    /// Removes `workspace_id` using the reverse index. Returns `true` if its directory was evicted.
    pub fn unregister_workspace_by_id(&self, workspace_id: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(key) = guard.workspace_to_cwd_key.remove(workspace_id) else {
            return false;
        };
        detach_workspace_from_key(&mut guard, workspace_id, &key)
    }

    /// Returns the current cached snapshot for `cwd`, if any.
    pub fn get(&self, cwd: &Path) -> Option<WorkspaceGitSnapshot> {
        let key = normalize_path_key(cwd);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.get(&key).and_then(|e| e.snapshot.clone())
    }

    /// Returns the current invalidation epoch for `cwd` (0 if untracked).
    pub fn stale_epoch(&self, cwd: &Path) -> u64 {
        let key = normalize_path_key(cwd);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.get(&key).map_or(0, |e| e.stale_epoch)
    }

    /// Returns `true` if `cwd` is currently marked stale.
    pub fn is_stale(&self, cwd: &Path) -> bool {
        let key = normalize_path_key(cwd);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.stale_cwds.contains(&key)
    }

    /// Returns the sorted list of currently stale normalized `resolvedCwd` keys.
    pub fn stale_cwds(&self) -> Vec<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.stale_cwds.iter().cloned().collect()
    }

    /// Marks `cwd` stale and increments its invalidation epoch (if tracked by an active workspace).
    /// Returns `true` if an active entry existed and was marked stale.
    pub fn mark_stale(&self, cwd: &Path) -> bool {
        let key = normalize_path_key(cwd);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&key) else {
            return false;
        };
        entry.stale_epoch = entry.stale_epoch.saturating_add(1);
        guard.stale_cwds.insert(key);
        true
    }

    /// Marks every tracked active directory equal to or inside `repo_root` as stale.
    /// Returns the number of marked directories.
    pub fn mark_stale_under_root(&self, repo_root: &Path) -> usize {
        let root_key = normalize_path_key(repo_root);
        let prefix = if root_key.ends_with('/') {
            root_key.clone()
        } else {
            format!("{root_key}/")
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let matching_keys: Vec<String> = guard
            .entries
            .keys()
            .filter(|k| *k == &root_key || k.starts_with(&prefix))
            .cloned()
            .collect();
        let count = matching_keys.len();
        for key in matching_keys {
            if let Some(entry) = guard.entries.get_mut(&key) {
                entry.stale_epoch = entry.stale_epoch.saturating_add(1);
            }
            guard.stale_cwds.insert(key);
        }
        count
    }

    /// Marks every tracked active directory equal to or inside `repo_root` as stale, bumps its
    /// monotonic revision counter, and returns `(workspace_id, resolved_cwd, revision)` tuples
    /// for pushing `checkout_status_update` notifications.
    pub fn bump_revision_under_root(&self, repo_root: &Path) -> Vec<(String, String, u64)> {
        let root_key = normalize_path_key(repo_root);
        let prefix = if root_key.ends_with('/') {
            root_key.clone()
        } else {
            format!("{root_key}/")
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let matching_keys: Vec<String> = guard
            .entries
            .keys()
            .filter(|k| *k == &root_key || k.starts_with(&prefix))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for key in matching_keys {
            if let Some(entry) = guard.entries.get_mut(&key) {
                entry.stale_epoch = entry.stale_epoch.saturating_add(1);
                entry.revision = entry.revision.saturating_add(1);
                let cwd = entry.resolved_cwd.clone();
                let rev = entry.revision;
                for ws_id in &entry.active_workspaces {
                    out.push((ws_id.clone(), cwd.clone(), rev));
                }
            }
            guard.stale_cwds.insert(key);
        }
        out
    }

    /// Bumps revision for a single `cwd` and returns `(workspace_id, resolved_cwd, revision)`
    /// tuples for all active workspaces at that directory.
    pub fn bump_revision_for_cwd(&self, cwd: &Path) -> Vec<(String, String, u64)> {
        let key = normalize_path_key(cwd);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&key) else {
            return Vec::new();
        };
        entry.revision = entry.revision.saturating_add(1);
        let resolved_cwd = entry.resolved_cwd.clone();
        let rev = entry.revision;
        entry
            .active_workspaces
            .iter()
            .map(|ws_id| (ws_id.clone(), resolved_cwd.clone(), rev))
            .collect()
    }

    /// Returns `(workspace_id, resolved_cwd, revision)` tuples for all active workspaces at `cwd`.
    pub fn workspaces_for_cwd(&self, cwd: &Path) -> Vec<(String, String, u64)> {
        let key = normalize_path_key(cwd);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get(&key) else {
            return Vec::new();
        };
        entry
            .active_workspaces
            .iter()
            .map(|ws_id| (ws_id.clone(), entry.resolved_cwd.clone(), entry.revision))
            .collect()
    }

    /// Stores a Git snapshot for `cwd`, preserving any cached **Forge** payload.
    ///
    /// Clears `staleCwds` **only** when `refreshed == true`.
    pub fn upsert_git_snapshot(
        &self,
        cwd: &Path,
        git: Value,
        refreshed: bool,
    ) -> WorkspaceGitSnapshot {
        self.upsert_git_snapshot_inner(cwd, git, refreshed, None)
    }

    /// Stores a Git snapshot obtained after observing `observed_stale_epoch`.
    ///
    /// Clears `staleCwds` **only** when `refreshed == true` **and** no concurrent invalidation
    /// bumped `stale_epoch` while the read was in flight.
    pub fn upsert_git_snapshot_for_epoch(
        &self,
        cwd: &Path,
        git: Value,
        refreshed: bool,
        observed_stale_epoch: u64,
    ) -> WorkspaceGitSnapshot {
        self.upsert_git_snapshot_inner(cwd, git, refreshed, Some(observed_stale_epoch))
    }

    fn upsert_git_snapshot_inner(
        &self,
        cwd: &Path,
        git: Value,
        refreshed: bool,
        expected_epoch: Option<u64>,
    ) -> WorkspaceGitSnapshot {
        let resolved = resolve_best_effort(cwd);
        let key = normalize_path_key(&resolved);
        let resolved_str = resolved.to_string_lossy().into_owned();
        let now = now_iso();

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&key) else {
            return WorkspaceGitSnapshot {
                resolved_cwd: resolved_str,
                git: Some(git),
                forge: None,
                meta: RuntimeMeta {
                    refreshed,
                    updated_at: now,
                    revision: 0,
                },
            };
        };

        let epoch_matches = expected_epoch.is_none_or(|epoch| entry.stale_epoch == epoch);
        let effective_refreshed = refreshed && epoch_matches;

        entry.revision = entry.revision.saturating_add(1);
        let existing_forge = entry.snapshot.as_ref().and_then(|s| s.forge.clone());
        let snapshot = WorkspaceGitSnapshot {
            resolved_cwd: entry.resolved_cwd.clone(),
            git: Some(git),
            forge: existing_forge,
            meta: RuntimeMeta {
                refreshed: effective_refreshed,
                updated_at: now,
                revision: entry.revision,
            },
        };
        entry.snapshot = Some(snapshot.clone());
        if effective_refreshed {
            guard.stale_cwds.remove(&key);
        }
        snapshot
    }

    /// Stores a **Forge**-only snapshot update, preserving any cached Git payload.
    ///
    /// Forge-only polling **never** clears `staleCwds`.
    pub fn upsert_forge_snapshot(&self, cwd: &Path, forge: Value) -> WorkspaceGitSnapshot {
        let resolved = resolve_best_effort(cwd);
        let key = normalize_path_key(&resolved);
        let resolved_str = resolved.to_string_lossy().into_owned();
        let now = now_iso();

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.entries.get_mut(&key) else {
            return WorkspaceGitSnapshot {
                resolved_cwd: resolved_str,
                git: None,
                forge: Some(forge),
                meta: RuntimeMeta {
                    refreshed: false,
                    updated_at: now,
                    revision: 0,
                },
            };
        };

        entry.revision = entry.revision.saturating_add(1);
        let existing_git = entry.snapshot.as_ref().and_then(|s| s.git.clone());
        let snapshot = WorkspaceGitSnapshot {
            resolved_cwd: entry.resolved_cwd.clone(),
            git: existing_git,
            forge: Some(forge),
            meta: RuntimeMeta {
                refreshed: false,
                updated_at: now,
                revision: entry.revision,
            },
        };
        entry.snapshot = Some(snapshot.clone());
        // Intentionally NEVER touches `guard.stale_cwds`.
        snapshot
    }

    /// Returns the number of cached directory entries currently held in memory.
    pub fn active_entry_count(&self) -> usize {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.len()
    }

    /// Returns the number of active workspaces currently referencing `cwd`.
    pub fn active_workspace_count(&self, cwd: &Path) -> usize {
        let key = normalize_path_key(cwd);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .get(&key)
            .map_or(0, |e| e.active_workspaces.len())
    }
}

fn detach_workspace_from_key(guard: &mut StoreInner, workspace_id: &str, key: &str) -> bool {
    let should_evict = match guard.entries.get_mut(key) {
        Some(entry) => {
            entry.active_workspaces.remove(workspace_id);
            entry.active_workspaces.is_empty()
        }
        None => return false,
    };
    if should_evict {
        guard.entries.remove(key);
        guard.stale_cwds.remove(key);
        true
    } else {
        false
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
