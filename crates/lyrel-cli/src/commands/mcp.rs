//! Four-permission zero-port stdio JSON-RPC 2.0 `lyrel mcp` server driven
//! directly by `lyrel_wire::methods::METHODS` (ADR-0011).

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_client::{AgentListing, PushClient};
use lyrel_wire::agent::{BlockActivityState, PtyTokenScope, SendMode, WaitFilter};
use lyrel_wire::methods::{METHODS, PermissionScope};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Terminal};
use lyrel_wire::workspace::{Axis, Block, WorkspaceMutation, WorkspaceOp};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Outcome, Report};
use crate::cli::McpArgs;
use crate::runtime_client;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// One MCP stdio session's runtime connection. The client is created up front
/// and, after any poisoned or dropped connection, transparently rebuilt with
/// the session's exact scope set re-applied via `restrict_scopes` — a
/// reconnect must never silently widen what the configured `--scopes` granted
/// (ADR-0016).
struct Session {
    client: PushClient,
    scopes: Vec<PermissionScope>,
    active_scopes: HashSet<PermissionScope>,
    runtime_dir: Option<PathBuf>,
    machine: Option<String>,
    config_dir: Option<String>,
    broken: bool,
}

impl Session {
    fn connect(
        scopes: Vec<PermissionScope>,
        runtime_dir: Option<&Path>,
        machine: Option<&str>,
        config_dir: Option<&str>,
    ) -> Result<Self> {
        let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
        // Enforce the exact same permission scopes inside `lyrel-runtime` on this connection!
        let granted = client
            .restrict_scopes(&scopes)
            .context("restricting runtime connection permission scopes")?;
        Ok(Self {
            client,
            scopes,
            active_scopes: granted.into_iter().collect(),
            runtime_dir: runtime_dir.map(Path::to_path_buf),
            machine: machine.map(str::to_owned),
            config_dir: config_dir.map(str::to_owned),
            broken: false,
        })
    }

    /// Reconnect a fresh client and unconditionally re-apply the session's
    /// configured scopes before any further dispatch.
    fn reconnect(&mut self) -> Result<()> {
        let mut client = runtime_client::connect_required(
            self.runtime_dir.as_deref(),
            self.machine.as_deref(),
            self.config_dir.as_deref(),
        )?;
        let granted = client
            .restrict_scopes(&self.scopes)
            .context("re-applying permission scopes after MCP reconnect")?;
        self.client = client;
        self.active_scopes = granted.into_iter().collect();
        self.broken = false;
        Ok(())
    }

    /// Tool calls start on a live connection: rebuild after a previously
    /// detected break so a stale socket can never serve the next call.
    fn ensure_connected(&mut self) -> Result<()> {
        if self.broken {
            self.reconnect()?;
        }
        Ok(())
    }

    /// After a tool call, eagerly rebuild a broken connection so subsequent
    /// calls never read mismatched late frames. Best-effort: a runtime that is
    /// still down surfaces its error on the next call instead.
    fn recover_if_broken(&mut self) {
        if self.broken {
            let _ = self.reconnect();
        }
    }
}

/// A dropped connection surfaces as an I/O error (reset, EOF, timed-out read);
/// domain errors such as `PermissionDenied` must not trigger a reconnect.
fn is_connection_failure(err: &anyhow::Error) -> bool {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<io::Error>())
        .is_some_and(|io_err| {
            matches!(
                io_err.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::NotConnected
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::TimedOut
            )
        })
}

