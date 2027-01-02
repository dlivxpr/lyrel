//! Static JSON Schema definitions for internal and external Lyrel MCP tools.

use lyrel_protocol::envelope::DaemonPermission;
use serde_json::{Value, json};

use super::group_policy::{ToolDefinition, ToolGroup};

fn tool_def(
    name: &str,
    group: ToolGroup,
    description: &str,
    input_schema: Value,
    internal_only: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        group,
        description: description.to_owned(),
        input_schema,
        internal_only,
        required_permission: None,
        load_mode: "essential".to_owned(),
    }
}

fn ext_tool_def(
    name: &str,
    group: ToolGroup,
    permission: DaemonPermission,
    description: &str,
    input_schema: Value,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        group,
        description: description.to_owned(),
        input_schema,
        internal_only: false,
        required_permission: Some(permission),
        load_mode: "essential".to_owned(),
    }
}

fn agent_id_schema_prop() -> Value {
    json!({
        "type": "string",
        "description": "Full agent ID or unique ID prefix (for example, from list_agents or lyrel ls)."
    })
}

fn server_id_schema_prop() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": "Destination server ID from list_hosts; omit for this host."
    })
}

pub(crate) fn default_tool_definitions() -> Vec<ToolDefinition> {
    let mut defs = vec![
        // Voice group (internal `speak` for hidden voice background agents; hard-excluded from external /mcp)
        tool_def(
            "speak",
            ToolGroup::Voice,
            "Speak text to the user via daemon-managed voice output. Blocks until playback completes.",
            json!({
                "type": "object",
                "properties": { "text": { "type": "string", "minLength": 1, "maxLength": 4000 } },
                "required": ["text"]
            }),
            true,
        ),
        tool_def(
            "voice_speak",
            ToolGroup::Voice,
            "Synthesize a short spoken status update for the active workspace.",
            json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
            false,
        ),
        tool_def(
            "voice_stop",
            ToolGroup::Voice,
            "Stop any currently playing voice utterance.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
    ];
    // Browser group (all 23 internal Agent browser tools)
    defs.extend(crate::browser_tools::browser_tool_definitions());
    defs.extend(vec![
        // Canonical Paseo Orchestration tools (34)
        ext_tool_def(
            "list_hosts",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "Discover this host and registered destination hosts for fleet tools.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "create_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Create a workspace using an existing local checkout, a new managed worktree, or a standalone managed directory.",
            json!({
                "type": "object",
                "properties": {
                    "isolation": { "type": "string", "enum": ["local", "worktree", "managed"] },
                    "path": { "type": "string" },
                    "projectId": { "type": "string" },
                    "title": { "type": "string", "minLength": 1 },
                    "background": { "type": "boolean" },
                    "mode": { "type": "string", "enum": ["branch-off", "checkout-branch", "checkout-pr"] },
                    "worktreeSlug": { "type": "string", "minLength": 1 },
                    "branchName": { "type": "string", "minLength": 1 },
                    "baseBranch": { "type": "string", "minLength": 1 },
                    "branch": { "type": "string", "minLength": 1 },
                    "prNumber": { "type": "integer", "minimum": 1 },
                    "forge": { "type": "string", "minLength": 1 },
                    "metadata": { "type": "object" },
                    "serverId": server_id_schema_prop()
                },
                "required": ["isolation"]
            }),
        ),
        ext_tool_def(
            "list_workspaces",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List active workspaces as compact summaries. Supports search query, projectId, and cwd filtering, bounded by limit (default 20, max 100).",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "projectId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "includeBackground": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "inspect_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Inspect a single active workspace in full detail, including metadata, branches, labels, status, and timestamps.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "archive_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Archive a workspace.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "force": { "type": "boolean" }
                },
                "required": ["workspaceId"]
            }),
        ),
        ext_tool_def(
            "rename_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Rename a workspace by setting its user-visible title.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "title": { "type": "string", "minLength": 1 }
                },
                "required": ["title"]
            }),
        ),
        ext_tool_def(
            "update_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Update a workspace's title and/or structured metadata.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "title": { "type": ["string", "null"] },
                    "metadata": { "type": "object" },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "create_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Create an agent session with a <provider>/<model> pair and an initial prompt.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "minLength": 1, "maxLength": 60 },
                    "provider": { "type": "string", "minLength": 1 },
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string" },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                    "settings": {
                        "type": "object",
                        "properties": {
                            "modeId": { "type": "string" },
                            "thinkingOptionId": { "type": "string" },
                            "features": { "type": "object" },
                            "systemPrompt": { "type": "string" }
                        }
                    },
                    "initialPrompt": { "type": "string", "minLength": 1 },
                    "background": { "type": "boolean" },
                    "detached": { "type": "boolean" },
                    "subscribe": { "type": "boolean", "default": false },
                    "serverId": server_id_schema_prop()
                },
                "required": ["title", "provider", "initialPrompt"]
            }),
        ),
        ext_tool_def(
            "send_agent_prompt",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Send a prompt to an agent.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "prompt": { "type": "string" },
                    "sessionMode": { "type": "string" },
                    "activeTurnBehavior": { "type": "string", "enum": ["steer", "queue", "interrupt"] },
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId", "prompt"]
            }),
        ),
        tool_def(
            "subscribe_agent",
            ToolGroup::Orchestration,
            "Create or keep a durable subscription to another agent.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
            true,
        ),
        tool_def(
            "unsubscribe_agent",
            ToolGroup::Orchestration,
            "Remove your durable subscription to another agent.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
            true,
        ),
        tool_def(
            "list_agent_subscriptions",
            ToolGroup::Orchestration,
            "List all active durable agent subscriptions owned by this agent.",
            json!({ "type": "object", "properties": {} }),
            true,
        ),
        ext_tool_def(
            "get_agent_status",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Return the latest snapshot for an agent, including lifecycle state, capabilities, and pending permissions.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "get_agent_activity",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Return recent agent timeline entries as a curated summary.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "limit": { "type": "number" },
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "list_agents",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List recent agents as compact summaries across the host.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "statuses": { "type": "array", "items": { "type": "string", "enum": ["initializing", "idle", "running", "error", "closed"] } },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                    "includeArchived": { "type": "boolean", "default": false },
                    "includeBackground": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "cancel_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Abort the agent's current run but keep the agent alive for future tasks.",
            json!({
                "type": "object",
                "properties": { "agentId": agent_id_schema_prop() },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "archive_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Archive an agent (soft-delete).",
            json!({
                "type": "object",
                "properties": { "agentId": agent_id_schema_prop() },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "kill_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Terminate an agent session permanently.",
            json!({
                "type": "object",
                "properties": { "agentId": agent_id_schema_prop() },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "update_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Update an agent name, labels, and/or runtime settings.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "name": { "type": "string" },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                    "settings": {
                        "type": "object",
                        "properties": {
                            "modeId": { "type": "string" },
                            "model": { "type": ["string", "null"] },
                            "thinkingOptionId": { "type": ["string", "null"] },
                            "features": { "type": "object" }
                        }
                    }
                },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "set_agent_mode",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Switch the agent's session mode.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "modeId": { "type": "string" }
                },
                "required": ["agentId", "modeId"]
            }),
        ),
        ext_tool_def(
            "list_pending_permissions",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Return all pending permission requests across all agents.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "respond_to_permission",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Approve or deny a pending permission request.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "requestId": { "type": "string" },
                    "response": { "type": "object" }
                },
                "required": ["agentId", "requestId", "response"]
            }),
        ),
        ext_tool_def(
            "list_providers",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "List configured agent providers, availability, and their modes.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "list_models",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "List models for an agent provider.",
            json!({
                "type": "object",
                "properties": { "provider": { "type": "string" } },
                "required": ["provider"]
            }),
        ),
        ext_tool_def(
            "list_profiles",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "List configured agent profiles.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "inspect_provider",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "Inspect compact provider capabilities for orchestration.",
            json!({
                "type": "object",
                "properties": {
                    "provider": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string" },
                    "settings": { "type": "object" }
                },
                "required": ["provider"]
            }),
        ),
        ext_tool_def(
            "list_workspace_scripts",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List configured workspace scripts and their lifecycle, service port, active tunnel, health, and terminal ID.",
            json!({
                "type": "object",
                "properties": { "workspaceId": { "type": "string" } },
                "required": ["workspaceId"]
            }),
        ),
        ext_tool_def(
            "start_workspace_script",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Start one configured workspace script.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string" },
                    "scriptName": { "type": "string", "minLength": 1 }
                },
                "required": ["workspaceId", "scriptName"]
            }),
        ),
        ext_tool_def(
            "stop_workspace_script",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Stop a running workspace script.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string" },
                    "scriptName": { "type": "string", "minLength": 1 }
                },
                "required": ["workspaceId", "scriptName"]
            }),
        ),
        ext_tool_def(
            "list_terminals",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List terminals for a working directory or across all working directories.",
            json!({
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "all": { "type": "boolean" }
                }
            }),
        ),
        ext_tool_def(
            "create_terminal",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Create a terminal session for a working directory.",
            json!({
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "name": { "type": "string" }
                }
            }),
        ),
        ext_tool_def(
            "kill_terminal",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Kill an existing terminal session.",
            json!({
                "type": "object",
                "properties": { "terminalId": { "type": "string" } },
                "required": ["terminalId"]
            }),
        ),
        ext_tool_def(
            "capture_terminal",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Capture plain-text terminal output lines from a terminal session.",
            json!({
                "type": "object",
                "properties": {
                    "terminalId": { "type": "string" },
                    "start": { "type": "number" },
                    "end": { "type": "number" },
                    "scrollback": { "type": "boolean" },
                    "stripAnsi": { "type": "boolean", "default": true }
                },
                "required": ["terminalId"]
            }),
        ),
        ext_tool_def(
            "get_terminal_command_output",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Retrieve the clean output, exit code, running state, and truncation status of the most recent OSC 133 command zone in a terminal session.",
            json!({
                "type": "object",
                "properties": {
                    "terminalId": { "type": "string" }
                },
                "required": ["terminalId"]
            }),
        ),
        ext_tool_def(
            "send_terminal_keys",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Send text or key tokens to a terminal session.",
            json!({
                "type": "object",
                "properties": {
                    "terminalId": { "type": "string" },
                    "keys": { "type": "string" },
                    "literal": { "type": "boolean" }
                },
                "required": ["terminalId", "keys"]
            }),
        ),
        // Canonical Paseo Schedules tools (11)
        ext_tool_def(
            "create_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Create a recurring schedule that starts a new agent on a cron cadence.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "minLength": 1 },
                    "cron": { "type": "string", "minLength": 1 },
                    "timezone": { "type": "string", "minLength": 1 },
                    "name": { "type": "string" },
                    "provider": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string" },
                    "isolation": { "type": "string", "enum": ["local", "worktree"] },
                    "archiveOnFinish": { "type": "boolean" },
                    "maxRuns": { "type": "integer", "minimum": 1 },
                    "expiresIn": { "type": "string" }
                },
                "required": ["prompt", "cron", "provider"]
            }),
        ),
        tool_def(
            "create_heartbeat",
            ToolGroup::Schedules,
            "Create a recurring heartbeat that sends you a prompt on a cron cadence.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "minLength": 1 },
                    "cron": { "type": "string", "minLength": 1 },
                    "timezone": { "type": "string", "minLength": 1 },
                    "name": { "type": "string" },
                    "maxRuns": { "type": "integer", "minimum": 1 },
                    "expiresIn": { "type": "string" }
                },
                "required": ["prompt", "cron"]
            }),
            true,
        ),
        tool_def(
            "delete_heartbeat",
            ToolGroup::Schedules,
            "Delete one of your heartbeats.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string", "minLength": 1 } },
                "required": ["id"]
            }),
            true,
        ),
        ext_tool_def(
            "list_schedules",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "List all schedules managed by the daemon.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "inspect_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Inspect a schedule and its run history.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "pause_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Pause an active schedule.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "resume_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Resume a paused schedule.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "delete_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Delete a schedule permanently.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "update_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Update an existing schedule.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "cron": { "type": "string" },
                    "timezone": { "type": "string" },
                    "name": { "type": ["string", "null"] },
                    "prompt": { "type": "string" },
                    "maxRuns": { "type": ["integer", "null"] },
                    "provider": { "type": "string" },
                    "model": { "type": ["string", "null"] },
                    "mode": { "type": ["string", "null"] },
                    "cwd": { "type": "string" },
                    "archiveOnFinish": { "type": "boolean" },
                    "expiresIn": { "type": "string" },
                    "clearExpires": { "type": "boolean" }
                },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "schedule_logs",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Get the run history (logs) for a schedule.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "run_schedule_once",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Run a schedule immediately without changing its cron cadence.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string", "minLength": 1 } },
                "required": ["id"]
            }),
        ),
        // Canonical Paseo ChangeRequests watches (internal agent-only; hard-excluded from external /mcp)
        tool_def(
            "subscribe_change_request",
            ToolGroup::ChangeRequests,
            "Watch a pull request or merge request for status updates.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string", "minLength": 1 } },
                "required": ["url"]
            }),
            true,
        ),
        tool_def(
            "unsubscribe_change_request",
            ToolGroup::ChangeRequests,
            "Stop watching a pull request or merge request.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string", "minLength": 1 } },
                "required": ["url"]
            }),
            true,
        ),
        // Backward-compatible legacy Lyrel tool definitions kept for existing internal/schedule tests
        tool_def(
            "orchestration_spawn_agent",
            ToolGroup::Orchestration,
            "Create a child agent session in the workspace.",
            json!({
                "type": "object",
                "properties": {
                    "provider": { "type": "string" },
                    "prompt": { "type": "string" },
                    "title": { "type": "string" }
                },
                "required": ["provider", "prompt"]
            }),
            false,
        ),
        tool_def(
            "orchestration_send_message",
            ToolGroup::Orchestration,
            "Send a message to an existing agent session.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["agentId", "text"]
            }),
            false,
        ),
        tool_def(
            "orchestration_internal_state",
            ToolGroup::Orchestration,
            "Inspect internal daemon orchestration coordination metadata.",
            json!({ "type": "object", "properties": {} }),
            true,
        ),
        tool_def(
            "schedules_list",
            ToolGroup::Schedules,
            "List configured cron schedules for the current host.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
        tool_def(
            "schedules_inspect",
            ToolGroup::Schedules,
            "Inspect a single schedule by ID.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_logs",
            ToolGroup::Schedules,
            "Fetch run log history for a schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_create",
            ToolGroup::Schedules,
            "Create a cron schedule targeting an existing agent or spawning a new agent session.",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "cron": { "type": "string" },
                    "timezone": { "type": "string" },
                    "prompt": { "type": "string" },
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "provider": { "type": "string" },
                    "model": { "type": "string" },
                    "modeId": { "type": "string" },
                    "maxRuns": { "type": "integer" },
                    "expiresAt": { "type": "string" },
                    "archiveOnFinish": { "type": "boolean" }
                },
                "required": ["cron", "prompt"]
            }),
            false,
        ),
        tool_def(
            "schedules_update",
            ToolGroup::Schedules,
            "Update an existing schedule.",
            json!({
                "type": "object",
                "properties": {
                    "scheduleId": { "type": "string" },
                    "name": { "type": "string" },
                    "prompt": { "type": "string" },
                    "cron": { "type": "string" },
                    "timezone": { "type": "string" },
                    "maxRuns": { "type": "integer" },
                    "expiresAt": { "type": "string" },
                    "archiveOnFinish": { "type": "boolean" }
                },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_pause",
            ToolGroup::Schedules,
            "Pause an active schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_resume",
            ToolGroup::Schedules,
            "Resume a paused schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_delete",
            ToolGroup::Schedules,
            "Delete a persisted schedule by ID.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_run_once",
            ToolGroup::Schedules,
            "Trigger a single immediate run of a schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "change_requests_get",
            ToolGroup::ChangeRequests,
            "Fetch metadata and review status for a forge change request (PR/MR).",
            json!({
                "type": "object",
                "properties": { "number": { "type": "integer" } },
                "required": ["number"]
            }),
            false,
        ),
        tool_def(
            "change_requests_list",
            ToolGroup::ChangeRequests,
            "List open change requests associated with the active workspace.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
    ]);
    defs
}
