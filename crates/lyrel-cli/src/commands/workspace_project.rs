//! `lyrel workspace`, hidden `COMPAT(worktreeCli)` `worktree`, `project`, and `clone` handlers.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::cli::{
    CloneArgs, ProjectCommand, WorkspaceCommand, WorkspaceCreateArgs, WorktreeCommand,
};
use crate::commands::{normalize_verbatim_cwd, resolve_cwd_string};
use crate::daemon_rpc_client::rpc_call;
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Dispatches `lyrel workspace` subcommands.
pub fn cmd_workspace(
    home: &Path,
    host: Option<&str>,
    command: &WorkspaceCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    match command {
        WorkspaceCommand::Setup(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "workspace.setup.run.request",
                    "workspaceId": args.id,
                }),
            )?;
            let payload = json!({
                "ok": true,
                "workspaceId": resp["workspaceId"],
                "skippedUntrusted": resp["skippedUntrusted"],
                "results": resp["results"],
            });
            let count = resp["results"].as_array().map_or(0, Vec::len);
            out.emit_single(
                &payload,
                Some(&args.id),
                &format!(
                    "Workspace setup finished for {} ({count} commands)",
                    args.id
                ),
            );
            Ok(())
        }
        WorkspaceCommand::Create(args) => cmd_workspace_create(home, host, args, out),
        WorkspaceCommand::Ls(args) => cmd_workspace_ls(home, host, args.include_background, out),
        WorkspaceCommand::Rename(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "workspace.title.set.request",
                    "workspaceId": args.id,
                    "title": args.title,
                }),
            )?;
            let payload = json!({ "ok": true, "workspace": resp["workspace"] });
            out.emit_single(
                &payload,
                Some(&args.id),
                &format!("Renamed workspace {} to {}", args.id, args.title),
            );
            Ok(())
        }
        WorkspaceCommand::Archive(args) => {
            cmd_workspace_archive(home, host, &args.id, args.force, out)
        }
    }
}

/// Dispatches hidden COMPAT alias `lyrel worktree` onto `workspace` semantics.
// COMPAT(worktreeCli): remove after 2027-01-17
pub fn cmd_worktree(
    home: &Path,
    host: Option<&str>,
    command: &WorktreeCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    match command {
        WorktreeCommand::Ls(args) => cmd_workspace_ls(home, host, args.include_background, out),
        WorktreeCommand::Create(args) => cmd_workspace_create(home, host, args, out),
        WorktreeCommand::Archive(args) => {
            cmd_workspace_archive(home, host, &args.id, args.force, out)
        }
    }
}

fn cmd_workspace_create(
    home: &Path,
    host: Option<&str>,
    args: &WorkspaceCreateArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let source = if args.worktree {
        let repo_root = resolve_cwd_string(args.repo_root.as_deref().or(args.cwd.as_deref()))?;
        let mut s = json!({
            "isolation": "new_worktree",
            "repoRoot": repo_root,
        });
        if let Some(obj) = s.as_object_mut() {
            if let Some(base) = &args.base {
                obj.insert("baseRef".to_owned(), json!(base));
            }
            if let Some(branch) = &args.branch {
                obj.insert("branchName".to_owned(), json!(branch));
            }
            if let Some(pid) = &args.project {
                obj.insert("projectId".to_owned(), json!(pid));
            }
        }
        s
    } else {
        let cwd = resolve_cwd_string(args.cwd.as_deref())?;
        let mut s = json!({
            "isolation": "project_directory",
            "cwd": cwd,
        });
        if let Some(pid) = &args.project
            && let Some(obj) = s.as_object_mut()
        {
            obj.insert("projectId".to_owned(), json!(pid));
        }
        s
    };

    let mut msg = json!({
        "type": "workspace.create.request",
        "source": source,
    });
    if let Some(obj) = msg.as_object_mut() {
        if let Some(id) = &args.id {
            obj.insert("workspaceId".to_owned(), json!(id));
        }
        if let Some(t) = &args.title {
            obj.insert("title".to_owned(), json!(t));
        }
    }
    let resp = rpc_call(home, host, msg)?;
    let payload = json!({
        "ok": true,
        "workspace": resp["workspace"],
        "setupResults": resp["setupResults"],
    });
    let id = resp["workspace"]["workspaceId"].as_str().unwrap_or("?");
    let cwd = resp["workspace"]["cwd"].as_str().unwrap_or("");
    out.emit_single(
        &payload,
        Some(id),
        &format!("Created workspace {id} ({cwd})"),
    );
    Ok(())
}

