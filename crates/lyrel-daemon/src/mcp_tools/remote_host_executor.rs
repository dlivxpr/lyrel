//! Cross-host `0x30` routed channel forwarding for remote MCP tool execution.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::extract::ws::Message as WsMessage;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::{MAX_PHYSICAL_SOCKET_BUFFERED_BYTES, WS_PROTOCOL_VERSION};
use lyrel_protocol::session::hosts_hub::{
    HostsRouteCloseRequest, HostsRouteFrameRequest, HostsRouteOpenRequest,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::access::AccessCallerContext;
use crate::connected_hosts::ConnectedHostsService;
use crate::owned_subscriptions::SourceId;
use crate::ws_rpc::OutboundSender;

use super::{ExternalMcpCaller, ToolCallError};

pub(crate) async fn execute_remote_tool(
    connected_hosts: &Arc<ConnectedHostsService>,
    server_id: &str,
    tool_name: &str,
    args: &Value,
    external_caller: Option<&ExternalMcpCaller>,
) -> Result<Value, ToolCallError> {
    static SYNTHETIC_MCP_SOURCE_ID: AtomicU64 = AtomicU64::new(1u64 << 62);
    let source_id = SourceId::new(SYNTHETIC_MCP_SOURCE_ID.fetch_add(1, Ordering::Relaxed));

    let mut forwarded_args = args.clone();
    if let Some(obj) = forwarded_args.as_object_mut() {
        obj.remove("serverId");
    }

    let (caller_ctx, caller_permissions) = match external_caller {
        Some(ext) => (
            AccessCallerContext {
                account_id: ext
                    .credential_id
                    .clone()
                    .unwrap_or_else(|| "external-mcp".to_owned()),
                account_label: "External MCP".to_owned(),
                session_id: format!("mcp_{}", uuid::Uuid::new_v4().simple()),
                credential_id: ext.credential_id.clone(),
                is_hub_session: false,
            },
            ext.permissions.clone(),
        ),
        None => (
            AccessCallerContext {
                account_id: "internal-agent-mcp".to_owned(),
                account_label: "Internal Agent MCP".to_owned(),
                session_id: format!("mcp_{}", uuid::Uuid::new_v4().simple()),
                credential_id: None,
                is_hub_session: false,
            },
            vec![
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
                DaemonPermission::WorkspaceWrite,
                DaemonPermission::WorkspaceManage,
                DaemonPermission::AutomationManage,
            ],
        ),
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(WsMessage, usize)>();
    let hard_close = CancellationToken::new();
    let sender = OutboundSender::new(tx, MAX_PHYSICAL_SOCKET_BUFFERED_BYTES, hard_close);
    let scope_id = format!("mcp_{}", uuid::Uuid::new_v4().simple());

    let route_id = connected_hosts
        .open_route(
            HostsRouteOpenRequest {
                request_id: format!("mcp_open_{}", uuid::Uuid::new_v4().simple()),
                server_id: server_id.to_owned(),
                scope_id,
            },
            source_id,
            &caller_ctx,
            false,
            false,
            caller_permissions.clone(),
            sender,
        )
        .await
        .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;

    struct RouteCleanupGuard<'a> {
        hosts: &'a ConnectedHostsService,
        source_id: SourceId,
        route_id: String,
    }
    impl Drop for RouteCleanupGuard<'_> {
        fn drop(&mut self) {
            let _ = self.hosts.close_caller_route_request(
                self.source_id,
                &HostsRouteCloseRequest {
                    route_id: Some(self.route_id.clone()),
                    scope_id: None,
                },
            );
            self.hosts.detach_caller_source(self.source_id);
        }
    }
    let _cleanup = RouteCleanupGuard {
        hosts: connected_hosts,
        source_id,
        route_id: route_id.clone(),
    };

    let hello = json!({
        "type": "hello",
        "clientId": format!("mcp-route-{}", uuid::Uuid::new_v4().simple()),
        "clientType": "cli",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "sessionPermissions": caller_permissions,
        "capabilities": {
            "connectedHosts": true,
            "hostMultiplexing": true,
        }
    });
    connected_hosts
        .forward_caller_text(
            source_id,
            &HostsRouteFrameRequest {
                route_id: route_id.clone(),
                data: hello.to_string(),
                binary: false,
            },
        )
        .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;

    let handshake_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = handshake_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ToolCallError::ExecutionFailed(format!(
                "Timed out completing routed handshake to host '{server_id}'"
            )));
        }
        let Some((ws_msg, _)) = tokio::time::timeout(remaining, rx.recv())
            .await
            .map_err(|_| {
                ToolCallError::ExecutionFailed(format!(
                    "Timed out completing routed handshake to host '{server_id}'"
                ))
            })?
        else {
            return Err(ToolCallError::ExecutionFailed(format!(
                "Routed channel to host '{server_id}' closed during handshake"
            )));
        };
        if let Some(inner) = parse_routed_channel_msg(ws_msg, &route_id)? {
            let session_msg = unwrap_session_msg(&inner);
            let msg_type = session_msg.get("type").and_then(Value::as_str);
            if msg_type == Some("status")
                && session_msg
                    .pointer("/payload/status")
                    .and_then(Value::as_str)
                    == Some("server_info")
            {
                break;
            }
            if msg_type == Some("hello_response") {
                if session_msg.get("ok").and_then(Value::as_bool) == Some(false) {
                    let msg = session_msg
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Remote host rejected routed hello");
                    return Err(ToolCallError::ExecutionFailed(msg.to_owned()));
                }
                break;
            }
            if matches!(msg_type, Some("error" | "rpc_error")) {
                let msg = session_msg
                    .pointer("/payload/message")
                    .or_else(|| session_msg.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Remote host rejected routed session");
                return Err(ToolCallError::ExecutionFailed(msg.to_owned()));
            }
        }
    }

    let req_id = format!("mcp_req_{}", uuid::Uuid::new_v4().simple());
    let tool_req = json!({
        "type": "session",
        "message": {
            "type": "lyrel.mcp.tool_call.request",
            "payload": {
                "requestId": req_id,
                "name": tool_name,
                "arguments": forwarded_args,
            }
        }
    });
    connected_hosts
        .forward_caller_text(
            source_id,
            &HostsRouteFrameRequest {
                route_id: route_id.clone(),
                data: tool_req.to_string(),
                binary: false,
            },
        )
        .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;

    let call_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = call_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ToolCallError::ExecutionFailed(format!(
                "Timed out waiting for remote tool '{tool_name}' on host '{server_id}'"
            )));
        }
        let Some((ws_msg, _)) = tokio::time::timeout(remaining, rx.recv())
            .await
            .map_err(|_| {
                ToolCallError::ExecutionFailed(format!(
                    "Timed out waiting for remote tool '{tool_name}' on host '{server_id}'"
                ))
            })?
        else {
            return Err(ToolCallError::ExecutionFailed(format!(
                "Routed channel to host '{server_id}' closed before tool response"
            )));
        };
        let Some(inner) = parse_routed_channel_msg(ws_msg, &route_id)? else {
            continue;
        };
        let session_msg = unwrap_session_msg(&inner);
        let msg_type = session_msg.get("type").and_then(Value::as_str);
        if msg_type == Some("lyrel.mcp.tool_call.response") {
            let payload = session_msg.get("payload").unwrap_or(session_msg);
            if payload.get("requestId").and_then(Value::as_str) != Some(req_id.as_str()) {
                continue;
            }
            if payload.get("ok").and_then(Value::as_bool) == Some(false)
                || payload.get("error").is_some_and(|e| !e.is_null())
            {
                let err_msg = payload
                    .get("error")
                    .and_then(|e| {
                        e.as_str()
                            .or_else(|| e.get("message").and_then(Value::as_str))
                    })
                    .unwrap_or("Remote tool execution failed");
                return Err(ToolCallError::ExecutionFailed(err_msg.to_owned()));
            }
            return Ok(payload.get("result").cloned().unwrap_or(Value::Null));
        }
        if msg_type == Some("rpc_error")
            && session_msg
                .pointer("/payload/requestId")
                .and_then(Value::as_str)
                == Some(req_id.as_str())
        {
            let err_msg = session_msg
                .pointer("/payload/message")
                .and_then(Value::as_str)
                .unwrap_or("Remote tool RPC failed");
            return Err(ToolCallError::ExecutionFailed(err_msg.to_owned()));
        }
    }
}

