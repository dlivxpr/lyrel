//! Local daemon service execution handlers for internal and external MCP tool calls.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use chrono::Utc;
use lyrel_protocol::session::schedules::{ScheduleCadence, ScheduleStatus, ScheduleTarget};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::access::AccessService;
use crate::agent_timeline::{TimelineFetchDirection, TimelineFetchOptions};
use crate::agents::{AgentConfigPatch, AgentManager, CreateAgentInput, SendMessageOutcome};
use crate::agents::{
    AgentPromptInput, AgentStatus, PermissionResponse, ToolPolicy, UnmatchedToolPolicy,
    normalize_provider_id,
};
use crate::browser_tools::BrowserHostRegistry;
use crate::connected_hosts::ConnectedHostsService;
use crate::daemon_config::DaemonConfigStore;
use crate::forge::ForgeRegistry;
use crate::heartbeat::{CreateHeartbeatInput, HeartbeatStore};
use crate::provider_snapshots::ProviderSnapshotManager;
use crate::schedules::{
    CreateScheduleInput, ScheduleService, UpdateScheduleInput, execute_schedule_tool,
};
use crate::terminal_service::{CreateDaemonTerminalParams, TerminalService};
use crate::workspace_scripts::WorkspaceScriptManager;
use crate::workspaces::WorkspaceRegistry;
use crate::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, archive_workspace_safe,
    create_workspace as create_managed_workspace,
};

use super::{ExternalMcpCaller, LiveToolCatalogDeps, PreArchiveCleanupFn, ToolCallError};

pub(crate) struct LiveCatalogRuntime {
    browser_tools: Arc<BrowserHostRegistry>,
    pub(crate) schedules: Arc<ScheduleService>,
    agents: Arc<AgentManager>,
    workspaces: Arc<WorkspaceRegistry>,
    workspace_scripts: Arc<WorkspaceScriptManager>,
    terminals: Arc<TerminalService>,
    provider_snapshots: Arc<ProviderSnapshotManager>,
    connected_hosts: Arc<ConnectedHostsService>,
    pub(crate) pre_archive_cleanup: Arc<OnceLock<PreArchiveCleanupFn>>,
    _forge_registry: Arc<ForgeRegistry>,
    _access: Arc<AccessService>,
    lyrel_home: PathBuf,
}

