//! Safe workspace archiving with kept-commit protection (`refs/lyrel/kept-commits/` and
//! `refs/paseo/kept-commits/` read-compat), Windows locked-handle hardening, and orphan recovery.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use uuid::Uuid;

use crate::file_guard::resolve_best_effort;
use crate::git_cli::{
    GitRunOptions, commit_exists, current_branch, find_kept_commit_ref, head_commit,
    inspect_git_directory, is_worktree_untrusted, local_branch_exists, run_git, run_git_checked,
    update_kept_commit_ref,
};
use crate::project_config::run_worktree_teardown_commands;
use crate::workspaces::{WorkspaceKind, WorkspaceRecord, WorkspaceRecoveryMeta, WorkspaceRegistry};

use super::dirty_audit::{inspect_worktree_dirty, is_directory_non_empty};
use super::discovery::{
    classify_workspace_backing, is_inside_managed_worktrees_root, managed_worktrees_root,
    write_worktree_ownership_marker,
};
use super::{
    ArchiveWorkspaceOutcome, BACKING_MANAGED_WORKTREE, RecoveryInspectResult, WorkspaceBacking,
    WorktreeError, WorktreeOwnershipMarker, now_iso, strip_verbatim_prefix,
};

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

pub(super) fn is_partial_worktree_gone(clean_wt: &Path, err_msg: &str) -> bool {
    err_msg
        .to_ascii_lowercase()
        .contains("is not a working tree")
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

pub(super) fn remove_worktree_with_windows_hardening(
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
