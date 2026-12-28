//! Authenticated WebSocket Session RPC client and heartbeat ownership helpers for `lyrel-cli`.
//!
//! Uses per-host Ed25519 device keys from [`crate::host_keys::load_or_create_host_keypair`] to
//! complete the `hello` -> `hello.challenge` -> `hello.proof` -> `server_info` handshake.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::pid_lock::{is_lock_owner_running, read_pid_lock};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use crate::exit_code::CliError;
use crate::host_keys::{load_or_create_host_keypair, normalize_host_target};

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WS_RPC_TIMEOUT: Duration = Duration::from_secs(30);

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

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
    /// Connects and authenticates against `--host` if given, otherwise the local daemon in `home`.
    pub async fn connect(home: &Path, host_override: Option<&str>) -> Result<Self, CliError> {
        let (target, ws_url, is_remote) = resolve_ws_target(home, host_override)?;
        let keypair = load_or_create_host_keypair(home, &target)?;

        let (mut ws, _) = tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(&ws_url))
            .await
            .map_err(|_| {
                CliError::runtime(
                    "CONNECT_TIMEOUT",
                    format!("timed out connecting to daemon at {ws_url}"),
                )
            })?
            .map_err(|err| {
                CliError::runtime(
                    "CONNECT_FAILED",
                    format!("failed connecting to daemon at {ws_url}: {err}"),
                )
            })?;

        let client_id = format!("lyrel-cli-{}", std::process::id());
        let hello = json!({
            "type": "hello",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "clientId": client_id,
            "clientType": "cli",
            "device": {
                "alg": "ed25519",
                "publicKeyB64": keypair.public_key_b64,
                "label": "lyrel-cli",
            },
            "capabilities": {
                "owned_subscriptions": true,
                "evolvable_hello_rejection": true,
            }
        });
        send_text(&mut ws, &hello).await?;

        let mut server_id: Option<String> = None;
        let session_id: Option<String>;
        let account_id: Option<String>;

        loop {
            let frame = recv_json(&mut ws, WS_CONNECT_TIMEOUT).await?;
            match frame.get("type").and_then(Value::as_str) {
                Some("hello.challenge") => {
                    let nonce = frame.get("nonce").and_then(Value::as_str).unwrap_or("");
                    let daemon_pub = frame
                        .get("daemonPublicKeyB64")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let srv_id = frame.get("serverId").and_then(Value::as_str).unwrap_or("");
                    server_id = if srv_id.is_empty() {
                        None
                    } else {
                        Some(srv_id.to_owned())
                    };
                    let signature_b64 = keypair.sign_challenge(srv_id, daemon_pub, nonce);
                    let proof = json!({
                        "type": "hello.proof",
                        "alg": "ed25519",
                        "signatureB64": signature_b64,
                    });
                    send_text(&mut ws, &proof).await?;
                }
                Some("hello.rejected") => {
                    let reason = frame
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("auth_denied");
                    let message = frame
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("authentication rejected by daemon");
                    return Err(CliError::auth_denied(reason.to_ascii_uppercase(), message));
                }
                Some("session") => {
                    let Some(msg) = frame.get("message") else {
                        continue;
                    };
                    if msg.get("type").and_then(Value::as_str) == Some("status")
                        && let Some(payload) = msg.get("payload")
                        && payload.get("status").and_then(Value::as_str) == Some("server_info")
                    {
                        if let Some(s) = payload.get("serverId").and_then(Value::as_str) {
                            server_id = Some(s.to_owned());
                        }
                        session_id = payload
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        account_id = payload
                            .get("accountId")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        break;
                    }
                }
                Some("ping") => {
                    let _ = send_text(&mut ws, &json!({ "type": "pong" })).await;
                }
                Some(other) => {
                    return Err(CliError::runtime(
                        "HANDSHAKE_ERROR",
                        format!("unexpected handshake frame '{other}'"),
                    ));
                }
                None => {
                    return Err(CliError::runtime(
                        "HANDSHAKE_ERROR",
                        "handshake frame missing 'type'",
                    ));
                }
            }
        }

        Ok(Self {
            ws,
            target,
            server_id,
            session_id,
            account_id,
            is_remote,
        })
    }

    /// Sends one Session RPC request and waits for the correlated response payload.
    ///
    /// Automatically converts `rpc_error` frames matching `requestId` into [`CliError`].
    pub async fn request(
        &mut self,
        msg_type: &str,
        mut fields: Map<String, Value>,
        expected_response_type: &str,
    ) -> Result<Value, CliError> {
        let req_id = next_request_id();
        fields.insert("type".to_owned(), Value::String(msg_type.to_owned()));
        fields.insert("requestId".to_owned(), Value::String(req_id.clone()));

        let env = json!({
            "type": "session",
            "message": Value::Object(fields),
        });
        send_text(&mut self.ws, &env).await?;

        let deadline = tokio::time::Instant::now() + WS_RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CliError::runtime(
                    "RPC_TIMEOUT",
                    format!("timed out waiting for response to '{msg_type}'"),
                ));
            }
            let frame = recv_json(&mut self.ws, remaining).await?;
            match frame.get("type").and_then(Value::as_str) {
                Some("ping") => {
                    let _ = send_text(&mut self.ws, &json!({ "type": "pong" })).await;
                    continue;
                }
                Some("session") => {}
                _ => continue,
            }
            let Some(msg) = frame.get("message") else {
                continue;
            };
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

        let env = json!({
            "type": "session",
            "message": Value::Object(fields),
        });
        send_text(&mut self.ws, &env).await?;

        let mut updates = Vec::new();
        let deadline = tokio::time::Instant::now() + WS_RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(CliError::runtime(
                    "RPC_TIMEOUT",
                    format!("timed out waiting for streaming response to '{msg_type}'"),
                ));
            }
            let frame = recv_json(&mut self.ws, remaining).await?;
            match frame.get("type").and_then(Value::as_str) {
                Some("ping") => {
                    let _ = send_text(&mut self.ws, &json!({ "type": "pong" })).await;
                    continue;
                }
                Some("session") => {}
                _ => continue,
            }
            let Some(msg) = frame.get("message") else {
                continue;
            };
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

    /// Gracefully closes the underlying WebSocket stream.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// Runs an async closure against a connected [`DaemonRpcClient`] on a current-thread Tokio runtime.