impl LiveCatalogRuntime {
    pub(crate) fn new(deps: LiveToolCatalogDeps) -> Self {
        let lyrel_home = deps
            .schedules
            .schedules_dir()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            browser_tools: deps.browser_tools,
            schedules: deps.schedules,
            agents: deps.agents,
            workspaces: deps.workspaces,
            workspace_scripts: deps.workspace_scripts,
            terminals: deps.terminals,
            provider_snapshots: deps.provider_snapshots,
            connected_hosts: deps.connected_hosts,
            pre_archive_cleanup: Arc::new(OnceLock::new()),
            _forge_registry: deps.forge_registry,
            _access: deps.access,
            lyrel_home,
        }
    }

    fn resolve_remote_server_id<'a>(
        &self,
        server_id: Option<&'a str>,
        args: &'a Value,
    ) -> Option<&'a str> {
        let sid = server_id
            .or_else(|| args.get("serverId").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let dir = self.connected_hosts.list();
        if dir.self_info.server_id == sid {
            None
        } else {
            Some(sid)
        }
    }

    fn resolve_agent_id(&self, requested: &str) -> Result<String, String> {
        let trimmed = requested.trim();
        if trimmed.is_empty() {
            return Err("Agent ID cannot be empty".to_owned());
        }
        if let Ok(Some(exact)) = self.agents.get_agent(trimmed)
            && !exact.internal
        {
            return Ok(exact.id);
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut matches = Vec::new();
        if let Ok(active) = self.agents.list_agents(true, false) {
            for a in active {
                if a.id.to_ascii_lowercase().starts_with(&lower) {
                    matches.push(a.id);
                }
            }
        }
        if let Ok(archived) = self.agents.list_archived(500, true) {
            for a in archived {
                if !a.internal
                    && a.id.to_ascii_lowercase().starts_with(&lower)
                    && !matches.contains(&a.id)
                {
                    matches.push(a.id);
                }
            }
        }
        if matches.len() == 1 {
            return Ok(matches.remove(0));
        }
        if matches.len() > 1 {
            return Err(format!("Agent ID prefix '{trimmed}' is ambiguous"));
        }
        Err(format!("Agent {trimmed} not found"))
    }

    pub(crate) fn execute_sync(
        &self,
        caller_agent_id: Option<&str>,
        server_id: Option<&str>,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, String> {
        if let Some(sid) = self.resolve_remote_server_id(server_id, &args) {
            return Err(format!(
                "Remote host '{sid}' routing requires asynchronous execution"
            ));
        }
        match tool_name {
            "list_hosts" => {
                let dir = self.connected_hosts.list();
                Ok(json!({
                    "self": {
                        "serverId": dir.self_info.server_id,
                        "label": dir.self_info.label,
                    },
                    "hosts": dir.hosts,
                }))
            }
            "list_workspaces" => self.exec_list_workspaces(&args),
            "inspect_workspace" => self.exec_inspect_workspace(caller_agent_id, &args),
            "rename_workspace" => self.exec_rename_workspace(caller_agent_id, &args),
            "update_workspace" => self.exec_update_workspace(caller_agent_id, &args),
            "list_agents" => self.exec_list_agents(&args),
            "get_agent_status" => self.exec_get_agent_status(&args),
            "get_agent_activity" => self.exec_get_agent_activity(&args),
            "list_pending_permissions" => self.exec_list_pending_permissions(),
            "list_profiles" => self.exec_list_profiles(),
            "list_workspace_scripts" => {
                let ws_id = req_str(&args, "workspaceId")?;
                let scripts = self
                    .workspace_scripts
                    .list_scripts(ws_id)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "scripts": scripts }))
            }
            "send_terminal_keys" => self.exec_send_terminal_keys(&args),
            "list_schedules" => self.exec_list_schedules(),
            "inspect_schedule" => {
                let id = req_str(&args, "id")?;
                let sched = self.schedules.inspect(id).map_err(|e| e.to_string())?;
                serde_json::to_value(sched).map_err(|e| e.to_string())
            }
            "pause_schedule" => {
                let id = req_str(&args, "id")?;
                let _ = self.schedules.pause(id).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true }))
            }
            "resume_schedule" => {
                let id = req_str(&args, "id")?;
                let _ = self.schedules.resume(id).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true }))
            }
            "delete_schedule" => {
                let id = req_str(&args, "id")?;
                let deleted = self.schedules.delete(id).map_err(|e| e.to_string())?;
                if !deleted {
                    return Err(format!("Schedule {id} not found"));
                }
                Ok(json!({ "success": true }))
            }
            "schedule_logs" => {
                let id = req_str(&args, "id")?;
                let runs = self.schedules.logs(id).map_err(|e| e.to_string())?;
                Ok(json!({ "runs": runs }))
            }
            "create_schedule" => self.exec_create_schedule(caller_agent_id, &args),
            "update_schedule" => self.exec_update_schedule(&args),
            "create_heartbeat" => self.exec_create_heartbeat(caller_agent_id, &args),
            "delete_heartbeat" => self.exec_delete_heartbeat(caller_agent_id, &args),
            "speak"
            | "voice_speak"
            | "voice_stop"
            | "subscribe_agent"
            | "unsubscribe_agent"
            | "list_agent_subscriptions"
            | "subscribe_change_request"
            | "unsubscribe_change_request"
            | "orchestration_internal_state" => {
                let agent_id = caller_agent_id.ok_or_else(|| {
                    format!("Tool '{tool_name}' is only available inside an agent session")
                })?;
                Ok(json!({
                    "ok": true,
                    "tool": tool_name,
                    "agentId": agent_id,
                    "arguments": args,
                }))
            }
            "change_requests_list" => Ok(json!({ "changeRequests": [] })),
            "change_requests_get" => {
                let num = args
                    .get("number")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "'number' is required".to_owned())?;
                Ok(json!({ "number": num, "status": "unknown" }))
            }
            name if name.starts_with("schedules_") => {
                execute_schedule_tool(&self.schedules, name, args)
            }
            _ => Err(format!(
                "Tool '{tool_name}' requires asynchronous execution"
            )),
        }
    }

    pub(crate) async fn execute_async(
        &self,
        caller_agent_id: Option<&str>,
        external_caller: Option<&ExternalMcpCaller>,
        server_id: Option<&str>,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, ToolCallError> {
        if tool_name.starts_with("browser_") {
            let agent_id = caller_agent_id.ok_or_else(|| {
                ToolCallError::ExecutionFailed("browser tools require an agent session".to_owned())
            })?;
            return self
                .browser_tools
                .execute_tool(agent_id, tool_name, args)
                .await
                .map_err(|err| ToolCallError::ExecutionFailedWithCode {
                    code: err.code(),
                    message: err.to_string(),
                });
        }

        if let Some(remote_server_id) = self.resolve_remote_server_id(server_id, &args) {
            return super::remote_host_executor::execute_remote_tool(
                &self.connected_hosts,
                remote_server_id,
                tool_name,
                &args,
                external_caller,
            )
            .await;
        }

        match tool_name {
            "create_workspace" => self
                .exec_create_workspace(caller_agent_id, &args)
                .map_err(ToolCallError::ExecutionFailed),
            "archive_workspace" => self
                .exec_archive_workspace(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "create_agent" | "orchestration_spawn_agent" => self
                .exec_create_agent(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "send_agent_prompt" | "orchestration_send_message" => self
                .exec_send_agent_prompt(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "cancel_agent" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                let _ = self
                    .agents
                    .interrupt_agent(&id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "archive_agent" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                self.agents
                    .archive_agent(&id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "kill_agent" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                self.agents
                    .close_agent(&id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "update_agent" => self
                .exec_update_agent(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "set_agent_mode" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let mode_id = req_str(&args, "modeId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                let _ = self
                    .agents
                    .set_mode(&id, mode_id.to_owned())
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true, "newMode": mode_id }))
            }
            "respond_to_permission" => self
                .exec_respond_to_permission(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "list_providers" => self
                .exec_list_providers()
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "list_models" => self
                .exec_list_models(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "inspect_provider" => self
                .exec_inspect_provider(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "start_workspace_script" => {
                let ws_id =
                    req_str(&args, "workspaceId").map_err(ToolCallError::ExecutionFailed)?;
                let name = req_str(&args, "scriptName").map_err(ToolCallError::ExecutionFailed)?;
                let script = self
                    .workspace_scripts
                    .start_script(ws_id, name)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "script": script }))
            }
            "stop_workspace_script" => {
                let ws_id =
                    req_str(&args, "workspaceId").map_err(ToolCallError::ExecutionFailed)?;
                let name = req_str(&args, "scriptName").map_err(ToolCallError::ExecutionFailed)?;
                let script = self
                    .workspace_scripts
                    .stop_script(ws_id, name)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "script": script }))
            }
            "list_terminals" => self
                .exec_list_terminals(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "create_terminal" => self
                .exec_create_terminal(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "kill_terminal" => {
                let tid = req_str(&args, "terminalId").map_err(ToolCallError::ExecutionFailed)?;
                let _ = self
                    .terminals
                    .kill_terminal(tid)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "capture_terminal" => self
                .exec_capture_terminal(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "get_terminal_command_output" => self
                .exec_get_terminal_command_output(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "run_schedule_once" => {
                let id = req_str(&args, "id").map_err(ToolCallError::ExecutionFailed)?;
                let res = self
                    .schedules
                    .run_once(id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                serde_json::to_value(res.record)
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))
            }
            "schedules_run_once" => {
                let id = req_str(&args, "scheduleId").map_err(ToolCallError::ExecutionFailed)?;
                let res = self
                    .schedules
                    .run_once(id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "schedule": res.record, "run": res.run }))
            }
            _ => self
                .execute_sync(caller_agent_id, server_id, tool_name, args)
                .map_err(ToolCallError::ExecutionFailed),
        }
    }

    fn exec_list_workspaces(&self, args: &Value) -> Result<Value, String> {
        let include_bg = args
            .get("includeBackground")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let project_id = args
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cwd_filter = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;

        let all = self
            .workspaces
            .list(include_bg, false)
            .map_err(|e| e.to_string())?;
        let filtered: Vec<_> = all
            .into_iter()
            .filter(|ws| project_id.is_none_or(|p| ws.project_id.as_deref() == Some(p)))
            .filter(|ws| cwd_filter.is_none_or(|c| path_starts_with(&ws.cwd, c)))
            .filter(|ws| {
                query.as_deref().is_none_or(|q| {
                    ws.workspace_id.to_ascii_lowercase().contains(q)
                        || ws.display_name.to_ascii_lowercase().contains(q)
                        || ws
                            .title
                            .as_deref()
                            .is_some_and(|t| t.to_ascii_lowercase().contains(q))
                        || ws.cwd.to_ascii_lowercase().contains(q)
                        || ws
                            .branch
                            .as_deref()
                            .is_some_and(|b| b.to_ascii_lowercase().contains(q))
                })
            })
            .collect();
        let total_count = filtered.len();
        let has_more = total_count > limit;
        let items: Vec<Value> = filtered
            .into_iter()
            .take(limit)
            .map(|ws| {
                json!({
                    "workspaceId": ws.workspace_id,
                    "projectId": ws.project_id,
                    "name": ws.title.clone().unwrap_or_else(|| ws.display_name.clone()),
                    "title": ws.title,
                    "cwd": ws.cwd,
                    "kind": ws.kind,
                    "branch": ws.branch,
                    "background": ws.background,
                    "updatedAt": ws.updated_at,
                })
            })
            .collect();
        Ok(json!({
            "workspaces": items,
            "totalCount": total_count,
            "hasMore": has_more,
        }))
    }

    fn resolve_target_workspace_id(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<String, String> {
        if let Some(ws_id) = args
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(ws_id.to_owned());
        }
        if let Some(aid) = caller_agent_id
            && let Ok(Some(agent)) = self.agents.get_agent(aid)
            && let Some(ws_id) = agent.workspace_id
        {
            return Ok(ws_id);
        }
        Err("workspaceId is required outside an agent-scoped session".to_owned())
    }

    fn exec_inspect_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let ws_id = self.resolve_target_workspace_id(caller_agent_id, args)?;
        let ws = self
            .workspaces
            .get(&ws_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Workspace {ws_id} not found"))?;
        serde_json::to_value(ws).map_err(|e| e.to_string())
    }

    fn exec_create_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let isolation_raw = req_str(args, "isolation")?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let project_id = args
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let fallback_cwd = caller_agent_id
            .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
            .map(|a| a.cwd);
        let resolved_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(fallback_cwd);

        let isolation = match isolation_raw {
            "local" => {
                let cwd = resolved_path
                    .ok_or_else(|| "path is required for local isolation".to_owned())?;
                WorkspaceIsolation::ProjectDirectory {
                    cwd: PathBuf::from(cwd),
                }
            }
            "worktree" => {
                let repo_root = resolved_path
                    .ok_or_else(|| "path is required for worktree isolation".to_owned())?;
                let mode = args
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("branch-off");
                let (branch_action, base_ref, branch_name) = match mode {
                    "branch-off" => (
                        BranchAction::BranchOff,
                        args.get("baseBranch")
                            .and_then(Value::as_str)
                            .unwrap_or("HEAD")
                            .to_owned(),
                        args.get("branchName")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    ),
                    "checkout-branch" => {
                        let branch = req_str(args, "branch")?.to_owned();
                        (BranchAction::CheckOut, branch, None)
                    }
                    other => {
                        return Err(format!("Unsupported worktree mode '{other}'"));
                    }
                };
                WorkspaceIsolation::NewWorktree {
                    repo_root: PathBuf::from(repo_root),
                    base_ref,
                    branch_action,
                    branch_name,
                }
            }
            "managed" => {
                let ws_id = format!("ws_{}", uuid::Uuid::new_v4().simple());
                let dir = self.lyrel_home.join("workspaces").join(&ws_id);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let outcome = create_managed_workspace(
                    &self.lyrel_home,
                    &self.workspaces,
                    CreateWorkspaceOptions {
                        explicit_id: Some(ws_id),
                        project_id: None,
                        isolation: WorkspaceIsolation::ProjectDirectory { cwd: dir },
                        title,
                        background,
                        internal: false,
                    },
                )
                .map_err(|e| e.to_string())?;
                return Ok(json!({
                    "workspaceId": outcome.workspace.workspace_id,
                    "projectId": outcome.workspace.project_id,
                    "cwd": outcome.workspace.cwd,
                    "isolation": "managed",
                    "kind": outcome.workspace.kind,
                    "title": outcome.workspace.title,
                    "background": outcome.workspace.background,
                    "metadata": {},
                }));
            }
            other => return Err(format!("Invalid isolation '{other}'")),
        };

        let outcome = create_managed_workspace(
            &self.lyrel_home,
            &self.workspaces,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id,
                isolation,
                title,
                background,
                internal: false,
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(json!({
            "workspaceId": outcome.workspace.workspace_id,
            "projectId": outcome.workspace.project_id,
            "cwd": outcome.workspace.cwd,
            "isolation": isolation_raw,
            "kind": outcome.workspace.kind,
            "title": outcome.workspace.title,
            "background": outcome.workspace.background,
            "metadata": {},
        }))
    }

    fn exec_rename_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let ws_id = self.resolve_target_workspace_id(caller_agent_id, args)?;
        let title = req_str(args, "title")?.to_owned();
        let updated = self
            .workspaces
            .set_title(&ws_id, Some(title.clone()))
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "success": true,
            "workspaceId": updated.workspace_id,
            "title": title,
        }))
    }

    fn exec_update_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let ws_id = self.resolve_target_workspace_id(caller_agent_id, args)?;
        let has_title = args.get("title").is_some();
        let title_patch = match args.get("title") {
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    return Err("title cannot be empty".to_owned());
                }
                Some(Some(t.to_owned()))
            }
            Some(Value::Null) => Some(None),
            Some(_) => return Err("title must be string or null".to_owned()),
            None => None,
        };
        if !has_title && args.get("metadata").is_none() {
            return Err("Specify at least one field to update: title or metadata".to_owned());
        }
        let updated = self
            .workspaces
            .update_record(&ws_id, move |rec| {
                if let Some(t) = title_patch {
                    rec.title = t;
                }
                rec.updated_at = Utc::now().to_rfc3339();
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "workspaceId": updated.workspace_id,
            "projectId": updated.project_id,
            "cwd": updated.cwd,
            "kind": updated.kind,
            "title": updated.title,
            "background": updated.background,
            "metadata": {},
        }))
    }

    async fn exec_archive_workspace(&self, args: &Value) -> Result<Value, String> {
        let ws_id = req_str(args, "workspaceId")?;
        let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
        let ws_cwd = self
            .workspaces
            .get(ws_id)
            .ok()
            .flatten()
            .map(|ws| PathBuf::from(&ws.cwd));
        if let Some(cleanup_hook) = self.pre_archive_cleanup.get() {
            (cleanup_hook)(ws_id.to_owned()).await;
        } else {
            self.workspace_scripts.stop_all_for_workspace(ws_id).await;
            self.terminals
                .kill_terminals_for_workspace(ws_id, ws_cwd.as_deref())
                .await;
        }
        let outcome = archive_workspace_safe(&self.lyrel_home, &self.workspaces, ws_id, force)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "workspaceId": outcome.workspace.workspace_id,
            "archivedAgentIds": [],
            "removedDirectory": outcome.directory_removed,
        }))
    }

    async fn exec_create_agent(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let raw_provider = req_str(args, "provider")?;
        let (provider, model_from_provider) = split_provider_model(raw_provider);
        let prompt = args
            .get("initialPrompt")
            .or_else(|| args.get("prompt"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "initialPrompt is required".to_owned())?
            .to_owned();
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let settings = args.get("settings").and_then(Value::as_object);
        let mode = settings
            .and_then(|s| s.get("modeId"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let thinking = settings
            .and_then(|s| s.get("thinkingOptionId"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let provider_options = settings
            .and_then(|s| s.get("features"))
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();

        let (workspace_id, cwd) = if let Some(ws_id) = args
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let ws = self
                .workspaces
                .get(ws_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("Workspace {ws_id} not found"))?;
            (Some(ws.workspace_id), ws.cwd)
        } else if let Some(cwd_arg) = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let ws = self
                .workspaces
                .create_directory_workspace(None, Path::new(cwd_arg), None, false, false)
                .map_err(|e| e.to_string())?;
            (Some(ws.workspace_id), ws.cwd)
        } else if let Some(aid) = caller_agent_id
            && let Ok(Some(caller)) = self.agents.get_agent(aid)
        {
            (caller.workspace_id, caller.cwd)
        } else {
            let cwd_path = std::env::current_dir().map_err(|e| e.to_string())?;
            let ws = self
                .workspaces
                .create_directory_workspace(None, &cwd_path, None, false, false)
                .map_err(|e| e.to_string())?;
            (Some(ws.workspace_id), ws.cwd)
        };

        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let detached = args
            .get("detached")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let created = self
            .agents
            .create_agent(CreateAgentInput {
                id: None,
                provider: normalize_provider_id(&provider).to_owned(),
                cwd,
                workspace_id,
                title,
                model: model_from_provider,
                mode,
                thinking,
                provider_options,
                tool_policy: ToolPolicy {
                    preapproved: Vec::new(),
                    unmatched: UnmatchedToolPolicy::Allow,
                    deny_message: None,
                },
                background,
                internal: false,
                parent_agent_id: if detached {
                    None
                } else {
                    caller_agent_id.map(ToOwned::to_owned)
                },
            })
            .await
            .map_err(|e| e.to_string())?;

        if let Some(labels_obj) = args.get("labels").and_then(Value::as_object) {
            let labels: BTreeMap<String, String> = labels_obj
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect();
            if !labels.is_empty() {
                let _ = self
                    .agents
                    .update_agent_metadata(&created.id, None, Some(labels))
                    .await;
            }
        }

        let _ = self
            .agents
            .send_message(
                &created.id,
                AgentPromptInput {
                    text: prompt,
                    client_message_id: None,
                    attachments: Vec::new(),
                    source_agent_id: caller_agent_id.map(ToOwned::to_owned),
                    author: None,
                },
                None,
            )
            .await
            .map_err(|e| e.to_string())?;

        let latest = self
            .agents
            .get_agent(&created.id)
            .ok()
            .flatten()
            .unwrap_or(created);

        Ok(json!({
            "agentId": latest.id,
            "type": latest.provider,
            "status": latest.status,
            "cwd": latest.cwd,
            "workspaceId": latest.workspace_id,
            "currentModeId": latest.mode,
            "availableModes": [],
            "detached": detached,
            "subscribed": false,
        }))
    }

    async fn exec_send_agent_prompt(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let text = args
            .get("prompt")
            .or_else(|| args.get("text"))
            .and_then(Value::as_str)
            .ok_or_else(|| "'prompt' is required".to_owned())?
            .to_owned();
        if let Some(mode) = args
            .get("sessionMode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ = self
                .agents
                .set_mode(&agent_id, mode.to_owned())
                .await
                .map_err(|e| e.to_string())?;
        }
        let urgency = match args.get("activeTurnBehavior").and_then(Value::as_str) {
            Some("steer") => Some("steer"),
            Some("interrupt") => Some("interrupt"),
            Some("queue") => None,
            _ => None,
        };
        let outcome = self
            .agents
            .send_message(
                &agent_id,
                AgentPromptInput {
                    text,
                    client_message_id: None,
                    attachments: Vec::new(),
                    source_agent_id: None,
                    author: None,
                },
                urgency,
            )
            .await
            .map_err(|e| e.to_string())?;
        let status = self
            .agents
            .runtime_status(&agent_id)
            .or_else(|| {
                self.agents
                    .get_agent(&agent_id)
                    .ok()
                    .flatten()
                    .map(|a| a.status)
            })
            .unwrap_or(AgentStatus::Idle);
        let disposition = match outcome {
            SendMessageOutcome::Started { .. } => "turn_started",
            SendMessageOutcome::Steered(_) => "steered",
            SendMessageOutcome::Queued { .. } => "queued",
            SendMessageOutcome::OutOfBand(_) => "out_of_band",
        };
        Ok(json!({
            "success": true,
            "disposition": disposition,
            "status": status,
        }))
    }

    fn exec_get_agent_status(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let record = self
            .agents
            .get_agent(&agent_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Agent {agent_id} not found"))?;
        let pending = self.agents.pending_permissions(&agent_id);
        let status = self
            .agents
            .runtime_status(&agent_id)
            .unwrap_or(record.status);
        Ok(json!({
            "status": status,
            "snapshot": {
                "id": record.id,
                "provider": record.provider,
                "cwd": record.cwd,
                "workspaceId": record.workspace_id,
                "title": record.title,
                "status": status,
                "model": record.model,
                "currentModeId": record.mode,
                "thinking": record.thinking,
                "labels": record.labels,
                "pendingPermissions": pending,
                "createdAt": record.created_at,
                "updatedAt": record.updated_at,
                "archivedAt": record.archived_at,
            }
        }))
    }

    fn exec_get_agent_activity(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let record = self
            .agents
            .get_agent(&agent_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Agent {agent_id} not found"))?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 1000) as usize;
        let page = self
            .agents
            .fetch_timeline(
                &agent_id,
                &TimelineFetchOptions {
                    direction: TimelineFetchDirection::Tail,
                    cursor: None,
                    limit: Some(limit),
                    whole_turns: false,
                    supports_rewind_operations: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let lines: Vec<String> = page
            .rows
            .iter()
            .map(|r| {
                let kind = r
                    .item
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("event");
                let text = r
                    .item
                    .get("text")
                    .or_else(|| r.item.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if text.is_empty() {
                    format!("[{kind}]")
                } else {
                    format!("[{kind}] {text}")
                }
            })
            .collect();
        Ok(json!({
            "agentId": agent_id,
            "updateCount": page.rows.len(),
            "currentModeId": record.mode,
            "content": lines.join("\n"),
        }))
    }

    fn exec_list_agents(&self, args: &Value) -> Result<Value, String> {
        let include_archived = args
            .get("includeArchived")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_background = args
            .get("includeBackground")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let workspace_id = args
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cwd_filter = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let statuses: Option<HashSet<&str>> = args
            .get("statuses")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;

        let mut agents = self
            .agents
            .list_agents(include_background, false)
            .map_err(|e| e.to_string())?;
        if include_archived {
            let archived = self
                .agents
                .list_archived(200, include_background)
                .map_err(|e| e.to_string())?;
            for a in archived {
                if !a.internal && !agents.iter().any(|x| x.id == a.id) {
                    agents.push(a);
                }
            }
        }
        let filtered: Vec<_> = agents
            .into_iter()
            .filter(|a| workspace_id.is_none_or(|ws| a.workspace_id.as_deref() == Some(ws)))
            .filter(|a| cwd_filter.is_none_or(|c| path_starts_with(&a.cwd, c)))
            .filter(|a| {
                statuses
                    .as_ref()
                    .is_none_or(|set| set.contains(a.status.as_str()))
            })
            .filter(|a| {
                query.as_deref().is_none_or(|q| {
                    a.id.to_ascii_lowercase().contains(q)
                        || a.provider.to_ascii_lowercase().contains(q)
                        || a.cwd.to_ascii_lowercase().contains(q)
                        || a.title
                            .as_deref()
                            .is_some_and(|t| t.to_ascii_lowercase().contains(q))
                })
            })
            .collect();
        let total_count = filtered.len();
        let has_more = total_count > limit;
        let items: Vec<Value> = filtered
            .into_iter()
            .take(limit)
            .map(|a| {
                json!({
                    "id": a.id,
                    "title": a.title,
                    "provider": a.provider,
                    "model": a.model,
                    "status": a.status,
                    "cwd": a.cwd,
                    "workspaceId": a.workspace_id,
                    "labels": a.labels,
                    "createdAt": a.created_at,
                    "updatedAt": a.updated_at,
                    "archivedAt": a.archived_at,
                })
            })
            .collect();
        Ok(json!({
            "agents": items,
            "totalCount": total_count,
            "hasMore": has_more,
        }))
    }

    async fn exec_update_agent(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let labels = args.get("labels").and_then(Value::as_object).map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect::<BTreeMap<String, String>>()
        });
        if name.is_some() || labels.is_some() {
            let _ = self
                .agents
                .update_agent_metadata(&agent_id, name, labels)
                .await
                .map_err(|e| e.to_string())?;
        }
        if let Some(settings) = args.get("settings").and_then(Value::as_object) {
            let patch = AgentConfigPatch {
                model: settings
                    .get("model")
                    .map(|v| v.as_str().map(ToOwned::to_owned)),
                mode: settings
                    .get("modeId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                thinking: settings
                    .get("thinkingOptionId")
                    .map(|v| v.as_str().map(ToOwned::to_owned)),
                options: settings
                    .get("features")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                expected_provider: None,
            };
            let _ = self
                .agents
                .apply_agent_config(&agent_id, patch)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({ "success": true }))
    }

    fn exec_list_pending_permissions(&self) -> Result<Value, String> {
        let agents = self
            .agents
            .list_agents(true, false)
            .map_err(|e| e.to_string())?;
        let mut permissions = Vec::new();
        for a in agents {
            let pending = self.agents.pending_permissions(&a.id);
            for req in pending {
                permissions.push(json!({
                    "agentId": a.id,
                    "status": a.status,
                    "request": req,
                }));
            }
        }
        Ok(json!({ "permissions": permissions }))
    }

    async fn exec_respond_to_permission(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let request_id = req_str(args, "requestId")?.to_owned();
        let resp_obj = args
            .get("response")
            .and_then(Value::as_object)
            .ok_or_else(|| "'response' object is required".to_owned())?;
        let option_id = resp_obj
            .get("optionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let cancelled = resp_obj
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let message = resp_obj
            .get("message")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        self.agents
            .respond_permission(
                &agent_id,
                PermissionResponse {
                    permission_id: request_id,
                    option_id,
                    cancelled,
                    message,
                    answers: Vec::new(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({ "success": true }))
    }

    async fn exec_list_providers(&self) -> Result<Value, String> {
        let snap = self
            .provider_snapshots
            .get_snapshot(None, None, &[], None, false, CancellationToken::new())
            .await
            .map_err(|e| e.to_string())?;
        let providers: Vec<Value> = snap
            .entries
            .into_iter()
            .map(|e| {
                let status = if e.available {
                    "available"
                } else {
                    "unavailable"
                };
                let modes = e
                    .catalog
                    .as_ref()
                    .map(|c| serde_json::to_value(&c.modes).unwrap_or_else(|_| json!([])))
                    .unwrap_or_else(|| json!([]));
                json!({
                    "id": e.provider,
                    "label": e.label,
                    "description": e.description.unwrap_or_default(),
                    "enabled": e.enabled,
                    "modes": modes,
                    "status": status,
                    "error": e.error,
                })
            })
            .collect();
        Ok(json!({ "providers": providers }))
    }

    async fn exec_list_models(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let provider = req_str(args, "provider")?.to_owned();
        let cwd = caller_agent_id
            .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
            .map(|a| a.cwd);
        let filter = vec![provider.clone()];
        let snap = self
            .provider_snapshots
            .get_snapshot(
                cwd.as_deref(),
                None,
                &[],
                Some(&filter),
                false,
                CancellationToken::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let models = snap
            .entries
            .into_iter()
            .find(|e| e.provider == normalize_provider_id(&provider))
            .and_then(|e| e.catalog)
            .map(|c| c.models)
            .unwrap_or_default();
        Ok(json!({ "provider": provider, "models": models }))
    }

    fn exec_list_profiles(&self) -> Result<Value, String> {
        let cfg = DaemonConfigStore::open(&self.lyrel_home).get();
        let profiles = cfg
            .get("agentProfiles")
            .cloned()
            .unwrap_or_else(|| json!([]));
        Ok(json!({ "profiles": profiles }))
    }

    async fn exec_inspect_provider(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let raw = req_str(args, "provider")?;
        let (provider_id, selected_model) = split_provider_model(raw);
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                caller_agent_id
                    .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
                    .map(|a| a.cwd)
            });
        let filter = vec![provider_id.clone()];
        let snap = self
            .provider_snapshots
            .get_snapshot(
                cwd.as_deref(),
                None,
                &[],
                Some(&filter),
                false,
                CancellationToken::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let entry = snap
            .entries
            .into_iter()
            .find(|e| e.provider == normalize_provider_id(&provider_id))
            .ok_or_else(|| format!("Provider '{provider_id}' not found"))?;
        let modes = entry
            .catalog
            .as_ref()
            .map(|c| serde_json::to_value(&c.modes).unwrap_or_else(|_| json!([])))
            .unwrap_or_else(|| json!([]));
        let features = entry
            .catalog
            .as_ref()
            .map(|c| serde_json::to_value(&c.controls).unwrap_or_else(|_| json!([])))
            .unwrap_or_else(|| json!([]));
        Ok(json!({
            "provider": entry.provider,
            "label": entry.label,
            "description": entry.description,
            "enabled": entry.enabled,
            "status": if entry.available { "available" } else { "unavailable" },
            "modes": modes,
            "selectedModel": selected_model,
            "features": features,
        }))
    }

    async fn exec_list_terminals(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
        let cwd_opt = if all {
            None
        } else {
            args.get("cwd")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    caller_agent_id
                        .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
                        .map(|a| a.cwd)
                })
        };
        let list = self
            .terminals
            .list_terminals(cwd_opt.as_deref(), None)
            .await
            .map_err(|e| e.to_string())?;
        let terminals: Vec<Value> = list
            .into_iter()
            .map(|t| {
                json!({
                    "id": t.terminal_id,
                    "name": t.title,
                    "cwd": t.cwd,
                })
            })
            .collect();
        Ok(json!({ "terminals": terminals }))
    }

    async fn exec_create_terminal(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let caller = caller_agent_id.and_then(|aid| self.agents.get_agent(aid).ok().flatten());
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| caller.as_ref().map(|a| a.cwd.clone()))
            .ok_or_else(|| "cwd is required".to_owned())?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let info = self
            .terminals
            .create_terminal(CreateDaemonTerminalParams {
                cwd,
                workspace_id: caller.as_ref().and_then(|a| a.workspace_id.clone()),
                name,
                agent_id: caller_agent_id.map(ToOwned::to_owned),
                command: None,
                args: None,
                profile_id: None,
                rows: 24,
                cols: 80,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": info.terminal_id,
            "name": info.title,
            "cwd": info.cwd,
        }))
    }

    async fn exec_capture_terminal(&self, args: &Value) -> Result<Value, String> {
        let tid = req_str(args, "terminalId")?;
        let scrollback = args
            .get("scrollback")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let start = if scrollback {
            Some(0)
        } else {
            args.get("start").and_then(Value::as_i64)
        };
        let end = args.get("end").and_then(Value::as_i64);
        let strip_ansi = args
            .get("stripAnsi")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let text = self
            .terminals
            .capture_terminal(tid, start, end, strip_ansi)
            .await
            .map_err(|e| e.to_string())?;
        let lines: Vec<&str> = if text.is_empty() {
            Vec::new()
        } else {
            text.lines().collect()
        };
        let total_lines = lines.len();
        Ok(json!({
            "terminalId": tid,
            "lines": lines,
            "totalLines": total_lines,
        }))
    }

    async fn exec_get_terminal_command_output(&self, args: &Value) -> Result<Value, String> {
        let tid = req_str(args, "terminalId")?;
        let res = self
            .terminals
            .get_command_output(tid)
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "terminalId": tid,
            "output": res.output,
            "exitCode": res.exit_code,
            "running": res.running,
            "truncated": res.truncated,
        }))
    }

    fn exec_send_terminal_keys(&self, args: &Value) -> Result<Value, String> {
        let tid = req_str(args, "terminalId")?;
        let keys = req_str(args, "keys")?;
        let literal = args
            .get("literal")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let encoded = if literal {
            keys.to_owned()
        } else {
            encode_terminal_key(keys)
        };
        self.terminals
            .write_input(tid, encoded.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(json!({ "success": true }))
    }

    fn exec_list_schedules(&self) -> Result<Value, String> {
        let list = self.schedules.list().map_err(|e| e.to_string())?;
        let filtered: Vec<Value> = list
            .into_iter()
            .filter(|s| matches!(s.target, ScheduleTarget::NewAgent { .. }))
            .map(|s| {
                json!({
                    "id": s.id,
                    "name": s.name,
                    "prompt": s.prompt,
                    "cadence": s.cadence,
                    "status": s.status,
                    "runCount": s.run_count,
                    "maxRuns": s.max_runs,
                    "nextRunAt": s.next_run_at,
                    "lastRunAt": s.last_run_at,
                    "lastError": s.last_error,
                    "expiresAt": s.expires_at,
                    "archiveOnFinish": s.archive_on_finish,
                })
            })
            .collect();
        Ok(json!({ "schedules": filtered }))
    }

    fn exec_create_schedule(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let prompt = req_str(args, "prompt")?.to_owned();
        let cron = req_str(args, "cron")?.to_owned();
        let timezone = args
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let raw_provider = req_str(args, "provider")?;
        let (provider, model) = split_provider_model(raw_provider);
        let mut cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                caller_agent_id
                    .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
                    .map(|a| a.cwd)
            })
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_owned())
            });
        if let Some(isolation) = args.get("isolation").and_then(Value::as_str) {
            match isolation {
                "local" => {}
                "worktree" => {
                    let outcome = create_managed_workspace(
                        &self.lyrel_home,
                        &self.workspaces,
                        CreateWorkspaceOptions {
                            explicit_id: None,
                            project_id: None,
                            isolation: WorkspaceIsolation::NewWorktree {
                                repo_root: PathBuf::from(&cwd),
                                base_ref: "HEAD".to_owned(),
                                branch_action: BranchAction::BranchOff,
                                branch_name: None,
                            },
                            title: name.clone(),
                            background: true,
                            internal: false,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                    cwd = outcome.workspace.cwd;
                }
                other => return Err(format!("Invalid isolation '{other}'")),
            }
        }
        let expires_at = match args.get("expiresIn").and_then(Value::as_str) {
            Some(dur) => Some(parse_schedule_expires_in(dur)?),
            None => None,
        };
        let created = self
            .schedules
            .create(CreateScheduleInput {
                name,
                prompt,
                cadence: ScheduleCadence::Cron {
                    expression: cron,
                    timezone,
                },
                target: ScheduleTarget::NewAgent {
                    cwd,
                    provider: Some(normalize_provider_id(&provider).to_owned()),
                    model,
                    mode_id: None,
                },
                max_runs: args.get("maxRuns").and_then(Value::as_u64),
                expires_at,
                archive_on_finish: args.get("archiveOnFinish").and_then(Value::as_bool),
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": created.record.id,
            "name": created.record.name,
            "prompt": created.record.prompt,
            "cadence": created.record.cadence,
            "target": created.record.target,
            "status": created.record.status,
            "runCount": created.record.run_count,
            "maxRuns": created.record.max_runs,
            "nextRunAt": created.record.next_run_at,
            "expiresAt": created.record.expires_at,
            "archiveOnFinish": created.record.archive_on_finish,
        }))
    }

    fn exec_update_schedule(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "id")?;
        let timezone = args
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let cron = args
            .get("cron")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if timezone.is_some() && cron.is_none() {
            return Err("timezone can only be used with cron".to_owned());
        }
        let cadence = cron.map(|expression| ScheduleCadence::Cron {
            expression,
            timezone,
        });
        let clear_expires_at = args
            .get("clearExpires")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let expires_in = args.get("expiresIn").and_then(Value::as_str);
        if expires_in.is_some() && clear_expires_at {
            return Err("Specify at most one of expiresIn or clearExpires".to_owned());
        }
        let expires_at = match expires_in {
            Some(dur) => Some(parse_schedule_expires_in(dur)?),
            None => None,
        };
        let mut cfg = serde_json::Map::new();
        if let Some(raw_provider) = args.get("provider").and_then(Value::as_str) {
            let (prov, model_from_provider) = split_provider_model(raw_provider);
            cfg.insert("provider".to_owned(), json!(normalize_provider_id(&prov)));
            if args.get("model").is_none()
                && let Some(m) = model_from_provider
            {
                cfg.insert("model".to_owned(), json!(m));
            }
        }
        if let Some(model_val) = args.get("model") {
            cfg.insert("model".to_owned(), model_val.clone());
        }
        if let Some(mode_val) = args.get("mode") {
            cfg.insert("modeId".to_owned(), mode_val.clone());
        }
        if let Some(cwd_val) = args.get("cwd").and_then(Value::as_str) {
            cfg.insert("cwd".to_owned(), json!(cwd_val.trim()));
        }
        let new_agent_config = if cfg.is_empty() {
            None
        } else {
            Some(Value::Object(cfg))
        };
        let updated = self
            .schedules
            .update(
                id,
                UpdateScheduleInput {
                    name: args
                        .get("name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    prompt: args
                        .get("prompt")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    cadence,
                    new_agent_config,
                    max_runs: args.get("maxRuns").and_then(Value::as_u64),
                    expires_at,
                    archive_on_finish: args.get("archiveOnFinish").and_then(Value::as_bool),
                    clear_max_runs: args.get("maxRuns").is_some_and(Value::is_null),
                    clear_expires_at,
                },
            )
            .map_err(|e| e.to_string())?;
        let _ = ScheduleStatus::Active;
        serde_json::to_value(updated).map_err(|e| e.to_string())
    }

    fn exec_create_heartbeat(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let agent_id = caller_agent_id
            .ok_or_else(|| "create_heartbeat requires an agent-scoped session".to_owned())?;
        let prompt = req_str(args, "prompt")?.to_owned();
        let cron = req_str(args, "cron")?.to_owned();
        let label = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Heartbeat")
            .to_owned();
        let store: &HeartbeatStore = self.agents.heartbeats();
        let rec = store
            .create(CreateHeartbeatInput {
                agent_id: agent_id.to_owned(),
                label,
                cron,
                prompt,
                enabled: true,
            })
            .map_err(|e| e.to_string())?;
        serde_json::to_value(rec).map_err(|e| e.to_string())
    }

    fn exec_delete_heartbeat(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let agent_id = caller_agent_id
            .ok_or_else(|| "delete_heartbeat requires an agent-scoped session".to_owned())?;
        let id = req_str(args, "id")?;
        let deleted = self
            .agents
            .heartbeats()
            .delete(agent_id, id)
            .map_err(|e| e.to_string())?;
        if !deleted {
            return Err(format!("Heartbeat {id} not found"));
        }
        Ok(json!({ "success": true }))
    }
}