fn cmd_workspace_ls(
    home: &Path,
    host: Option<&str>,
    include_background: bool,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "fetch_workspaces_request",
            "includeBackground": include_background,
            "filter": {},
            "sort": {},
            "page": {},
            "subscribe": false,
        }),
    )?;
    let entries = resp["entries"].as_array().cloned().unwrap_or_default();
    let payload = json!({ "ok": true, "workspaces": entries });
    let quiet_ids: Vec<String> = entries
        .iter()
        .filter_map(|ws| ws["workspaceId"].as_str().map(ToOwned::to_owned))
        .collect();
    let rows: Vec<Vec<String>> = entries
        .iter()
        .map(|ws| {
            vec![
                ws["workspaceId"].as_str().unwrap_or("?").to_owned(),
                ws["title"].as_str().unwrap_or("-").to_owned(),
                ws["cwd"].as_str().unwrap_or("").to_owned(),
            ]
        })
        .collect();
    out.emit_list(
        &payload,
        &quiet_ids,
        &["WORKSPACE ID", "TITLE", "CWD"],
        &rows,
        "No workspaces found.",
    );
    Ok(())
}

fn cmd_workspace_archive(
    home: &Path,
    host: Option<&str>,
    id: &str,
    force: bool,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "archive_workspace_request",
            "workspaceId": id,
            "force": force,
        }),
    )?;
    let payload = json!({
        "ok": true,
        "workspace": resp["workspace"],
        "directoryRemoved": resp["directoryRemoved"],
    });
    out.emit_single(&payload, Some(id), &format!("Archived workspace {id}"));
    Ok(())
}

/// Dispatches `lyrel project` subcommands.
pub fn cmd_project(
    home: &Path,
    host: Option<&str>,
    command: &ProjectCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    match command {
        ProjectCommand::Create(args) => {
            let cwd = resolve_cwd_string(args.path.as_deref())?;
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "project.add.request",
                    "cwd": cwd,
                }),
            )?;
            let payload = json!({ "ok": true, "project": resp["project"] });
            let id = resp["project"]["projectId"].as_str().unwrap_or("?");
            out.emit_single(&payload, Some(id), &format!("Added project {id} ({cwd})"));
            Ok(())
        }
        ProjectCommand::Ls => {
            let resp = rpc_call(home, host, json!({ "type": "project.list.request" }))?;
            let projects = resp["projects"].as_array().cloned().unwrap_or_default();
            let payload = json!({ "ok": true, "projects": projects });
            let quiet_ids: Vec<String> = projects
                .iter()
                .filter_map(|p| p["projectId"].as_str().map(ToOwned::to_owned))
                .collect();
            let rows: Vec<Vec<String>> = projects
                .iter()
                .map(|p| {
                    let id = p["projectId"].as_str().unwrap_or("?").to_owned();
                    let name = p["customName"]
                        .as_str()
                        .or_else(|| p["name"].as_str())
                        .unwrap_or("")
                        .to_owned();
                    let root = p["rootPath"].as_str().unwrap_or("").to_owned();
                    vec![id, name, root]
                })
                .collect();
            out.emit_list(
                &payload,
                &quiet_ids,
                &["PROJECT ID", "NAME", "ROOT"],
                &rows,
                "No projects found.",
            );
            Ok(())
        }
        ProjectCommand::Rename(args) => {
            let custom_name = if args.clear {
                Value::Null
            } else {
                let name = args.name.as_deref().ok_or_else(|| {
                    CliError::usage(
                        "INVALID_ARGS",
                        "project name is required unless --clear is passed",
                    )
                })?;
                json!(name)
            };
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "project.rename.request",
                    "projectId": args.id,
                    "customName": custom_name,
                }),
            )?;
            let payload = json!({ "ok": true, "project": resp["project"] });
            out.emit_single(
                &payload,
                Some(&args.id),
                &format!("Renamed project {}", args.id),
            );
            Ok(())
        }
        ProjectCommand::Delete(args) => {
            let resp = rpc_call(
                home,
                host,
                json!({
                    "type": "project.remove.request",
                    "projectId": args.id,
                    "force": args.force,
                }),
            )?;
            let removed = resp["removed"].as_bool().unwrap_or(false);
            if !removed {
                return Err(CliError::not_found(
                    "PROJECT_NOT_FOUND",
                    format!("project '{}' not found", args.id),
                ));
            }
            let payload = json!({ "ok": true, "projectId": args.id, "removed": removed });
            out.emit_single(
                &payload,
                Some(&args.id),
                &format!("Deleted project {}", args.id),
            );
            Ok(())
        }
    }
}

