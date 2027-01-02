//! Noise `NK` protected Relay channel handshake and encrypted frame framing.

#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::noise::NoiseKeyPair;
use lyrel_crypto::secure_channel::{
    ClientHandshake, DecodedApplicationFrame, NegotiatedParams, ProtectedChannel,
    ProtectedWireFrame,
};
use lyrel_protocol::close_codes::RelayClientCloseCode;
use lyrel_protocol::envelope::{WsOutboundEnvelope, decode_outbound_envelope};
use lyrel_protocol::frame_transport::TransportFrame;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::endpoint::parse_relay_target;
use super::ws_connection::{
    AdmittedSessionInfo, ConnectionEvent, WsConnectionHandle, extract_server_info, spawn_ws_handle,
};
use crate::error::{CODE_AUTH_REJECTED, coded_error, relay_close_error};
use crate::secure_store::{SecureStoreManager, decode_noise_public_key_b64};

pub(super) async fn send_close_frame<S>(sink: &mut S, code: u16, reason: &str)
where
    S: futures_util::Sink<WsMessage> + Unpin,
{
    let cf = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.to_owned().into(),
    };
    let _ = sink.send(WsMessage::Close(Some(cf))).await;
    let _ = sink.close().await;
}

pub(super) fn encrypt_outbound_ws(
    ch: &mut ProtectedChannel,
    msg: WsMessage,
) -> Result<WsMessage, String> {
    match msg {
        WsMessage::Text(text) => ch
            .encrypt_text(&text)
            .map(|wire| match wire {
                ProtectedWireFrame::Binary(b) => WsMessage::Binary(b.into()),
                ProtectedWireFrame::Base64Text(t) => WsMessage::Text(t.into()),
            })
            .map_err(|err| err.message().to_owned()),
        WsMessage::Binary(bytes) => ch
            .encrypt_binary(&bytes)
            .map(|wire| match wire {
                ProtectedWireFrame::Binary(b) => WsMessage::Binary(b.into()),
                ProtectedWireFrame::Base64Text(t) => WsMessage::Text(t.into()),
            })
            .map_err(|err| err.message().to_owned()),
        other => Ok(other),
    }
}

pub(super) fn decrypt_inbound_ws(
    ch: &mut ProtectedChannel,
    msg: WsMessage,
) -> Result<Option<TransportFrame>, (u16, String)> {
    let record_code = RelayClientCloseCode::ProtectedRecordFailed.code();
    let wire = match msg {
        WsMessage::Binary(bytes) => ProtectedWireFrame::Binary(bytes.to_vec()),
        WsMessage::Text(text) => ProtectedWireFrame::Base64Text(text.to_string()),
        _ => return Ok(None),
    };
    match ch.decrypt_frame(&wire) {
        Ok(DecodedApplicationFrame::Text(text)) => Ok(Some(TransportFrame::Text(text))),
        Ok(DecodedApplicationFrame::Binary(bytes)) => {
            Ok(Some(TransportFrame::Binary(bytes.into())))
        }
        Err(err) => Err((record_code, err.message().to_owned())),
    }
}

