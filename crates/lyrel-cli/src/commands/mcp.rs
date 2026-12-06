//! Four-permission zero-port stdio JSON-RPC 2.0 `lyrel mcp` server driven
//! directly by `lyrel_wire::methods::METHODS` (ADR-0011).

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use lyrel_client::PushClient;
use lyrel_wire::agent::{BlockActivityState, PtyTokenScope, SendMode, WaitFilter};
use lyrel_wire::methods::{METHODS, PermissionScope};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Terminal};
use lyrel_wire::workspace::{Axis, Block, WorkspaceMutation, WorkspaceOp};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Outcome, Report};
use crate::cli::McpArgs;
use crate::next;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

pub(super) fn execute(
    args: McpArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let scopes = parse_scopes(args.scopes.as_deref())?;
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    // Enforce the exact same permission scopes inside `lyrel-runtime` on this connection!
    let granted = client
        .restrict_scopes(&scopes)
        .context("restricting runtime connection permission scopes")?;
    let active_scopes: HashSet<PermissionScope> = granted.into_iter().collect();

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line.context("reading JSON-RPC request from stdin")?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                write_json_line(
                    &mut out,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32700,
                            "message": format!("Parse error: {err}"),
                        }
                    }),
                )?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and expect no reply.
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let id = id.unwrap();

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "lyrel-mcp",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "x-scopes": PermissionScope::ALL
                        .iter()
                        .filter(|s| active_scopes.contains(s))
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>(),
                }
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            }),
            "tools/list" => {
                let tools: Vec<Value> = METHODS
                    .iter()
                    .filter(|entry| {
                        entry
                            .permissions
                            .iter()
                            .all(|perm| active_scopes.contains(perm))
                    })
                    .map(|entry| {
                        json!({
                            "name": entry.name,
                            "description": entry.summary,
                            "inputSchema": (entry.params_schema)(),
                        })
                    })
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": tools,
                    }
                })
            }
            "tools/call" => handle_tool_call(&mut client, &active_scopes, id, params),
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}"),
                }
            }),
        };

        write_json_line(&mut out, &response)?;
    }

    Ok(Outcome::Report(Report {
        human: String::new(),
        json: Value::Null,
    }))
}

fn parse_scopes(raw: Option<&str>) -> Result<Vec<PermissionScope>> {
    let Some(raw) = raw else {
        return Ok(PermissionScope::DEFAULT_MCP.to_vec());
    };
    let mut scopes = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let scope = PermissionScope::parse(trimmed).with_context(|| {
            format!(
                "unknown permission scope '{trimmed}'; expected one of: read_status, deliver_inbox, mutate_workspace, inject_pty"
            )
        })?;
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    if scopes.is_empty() {
        bail!("--scopes must include at least one permission scope");
    }
    Ok(scopes)
}

fn write_json_line(out: &mut impl Write, value: &Value) -> Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn handle_tool_call(
    client: &mut PushClient,
    active_scopes: &HashSet<PermissionScope>,
    id: Value,
    params: Value,
) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32602,
                "message": "Invalid params: missing tool 'name'",
            }
        });
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let Some(entry) = METHODS.iter().find(|entry| entry.name == name) else {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32602,
                "message": format!("UnknownMethod: '{name}'"),
                "data": { "code": "UnknownMethod", "method": name }
            }
        });
    };

    // MCP-layer permission enforcement (defense-in-depth alongside runtime enforcement).
    for required in entry.permissions {
        if !active_scopes.contains(required) {
            return permission_denied_error(id, name, *required);
        }
    }
    if name == "agent.send"
        && arguments
            .get("mode")
            .and_then(|m| m.get("mode"))
            .and_then(Value::as_str)
            == Some("inject_pty")
        && !active_scopes.contains(&PermissionScope::InjectPty)
    {
        return permission_denied_error(id, name, PermissionScope::InjectPty);
    }

    match dispatch_method(client, name, arguments) {
        Ok(value) => {
            let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": value,
                    "isError": false,
                }
            })
        }
        Err(err) => {
            let (code, message) = next::split_runtime_error(&err);
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": format!("{code}: {message}") }],
                    "structuredContent": {
                        "code": code,
                        "message": message,
                    },
                    "isError": true,
                }
            })
        }
    }
}

