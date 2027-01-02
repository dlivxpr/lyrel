//! Unified authenticated WebSocket Session RPC client for `lyrel-cli`.
//!
//! Uses per-host Ed25519 device keys from [`crate::host_keys::load_or_create_host_keypair`] to
//! complete the `hello` -> `hello.challenge` -> `hello.proof` -> `server_info` handshake.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::pid_lock::{is_lock_owner_running, read_pid_lock};
use lyrel_protocol::capabilities::ClientCapabilities;
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::{
    DeviceKeyAlg, HelloClientInfo, HelloClientPlatform, WsClientType, WsHelloAuth, WsHelloDevice,
    WsHelloMessage, WsHelloProofMessage, WsInboundEnvelope, WsOutboundEnvelope,
    decode_outbound_envelope,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use uuid::Uuid;

use crate::exit_code::CliError;
use crate::host_keys::{load_or_create_host_keypair, normalize_host_target};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Resolved daemon WebSocket endpoint plus normalized host identifier for per-host key lookup.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    /// Canonical `host:port` key used to scope `$LYREL_HOME/client-keypair.json.hosts/`.
    pub host_key: String,
    /// Full WebSocket URL (`ws://...` or `wss://...`).
    pub ws_url: String,
    /// `true` when connecting via explicit `--host`, `false` when using local `lyrel.pid`.
    pub is_remote: bool,
}

/// Resolves the target daemon WS endpoint from explicit `--host` override or local `$LYREL_HOME/lyrel.pid`.
pub fn resolve_ws_target(
    home: &Path,
    host_override: Option<&str>,
) -> Result<ResolvedTarget, CliError> {
    if let Some(raw) = host_override {
        let host_key = normalize_host_target(raw)?;
        let ws_url = build_ws_url(raw, &host_key)?;
        return Ok(ResolvedTarget {
            host_key,
            ws_url,
            is_remote: true,
        });
    }

    let lock = read_pid_lock(home)
        .map_err(|err| CliError::runtime("PID_LOCK_ERROR", err.to_string()))?
        .filter(is_lock_owner_running)
        .ok_or_else(|| {
            CliError::not_found(
                "DAEMON_NOT_RUNNING",
                format!("no running Lyrel daemon found in {}", home.display()),
            )
        })?;

    let listen = lock.listen.ok_or_else(|| {
        CliError::runtime("DAEMON_NO_LISTEN", "daemon lock has no listen address yet")
    })?;
    let host_key = normalize_host_target(&listen)?;
    let ws_url = format!("ws://{host_key}/ws");
    Ok(ResolvedTarget {
        host_key,
        ws_url,
        is_remote: false,
    })
}

fn build_ws_url(raw: &str, normalized_host_port: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).map_err(|err| {
            CliError::usage(
                "INVALID_HOST_TARGET",
                format!("invalid host '{trimmed}': {err}"),
            )
        })?;
        let scheme = match parsed.scheme() {
            "https" | "wss" => "wss",
            "http" | "ws" => "ws",
            other => {
                return Err(CliError::usage(
                    "INVALID_HOST_TARGET",
                    format!("unsupported scheme '{other}'"),
                ));
            }
        };
        let path = parsed.path();
        if path.is_empty() || path == "/" {
            Ok(format!("{scheme}://{normalized_host_port}/ws"))
        } else {
            Ok(format!("{scheme}://{normalized_host_port}{path}"))
        }
    } else {
        Ok(format!("ws://{normalized_host_port}/ws"))
    }
}

/// Authenticated WebSocket Session RPC client talking to a live Lyrel daemon.
pub struct DaemonRpcClient {
    ws: WsStream,
    /// Target host (`host:port`).
    pub target: String,
    /// Remote daemon `serverId` from `server_info`.
    pub server_id: Option<String>,
    /// Assigned public session ID from `server_info`.
    pub session_id: Option<String>,
    /// Authenticated principal account ID from `server_info`.
    pub account_id: Option<String>,
    /// `true` when connecting via explicit `--host`, `false` when using local `lyrel.pid`.
    pub is_remote: bool,
}

