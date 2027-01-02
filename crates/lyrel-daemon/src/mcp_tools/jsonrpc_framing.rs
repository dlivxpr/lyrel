//! JSON-RPC 2.0 protocol codec for internal /_internal/mcp/agents and external /mcp.

use serde_json::{Value, json};

use super::group_policy::external_tool_required_permission;
use super::token_registry::AgentMcpBinding;
use super::{ExternalMcpCaller, LyrelToolCatalog, ToolCallError};

/// Outcome of handling one JSON-RPC 2.0 MCP message on `/_internal/mcp/agents`.
#[derive(Debug, Clone, PartialEq)]
pub enum McpHttpReply {
    /// Standard JSON-RPC 2.0 response (`200 OK`).
    Json(Value),
    /// Notification accepted (`202 Accepted`, empty body).
    Accepted,
}

/// Processes one MCP JSON-RPC 2.0 request bound to `binding` against `catalog`.
pub fn handle_mcp_json_rpc(
    catalog: &LyrelToolCatalog,
    binding: &AgentMcpBinding,
    payload: &Value,
) -> McpHttpReply {
    let id = payload.get("id").cloned();
    let method = match payload.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return McpHttpReply::Json(jsonrpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing method",
            ));
        }
    };

    match method {
        "notifications/initialized" | "notifications/cancelled" => McpHttpReply::Accepted,
        "initialize" => {
            let resp_id = id.unwrap_or(Value::Null);
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "lyrel-agent-mcp",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }
            }))
        }
        "ping" => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": {}
        })),
        "tools/list" => {
            let tools: Vec<Value> = catalog
                .list_filtered(&binding.filter)
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                        "annotations": {
                            "lyrelGroup": t.group.as_str(),
                            "loadMode": t.load_mode,
                        }
                    })
                })
                .collect();
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": { "tools": tools }
            }))
        }
        "tools/call" => {
            let resp_id = id.unwrap_or(Value::Null);
            let params = payload.get("params").and_then(Value::as_object);
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    "Invalid params: 'name' is required",
                ));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            match catalog.invoke(binding, name, args) {
                Ok(data) => McpHttpReply::Json(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": build_mcp_call_result(name, data)
                })),
                Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    &format!("Unknown tool: {msg}"),
                )),
                Err(err) => McpHttpReply::Json(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": err.message() }],
                        "isError": true,
                        "errorCode": err.code(),
                    }
                })),
            }
        }
        other => McpHttpReply::Json(jsonrpc_error(
            id.unwrap_or(Value::Null),
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

/// Async counterpart to [`handle_mcp_json_rpc`] used by `/_internal/mcp/agents` so browser
/// automation reverse RPCs execute without blocking the HTTP handler.
pub async fn handle_mcp_json_rpc_async(
    catalog: &LyrelToolCatalog,
    binding: &AgentMcpBinding,
    payload: &Value,
) -> McpHttpReply {
    let method = payload.get("method").and_then(Value::as_str);
    if method != Some("tools/call") {
        return handle_mcp_json_rpc(catalog, binding, payload);
    }
    let resp_id = payload.get("id").cloned().unwrap_or(Value::Null);
    let params = payload.get("params").and_then(Value::as_object);
    let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
        return McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            "Invalid params: 'name' is required",
        ));
    };
    let args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    match catalog.invoke_async(binding, name, args).await {
        Ok(data) => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": build_mcp_call_result(name, data)
        })),
        Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            &format!("Unknown tool: {msg}"),
        )),
        Err(err) => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": {
                "content": [{ "type": "text", "text": err.message() }],
                "isError": true,
                "errorCode": err.code(),
            }
        })),
    }
}

fn build_mcp_call_result(tool_name: &str, mut data: Value) -> Value {
    if tool_name == "browser_screenshot"
        && let Some(obj) = data.as_object_mut()
    {
        let raw_b64 = obj.remove("dataBase64").and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s),
            _ => None,
        });
        let mime_type = obj
            .get("mimeType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/png")
            .to_owned();
        let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
        if let Some(b64) = raw_b64 {
            return json!({
                "content": [
                    { "type": "text", "text": text },
                    { "type": "image", "data": b64, "mimeType": mime_type }
                ],
                "structuredContent": data,
                "isError": false
            });
        }
        return json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": data,
            "isError": false
        });
    }
    let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": data,
        "isError": false
    })
}

/// Processes one external `/mcp` JSON-RPC 2.0 request projected strictly from `caller.permissions`.
///
/// Never consults `daemon.tools` and never escalates permissions to daemon owner rights.
pub fn handle_external_mcp_json_rpc(
    catalog: &LyrelToolCatalog,
    caller: &ExternalMcpCaller,
    payload: &Value,
) -> McpHttpReply {
    let id = payload.get("id").cloned();
    let method = match payload.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return McpHttpReply::Json(jsonrpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing method",
            ));
        }
    };

    match method {
        "notifications/initialized" | "notifications/cancelled" => McpHttpReply::Accepted,
        "initialize" => {
            let resp_id = id.unwrap_or(Value::Null);
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "lyrel-mcp",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }
            }))
        }
        "ping" => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": {}
        })),
        "tools/list" => {
            let tools: Vec<Value> = catalog
                .list_external(&caller.permissions)
                .into_iter()
                .map(|t| {
                    let required = external_tool_required_permission(&t);
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                        "annotations": {
                            "lyrelGroup": t.group.as_str(),
                            "requiredPermission": required,
                        }
                    })
                })
                .collect();
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": { "tools": tools }
            }))
        }
        "tools/call" => {
            let resp_id = id.unwrap_or(Value::Null);
            let params = payload.get("params").and_then(Value::as_object);
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    "Invalid params: 'name' is required",
                ));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let target_server_id = args
                .get("serverId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            match catalog.invoke_external(caller, target_server_id.as_deref(), name, args) {
                Ok(data) => {
                    let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
                    McpHttpReply::Json(json!({
                        "jsonrpc": "2.0",
                        "id": resp_id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": data,
                            "isError": false
                        }
                    }))
                }
                Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    &format!("Unknown tool: {msg}"),
                )),
                Err(err) => McpHttpReply::Json(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": err.message() }],
                        "isError": true,
                        "errorCode": err.code(),
                    }
                })),
            }
        }
        other => McpHttpReply::Json(jsonrpc_error(
            id.unwrap_or(Value::Null),
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

/// Async counterpart to [`handle_external_mcp_json_rpc`] used by HTTP `/mcp` so async
/// daemon tools execute without blocking Tokio worker threads.
pub async fn handle_external_mcp_json_rpc_async(
    catalog: &LyrelToolCatalog,
    caller: &ExternalMcpCaller,
    payload: &Value,
) -> McpHttpReply {
    let method = payload.get("method").and_then(Value::as_str);
    if method != Some("tools/call") {
        return handle_external_mcp_json_rpc(catalog, caller, payload);
    }
    let resp_id = payload.get("id").cloned().unwrap_or(Value::Null);
    let params = payload.get("params").and_then(Value::as_object);
    let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
        return McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            "Invalid params: 'name' is required",
        ));
    };
    let args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let target_server_id = args
        .get("serverId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    match catalog
        .invoke_external_async(caller, target_server_id.as_deref(), name, args)
        .await
    {
        Ok(data) => {
            let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": data,
                    "isError": false
                }
            }))
        }
        Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            &format!("Unknown tool: {msg}"),
        )),
        Err(err) => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": {
                "content": [{ "type": "text", "text": err.message() }],
                "isError": true,
                "errorCode": err.code(),
            }
        })),
    }
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}