/// Connects to a Relay rendezvous endpoint using mandatory Noise `NK` protected security
/// (`paseo-relay-e2ee/1`), verifies and persists the per-Daemon `minimumSecurityMode: "protected"`
/// pin in `SecureStore`, and reuses the shared `WsConnectionHandle` lifecycle (10s keepalive,
/// dual 5s resume probe, `FrameTransport`).
pub async fn connect_relay_ws(
    host_id: &str,
    relay_uri: &str,
    client_id: &str,
    password_override: Option<String>,
    secure_store: &SecureStoreManager,
    event_tx: mpsc::UnboundedSender<ConnectionEvent>,
) -> Result<(WsConnectionHandle, AdmittedSessionInfo), String> {
    let handshake_code = RelayClientCloseCode::ProtectedHandshakeFailed.code();
    let target = parse_relay_target(relay_uri)?;
    let remote_static = decode_noise_public_key_b64(&target.daemon_public_key_b64)
        .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_code, err))?;

    // Enforce persisted per-Daemon public-key pin BEFORE dialing.
    // Rejection NEVER deletes existing admitted keys or pins.
    secure_store
        .verify_daemon_security_pin(
            &target.server_id,
            &target.daemon_public_key_b64,
            Some(&target.minimum_security_mode),
        )
        .map_err(|err| {
            let _ = secure_store.mark_connection_rejected(host_id, "daemon_pin_mismatch");
            relay_close_error(CODE_AUTH_REJECTED, handshake_code, err)
        })?;

    let (mut ws, _) = connect_async(&target.ws_url).await.map_err(|err| {
        // Never log credentials or query secrets; `target.ws_url` carries only slot/role/v.
        relay_close_error(
            CODE_AUTH_REJECTED,
            handshake_code,
            format!("Relay WebSocket connect failed: {err}"),
        )
    })?;

    // Initiate Noise NK handshake with binaryCiphertext negotiation inside encrypted 2B params.
    let mut eph_bytes = [0u8; 32];
    getrandom::fill(&mut eph_bytes).map_err(|err| {
        relay_close_error(
            CODE_AUTH_REJECTED,
            handshake_code,
            format!("CSPRNG failed: {err}"),
        )
    })?;
    let eph = NoiseKeyPair::from_secret_bytes(eph_bytes);
    let (handshake, hello_json) = ClientHandshake::start(
        remote_static,
        eph,
        NegotiatedParams {
            binary_ciphertext: true,
        },
    )
    .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_code, err.message()))?;

    if let Err(err) = ws.send(WsMessage::Text(hello_json.into())).await {
        send_close_frame(&mut ws, handshake_code, "Failed to send e2ee_hello").await;
        return Err(relay_close_error(
            CODE_AUTH_REJECTED,
            handshake_code,
            format!("failed to send e2ee_hello: {err}"),
        ));
    }

    // Wait strictly for protected `e2ee_ready`. Any non-protected/downgraded frame closes 4002.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let ready_text = loop {
        let next = tokio::time::timeout_at(deadline, ws.next()).await;
        match next {
            Ok(Some(Ok(WsMessage::Text(text)))) => break text.to_string(),
            Ok(Some(Ok(WsMessage::Ping(p)))) => {
                let _ = ws.send(WsMessage::Pong(p)).await;
            }
            Ok(Some(Ok(WsMessage::Pong(_)))) => continue,
            Ok(Some(Ok(WsMessage::Close(cf)))) => {
                let detail = cf
                    .map(|c| format!("{} {}", c.code, c.reason))
                    .unwrap_or_else(|| "closed".to_owned());
                let _ = secure_store.mark_connection_rejected(host_id, &detail);
                return Err(relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    format!("relay closed during protected handshake: {detail}"),
                ));
            }
            Ok(Some(Ok(_))) => {
                send_close_frame(&mut ws, handshake_code, "Expected protected e2ee_ready").await;
                let _ =
                    secure_store.mark_connection_rejected(host_id, "unexpected_handshake_frame");
                return Err(relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    "expected protected e2ee_ready text frame",
                ));
            }
            Ok(Some(Err(err))) => {
                return Err(relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    format!("relay socket error during handshake: {err}"),
                ));
            }
            Ok(None) => {
                return Err(relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    "relay closed before e2ee_ready",
                ));
            }
            Err(_) => {
                send_close_frame(&mut ws, handshake_code, "Protected handshake timed out").await;
                return Err(relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    "protected handshake timed out waiting for e2ee_ready",
                ));
            }
        }
    };

    let mut channel = match handshake.accept_ready(&ready_text) {
        Ok(ch) => ch,
        Err(err) => {
            send_close_frame(&mut ws, handshake_code, err.message()).await;
            let _ = secure_store.mark_connection_rejected(host_id, "protected_handshake_failed");
            return Err(relay_close_error(
                CODE_AUTH_REJECTED,
                handshake_code,
                err.message(),
            ));
        }
    };

    // Run application `hello` + optional Ed25519 challenge-response strictly inside ProtectedChannel.
    let existing_pk = secure_store.public_key(host_id)?;
    let effective_pw = password_override.or(target.password);
    let mut caps = json!({
        "owned_subscriptions": true,
        "evolvable_hello_rejection": true,
        "binary_chunking_v1": true,
        "terminal_chunked_replay": true,
    });
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        caps["browser_host"] = json!({
            "hostKind": "desktop",
            "supportedCommands": lyrel_protocol::session::browser_automation::BROWSER_AUTOMATION_COMMANDS,
        });
    }
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": caps,
    });
    if let Some(pk) = existing_pk {
        hello["device"] = json!({
            "alg": "ed25519",
            "publicKeyB64": pk,
            "label": "Lyrel NSH Client",
        });
    }
    if let Some(pw) = effective_pw {
        hello["auth"] = json!({
            "kind": "password",
            "password": pw,
        });
    }
    if let Some(inv) = target.invite {
        hello["invite"] = Value::String(inv);
    }

    let record_code = RelayClientCloseCode::ProtectedRecordFailed.code();
    let enc_hello = encrypt_outbound_ws(&mut channel, WsMessage::Text(hello.to_string().into()))
        .map_err(|err| {
            channel.close();
            relay_close_error(CODE_AUTH_REJECTED, record_code, err)
        })?;
    if let Err(err) = ws.send(enc_hello).await {
        channel.close();
        return Err(relay_close_error(
            CODE_AUTH_REJECTED,
            handshake_code,
            format!("failed to send protected hello: {err}"),
        ));
    }

    let mut admitted: Option<AdmittedSessionInfo> = None;
    let auth_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while admitted.is_none() {
        let next = tokio::time::timeout_at(auth_deadline, ws.next())
            .await
            .map_err(|_| {
                channel.close();
                relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    "handshake timed out waiting for server_info",
                )
            })?;
        let Some(Ok(frame)) = next else {
            channel.close();
            return Err(relay_close_error(
                CODE_AUTH_REJECTED,
                handshake_code,
                "relay socket closed during session admission",
            ));
        };
        match frame {
            WsMessage::Close(cf) => {
                channel.close();
                let msg = cf
                    .map(|c| format!("{} {}", c.code, c.reason))
                    .unwrap_or_else(|| "closed".to_owned());
                let _ = secure_store.mark_connection_rejected(host_id, &msg);
                return Err(relay_close_error(
                    CODE_AUTH_REJECTED,
                    handshake_code,
                    format!("daemon rejected handshake: {msg}"),
                ));
            }
            WsMessage::Ping(p) => {
                let _ = ws.send(WsMessage::Pong(p)).await;
                continue;
            }
            WsMessage::Pong(_) => continue,
            other => {
                let decrypted = match decrypt_inbound_ws(&mut channel, other) {
                    Ok(Some(TransportFrame::Text(t))) => t,
                    Ok(_) => continue,
                    Err((code, msg)) => {
                        channel.close();
                        send_close_frame(&mut ws, code, &msg).await;
                        return Err(relay_close_error(CODE_AUTH_REJECTED, code, msg));
                    }
                };
                let envelope = decode_outbound_envelope(&decrypted).map_err(|err| {
                    channel.close();
                    format!("invalid protected handshake envelope: {err}")
                })?;
                match envelope {
                    WsOutboundEnvelope::HelloChallenge(ch) => {
                        let sig = secure_store.sign_challenge(
                            host_id,
                            ch.server_id.as_deref().unwrap_or(""),
                            &ch.daemon_public_key_b64,
                            &ch.nonce,
                        )?;
                        let proof = json!({
                            "type": "hello.proof",
                            "alg": "ed25519",
                            "signatureB64": sig,
                        });
                        let enc_proof = encrypt_outbound_ws(
                            &mut channel,
                            WsMessage::Text(proof.to_string().into()),
                        )
                        .map_err(|err| {
                            channel.close();
                            relay_close_error(CODE_AUTH_REJECTED, record_code, err)
                        })?;
                        ws.send(enc_proof).await.map_err(|err| {
                            channel.close();
                            format!("failed to send protected hello.proof: {err}")
                        })?;
                    }
                    WsOutboundEnvelope::HelloRejected(rej) => {
                        channel.close();
                        let _ = secure_store.mark_connection_rejected(host_id, &rej.reason);
                        return Err(coded_error(
                            CODE_AUTH_REJECTED,
                            format!(
                                "hello rejected ({}): {}",
                                rej.reason,
                                rej.message.unwrap_or_default()
                            ),
                            false,
                        ));
                    }
                    WsOutboundEnvelope::Session { message } => {
                        let val: Value = serde_json::from_str(message.get()).map_err(|err| {
                            channel.close();
                            format!("invalid session handshake payload: {err}")
                        })?;
                        if let Some(info) = extract_server_info(&val) {
                            admitted = Some(info);
                        }
                    }
                    WsOutboundEnvelope::Pong => {}
                }
            }
        }
    }

    let info = admitted.ok_or_else(|| {
        channel.close();
        "missing server_info".to_owned()
    })?;
    if !info.server_id.is_empty() && info.server_id != target.server_id {
        channel.close();
        send_close_frame(&mut ws, handshake_code, "Relay serverId mismatch").await;
        let _ = secure_store.mark_connection_rejected(host_id, "server_id_mismatch");
        return Err(relay_close_error(
            CODE_AUTH_REJECTED,
            handshake_code,
            "admitted serverId did not match pinned relay offer serverId",
        ));
    }

    // Persist per-Daemon protected security pin ONLY after admission succeeds.
    secure_store.pin_daemon_security(
        &target.server_id,
        &target.daemon_public_key_b64,
        "protected",
    )?;

    Ok((
        spawn_ws_handle(
            host_id,
            info.clone(),
            ws,
            Some(Arc::new(Mutex::new(channel))),
            event_tx,
        ),
        info,
    ))
}