pub fn with_daemon_rpc<F, Fut>(
    home: &Path,
    host_override: Option<&str>,
    f: F,
) -> Result<Value, CliError>
where
    F: FnOnce(DaemonRpcClient) -> Fut,
    Fut: std::future::Future<Output = Result<Value, CliError>>,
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

fn resolve_ws_target(
    home: &Path,
    host_override: Option<&str>,
) -> Result<(String, String, bool), CliError> {
    if let Some(raw) = host_override {
        let trimmed = raw.trim();
        let target = normalize_host_target(trimmed)?;
        let scheme = if trimmed.starts_with("https://") || trimmed.starts_with("wss://") {
            "wss"
        } else {
            "ws"
        };
        return Ok((target.clone(), format!("{scheme}://{target}/ws"), true));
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
        CliError::runtime(
            "DAEMON_STARTING",
            "daemon lock does not have a listen address yet",
        )
    })?;
    Ok((listen.clone(), format!("ws://{listen}/ws"), false))
}

fn next_request_id() -> String {
    let seq = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    format!("cli_{}_{}", std::process::id(), seq)
}

async fn send_text(ws: &mut WsStream, value: &Value) -> Result<(), CliError> {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .map_err(|err| CliError::runtime("WS_SEND_ERROR", err.to_string()))
}

async fn recv_json(ws: &mut WsStream, timeout: Duration) -> Result<Value, CliError> {
    loop {
        let maybe_frame = tokio::time::timeout(timeout, ws.next())
            .await
            .map_err(|_| CliError::runtime("WS_TIMEOUT", "timed out waiting for daemon frame"))?;
        let Some(frame_res) = maybe_frame else {
            return Err(CliError::runtime(
                "WS_CLOSED",
                "daemon closed WebSocket connection unexpectedly",
            ));
        };
        let frame = frame_res.map_err(|err| CliError::runtime("WS_RECV_ERROR", err.to_string()))?;
        match frame {
            Message::Text(text) => {
                return serde_json::from_str(&text).map_err(|err| {
                    CliError::runtime(
                        "INVALID_RESPONSE",
                        format!("invalid JSON from daemon: {err}"),
                    )
                });
            }
            Message::Binary(_) | Message::Pong(_) => continue,
            Message::Ping(data) => {
                let _ = ws.send(Message::Pong(data)).await;
            }
            Message::Close(close) => {
                let reason = close
                    .map(|c| format!("{} ({})", c.reason, c.code))
                    .unwrap_or_else(|| "connection closed".to_owned());
                return Err(CliError::from_daemon_code("WS_CLOSED", reason));
            }
            Message::Frame(_) => continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

            // 1. Reply to single request with an unrelated empty-requestId rpc_error, then real response.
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
            ws.send(Message::Text(stray_err.to_string().into()))
                .await
                .unwrap();
            let ok_resp = json!({
                "type": "session",
                "message": {
                    "type": "ping.response",
                    "payload": { "requestId": req_id, "ok": true }
                }
            });
            ws.send(Message::Text(ok_resp.to_string().into()))
                .await
                .unwrap();

            // 2. Reply to streaming request with stray empty-requestId rpc_error, update, and done.
            let sreq_text = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let sreq_json: Value = serde_json::from_str(&sreq_text).unwrap();
            let sreq_id = sreq_json["message"]["requestId"]
                .as_str()
                .unwrap()
                .to_owned();
            ws.send(Message::Text(stray_err.to_string().into()))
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
            ws.send(Message::Text(upd.to_string().into()))
                .await
                .unwrap();
            ws.send(Message::Text(done.to_string().into()))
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
            .request("ping.request", Map::new(), "ping.response")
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
