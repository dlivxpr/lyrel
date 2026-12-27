//! `127.0.0.1` random-port `/_internal/opencode` loopback tool bridge.
//!
//! Enforces:
//! - Loopback-only binding (`127.0.0.1:0`) and loopback `Host` header check
//! - `32B` OS CSPRNG bearer token compared in constant time
//! - Hard rejection of ANY `Origin` header (`403 origin_not_allowed`)
//! - `1 MiB` request body cap (`413 payload_too_large`)
//! - Backing directly from [`LyrelToolCatalog`] with per-session [`ToolFilter`] & [`ToolPolicy`]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, HOST, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agent_types::{AgentProviderError, ToolPolicy, ToolPolicyDecision};
use crate::tool_catalog::{
    AgentMcpBinding, LyrelToolCatalog, McpHttpReply, ToolCallError, ToolFilter, handle_mcp_json_rpc,
};

/// Base route prefix for the internal OpenCode loopback tool bridge.
pub const OPENCODE_BRIDGE_PREFIX: &str = "/_internal/opencode";

/// Hard request body limit enforced on all `/_internal/opencode` routes (`1 MiB`).
pub const OPENCODE_BRIDGE_MAX_BODY_BYTES: usize = 1024 * 1024;

/// Length of the OS CSPRNG raw bearer token in bytes (`32B`).
pub const OPENCODE_BRIDGE_TOKEN_BYTES: usize = 32;

#[derive(Clone)]
struct BridgeState {
    token_hash: [u8; 32],
    catalog: Arc<LyrelToolCatalog>,
    sessions: Arc<Mutex<HashMap<String, AgentMcpBinding>>>,
    structured_outputs: Arc<Mutex<HashMap<String, Vec<Value>>>>,
}

/// Running loopback-only `/_internal/opencode` HTTP tool bridge server.
pub struct OpenCodeLoopbackBridge {
    local_addr: SocketAddr,
    token: String,
    base_url: String,
    sessions: Arc<Mutex<HashMap<String, AgentMcpBinding>>>,
    structured_outputs: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl OpenCodeLoopbackBridge {
    /// Binds to `127.0.0.1:0`, generates a `32B` CSPRNG bearer token, and starts serving.
    pub async fn start(catalog: Arc<LyrelToolCatalog>) -> Result<Self, AgentProviderError> {
        let mut raw_token = [0u8; OPENCODE_BRIDGE_TOKEN_BYTES];
        getrandom::fill(&mut raw_token).map_err(|err| AgentProviderError::Other {
            code: "opencode_bridge_rng_failed",
            message: format!("Failed to generate 32B CSPRNG bridge token: {err}"),
        })?;
        let token = URL_SAFE_NO_PAD.encode(raw_token);
        let token_hash = hash_token(&token);

        let listener =
            TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|err| AgentProviderError::Other {
                    code: "opencode_bridge_bind_failed",
                    message: format!(
                        "Failed to bind loopback OpenCode bridge on 127.0.0.1:0: {err}"
                    ),
                })?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| AgentProviderError::Other {
                code: "opencode_bridge_bind_failed",
                message: format!("Failed to read bound OpenCode bridge address: {err}"),
            })?;
        let base_url = format!(
            "http://127.0.0.1:{}{OPENCODE_BRIDGE_PREFIX}",
            local_addr.port()
        );

        let sessions = Arc::new(Mutex::new(HashMap::new()));
        let structured_outputs = Arc::new(Mutex::new(HashMap::new()));
        let state = BridgeState {
            token_hash,
            catalog,
            sessions: Arc::clone(&sessions),
            structured_outputs: Arc::clone(&structured_outputs),
        };

        let app = Router::new()
            .route("/_internal/opencode/health", get(health_handler))
            .route(
                "/_internal/opencode/tools/list",
                get(tools_list_get_handler).post(tools_list_post_handler),
            )
            .route("/_internal/opencode/tools/call", post(tools_call_handler))
            .route(
                "/_internal/opencode/permission/assert",
                post(permission_assert_handler),
            )
            .route(
                "/_internal/opencode/structured-output",
                post(structured_output_handler),
            )
            .route("/_internal/opencode/mcp", post(mcp_handler))
            .with_state(state.clone())
            .layer(middleware::from_fn_with_state(state, auth_guard_middleware));

