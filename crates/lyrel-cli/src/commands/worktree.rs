use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use lyrel_foundation::core::worktree::{self, WorktreeRequest};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size};
use lyrel_wire::workspace::{Axis, Block, WorkspaceMutation, WorkspaceOp};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::WorktreeCmd;
use crate::next;
use crate::output;

pub(super) fn execute(
    cmd: WorktreeCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    match cmd {
        WorktreeCmd::New {
            name,
            branch,
            from,
            agent,
            task,
            no_setup,
            ws,
            repo,
        } => worktree_new(
            WorktreeNew {
                name,
                branch,
                from,
                agent,
                task,
                no_setup,
                ws,
                repo,
            },
            runtime_dir,
            machine,
            ctx,
        ),
        WorktreeCmd::Ls { repo } => {
            worktree_ls(repo, runtime_dir, machine, ctx.config_dir.as_deref())
        }
        WorktreeCmd::Rm {
            target,
            force,
            close_panes,
            repo,
        } => worktree_rm(
            &target,
            force,
            close_panes,
            repo,
            runtime_dir,
            machine,
            ctx.config_dir.as_deref(),
        ),
    }
}

struct WorktreeNew {
    name: Option<String>,
    branch: Option<String>,
    from: Option<String>,
    agent: Option<String>,
    task: Option<String>,
    no_setup: bool,
    ws: Option<String>,
    repo: Option<PathBuf>,
}

fn repo_or_here(repo: Option<PathBuf>, machine: Option<&str>) -> Result<PathBuf> {
    match (repo, machine) {
        (Some(repo), _) => Ok(repo),
        (None, Some(machine)) => bail!(
            "`--repo <PATH>` is required with `-m {machine}` — the local current directory is not on that machine"
        ),
        (None, None) => std::env::current_dir().context("cannot read the current directory"),
    }
}

fn worktree_new(
    args: WorktreeNew,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let repo = repo_or_here(args.repo, machine)?;
    let host = next::host_for_machine(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let defaults = worktree::defaults(host.as_ref(), &repo).map_err(anyhow::Error::msg)?;

    let name = args.name.unwrap_or(defaults.name);
    let branch = args.branch.unwrap_or_else(|| name.clone());
    let base = args.from.unwrap_or(defaults.base);
    let request = WorktreeRequest {
        name: name.clone(),
        branch: branch.clone(),
        base: base.clone(),
    };

    let created = worktree::create(host.as_ref(), &repo, &request).map_err(anyhow::Error::msg)?;
    let wt_path = created.path.to_string_lossy().into_owned();

    // Optionally spawn a Next terminal Block in the workspace if a runtime is reachable.
    let mut spawned_block: Option<Uuid> = None;
    let mut spawned_ws: Option<Uuid> = None;
    if let Ok(Some(mut client)) =
        next::maybe_connect(runtime_dir, machine, ctx.config_dir.as_deref())
    {
        let ws_id = next::resolve_workspace_id(&mut client, args.ws.as_deref(), ctx.ws.as_deref())
            .unwrap_or_else(|_| Uuid::new_v4());
        let shell_argv = default_shell_argv();
        let launch = Launch {
            argv: shell_argv,
            cwd: Some(wt_path.clone()),
            size: Size {
                cols: 120,
                rows: 40,
            },
        };
        if let Ok(ClientResponse::Opened(terminal)) = client.request(ClientRequest::Open(launch)) {
            let block_id = Uuid::new_v4();
            let rev = client
                .workspace_snapshot(ws_id)
                .map(|s| s.layout_rev)
                .unwrap_or(0);
            let _ = client.mutate_workspace(WorkspaceMutation {
                workspace_id: ws_id,
                op_id: Uuid::new_v4(),
                expected_layout_rev: rev,
                operation: WorkspaceOp::SplitBlock {
                    anchor: None,
                    new_block_id: block_id,
                    block: Block::Terminal { terminal },
                    axis: Axis::Horizontal,
                    first: false,
                },
            });
            spawned_block = Some(block_id);
            spawned_ws = Some(ws_id);
        }
    }

    report(
        format!(
            "created worktree '{}' on branch '{}' at {}",
            name, branch, wt_path
        ),
        json!({
            "name": name,
            "branch": branch,
            "base": base,
            "path": wt_path,
            "workspace": spawned_ws,
            "block": spawned_block,
            "agent": args.agent,
            "task": args.task,
            "no_setup": args.no_setup,
        }),
    )
}

fn worktree_ls(
    repo: Option<PathBuf>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let repo = repo_or_here(repo, machine)?;
    let host = next::host_for_machine(runtime_dir, machine, config_dir)?;
    let items = worktree::list(host.as_ref(), &repo).map_err(anyhow::Error::msg)?;
    let mut rows = Vec::with_capacity(items.len());
    let mut entries = Vec::with_capacity(items.len());
    for item in &items {
        let branch = item.branch.as_deref().unwrap_or("(detached)");
        let kind = if item.main { "main" } else { "linked" };
        rows.push(vec![
            kind.to_string(),
            branch.to_string(),
            item.path.display().to_string(),
        ]);
        entries.push(json!({
            "path": item.path.to_string_lossy(),
            "branch": item.branch,
            "is_main": item.main,
            "managed": item.managed,
        }));
    }
    let human = if rows.is_empty() {
        "no worktrees found".to_string()
    } else {
        output::table(&rows)
    };
    report(human, json!({ "worktrees": entries }))
}

fn worktree_rm(
    target: &str,
    force: bool,
    close_panes: bool,
    repo: Option<PathBuf>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let repo = repo_or_here(repo, machine)?;
    let host = next::host_for_machine(runtime_dir, machine, config_dir)?;
    let found = worktree::find(host.as_ref(), &repo, target).map_err(anyhow::Error::msg)?;
    if close_panes
        && let Ok(Some(mut client)) = next::maybe_connect(runtime_dir, machine, config_dir)
    {
        if let Ok(ClientResponse::Listed(terminals)) = client.request(ClientRequest::List) {
            for term in &terminals {
                if let Ok(mut conn) = next::connect_required(runtime_dir, machine, config_dir)
                    && conn
                        .attach(
                            *term,
                            Size {
                                cols: 80,
                                rows: 24,
                            },
                            None,
                        )
                        .is_ok()
                {
                    let _ = conn.request(ClientRequest::TakeControl);
                    let _ = conn.request(ClientRequest::Close);
                }
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                let remaining = match client.request(ClientRequest::List) {
                    Ok(ClientResponse::Listed(list)) => list.len(),
                    _ => 0,
                };
                if remaining == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            // Brief grace period on Windows for ConPTY/shell process handles to close.
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    let removed = worktree::remove(host.as_ref(), &found, force).map_err(anyhow::Error::msg)?;
    report(
        format!("removed worktree '{}' ({})", target, found.path.display()),
        json!({
            "removed": true,
            "target": target,
            "path": found.path.to_string_lossy(),
            "branch_deleted": !removed.branch_kept,
        }),
    )
}

fn default_shell_argv() -> Vec<String> {
    #[cfg(windows)]
    {
        vec!["cmd.exe".to_string()]
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        vec![shell]
    }
}
