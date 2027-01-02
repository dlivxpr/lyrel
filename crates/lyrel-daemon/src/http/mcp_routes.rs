//! External `/mcp` (plus legacy `/mcp/agents`) and internal `/_internal/mcp/agents` /
//! `/api/terminal-activity` HTTP route handlers.

use std::collections::HashSet;

use axum::Json;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::mcp_server::handle_external_mcp_http_request;
use crate::mcp_tools::{McpHttpReply, disable_browser_tools_filter, handle_mcp_json_rpc_async};
use crate::terminal_activity::ActivityError;
use crate::terminal_service::TerminalServiceError;

use super::security_middleware::{constant_time_eq, extract_bearer_token};
use super::{AppContext, json_error, resolve_request_origin};

const MAX_INTERNAL_MCP_BODY_BYTES: usize = 1024 * 1024;
const MAX_TERMINAL_ACTIVITY_BODY_BYTES: usize = 64 * 1024;

pub(crate) async fn external_mcp_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let request_origin = resolve_request_origin(req.headers());
    handle_external_mcp_http_request(&ctx.state.mcp_server, req, request_origin.as_deref()).await
}

pub(crate) async fn external_mcp_subpath_handler(headers: HeaderMap) -> Response {
    // Hard-reject ANY Origin header on external /mcp/* and COMPAT /mcp/agents/* subpaths.
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Browser requests are refused.",
        );
    }
    json_error(StatusCode::NOT_FOUND, "not_found", "MCP endpoint not found")
}

pub(crate) async fn internal_agent_mcp_handler(
    State(ctx): State<AppContext>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on internal MCP endpoint",
        );
    }
    let Some(token) = extract_bearer_token(&headers).map(ToOwned::to_owned) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Internal authentication required",
        );
    };

    let Some(binding) = ctx.state.agents.mcp_tokens().lookup_constant_time(&token) else {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid agent MCP credential",
        );
    };

    let body = match to_bytes(req.into_body(), MAX_INTERNAL_MCP_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "MCP request body exceeds 1 MiB limit",
            );
        }
    };
    let payload: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": serde_json::Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            )
                .into_response();
        }
    };

    let mut effective_binding = binding;
    if !ctx.state.daemon_config.browser_tools_enabled() {
        effective_binding.filter = disable_browser_tools_filter(&effective_binding.filter);
    }

    let method = payload.get("method").and_then(serde_json::Value::as_str);
    if method == Some("tools/call")
        && let Some(params) = payload.get("params").and_then(serde_json::Value::as_object)
        && let Some(tool_name) = params.get("name").and_then(serde_json::Value::as_str)
    {
        let plugin_tools = ctx
            .state
            .agents
            .list_plugin_tools_for_agent(&effective_binding.agent_id);
        if plugin_tools.iter().any(|t| t.descriptor.name == tool_name) {
            let resp_id = payload
                .get("id")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let policy_decision = effective_binding.tool_policy.evaluate(tool_name);
            let reply_val = match policy_decision {
                Ok(crate::agents::ToolPolicyDecision::Allow) => {
                    match ctx
                        .state
                        .agents
                        .invoke_plugin_tool_for_agent(&effective_binding.agent_id, tool_name, args)
                        .await
                    {
                        Ok(res) => {
                            let text_out = res.text.clone().unwrap_or_else(|| {
                                res.structured_content
                                    .as_ref()
                                    .and_then(|v| serde_json::to_string(v).ok())
                                    .unwrap_or_default()
                            });
                            json!({
                                "jsonrpc": "2.0",
                                "id": resp_id,
                                "result": {
                                    "content": [{ "type": "text", "text": text_out }],
                                    "structuredContent": res.structured_content,
                                    "isError": res.is_error,
                                }
                            })
                        }
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": resp_id,
                            "result": {
                                "content": [{ "type": "text", "text": err.to_string() }],
                                "isError": true,
                                "errorCode": err.code(),
                            }
                        }),
                    }
                }
                Ok(crate::agents::ToolPolicyDecision::Ask) => json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": format!("Tool '{tool_name}' requires explicit user approval") }],
                        "isError": true,
                        "errorCode": "permission_required",
                    }
                }),
                Ok(crate::agents::ToolPolicyDecision::Deny { message }) => json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                        "errorCode": "tool_denied",
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": err.to_string() }],
                        "isError": true,
                        "errorCode": "invalid_tool_policy",
                    }
                }),
            };
            return (StatusCode::OK, Json(reply_val)).into_response();
        }
    }

    match handle_mcp_json_rpc_async(&ctx.state.tool_catalog, &effective_binding, &payload).await {
        McpHttpReply::Accepted => StatusCode::ACCEPTED.into_response(),
        McpHttpReply::Json(mut val) => {
            if method == Some("tools/list") {
                let plugin_tools = ctx
                    .state
                    .agents
                    .list_plugin_tools_for_agent(&effective_binding.agent_id);
                if !plugin_tools.is_empty()
                    && let Some(arr) = val
                        .pointer_mut("/result/tools")
                        .and_then(serde_json::Value::as_array_mut)
                {
                    let existing: HashSet<String> = arr
                        .iter()
                        .filter_map(|t| {
                            t.get("name")
                                .and_then(serde_json::Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .collect();
                    for tool in plugin_tools {
                        if !existing.contains(&tool.descriptor.name) {
                            arr.push(json!({
                                "name": tool.descriptor.name,
                                "title": tool.descriptor.title,
                                "description": tool.descriptor.description,
                                "inputSchema": tool.descriptor.input_schema,
                                "annotations": {
                                    "lyrelGroup": "plugin",
                                    "pluginId": tool.plugin_id,
                                }
                            }));
                        }
                    }
                }
            }
            (StatusCode::OK, Json(val)).into_response()
        }
    }
}

pub(crate) async fn terminal_activity_method_guard(headers: HeaderMap) -> Response {
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on /api/terminal-activity",
        );
    }
    json_error(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Only POST is supported on /api/terminal-activity",
    )
}