        let shutdown = CancellationToken::new();
        let serve_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    serve_shutdown.cancelled().await;
                })
                .await;
        });

        Ok(Self {
            local_addr,
            token,
            base_url,
            sessions,
            structured_outputs,
            shutdown,
            task,
        })
    }

    /// Returns the bound loopback socket address (`127.0.0.1:<random>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the base URL including `/_internal/opencode`.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the `32B` base64url CSPRNG bearer token required for all bridge requests.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Registers a scoped tool binding for one OpenCode session.
    pub fn register_session(
        &self,
        session_id: &str,
        agent_id: &str,
        filter: ToolFilter,
        tool_policy: ToolPolicy,
    ) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                session_id.to_owned(),
                AgentMcpBinding {
                    agent_id: agent_id.to_owned(),
                    filter,
                    tool_policy,
                },
            );
    }

    /// Updates the [`ToolPolicy`] for an active registered OpenCode session.
    pub fn update_session_policy(&self, session_id: &str, tool_policy: ToolPolicy) {
        if let Some(binding) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(session_id)
        {
            binding.tool_policy = tool_policy;
        }
    }

    /// Removes a session's bridge binding.
    pub fn revoke_session(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id)
            .is_some()
    }

    /// Returns captured structured outputs emitted by the ESM bridge for `session_id`.
    pub fn structured_outputs(&self, session_id: &str) -> Vec<Value> {
        self.structured_outputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Requests shutdown without requiring exclusive ownership of the bridge handle.
    pub fn request_shutdown(&self) {
        self.shutdown.cancel();
    }

    /// Stops the loopback bridge server gracefully.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

async fn auth_guard_middleware(
    State(state): State<BridgeState>,
    req: Request,
    next: Next,
) -> Response {
    let headers = req.headers();
    // 1. Loopback-only Host check (blocks DNS rebinding).
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    if !is_loopback_host_header(host) {
        return json_error(
            StatusCode::FORBIDDEN,
            "host_not_allowed",
            "Only loopback Host headers are allowed on /_internal/opencode",
        );
    }
    // 2. Hard-reject ANY Origin header.
    if headers.contains_key(ORIGIN) {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin header is not permitted on /_internal/opencode",
        );
    }
    // 3. Require valid 32B CSPRNG bearer token compared in constant time.
    let Some(candidate) = extract_bearer_token(headers) else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Bearer authentication required",
        );
    };
    let candidate_hash = hash_token(candidate);
    if !constant_time_eq_32(&state.token_hash, &candidate_hash) {
        return json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid OpenCode bridge credential",
        );
    }
    next.run(req).await
}

async fn health_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "bridge": OPENCODE_BRIDGE_PREFIX,
            "maxBodyBytes": OPENCODE_BRIDGE_MAX_BODY_BYTES,
        })),
    )
}

async fn tools_list_get_handler(State(state): State<BridgeState>, headers: HeaderMap) -> Response {
    let Some(session_id) = headers
        .get("x-lyrel-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_session_id",
            "x-lyrel-session-id header is required",
        );
    };
    reply_tools_list(&state, session_id)
}

async fn tools_list_post_handler(State(state): State<BridgeState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let payload = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(session_id) = resolve_session_id(&headers, &payload) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_session_id",
            "sessionId is required",
        );
    };
    reply_tools_list(&state, &session_id)
}

fn reply_tools_list(state: &BridgeState, session_id: &str) -> Response {
    let Some(binding) = lookup_session(state, session_id) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "Unknown OpenCode bridge session",
        );
    };
    let tools: Vec<Value> = state
        .catalog
        .list_filtered(&binding.filter)
        .into_iter()
        .map(|t| {
            json!({
                "name": t.name,
                "group": t.group.as_str(),
                "description": t.description,
                "inputSchema": t.input_schema,
                "loadMode": t.load_mode,
            })
        })
        .collect();
    (StatusCode::OK, Json(json!({ "tools": tools }))).into_response()
}

async fn permission_assert_handler(State(state): State<BridgeState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let payload = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(session_id) = resolve_session_id(&headers, &payload) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_session_id",
            "sessionId is required",
        );
    };
    let Some(binding) = lookup_session(&state, &session_id) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "Unknown OpenCode bridge session",
        );
    };
    let Some(tool_name) = payload.get("toolName").and_then(Value::as_str) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "toolName is required",
        );
    };
    if state
        .catalog
        .get_filtered(tool_name, &binding.filter)
        .is_none()
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "decision": "deny",
                "code": "tool_not_found",
                "message": format!("Tool '{tool_name}' is not available for this session"),
            })),
        )
            .into_response();
    }
    match binding.tool_policy.evaluate(tool_name) {
        Ok(ToolPolicyDecision::Allow) => (
            StatusCode::OK,
            Json(json!({ "decision": "allow", "toolName": tool_name })),
        )
            .into_response(),
        Ok(ToolPolicyDecision::Ask) => (
            StatusCode::OK,
            Json(json!({
                "decision": "ask",
                "code": "permission_required",
                "toolName": tool_name,
                "message": format!("Tool '{tool_name}' requires user approval"),
            })),
        )
            .into_response(),
        Ok(ToolPolicyDecision::Deny { message }) => (
            StatusCode::OK,
            Json(json!({
                "decision": "deny",
                "code": "tool_denied",
                "toolName": tool_name,
                "message": message,
            })),
        )
            .into_response(),
        Err(err) => json_error(StatusCode::BAD_REQUEST, err.code(), &err.to_string()),
    }
}