impl DaemonRpcClient {
    /// Connects and authenticates using the per-host Ed25519 keypair under `$LYREL_HOME/client-keypair.json.hosts/`.
    pub async fn connect(home: &Path, host_override: Option<&str>) -> Result<Self, CliError> {
        let resolved = resolve_ws_target(home, host_override)?;
        let keypair = load_or_create_host_keypair(home, &resolved.host_key)?;

        let (mut ws, _resp) =
            tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, connect_async(&resolved.ws_url))
                .await
                .map_err(|_| {
                    CliError::runtime(
                        "CONNECT_TIMEOUT",
                        format!("timed out connecting to {}", resolved.ws_url),
                    )
                })?
                .map_err(|err| {
                    CliError::runtime(
                        "CONNECT_FAILED",
                        format!("failed connecting to {}: {err}", resolved.ws_url),
                    )
                })?;

        let auth = std::env::var("LYREL_PASSWORD")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|password| WsHelloAuth::Password { password });
        let invite = std::env::var("LYREL_INVITE").ok().filter(|s| !s.is_empty());

        let hello = WsHelloMessage {
            session_permissions: None,
            routed: None,
            host_link: None,
            producer: None,
            client_id: format!("lyrel-cli-{}", Uuid::new_v4().simple()),
            client_type: WsClientType::Cli,
            protocol_version: i64::from(WS_PROTOCOL_VERSION),
            auth,
            device: Some(WsHelloDevice {
                alg: DeviceKeyAlg::Ed25519,
                public_key_b64: keypair.public_key_b64.clone(),
                label: Some("lyrel-cli".to_owned()),
            }),
            invite,
            app_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            client_info: Some(HelloClientInfo {
                name: Some("lyrel-cli".to_owned()),
                platform: Some(current_platform()),
                app_kind: Some("cli".to_owned()),
                ..HelloClientInfo::default()
            }),
            capabilities: Some(ClientCapabilities {
                owned_subscriptions: Some(true),
                evolvable_hello_rejection: Some(true),
                ..ClientCapabilities::default()
            }),
        };

        send_envelope(&mut ws, &WsInboundEnvelope::Hello(Box::new(hello))).await?;

        let deadline = tokio::time::Instant::now() + DEFAULT_CONNECT_TIMEOUT;
        let mut server_id: Option<String> = None;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CliError::runtime(
                    "HANDSHAKE_TIMEOUT",
                    "timed out waiting for daemon hello admission",
                ));
            }
            let frame = tokio::time::timeout(remaining, ws.next())
                .await
                .map_err(|_| {
                    CliError::runtime(
                        "HANDSHAKE_TIMEOUT",
                        "timed out waiting for daemon hello admission",
                    )
                })?;

            match frame {
                Some(Ok(WsMessage::Text(text))) => {
                    let env = decode_outbound_envelope(text.as_str()).map_err(|err| {
                        CliError::runtime("INVALID_PROTOCOL", format!("bad envelope: {err}"))
                    })?;
                    match env {
                        WsOutboundEnvelope::HelloChallenge(ch) => {
                            let srv_id = ch.server_id.as_deref().unwrap_or("");
                            if !srv_id.is_empty() {
                                server_id = Some(srv_id.to_owned());
                            }
                            let signature_b64 = keypair.sign_challenge(
                                srv_id,
                                &ch.daemon_public_key_b64,
                                &ch.nonce,
                            );
                            let proof = WsHelloProofMessage {
                                alg: DeviceKeyAlg::Ed25519,
                                signature_b64,
                            };
                            send_envelope(&mut ws, &WsInboundEnvelope::HelloProof(proof)).await?;
                        }
                        WsOutboundEnvelope::HelloRejected(rej) => {
                            let msg = rej.message.unwrap_or_else(|| {
                                format!("authentication rejected: {}", rej.reason)
                            });
                            return Err(map_hello_rejection(&rej.reason, msg));
                        }
                        WsOutboundEnvelope::Session { message } => {
                            let val: Value =
                                serde_json::from_str(message.get()).map_err(|err| {
                                    CliError::runtime("INVALID_PROTOCOL", err.to_string())
                                })?;
                            if val.get("type").and_then(Value::as_str) == Some("status")
                                && val
                                    .get("payload")
                                    .and_then(|p| p.get("status"))
                                    .and_then(Value::as_str)
                                    == Some("server_info")
                            {
                                let payload = &val["payload"];
                                if let Some(s) = payload.get("serverId").and_then(Value::as_str) {
                                    server_id = Some(s.to_owned());
                                }
                                let session_id = payload
                                    .get("sessionId")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned);
                                let account_id = payload
                                    .get("accountId")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned);
                                return Ok(Self {
                                    ws,
                                    target: resolved.host_key,
                                    server_id,
                                    session_id,
                                    account_id,
                                    is_remote: resolved.is_remote,
                                });
                            }
                        }
                        WsOutboundEnvelope::Pong => {}
                    }
                }
                Some(Ok(WsMessage::Close(frame))) => {
                    if let Some(cf) = frame {
                        let code = u16::from(cf.code);
                        let reason = cf.reason.to_string();
                        if code == DaemonCloseCode::DaemonAuthFailed.code()
                            || reason.to_ascii_lowercase().contains("auth")
                            || reason.to_ascii_lowercase().contains("password")
                        {
                            return Err(CliError::auth_denied("AUTH_FAILED", reason));
                        }
                        return Err(CliError::runtime(
                            "CONNECTION_CLOSED",
                            format!("daemon closed connection ({code}): {reason}"),
                        ));
                    }
                    return Err(CliError::runtime(
                        "CONNECTION_CLOSED",
                        "daemon closed connection during handshake",
                    ));
                }
                Some(Ok(WsMessage::Ping(payload))) => {
                    let _ = ws.send(WsMessage::Pong(payload)).await;
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => {
                    return Err(CliError::runtime(
                        "WS_ERROR",
                        format!("websocket error during handshake: {err}"),
                    ));
                }
                None => {
                    return Err(CliError::runtime(
                        "CONNECTION_CLOSED",
                        "daemon closed connection during handshake",
                    ));
                }
            }
        }
    }

    /// Sends a session RPC request JSON object and waits for its matching response payload.
    pub async fn request(&mut self, mut msg: Value) -> Result<Value, CliError> {
        let request_id = ensure_request_id(&mut msg);
        self.send_session_json(&msg).await?;

        let deadline = tokio::time::Instant::now() + DEFAULT_RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CliError::runtime(
                    "RPC_TIMEOUT",
                    format!("timed out waiting for response to {request_id}"),
                ));
            }
            let val = self.recv_session_json(remaining).await?;
            let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            let payload = val.get("payload").unwrap_or(&Value::Null);
            let resp_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if resp_id != request_id {
                continue;
            }
            if msg_type == "rpc_error" {
                let code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("rpc_error");
                let message = payload
                    .get("error")
                    .or_else(|| payload.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("remote RPC failed");
                return Err(CliError::from_daemon_code(code, message));
            }
            return Ok(payload.clone());
        }
    }

    /// Sends one Session RPC request and waits for the correlated `expected_response_type` payload.
    ///
    /// Automatically converts matching `rpc_error` frames into [`CliError`] while ignoring
    /// unrelated events and stray empty-`requestId` errors.
    pub async fn request_typed(
        &mut self,
        msg_type: &str,
        mut fields: Map<String, Value>,
        expected_response_type: &str,
    ) -> Result<Value, CliError> {
        let req_id = next_request_id();
        fields.insert("type".to_owned(), Value::String(msg_type.to_owned()));
        fields.insert("requestId".to_owned(), Value::String(req_id.clone()));
        self.send_session_json(&Value::Object(fields)).await?;

        let deadline = tokio::time::Instant::now() + DEFAULT_RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CliError::runtime(
                    "RPC_TIMEOUT",
                    format!("timed out waiting for response to '{msg_type}'"),
                ));
            }
            let msg = self.recv_session_json(remaining).await?;
            let Some(tag) = msg.get("type").and_then(Value::as_str) else {
                continue;
            };
            let payload = msg.get("payload").unwrap_or(&Value::Null);
            let resp_req_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if tag == "rpc_error" && resp_req_id == req_id {
                let code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("rpc_error");
                let err_msg = payload
                    .get("error")
                    .or_else(|| payload.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("daemon RPC failed");
                return Err(CliError::from_daemon_code(code, err_msg));
            }
            if tag == expected_response_type && resp_req_id == req_id {
                return Ok(payload.clone());
            }
        }
    }

    /// Sends a streaming Session RPC request, collecting all `update_type` frames until `done_type`.
    pub async fn request_stream(
        &mut self,
        msg_type: &str,
        mut fields: Map<String, Value>,
        update_type: &str,
        done_type: &str,
    ) -> Result<(Vec<Value>, Value), CliError> {
        let req_id = next_request_id();
        fields.insert("type".to_owned(), Value::String(msg_type.to_owned()));
        fields.insert("requestId".to_owned(), Value::String(req_id.clone()));
        self.send_session_json(&Value::Object(fields)).await?;

        let mut updates = Vec::new();
        let deadline = tokio::time::Instant::now() + DEFAULT_RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CliError::runtime(
                    "RPC_TIMEOUT",
                    format!("timed out waiting for streaming response to '{msg_type}'"),
                ));
            }
            let msg = self.recv_session_json(remaining).await?;
            let Some(tag) = msg.get("type").and_then(Value::as_str) else {
                continue;
            };
            let payload = msg.get("payload").unwrap_or(&Value::Null);
            let resp_req_id = payload
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if tag == "rpc_error" && resp_req_id == req_id {
                let code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("rpc_error");
                let err_msg = payload
                    .get("error")
                    .or_else(|| payload.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("daemon RPC failed");
                return Err(CliError::from_daemon_code(code, err_msg));
            }
            if tag == update_type && resp_req_id == req_id {
                updates.push(payload.clone());
            } else if tag == done_type && resp_req_id == req_id {
                return Ok((updates, payload.clone()));
            }
        }
    }

    /// Sends a session message that does not emit a request/response reply (e.g. `terminal_input`).
    pub async fn send_fire_and_forget(&mut self, msg: Value) -> Result<(), CliError> {
        self.send_session_json(&msg).await
    }

    /// Waits for the next session JSON event up to `timeout`. Returns `Ok(None)` on timeout.
    pub async fn try_recv_event(&mut self, timeout: Duration) -> Result<Option<Value>, CliError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            match tokio::time::timeout(remaining, self.ws.next()).await {
                Err(_) => return Ok(None),
                Ok(Some(Ok(WsMessage::Text(text)))) => {
                    let env = decode_outbound_envelope(text.as_str()).map_err(|err| {
                        CliError::runtime("INVALID_PROTOCOL", format!("bad envelope: {err}"))
                    })?;
                    if let WsOutboundEnvelope::Session { message } = env {
                        let val: Value = serde_json::from_str(message.get()).map_err(|err| {
                            CliError::runtime("INVALID_PROTOCOL", err.to_string())
                        })?;
                        return Ok(Some(val));
                    }
                }
                Ok(Some(Ok(WsMessage::Ping(payload)))) => {
                    let _ = self.ws.send(WsMessage::Pong(payload)).await;
                }
                Ok(Some(Ok(WsMessage::Close(_)))) | Ok(None) => {
                    return Err(CliError::runtime(
                        "CONNECTION_CLOSED",
                        "daemon closed connection",
                    ));
                }
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(err))) => {
                    return Err(CliError::runtime("WS_ERROR", err.to_string()));
                }
            }
        }
    }

    /// Gracefully closes the WebSocket stream.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }

    async fn send_session_json(&mut self, msg: &Value) -> Result<(), CliError> {
        let raw_str = serde_json::to_string(msg)
            .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
        let raw = RawValue::from_string(raw_str)
            .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
        send_envelope(&mut self.ws, &WsInboundEnvelope::Session { message: raw }).await
    }

    async fn recv_session_json(&mut self, timeout: Duration) -> Result<Value, CliError> {
        let started = Instant::now();
        loop {
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return Err(CliError::runtime(
                    "RPC_TIMEOUT",
                    "timed out waiting for daemon response",
                ));
            }
            let remaining = timeout - elapsed;
            match tokio::time::timeout(remaining, self.ws.next()).await {
                Err(_) => {
                    return Err(CliError::runtime(
                        "RPC_TIMEOUT",
                        "timed out waiting for daemon response",
                    ));
                }
                Ok(Some(Ok(WsMessage::Text(text)))) => {
                    let env = decode_outbound_envelope(text.as_str()).map_err(|err| {
                        CliError::runtime("INVALID_PROTOCOL", format!("bad envelope: {err}"))
                    })?;
                    if let WsOutboundEnvelope::Session { message } = env {
                        return serde_json::from_str(message.get())
                            .map_err(|err| CliError::runtime("INVALID_PROTOCOL", err.to_string()));
                    }
                }
                Ok(Some(Ok(WsMessage::Ping(payload)))) => {
                    let _ = self.ws.send(WsMessage::Pong(payload)).await;
                }
                Ok(Some(Ok(WsMessage::Close(cf)))) => {
                    let (code, reason) = cf
                        .map(|c| (u16::from(c.code), c.reason.to_string()))
                        .unwrap_or_else(|| (0, "daemon closed connection".to_owned()));
                    if code == DaemonCloseCode::DaemonAuthFailed.code() {
                        return Err(CliError::auth_denied("AUTH_FAILED", reason));
                    }
                    return Err(CliError::runtime(
                        "CONNECTION_CLOSED",
                        format!("daemon closed connection ({code}): {reason}"),
                    ));
                }
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(err))) => {
                    return Err(CliError::runtime("WS_ERROR", err.to_string()));
                }
                Ok(None) => {
                    return Err(CliError::runtime(
                        "CONNECTION_CLOSED",
                        "daemon closed connection",
                    ));
                }
            }
        }
    }
}