fn parse_routed_channel_msg(
    ws_msg: WsMessage,
    route_id: &str,
) -> Result<Option<Value>, ToolCallError> {
    let text = match ws_msg {
        WsMessage::Text(txt) => txt,
        WsMessage::Close(_) => {
            return Err(ToolCallError::ExecutionFailed(
                "Remote host routed socket closed".to_owned(),
            ));
        }
        _ => return Ok(None),
    };
    let outer: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let session_msg = unwrap_session_msg(&outer);
    let msg_type = session_msg.get("type").and_then(Value::as_str);
    if msg_type == Some("hosts.route.closed")
        && session_msg
            .pointer("/payload/subscriptionId")
            .and_then(Value::as_str)
            == Some(route_id)
    {
        let code = session_msg
            .pointer("/payload/code")
            .and_then(Value::as_str)
            .unwrap_or("host_offline");
        let message = session_msg
            .pointer("/payload/message")
            .and_then(Value::as_str)
            .unwrap_or("Remote host route closed");
        return Err(ToolCallError::ExecutionFailed(format!(
            "Remote host route closed ({code}): {message}"
        )));
    }
    if msg_type == Some("hosts.route.frame")
        && session_msg
            .pointer("/payload/subscriptionId")
            .and_then(Value::as_str)
            == Some(route_id)
        && let Some(raw_data) = session_msg.pointer("/payload/data").and_then(Value::as_str)
    {
        let inner: Value = serde_json::from_str(raw_data).map_err(|e| {
            ToolCallError::ExecutionFailed(format!("Invalid JSON frame from remote host: {e}"))
        })?;
        return Ok(Some(inner));
    }
    Ok(None)
}

fn unwrap_session_msg(val: &Value) -> &Value {
    if val.get("type").and_then(Value::as_str) == Some("session")
        && let Some(inner) = val.get("message")
    {
        return inner;
    }
    val
}
