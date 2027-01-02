//! Dirty worktree inspection, nested linked worktree detection, and archive preflight audit.

use std::fs;
use std::io::Read;
use std::path::Path;

use crate::file_guard::relative_inside_root;
use crate::git_cli::{
    GitRunOptions, GitWorktreeEntry, SAFE_INSPECT_CONFIG, head_commit, list_worktrees,
    normalize_path_key, run_git_checked,
};
use crate::workspaces::WorkspaceRegistry;

use super::discovery::classify_workspace_backing;
use super::{
    ArchiveInspectEntry, MAX_UNTRACKED_FILE_BYTES, MAX_UNTRACKED_SCAN_FILES, WorkspaceBacking,
    WorktreeDirtyReport, WorktreeError, normalize_rel_slashes, normalize_worktree_path,
};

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

pub(super) fn is_directory_non_empty(path: &Path) -> Result<bool, WorktreeError> {
    match fs::read_dir(path) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(WorktreeError::Storage(format!(
            "failed to read directory '{}': {err}",
            path.display()
        ))),
    }
}