/// Runs an async closure against a connected [`DaemonRpcClient`] on a current-thread Tokio runtime.
pub fn with_daemon_rpc<T, F, Fut>(
    home: &Path,
    host_override: Option<&str>,
    f: F,
) -> Result<T, CliError>
where
    F: FnOnce(DaemonRpcClient) -> Fut,
    Fut: std::future::Future<Output = Result<T, CliError>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| CliError::runtime("RUNTIME_INIT_FAILED", err.to_string()))?;
    rt.block_on(async move {
        let client = DaemonRpcClient::connect(home, host_override).await?;
        f(client).await
    })
}

/// Sends a single request-response RPC and returns the response `payload`.
pub fn rpc_call(home: &Path, host_override: Option<&str>, msg: Value) -> Result<Value, CliError> {
    with_daemon_rpc(home, host_override, move |mut client| async move {
        let res = client.request(msg).await;
        client.close().await;
        res
    })
}

/// Maps `hello.rejected` reasons strictly to auth-denied exit code `3`.
pub fn map_hello_rejection(reason: &str, message: String) -> CliError {
    let code = reason.trim().to_ascii_uppercase();
    if reason == "incompatible_protocol" {
        return CliError::runtime(code, message);
    }
    CliError::auth_denied(code, message)
}

/// Extracts an optional wire error `{ code, message }` from a response payload.
pub fn check_wire_error(payload: &Value) -> Result<(), CliError> {
    let Some(err) = payload.get("error") else {
        return Ok(());
    };
    if err.is_null() {
        return Ok(());
    }
    if let Some(msg) = err.as_str() {
        return Err(CliError::runtime("REMOTE_ERROR", msg));
    }
    if let Some(obj) = err.as_object() {
        let code = obj
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("REMOTE_ERROR");
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("operation failed");
        return Err(CliError::from_daemon_code(code, message));
    }
    Ok(())
}