/// Validates clone arguments and resolves the effective git remote URL (`shell: false`).
pub fn resolve_clone_source(repo: &str, protocol: Option<&str>) -> Result<String, CliError> {
    let trimmed = repo.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "repository argument must be non-empty and contain no control characters",
        ));
    }
    if trimmed.starts_with('-') {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "repository argument must not start with '-'",
        ));
    }
    match protocol {
        None => Ok(trimmed.to_owned()),
        Some("https") => {
            if trimmed.starts_with("https://") {
                Ok(trimmed.to_owned())
            } else if trimmed.contains("://") || trimmed.starts_with("git@") {
                Err(CliError::usage(
                    "INVALID_ARGS",
                    format!("repository '{trimmed}' does not match --protocol https"),
                ))
            } else if is_owner_repo_shorthand(trimmed) {
                Ok(format!("https://github.com/{trimmed}.git"))
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Some("ssh") => {
            if trimmed.starts_with("ssh://") || trimmed.starts_with("git@") {
                Ok(trimmed.to_owned())
            } else if trimmed.contains("://") {
                Err(CliError::usage(
                    "INVALID_ARGS",
                    format!("repository '{trimmed}' does not match --protocol ssh"),
                ))
            } else if is_owner_repo_shorthand(trimmed) {
                Ok(format!("git@github.com:{trimmed}.git"))
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Some(other) => Err(CliError::usage(
            "INVALID_ARGS",
            format!("unsupported --protocol '{other}'; expected 'https' or 'ssh'"),
        )),
    }
}

fn is_owner_repo_shorthand(s: &str) -> bool {
    let Some((owner, name)) = s.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !name.is_empty()
        && !name.contains('/')
        && !owner.contains(':')
        && !Path::new(s).exists()
}

/// Executes `git clone` strictly with `shell: false`, then registers the cloned directory as a Workspace.
pub fn cmd_clone(
    home: &Path,
    host: Option<&str>,
    args: &CloneArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let effective_repo = resolve_clone_source(&args.repo, args.protocol.as_deref())?;
    let target_raw = args.dir.to_string_lossy();
    if target_raw.trim().is_empty() || target_raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "--dir must be non-empty and contain no control characters",
        ));
    }
    if target_raw.starts_with('-') {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "--dir must not start with '-'",
        ));
    }
    if args.dir.exists() && std::fs::read_dir(&args.dir).is_ok_and(|mut it| it.next().is_some()) {
        return Err(CliError::usage(
            "INVALID_ARGS",
            format!(
                "target directory '{}' already exists and is not empty",
                args.dir.display()
            ),
        ));
    }

    // Strict `shell: false` invocation using `--` end-of-options marker.
    let output = Command::new("git")
        .arg("clone")
        .arg("--")
        .arg(&effective_repo)
        .arg(&args.dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| {
            CliError::runtime("GIT_EXEC_FAILED", format!("failed running git: {err}"))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::runtime(
            "GIT_CLONE_FAILED",
            format!("git clone failed: {}", stderr.trim()),
        ));
    }

    let canonical = std::fs::canonicalize(&args.dir).map_err(|err| {
        CliError::runtime(
            "PATH_ERROR",
            format!(
                "failed resolving cloned directory '{}': {err}",
                args.dir.display()
            ),
        )
    })?;
    let cwd = normalize_verbatim_cwd(&canonical.to_string_lossy());
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "workspace.create.request",
            "source": {
                "isolation": "project_directory",
                "cwd": cwd,
            },
        }),
    )?;
    let payload = json!({
        "ok": true,
        "repo": effective_repo,
        "dir": cwd,
        "workspace": resp["workspace"],
    });
    let id = resp["workspace"]["workspaceId"].as_str().unwrap_or("?");
    out.emit_single(
        &payload,
        Some(id),
        &format!("Cloned {effective_repo} into {cwd} (workspace {id})"),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_clone_source_validates_protocol_and_flag_injection() {
        assert!(resolve_clone_source("--upload-pack=evil", None).is_err());
        assert!(resolve_clone_source("repo\nwith\nnewline", None).is_err());
        assert_eq!(
            resolve_clone_source("org/repo", Some("https")).unwrap(),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            resolve_clone_source("org/repo", Some("ssh")).unwrap(),
            "git@github.com:org/repo.git"
        );
        assert!(resolve_clone_source("https://github.com/org/repo.git", Some("ssh")).is_err());
        assert!(resolve_clone_source("ssh://git@example.com/org/repo.git", Some("https")).is_err());
    }
}