pub(crate) async fn terminal_activity_handler(
    State(ctx): State<AppContext>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on /api/terminal-activity",
        );
    }

    let header_token = extract_bearer_token(&headers)
        .or_else(|| {
            headers
                .get("x-lyrel-activity-token")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            headers
                .get("x-paseo-activity-token")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned);

    let body = match to_bytes(req.into_body(), MAX_TERMINAL_ACTIVITY_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Terminal activity body exceeds 64 KiB limit",
            );
        }
    };
    if body.is_empty() {
        return if header_token.is_none() {
            json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Terminal activity token required",
            )
        } else {
            json_error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Invalid terminalId or activity token",
            )
        };
    }
    let payload: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return if header_token.is_none() {
                json_error(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "Terminal activity token required",
                )
            } else {
                json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    &format!("Invalid JSON payload: {err}"),
                )
            };
        }
    };

    let token = header_token.or_else(|| {
        payload
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });

    let Some(token) = token else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Terminal activity token required",
        );
    };

    let Some(terminal_id) = payload
        .get("terminalId")
        .or_else(|| payload.get("terminal_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_terminal_id",
            "terminalId is required",
        );
    };

    let Some(event) = payload
        .get("event")
        .or_else(|| payload.get("state"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_event",
            "event is required",
        );
    };

    if !ctx
        .state
        .terminals
        .activity()
        .verify_token_constant_time(terminal_id, &token)
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid terminalId or activity token",
        );
    }

    match ctx
        .state
        .terminals
        .record_activity_event(terminal_id, event)
    {
        Ok(transition) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "terminalId": terminal_id,
                "activity": transition.snapshot,
                "stateChanged": transition.state_changed,
                "attentionChanged": transition.attention_changed,
            })),
        )
            .into_response(),
        Err(TerminalServiceError::Activity(ActivityError::InvalidEvent(ev))) => json_error(
            StatusCode::BAD_REQUEST,
            "invalid_activity_event",
            &format!("Unsupported terminal activity event: {ev}"),
        ),
        Err(err) => json_error(StatusCode::NOT_FOUND, err.code(), &err.to_string()),
    }
}

pub(crate) async fn internal_boundary_handler(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = extract_bearer_token(&headers) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Internal authentication required",
        );
    };
    let Some(expected) = ctx.config.internal_token.as_deref() else {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid internal credential",
        );
    };
    if !constant_time_eq(expected.as_bytes(), token.as_bytes()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid internal credential",
        );
    }
    json_error(
        StatusCode::NOT_FOUND,
        "not_implemented",
        "Internal endpoint placeholder not yet enabled",
    )
}