fn parse_schedule_expires_in(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("expiresIn cannot be empty".to_owned());
    }
    let split_idx = trimmed.find(|c: char| !c.is_ascii_digit()).ok_or_else(|| {
        format!("Invalid duration '{trimmed}'; expected suffix like s, m, h, d, w")
    })?;
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    let amount: i64 = num_part
        .parse()
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| format!("Invalid duration '{trimmed}'"))?;
    let secs = match unit_part.trim().to_ascii_lowercase().as_str() {
        "ms" => (amount / 1000).max(1),
        "s" => amount,
        "m" => amount.saturating_mul(60),
        "h" => amount.saturating_mul(3600),
        "d" => amount.saturating_mul(86_400),
        "w" => amount.saturating_mul(604_800),
        other => {
            return Err(format!(
                "Unsupported duration unit '{other}' in '{trimmed}'"
            ));
        }
    };
    Ok((Utc::now() + chrono::Duration::seconds(secs)).to_rfc3339())
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("'{key}' is required"))
}

fn split_provider_model(raw: &str) -> (String, Option<String>) {
    if let Some((p, m)) = raw.split_once('/') {
        let p = p.trim();
        let m = m.trim();
        if !p.is_empty() && !m.is_empty() {
            return (p.to_owned(), Some(m.to_owned()));
        }
    }
    (raw.trim().to_owned(), None)
}