async fn tools_call_handler(State(state): State<BridgeState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let payload = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(session_id) = resolve_session_id(&headers, &payload) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_session_id",
            "sessionId is required",
        );
    };
    let Some(binding) = lookup_session(&state, &session_id) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "Unknown OpenCode bridge session",
        );
    };
    let Some(name) = payload.get("name").and_then(Value::as_str) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "name is required",
        );
    };
    let args = payload
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    match state.catalog.invoke(&binding, name, args) {
        Ok(result) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "result": result,
            })),
        )
            .into_response(),
        Err(ToolCallError::NotFound(msg)) => {
            json_error(StatusCode::NOT_FOUND, "tool_not_found", &msg)
        }
        Err(err) => {
            let status = match err {
                ToolCallError::Denied { .. } | ToolCallError::ApprovalRequired { .. } => {
                    StatusCode::FORBIDDEN
                }
                ToolCallError::PolicyInvalid(_) => StatusCode::BAD_REQUEST,
                ToolCallError::ExecutionFailed(_)
                | ToolCallError::ExecutionFailedWithCode { .. } => {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
                ToolCallError::NotFound(_) => StatusCode::NOT_FOUND,
            };
            json_error(status, err.code(), &err.message())
        }
    }
}

async fn structured_output_handler(State(state): State<BridgeState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let payload = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(session_id) = resolve_session_id(&headers, &payload) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_session_id",
            "sessionId is required",
        );
    };
    if lookup_session(&state, &session_id).is_none() {
        return json_error(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "Unknown OpenCode bridge session",
        );
    }
    let output = payload.get("output").cloned().unwrap_or(Value::Null);
    let mut guard = state
        .structured_outputs
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entries = guard.entry(session_id.clone()).or_default();
    entries.push(output);
    let count = entries.len();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "sessionId": session_id,
            "count": count,
        })),
    )
        .into_response()
}

async fn mcp_handler(State(state): State<BridgeState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let payload = match read_json_body(req).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(session_id) = resolve_session_id(&headers, &payload) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "missing_session_id",
            "x-lyrel-session-id header or sessionId field is required",
        );
    };
    let Some(binding) = lookup_session(&state, &session_id) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "Unknown OpenCode bridge session",
        );
    };
    match handle_mcp_json_rpc(&state.catalog, &binding, &payload) {
        McpHttpReply::Accepted => StatusCode::ACCEPTED.into_response(),
        McpHttpReply::Json(val) => (StatusCode::OK, Json(val)).into_response(),
    }
}

async fn read_json_body(req: Request) -> Result<Value, Response> {
    let body = to_bytes(req.into_body(), OPENCODE_BRIDGE_MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Request body exceeds 1 MiB limit",
            )
        })?;
    serde_json::from_slice(&body).map_err(|err| {
        json_error(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            &format!("Invalid JSON payload: {err}"),
        )
    })
}

fn lookup_session(state: &BridgeState, session_id: &str) -> Option<AgentMcpBinding> {
    state
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session_id)
        .cloned()
}

fn resolve_session_id(headers: &HeaderMap, payload: &Value) -> Option<String> {
    if let Some(h) = headers
        .get("x-lyrel-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(h.to_owned());
    }
    payload
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn is_loopback_host_header(raw: Option<&str>) -> bool {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let host = if let Some(rest) = raw.strip_prefix('[') {
        match rest.find(']') {
            Some(end) => {
                let trailing = &rest[end + 1..];
                if !trailing.is_empty() {
                    let Some(port_str) = trailing.strip_prefix(':') else {
                        return false;
                    };
                    if port_str.parse::<u16>().is_err() {
                        return false;
                    }
                }
                &rest[..end]
            }
            None => return false,
        }
    } else if let Some((h, port_str)) = raw.split_once(':') {
        if port_str.parse::<u16>().is_err() {
            return false;
        }
        h
    } else {
        raw
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

fn hash_token(token: &str) -> [u8; 32] {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": code,
            "message": message,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_header_rejects_ipv6_suffix_spoofing() {
        assert!(is_loopback_host_header(Some("127.0.0.1:1234")));
        assert!(is_loopback_host_header(Some("localhost:8080")));
        assert!(is_loopback_host_header(Some("[::1]:8080")));
        assert!(is_loopback_host_header(Some("[::1]")));
        assert!(!is_loopback_host_header(Some("[::1].evil.com")));
        assert!(!is_loopback_host_header(Some("[::1].evil.com:8080")));
        assert!(!is_loopback_host_header(Some("[::1]:notaport")));
    }
}
