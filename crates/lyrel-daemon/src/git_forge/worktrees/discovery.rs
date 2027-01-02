//! Worktree discovery, managed path checks, and ownership markers (`.lyrel` & `.paseo`).

use std::path::{Path, PathBuf};

use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::file_guard::relative_inside_root;
use crate::git_cli::{absolute_git_dir, inspect_git_directory, list_worktrees, normalize_path_key};
use crate::workspaces::{WorkspaceKind, WorkspaceRecord};

use super::{
    BACKING_MANAGED_DIRECTORY, BACKING_MANAGED_WORKTREE, DiscoveredWorktree,
    LYREL_WORKTREE_MARKER_REL, PASEO_WORKTREE_MARKER_REL, WorkspaceBacking, WorktreeError,
    WorktreeOwnershipMarker, normalize_worktree_path, strip_verbatim_prefix,
};

/// Returns `$LYREL_HOME/worktrees`.
pub fn managed_worktrees_root(lyrel_home: &Path) -> PathBuf {
    lyrel_home.join("worktrees")
}

/// Returns `$LYREL_HOME/workspaces`.
pub fn managed_workspaces_root(lyrel_home: &Path) -> PathBuf {
    lyrel_home.join("workspaces")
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
