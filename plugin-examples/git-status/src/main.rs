use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use lyrel_plugin_sdk::{
    HookDecision, IpcFrameError, PluginContext, PluginHandler, PluginHookName, PluginLogLevel,
    PluginRegistration, PluginSdkError, PluginServer, RpcCaller,
};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct WorktreeInfo {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    bare: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GitStatusSnapshot {
    is_repo: bool,
    cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream: Option<String>,
    ahead: u64,
    behind: u64,
    dirty: bool,
    dirty_count: usize,
    staged_count: usize,
    unstaged_count: usize,
    untracked_count: usize,
    changed_files: Vec<String>,
    worktrees: Vec<WorktreeInfo>,
    summary: String,
}

fn parse_porcelain_v2(cwd: &Path, raw: &str, worktrees: Vec<WorktreeInfo>) -> GitStatusSnapshot {
    let mut branch: Option<String> = None;
    let mut upstream: Option<String> = None;
    let mut ahead = 0_u64;
    let mut behind = 0_u64;
    let mut staged_count = 0_usize;
    let mut unstaged_count = 0_usize;
    let mut untracked_count = 0_usize;
    let mut changed_files = Vec::new();

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("# branch.head ") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                branch = Some(trimmed.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("# branch.upstream ") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                upstream = Some(trimmed.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
            for tok in rest.split_whitespace() {
                if let Some(num) = tok.strip_prefix('+') {
                    ahead = num.parse().unwrap_or(0);
                } else if let Some(num) = tok.strip_prefix('-') {
                    behind = num.parse().unwrap_or(0);
                }
            }
        } else if line.starts_with("? ") {
            untracked_count += 1;
            if changed_files.len() < 50 {
                changed_files.push(line[2..].trim().to_owned());
            }
        } else if line.starts_with("1 ") || line.starts_with("2 ") || line.starts_with("u ") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if let Some(xy) = parts.get(1) {
                let bytes = xy.as_bytes();
                if bytes.first().copied().unwrap_or(b'.') != b'.' {
                    staged_count += 1;
                }
                if bytes.get(1).copied().unwrap_or(b'.') != b'.' {
                    unstaged_count += 1;
                }
            }
            if let Some(path) = parts.last()
                && changed_files.len() < 50
            {
                changed_files.push((*path).to_owned());
            }
        }
    }

    let dirty_count = staged_count + unstaged_count + untracked_count;
    let dirty = dirty_count > 0;
    let branch_display = branch.as_deref().unwrap_or("(detached)");
    let state_part = if dirty {
        format!("{dirty_count} dirty")
    } else {
        "clean".to_owned()
    };
    let ab_part = if ahead > 0 || behind > 0 {
        format!(" · +{ahead}/-{behind}")
    } else {
        String::new()
    };
    let wt_part = if !worktrees.is_empty() {
        format!(" · {} worktree(s)", worktrees.len())
    } else {
        String::new()
    };

    let summary = format!("{branch_display} · {state_part}{ab_part}{wt_part}");

    GitStatusSnapshot {
        is_repo: true,
        cwd: cwd.to_string_lossy().into_owned(),
        branch,
        upstream,
        ahead,
        behind,
        dirty,
        dirty_count,
        staged_count,
        unstaged_count,
        untracked_count,
        changed_files,
        worktrees,
        summary,
    }
}

fn parse_worktrees(raw: &str) -> Vec<WorktreeInfo> {
    let mut worktrees = Vec::new();
    let mut current: Option<WorktreeInfo> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(wt) = current.take() {
                worktrees.push(wt);
            }
            continue;
        }
        if let Some(path) = trimmed.strip_prefix("worktree ") {
            if let Some(prev) = current.take() {
                worktrees.push(prev);
            }
            current = Some(WorktreeInfo {
                path: path.to_owned(),
                ..Default::default()
            });
        } else if let Some(cur) = current.as_mut() {
            if let Some(head) = trimmed.strip_prefix("HEAD ") {
                cur.head = Some(head.to_owned());
            } else if let Some(branch) = trimmed.strip_prefix("branch ") {
                cur.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_owned(),
                );
            } else if trimmed == "bare" {
                cur.bare = true;
            }
        }
    }
    if let Some(wt) = current.take() {
        worktrees.push(wt);
    }
    worktrees
}

fn inspect_git_repo(cwd: &Path) -> GitStatusSnapshot {
    let status_out = Command::new("git")
        .current_dir(cwd)
        .args(["status", "--porcelain=v2", "--branch"])
        .output();

    let Ok(status_out) = status_out else {
        return GitStatusSnapshot {
            is_repo: false,
            cwd: cwd.to_string_lossy().into_owned(),
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            dirty: false,
            dirty_count: 0,
            staged_count: 0,
            unstaged_count: 0,
            untracked_count: 0,
            changed_files: Vec::new(),
            worktrees: Vec::new(),
            summary: "git executable unavailable".to_owned(),
        };
    };

    if !status_out.status.success() {
        return GitStatusSnapshot {
            is_repo: false,
            cwd: cwd.to_string_lossy().into_owned(),
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            dirty: false,
            dirty_count: 0,
            staged_count: 0,
            unstaged_count: 0,
            untracked_count: 0,
            changed_files: Vec::new(),
            worktrees: Vec::new(),
            summary: "Not a Git repository".to_owned(),
        };
    }

    let worktrees = Command::new("git")
        .current_dir(cwd)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_worktrees(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();

    parse_porcelain_v2(cwd, &String::from_utf8_lossy(&status_out.stdout), worktrees)
}

struct GitStatusPlugin;

impl PluginHandler for GitStatusPlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            rpc_methods: vec!["git_status.inspect".to_owned()],
            ..Default::default()
        }
    }

    fn on_ready<W: Write>(&mut self, ctx: &mut PluginContext<'_, W>) -> Result<(), IpcFrameError> {
        ctx.lyrel
            .log(PluginLogLevel::Info, "git-status ready", None)
    }

    fn invoke<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        method: &str,
        input: Option<Value>,
        _caller: &RpcCaller,
    ) -> Result<Value, PluginSdkError> {
        match method {
            "git_status.inspect" => {
                let target_cwd = input
                    .as_ref()
                    .and_then(|v| v.get("cwd").or_else(|| v.get("args")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    });
                if !target_cwd.exists() {
                    return Err(PluginSdkError::new(
                        "invalid_cwd",
                        format!("directory '{}' does not exist", target_cwd.display()),
                    ));
                }
                let snap = inspect_git_repo(&target_cwd);
                serde_json::to_value(&snap)
                    .map_err(|err| PluginSdkError::new("encode_error", err.to_string()))
            }
            other => Err(PluginSdkError::new(
                "method_not_found",
                format!("unknown method '{other}'"),
            )),
        }
    }

    fn on_hook<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _hook: PluginHookName,
        _payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        Ok(HookDecision::Continue)
    }
}

fn main() {
    let mut server = PluginServer::new(GitStatusPlugin);
    if let Err(err) = server.run_stdio() {
        eprintln!("git-status exited with error: {err}");
        std::process::exit(1);
    }
}