fn permission_denied_error(id: Value, method: &str, scope: PermissionScope) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32001,
            "message": format!(
                "PermissionDenied: tool '{method}' requires scope '{}'",
                scope.as_str()
            ),
            "data": {
                "code": "PermissionDenied",
                "method": method,
                "required_scope": scope.as_str(),
            }
        }
    })
}

fn dispatch_method(client: &mut PushClient, name: &str, args: Value) -> Result<Value> {
    match name {
        "api.list" => Ok(serde_json::to_value(client.api_list()?)?),
        "api.describe" => {
            let method = req_str(&args, "method")?;
            let desc = client.api_describe(method)?;
            Ok(serde_json::to_value(desc)?)
        }
        "terminal.list" => match client.request(ClientRequest::List)? {
            ClientResponse::Listed(terminals) => Ok(serde_json::to_value(terminals)?),
            other => bail!("unexpected terminal.list response: {other:?}"),
        },
        "terminal.open" => {
            let launch: Launch = serde_json::from_value(args).context("invalid terminal.open params")?;
            match client.request(ClientRequest::Open(launch))? {
                ClientResponse::Opened(term) => Ok(serde_json::to_value(term)?),
                other => bail!("unexpected terminal.open response: {other:?}"),
            }
        }
        "workspace.list" => Ok(serde_json::to_value(client.list_workspaces()?)?),
        "workspace.snapshot" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            Ok(serde_json::to_value(client.workspace_snapshot(workspace_id)?)?)
        }
        "workspace.split_block" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            let expected_layout_rev = req_u64(&args, "expected_layout_rev")?;
            let anchor = opt_uuid(&args, "anchor")?;
            let new_block_id = req_uuid(&args, "new_block_id")?;
            let block: Block = serde_json::from_value(
                args.get("block").cloned().context("missing 'block'")?,
            )?;
            let axis: Axis = serde_json::from_value(
                args.get("axis").cloned().context("missing 'axis'")?,
            )?;
            let first = args
                .get("first")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::SplitBlock {
                    anchor,
                    new_block_id,
                    block,
                    axis,
                    first,
                },
            })?;
            Ok(serde_json::to_value(receipt)?)
        }
        "workspace.move_block" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            let expected_layout_rev = req_u64(&args, "expected_layout_rev")?;
            let block_id = req_uuid(&args, "block_id")?;
            let anchor = req_uuid(&args, "anchor")?;
            let axis: Axis = serde_json::from_value(
                args.get("axis").cloned().context("missing 'axis'")?,
            )?;
            let first = args
                .get("first")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::MoveBlock {
                    block_id,
                    anchor,
                    axis,
                    first,
                },
            })?;
            Ok(serde_json::to_value(receipt)?)
        }
        "workspace.close_block_leaf" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            let expected_layout_rev = req_u64(&args, "expected_layout_rev")?;
            let block_id = req_uuid(&args, "block_id")?;
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::CloseBlockLeaf { block_id },
            })?;
            Ok(serde_json::to_value(receipt)?)
        }
        "workspace.receipt" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            Ok(serde_json::to_value(client.workspace_receipt(workspace_id, op_id)?)?)
        }
        "inbox.deliver" => {
            let target_block = req_uuid(&args, "target_block")?;
            let body = req_str(&args, "body")?.to_owned();
            let kind = args.get("kind").and_then(Value::as_str).map(str::to_owned);
            let metadata = args.get("metadata").cloned().filter(|v| !v.is_null());
            let (message_id, dropped_count, sender) =
                client.inbox_deliver(target_block, body, kind, metadata)?;
            Ok(json!({
                "message_id": message_id,
                "dropped_count": dropped_count,
                "sender": sender,
            }))
        }
        "inbox.read" => {
            let block_id = req_uuid(&args, "block_id")?;
            let consume = args
                .get("consume")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            Ok(serde_json::to_value(client.inbox_read(block_id, consume, limit)?)?)
        }
        "inbox.ack" => {
            let block_id = req_uuid(&args, "block_id")?;
            let message_ids: Vec<u64> = args
                .get("message_ids")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            let up_to_id = args.get("up_to_id").and_then(Value::as_u64);
            let (acked, remaining) = client.inbox_ack(block_id, message_ids, up_to_id)?;
            Ok(json!({ "acked": acked, "remaining": remaining }))
        }
        "agent.send" => {
            let target_block = req_uuid(&args, "target_block")?;
            let text = req_str(&args, "text")?.to_owned();
            let mode: SendMode = match args.get("mode") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone())?,
                _ => SendMode::default(),
            };
            Ok(serde_json::to_value(client.agent_send(target_block, text, mode)?)?)
        }
        "agent.pty_token.grant" => {
            let scope: PtyTokenScope = serde_json::from_value(
                args.get("scope").cloned().context("missing 'scope'")?,
            )?;
            let ttl_secs = args.get("ttl_secs").and_then(Value::as_u64);
            Ok(serde_json::to_value(client.grant_pty_token(scope, ttl_secs)?)?)
        }
        "agent.pty_token.revoke" => {
            let token_id = req_uuid(&args, "token_id")?;
            let revoked = client.revoke_pty_token(token_id)?;
            Ok(json!({ "revoked": revoked }))
        }
        "agent.pty_confirm.respond" => {
            let confirm_id = req_uuid(&args, "confirm_id")?;
            let approved = args
                .get("approved")
                .and_then(Value::as_bool)
                .context("missing 'approved'")?;
            let approved = client.respond_pty_confirm(confirm_id, approved)?;
            Ok(json!({ "confirm_id": confirm_id, "approved": approved }))
        }
        "agent.hook" => {
            let block_id = req_uuid(&args, "block_id")?;
            let state: BlockActivityState = serde_json::from_value(
                args.get("state").cloned().context("missing 'state'")?,
            )?;
            let message = args
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let exit_code = args
                .get("exit_code")
                .and_then(Value::as_i64)
                .map(|n| n as i32);
            let turn_completed = args
                .get("turn_completed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(serde_json::to_value(client.report_hook(
                block_id,
                state,
                message,
                exit_code,
                turn_completed,
            )?)?)
        }
        "agent.wait" => {
            let block_id = req_uuid(&args, "block_id")?;
            let since_cursor = args.get("since_cursor").and_then(Value::as_u64);
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let filter: Vec<WaitFilter> = match args.get("filter") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone())?,
                _ => Vec::new(),
            };
            Ok(serde_json::to_value(client.agent_wait(
                block_id,
                since_cursor,
                timeout_ms,
                filter,
            )?)?)
        }
        "agent.list" => Ok(serde_json::to_value(client.list_agents()?)?),
        "agent.resume_status" => {
            let terminal: Terminal = serde_json::from_value(
                args.get("terminal").cloned().context("missing 'terminal'")?,
            )?;
            Ok(serde_json::to_value(client.resume_status(terminal)?)?)
        }
        other => bail!("UnknownMethod: '{other}'"),
    }
}

fn req_str<'a>(args: &'a Value, field: &str) -> Result<&'a str> {
    args.get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("missing string parameter '{field}'"))
}

fn req_u64(args: &Value, field: &str) -> Result<u64> {
    args.get(field)
        .and_then(Value::as_u64)
        .with_context(|| format!("missing integer parameter '{field}'"))
}

fn req_uuid(args: &Value, field: &str) -> Result<Uuid> {
    let raw = req_str(args, field)?;
    Uuid::parse_str(raw).with_context(|| format!("invalid UUID for '{field}': '{raw}'"))
}

fn opt_uuid(args: &Value, field: &str) -> Result<Option<Uuid>> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            Ok(Some(Uuid::parse_str(s).with_context(|| {
                format!("invalid UUID for '{field}': '{s}'")
            })?))
        }
        _ => bail!("invalid UUID parameter '{field}'"),
    }
}
