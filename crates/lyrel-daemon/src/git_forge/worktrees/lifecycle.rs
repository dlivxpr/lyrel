//! Workspace and managed worktree creation, `.worktreeinclude` copy, and setup hooks.

use std::fs;
use std::path::Path;

use uuid::Uuid;

use crate::git_cli::{
    GitRunOptions, inspect_git_directory, is_worktree_untrusted, run_git, run_git_checked,
    validate_branch_name,
};
use crate::project_config::run_worktree_setup_commands;
use crate::workspaces::{WorkspaceKind, WorkspaceRecord, WorkspaceRegistry};
use crate::worktree_include::{
    RejectedIncludeFile, WORKTREE_INCLUDE_FILENAME, WorktreeIncludeReport, apply_worktree_include,
};

use super::discovery::{
    derive_workspace_kind, is_managed_directory_path, managed_worktrees_root,
    verify_managed_worktree_ownership, write_worktree_ownership_marker,
};
use super::{
    BACKING_EXTERNAL_DIRECTORY, BACKING_EXTERNAL_WORKTREE, BACKING_MANAGED_DIRECTORY,
    BACKING_MANAGED_WORKTREE, BranchAction, CreateWorkspaceOptions, CreateWorkspaceOutcome,
    WorkspaceIsolation, WorktreeError, WorktreeOwnershipMarker, dir_display_name,
    normalize_optional_text, normalize_worktree_path, now_iso, strip_verbatim_prefix,
};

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