/// Resolves the caller's agent ID from `LYREL_AGENT_ID` with backward-compat fallback to
/// `PASEO_AGENT_ID`. Missing or blank values return exit code `2` (`MISSING_AGENT_ID`).
pub fn resolve_heartbeat_agent_id() -> Result<String, CliError> {
    for var in ["LYREL_AGENT_ID", "PASEO_AGENT_ID"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
    }
    Err(CliError::usage(
        "MISSING_AGENT_ID",
        "LYREL_AGENT_ID (or legacy PASEO_AGENT_ID) must be set to manage heartbeats",
    ))
}

/// Enforces `requireOwnedHeartbeat`: verifies that `schedule` targets `ExistingAgent` owned by
/// `caller_agent_id`. Cross-agent or non-agent schedule mutations fail with exit code `3`.
pub fn require_owned_heartbeat(schedule: &Value, caller_agent_id: &str) -> Result<(), CliError> {
    let target = schedule.get("target");
    let kind = target
        .and_then(|t| t.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let owner_agent_id = target
        .and_then(|t| t.get("agentId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if kind == "existing_agent" && owner_agent_id == caller_agent_id {
        return Ok(());
    }
    let sched_id = schedule
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    Err(CliError::auth_denied(
        "HEARTBEAT_OWNERSHIP_DENIED",
        format!("heartbeat '{sched_id}' is not owned by agent '{caller_agent_id}'"),
    ))
}

/// Builds a `Map<String, Value>` from a JSON object literal.
pub fn obj_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn ensure_request_id(msg: &mut Value) -> String {
    if let Some(id) = msg.get("requestId").and_then(Value::as_str)
        && !id.is_empty()
    {
        return id.to_owned();
    }
    let id = format!("cli_{}", Uuid::new_v4().simple());
    if let Some(obj) = msg.as_object_mut() {
        obj.insert("requestId".to_owned(), json!(id));
    }
    id
}

fn next_request_id() -> String {
    let seq = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    format!("cli_{}_{}", std::process::id(), seq)
}

async fn send_envelope(ws: &mut WsStream, envelope: &WsInboundEnvelope) -> Result<(), CliError> {
    let text = serde_json::to_string(envelope)
        .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
    ws.send(WsMessage::Text(text.into()))
        .await
        .map_err(|err| CliError::runtime("WS_SEND_ERROR", err.to_string()))
}

fn current_platform() -> HelloClientPlatform {
    if cfg!(target_os = "windows") {
        HelloClientPlatform::Windows
    } else if cfg!(target_os = "macos") {
        HelloClientPlatform::Macos
    } else if cfg!(target_os = "linux") {
        HelloClientPlatform::Linux
    } else {
        HelloClientPlatform::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hello_rejections_to_auth_denied_exit_code_3() {
        let pw = map_hello_rejection("password_required", "Password required".to_owned());
        assert_eq!(pw.exit_code, 3);
        assert_eq!(pw.code, "PASSWORD_REQUIRED");

        let auth = map_hello_rejection("auth_required", "Authentication required".to_owned());
        assert_eq!(auth.exit_code, 3);

        let revoked = map_hello_rejection("credential_revoked", "Revoked".to_owned());
        assert_eq!(revoked.exit_code, 3);
    }

    #[test]
    fn builds_ws_urls_cleanly() {
        assert_eq!(
            build_ws_url("127.0.0.1:6789", "127.0.0.1:6789").unwrap(),
            "ws://127.0.0.1:6789/ws"
        );
        assert_eq!(
            build_ws_url("https://host.example:8443", "host.example:8443").unwrap(),
            "wss://host.example:8443/ws"
        );
        assert_eq!(
            build_ws_url("http://127.0.0.1:6789/custom", "127.0.0.1:6789").unwrap(),
            "ws://127.0.0.1:6789/custom"
        );
    }

    #[test]
    fn require_owned_heartbeat_enforces_existing_agent_match() {
        let owned = json!({
            "id": "abcd1234",
            "target": { "kind": "existing_agent", "agentId": "agent-a" }
        });
        assert!(require_owned_heartbeat(&owned, "agent-a").is_ok());

        let err = require_owned_heartbeat(&owned, "agent-b").unwrap_err();
        assert_eq!(err.code, "HEARTBEAT_OWNERSHIP_DENIED");
        assert_eq!(err.exit_code, 3);

        let new_agent = json!({
            "id": "efgh5678",
            "target": { "kind": "new_agent", "cwd": "/tmp" }
        });
        let err2 = require_owned_heartbeat(&new_agent, "agent-a").unwrap_err();
        assert_eq!(err2.exit_code, 3);
    }

    #[tokio::test]
    async fn ignores_unrelated_empty_request_id_rpc_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();

            // 1. Reply to typed request with an unrelated empty-requestId rpc_error, then real response.
            let req_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let req_json: Value = serde_json::from_str(&req_text).unwrap();
            let req_id = req_json["message"]["requestId"]
                .as_str()
                .unwrap()
                .to_owned();
            let stray_err = json!({
                "type": "session",
                "message": {
                    "type": "rpc_error",
                    "payload": { "code": "bad_heartbeat", "message": "stray error" }
                }
            });
            ws.send(WsMessage::Text(stray_err.to_string().into()))
                .await
                .unwrap();
            let ok_resp = json!({
                "type": "session",
                "message": {
                    "type": "ping.response",
                    "payload": { "requestId": req_id, "ok": true }
                }
            });
            ws.send(WsMessage::Text(ok_resp.to_string().into()))
                .await
                .unwrap();

            // 2. Reply to streaming request with stray empty-requestId rpc_error, update, and done.
            let sreq_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let sreq_json: Value = serde_json::from_str(&sreq_text).unwrap();
            let sreq_id = sreq_json["message"]["requestId"]
                .as_str()
                .unwrap()
                .to_owned();
            ws.send(WsMessage::Text(stray_err.to_string().into()))
                .await
                .unwrap();
            let upd = json!({
                "type": "session",
                "message": {
                    "type": "stream.update",
                    "payload": { "requestId": sreq_id, "n": 1 }
                }
            });
            let done = json!({
                "type": "session",
                "message": {
                    "type": "stream.done",
                    "payload": { "requestId": sreq_id, "done": true }
                }
            });
            ws.send(WsMessage::Text(upd.to_string().into()))
                .await
                .unwrap();
            ws.send(WsMessage::Text(done.to_string().into()))
                .await
                .unwrap();
        });

        let (ws, _) = connect_async(format!("ws://{addr}")).await.unwrap();
        let mut client = DaemonRpcClient {
            ws,
            target: addr.to_string(),
            server_id: None,
            session_id: None,
            account_id: None,
            is_remote: false,
        };

        let resp = client
            .request_typed("ping.request", Map::new(), "ping.response")
            .await
            .unwrap();
        assert_eq!(resp["ok"], true);

        let (updates, done) = client
            .request_stream("stream.request", Map::new(), "stream.update", "stream.done")
            .await
            .unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0]["n"], 1);
        assert_eq!(done["done"], true);

        client.close().await;
        server.await.unwrap();
    }
}
