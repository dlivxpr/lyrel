//! Authenticated WebSocket Session RPC client using per-host Ed25519 keys from [`crate::host_keys`].

use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::pid_lock::{is_lock_owner_running, read_pid_lock};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::{
    DeviceKeyAlg, HelloClientInfo, HelloClientPlatform, WsClientType, WsHelloAuth, WsHelloDevice,
    WsHelloMessage, WsHelloProofMessage, WsInboundEnvelope, WsOutboundEnvelope,
    decode_outbound_envelope,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use uuid::Uuid;

use crate::exit_code::CliError;
use crate::host_keys::{load_or_create_host_keypair, normalize_host_target};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Resolved daemon WebSocket endpoint plus normalized host identifier for per-host key lookup.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    /// Canonical `host:port` key used to scope `$LYREL_HOME/client-keypair.json.hosts/`.
    pub host_key: String,
    /// Full WebSocket URL (`ws://...` or `wss://...`).
    pub ws_url: String,
}

/// Resolves the target daemon WS endpoint from explicit `--host` override or local `$LYREL_HOME/lyrel.pid`.
pub fn resolve_ws_target(
    home: &Path,
    host_override: Option<&str>,
) -> Result<ResolvedTarget, CliError> {
    if let Some(raw) = host_override {
        let host_key = normalize_host_target(raw)?;
        let ws_url = build_ws_url(raw, &host_key)?;
        return Ok(ResolvedTarget { host_key, ws_url });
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
    Ok(ResolvedTarget { host_key, ws_url })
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

/// Authenticated WebSocket RPC session against a running Lyrel daemon.
pub struct RpcClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// Server ID returned during `server_info` admission.
    pub server_id: String,
    /// Active session ID assigned by the daemon.
    pub session_id: String,
}

impl RpcClient {
    /// Connects and authenticates using the per-host Ed25519 keypair under `$LYREL_HOME/client-keypair.json.hosts/`.
    pub async fn connect(home: &Path, host_override: Option<&str>) -> Result<Self, CliError> {
        let target = resolve_ws_target(home, host_override)?;
        let keypair = load_or_create_host_keypair(home, &target.host_key)?;

        let (mut ws, _resp) =
            tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, connect_async(&target.ws_url))
                .await
                .map_err(|_| {
                    CliError::runtime(
                        "CONNECT_TIMEOUT",
                        format!("timed out connecting to {}", target.ws_url),
                    )
                })?
                .map_err(|err| {
                    CliError::runtime(
                        "CONNECT_FAILED",
                        format!("failed connecting to {}: {err}", target.ws_url),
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
            capabilities: None,
        };

        send_envelope(&mut ws, &WsInboundEnvelope::Hello(Box::new(hello))).await?;

        let deadline = tokio::time::Instant::now() + DEFAULT_CONNECT_TIMEOUT;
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
                            let server_id = ch.server_id.as_deref().unwrap_or("");
                            let signature_b64 = keypair.sign_challenge(
                                server_id,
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
                                let server_id =
                                    val["payload"]["serverId"].as_str().unwrap_or("").to_owned();
                                let session_id = val["payload"]["sessionId"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_owned();
                                return Ok(Self {
                                    ws,
                                    server_id,
                                    session_id,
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
        let raw_str = serde_json::to_string(&msg)
            .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
        let raw = RawValue::from_string(raw_str)
            .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
        send_envelope(&mut self.ws, &WsInboundEnvelope::Session { message: raw }).await?;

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
                    .and_then(Value::as_str)
                    .unwrap_or("remote RPC failed");
                return Err(CliError::from_daemon_code(code, message));
            }
            return Ok(payload.clone());
        }
    }

    /// Sends a session message that does not emit a request/response reply (e.g. `terminal_input`).
    pub async fn send_fire_and_forget(&mut self, msg: Value) -> Result<(), CliError> {
        let raw_str = serde_json::to_string(&msg)
            .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
        let raw = RawValue::from_string(raw_str)
            .map_err(|err| CliError::runtime("ENCODE_ERROR", err.to_string()))?;
        send_envelope(&mut self.ws, &WsInboundEnvelope::Session { message: raw }).await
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

    /// Closes the WebSocket gracefully.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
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
                    let msg = cf
                        .map(|c| {
                            let code = u16::from(c.code);
                            let reason = c.reason.to_string();
                            (code, reason)
                        })
                        .unwrap_or_else(|| (0, "daemon closed connection".to_owned()));
                    if msg.0 == DaemonCloseCode::DaemonAuthFailed.code() {
                        return Err(CliError::auth_denied("AUTH_FAILED", msg.1));
                    }
                    return Err(CliError::runtime(
                        "CONNECTION_CLOSED",
                        format!("daemon closed connection ({}): {}", msg.0, msg.1),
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

/// Executes an async closure against an authenticated [`RpcClient`] on a current-thread Tokio runtime.
pub fn with_rpc_client<T, F, Fut>(
    home: &Path,
    host_override: Option<&str>,
    f: F,
) -> Result<T, CliError>
where
    F: FnOnce(RpcClient) -> Fut,
    Fut: std::future::Future<Output = (RpcClient, Result<T, CliError>)>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| CliError::runtime("RUNTIME_INIT_FAILED", err.to_string()))?;
    rt.block_on(async move {
        let client = RpcClient::connect(home, host_override).await?;
        let (client, res) = f(client).await;
        client.close().await;
        res
    })
}

/// Sends a single request-response RPC and returns the response `payload`.
pub fn rpc_call(home: &Path, host_override: Option<&str>, msg: Value) -> Result<Value, CliError> {
    with_rpc_client(home, host_override, move |mut client| async move {
        let res = client.request(msg).await;
        (client, res)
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

async fn send_envelope(
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    envelope: &WsInboundEnvelope,
) -> Result<(), CliError> {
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
}