fn path_starts_with(path: &str, base: &str) -> bool {
    let norm_p = path.replace('\\', "/").to_ascii_lowercase();
    let norm_b = base
        .trim_end_matches(['/', '\\'])
        .replace('\\', "/")
        .to_ascii_lowercase();
    norm_p == norm_b || norm_p.starts_with(&format!("{norm_b}/"))
}

fn encode_terminal_key(key: &str) -> String {
    match key {
        "Enter" => "\r".to_owned(),
        "Tab" => "\t".to_owned(),
        "Escape" => "\x1b".to_owned(),
        "Space" => " ".to_owned(),
        "BSpace" => "\x7f".to_owned(),
        "Up" => "\x1b[A".to_owned(),
        "Down" => "\x1b[B".to_owned(),
        "Right" => "\x1b[C".to_owned(),
        "Left" => "\x1b[D".to_owned(),
        "Home" => "\x1b[H".to_owned(),
        "End" => "\x1b[F".to_owned(),
        _ if key.starts_with("C-") && key.len() == 3 => {
            let ch = key.as_bytes()[2].to_ascii_lowercase();
            if ch.is_ascii_lowercase() {
                String::from((ch - b'a' + 1) as char)
            } else {
                key.to_owned()
            }
        }
        _ => key.to_owned(),
    }
}