pub(super) fn execute(
    args: McpArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let scopes = parse_scopes(args.scopes.as_deref())?;
    let mut session = Session::connect(scopes, runtime_dir, machine, config_dir)?;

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
                        .filter(|s| session.active_scopes.contains(s))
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
                    .filter(|entry| entry.mcp_exposed)
                    .filter(|entry| {
                        entry
                            .permissions
                            .iter()
                            .all(|perm| session.active_scopes.contains(perm))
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
            "tools/call" => {
                let response = handle_tool_call(&mut session, id, params);
                session.recover_if_broken();
                response
            }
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

fn handle_tool_call(session: &mut Session, id: Value, params: Value) -> Value {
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

    // MCP exposure is declared per method in the canonical METHODS table
    // (ADR-0016): `patch.apply` stays available to desktop Patch Approval
    // Cards and `lyrel api`, but never to MCP tool surfaces.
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
    if !entry.mcp_exposed {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32602,
                "message": format!(
                    "tool '{name}' is not exposed over MCP (reserved for desktop Patch Approval Cards and `lyrel api`)"
                ),
                "data": { "code": "NotMcpExposed", "method": name }
            }
        });
    }
    let Some(required_scopes) =
        lyrel_wire::methods::required_scopes_for_call(name, Some(&arguments))
    else {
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

    // MCP-layer permission enforcement derived from single source `lyrel_wire::methods::METHODS`.
    for required in required_scopes {
        if !session.active_scopes.contains(&required) {
            return permission_denied_error(id, name, required);
        }
    }

    if let Err(err) = session.ensure_connected() {
        let (code, message) = runtime_client::split_runtime_error(&err);
        return json!({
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
        });
    }

    match dispatch_method(&mut session.client, name, arguments) {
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
            if session.client.is_poisoned() || is_connection_failure(&err) {
                session.broken = true;
            }
            let (code, message) = runtime_client::split_runtime_error(&err);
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
        "plugin.host_blocks" => Ok(serde_json::to_value(client.list_host_blocks()?)?),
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
            let disk_history = args.get("disk_history").and_then(Value::as_bool);
            let launch: Launch =
                serde_json::from_value(args).context("invalid terminal.open params")?;
            match client.request(runtime_client::open_terminal_request(launch, disk_history))? {
                ClientResponse::Opened(term) => Ok(serde_json::to_value(term)?),
                other => bail!("unexpected terminal.open response: {other:?}"),
            }
        }
        "workspace.list" => Ok(serde_json::to_value(client.list_workspaces()?)?),
        "workspace.snapshot" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            Ok(serde_json::to_value(
                client.workspace_snapshot(workspace_id)?,
            )?)
        }
        "workspace.split_block" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            let expected_layout_rev = req_u64(&args, "expected_layout_rev")?;
            let anchor = opt_uuid(&args, "anchor")?;
            let new_block_id = req_uuid(&args, "new_block_id")?;
            let block: Block =
                serde_json::from_value(args.get("block").cloned().context("missing 'block'")?)?;
            let axis: Axis =
                serde_json::from_value(args.get("axis").cloned().context("missing 'axis'")?)?;
            let first = args.get("first").and_then(Value::as_bool).unwrap_or(false);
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
            let axis: Axis =
                serde_json::from_value(args.get("axis").cloned().context("missing 'axis'")?)?;
            let first = args.get("first").and_then(Value::as_bool).unwrap_or(false);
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
        "workspace.update_block" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            let expected_layout_rev = req_u64(&args, "expected_layout_rev")?;
            let block_id = req_uuid(&args, "block_id")?;
            let expected_block_rev = args.get("expected_block_rev").and_then(Value::as_u64);
            let block: Block =
                serde_json::from_value(args.get("block").cloned().context("missing 'block'")?)?;
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::UpdateBlock {
                    block_id,
                    expected_block_rev,
                    block,
                },
            })?;
            Ok(serde_json::to_value(receipt)?)
        }
        "workspace.resize_split" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            let expected_layout_rev = req_u64(&args, "expected_layout_rev")?;
            let path: Vec<bool> = args
                .get("path")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(|v| v.as_bool().unwrap_or(false)).collect())
                .with_context(|| "missing boolean array parameter 'path'")?;
            let ratio_bps = args
                .get("ratio_bps")
                .and_then(Value::as_u64)
                .and_then(|v| u16::try_from(v).ok())
                .with_context(|| "missing integer parameter 'ratio_bps'")?;
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::ResizeSplit { path, ratio_bps },
            })?;
            Ok(serde_json::to_value(receipt)?)
        }
        "workspace.receipt" => {
            let workspace_id = req_uuid(&args, "workspace_id")?;
            let op_id = req_uuid(&args, "op_id")?;
            Ok(serde_json::to_value(
                client.workspace_receipt(workspace_id, op_id)?,
            )?)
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
            Ok(serde_json::to_value(
                client.inbox_read(block_id, consume, limit)?,
            )?)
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
            Ok(serde_json::to_value(client.agent_send(
                target_block,
                text,
                mode,
            )?)?)
        }
        "agent.pty_token.grant" => {
            let scope: PtyTokenScope =
                serde_json::from_value(args.get("scope").cloned().context("missing 'scope'")?)?;
            let ttl_secs = args.get("ttl_secs").and_then(Value::as_u64);
            Ok(serde_json::to_value(
                client.grant_pty_token(scope, ttl_secs)?,
            )?)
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
            let state: BlockActivityState =
                serde_json::from_value(args.get("state").cloned().context("missing 'state'")?)?;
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
            let timeout_ms = args.get("timeout_ms").and_then(Value::as_u64).unwrap_or(0);
            let filter: Vec<WaitFilter> = match args.get("filter") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone())?,
                _ => Vec::new(),
            };
            Ok(serde_json::to_value(client.agent_wait(
                block_id,
                since_cursor,
                Some(Duration::from_millis(timeout_ms)),
                filter,
            )?)?)
        }
        "agent.list" => {
            let include_closed = args.get("all").and_then(Value::as_bool).unwrap_or(false);
            let listing = if include_closed {
                AgentListing::IncludeClosed
            } else {
                AgentListing::Active
            };
            Ok(serde_json::to_value(client.list_agents(listing)?)?)
        }
        "agent.resume_status" => {
            let terminal: Terminal = serde_json::from_value(
                args.get("terminal")
                    .cloned()
                    .context("missing 'terminal'")?,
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
