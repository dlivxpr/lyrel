//! Integration tests for `TransportKind::Relay` (Noise `NK`, `binaryCiphertext`,
//! per-Daemon public-key pinning `minimumSecurityMode: "protected"`, browser-safe
//! close codes `4002`/`4003`, non-deletion on reject/cancel, and online revoke-before-delete).

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::noise::NoiseKeyPair;
use lyrel_crypto::secure_channel::{DaemonHandshake, DecodedApplicationFrame, ProtectedWireFrame};
use lyrel_native::secure_store::{MemorySecureStoreBackend, SecureStoreManager};
use lyrel_native::transport::native_ws::{ConnectionEvent, connect_relay_ws};
use lyrel_native::transport::{TransportKind, parse_relay_target, validate_transport_slot};
use lyrel_protocol::close_codes::RelayClientCloseCode;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Default)]
struct RelaySlot {
    server_tx: Option<mpsc::UnboundedSender<WsMessage>>,
    client_tx: Option<mpsc::UnboundedSender<WsMessage>>,
    pending_for_server: Vec<WsMessage>,
    pending_for_client: Vec<WsMessage>,
}

struct RelayState {
    slots: Mutex<HashMap<String, RelaySlot>>,
    observed_text: Mutex<Vec<String>>,
    observed_client_close_codes: Mutex<Vec<u16>>,
}

struct LocalRelay {
    addr: SocketAddr,
    state: Arc<RelayState>,
    task: JoinHandle<()>,
}

impl LocalRelay {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(RelayState {
            slots: Mutex::new(HashMap::new()),
            observed_text: Mutex::new(Vec::new()),
            observed_client_close_codes: Mutex::new(Vec::new()),
        });
        let st = Arc::clone(&state);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let st_conn = Arc::clone(&st);
                tokio::spawn(async move {
                    let mut role = String::new();
                    let mut server_id = String::new();
                    let ws = tokio_tungstenite::accept_hdr_async(
                        stream,
                        |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
                            let q = req.uri().query().unwrap_or("");
                            for pair in q.split('&') {
                                if let Some((k, v)) = pair.split_once('=') {
                                    match k {
                                        "role" => role = v.to_owned(),
                                        "serverId" => server_id = v.to_owned(),
                                        _ => {}
                                    }
                                }
                            }
                            Ok(resp)
                        },
                    )
                    .await;
                    let Ok(ws) = ws else { return };
                    relay_peer(ws, role == "server", server_id, st_conn).await;
                });
            }
        });
        Self { addr, state, task }
    }

    fn endpoint(&self) -> String {
        self.addr.to_string()
    }

    fn observed_text(&self) -> Vec<String> {
        self.state.observed_text.lock().unwrap().clone()
    }

    fn client_close_codes(&self) -> Vec<u16> {
        self.state
            .observed_client_close_codes
            .lock()
            .unwrap()
            .clone()
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay_peer(
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    is_server: bool,
    server_id: String,
    state: Arc<RelayState>,
) {
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<WsMessage>();
    let pending = {
        let mut slots = state.slots.lock().unwrap();
        let slot = slots.entry(server_id.clone()).or_default();
        if is_server {
            slot.server_tx = Some(tx.clone());
            std::mem::take(&mut slot.pending_for_server)
        } else {
            slot.client_tx = Some(tx.clone());
            std::mem::take(&mut slot.pending_for_client)
        }
    };
    for msg in pending {
        let _ = tx.send(msg);
    }

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let is_close = matches!(msg, WsMessage::Close(_));
            if sink.send(msg).await.is_err() || is_close {
                break;
            }
        }
        let _ = sink.close().await;
    });

    while let Some(Ok(msg)) = stream.next().await {
        if let WsMessage::Text(ref t) = msg {
            state.observed_text.lock().unwrap().push(t.to_string());
        }
        let is_close = matches!(msg, WsMessage::Close(_));
        if let WsMessage::Close(Some(ref cf)) = msg
            && !is_server
        {
            state
                .observed_client_close_codes
                .lock()
                .unwrap()
                .push(u16::from(cf.code));
        }
        let mut slots = state.slots.lock().unwrap();
        if let Some(slot) = slots.get_mut(&server_id) {
            let peer = if is_server {
                &slot.client_tx
            } else {
                &slot.server_tx
            };
            if let Some(peer_tx) = peer {
                let _ = peer_tx.send(msg);
            } else if !is_close {
                if is_server {
                    slot.pending_for_client.push(msg);
                } else {
                    slot.pending_for_server.push(msg);
                }
            }
        }
        if is_close {
            break;
        }
    }
    drop(tx);
    let _ = writer.await;
}

#[derive(Clone, Copy)]
enum MockDaemonMode {
    Normal,
    DowngradeReady,
    TamperFirstReply,
    InjectPlaintextAfterHandshake,
}

fn spawn_mock_relay_daemon(
    relay_endpoint: String,
    server_id: String,
    static_secret: [u8; 32],
    mode: MockDaemonMode,
    revoked_credentials: Arc<Mutex<Vec<String>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let url = format!("ws://{relay_endpoint}/ws?serverId={server_id}&role=server&v=2");
        let (mut ws, _) = connect_async(&url).await.unwrap();

        let hello_text = loop {
            match ws.next().await {
                Some(Ok(WsMessage::Text(t))) => break t.to_string(),
                Some(Ok(_)) => continue,
                _ => return,
            }
        };

        if matches!(mode, MockDaemonMode::DowngradeReady) {
            // Send a downgraded non-protected `e2ee_ready` without `protected` envelope!
            let _ = ws
                .send(WsMessage::Text(
                    json!({ "type": "e2ee_ready", "legacy": true })
                        .to_string()
                        .into(),
                ))
                .await;
            let _ = ws.next().await;
            return;
        }

        let local_static = NoiseKeyPair::from_secret_bytes(static_secret);
        let eph = NoiseKeyPair::from_secret_bytes([0x55u8; 32]);
        let (mut ch, ready_json) =
            DaemonHandshake::accept_hello(local_static, eph, &hello_text).unwrap();
        ws.send(WsMessage::Text(ready_json.into())).await.unwrap();

        while let Some(Ok(frame)) = ws.next().await {
            let wire = match frame {
                WsMessage::Binary(b) => ProtectedWireFrame::Binary(b.to_vec()),
                WsMessage::Text(t) => ProtectedWireFrame::Base64Text(t.to_string()),
                WsMessage::Close(_) => break,
                _ => continue,
            };
            let Ok(DecodedApplicationFrame::Text(text)) = ch.decrypt_frame(&wire) else {
                break;
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            if msg_type == "hello" {
                let server_info = json!({
                    "type": "session",
                    "message": {
                        "type": "status",
                        "payload": {
                            "status": "server_info",
                            "serverId": server_id,
                            "accountId": "owner",
                            "subscriptionOwnership": "modern",
                        }
                    }
                });
                let enc = ch.encrypt_text(&server_info.to_string()).unwrap();
                match enc {
                    ProtectedWireFrame::Binary(b) => {
                        ws.send(WsMessage::Binary(b.into())).await.unwrap();
                    }
                    ProtectedWireFrame::Base64Text(t) => {
                        ws.send(WsMessage::Text(t.into())).await.unwrap();
                    }
                }
                continue;
            }
            if msg_type == "session" {
                let inner = val.get("message").cloned().unwrap_or(Value::Null);
                let inner_type = inner.get("type").and_then(Value::as_str).unwrap_or("");
                let req_id = inner.get("requestId").and_then(Value::as_str).unwrap_or("");

                if matches!(mode, MockDaemonMode::TamperFirstReply) {
                    let mut bad = match ch.encrypt_text(r#"{"type":"pong"}"#).unwrap() {
                        ProtectedWireFrame::Binary(b) => b,
                        ProtectedWireFrame::Base64Text(_) => unreachable!(),
                    };
                    let last = bad.len() - 1;
                    bad[last] ^= 0xFF;
                    let _ = ws.send(WsMessage::Binary(bad.into())).await;
                    let _ = ws.next().await;
                    break;
                }
                if matches!(mode, MockDaemonMode::InjectPlaintextAfterHandshake) {
                    let _ = ws
                        .send(WsMessage::Text(
                            json!({ "type": "session", "message": { "type": "evil" } })
                                .to_string()
                                .into(),
                        ))
                        .await;
                    let _ = ws.next().await;
                    break;
                }

                let reply = if inner_type == "access.credential.revoke.request" {
                    if let Some(cid) = inner.get("credentialId").and_then(Value::as_str) {
                        revoked_credentials.lock().unwrap().push(cid.to_owned());
                    }
                    json!({
                        "type": "session",
                        "message": {
                            "type": "access.credential.revoke.response",
                            "payload": { "requestId": req_id, "revoked": true }
                        }
                    })
                } else {
                    json!({
                        "type": "session",
                        "message": {
                            "type": "relay.echo.response",
                            "payload": {
                                "requestId": req_id,
                                "echo": "secret-rpc-payload-42"
                            }
                        }
                    })
                };
                let enc = ch.encrypt_text(&reply.to_string()).unwrap();
                match enc {
                    ProtectedWireFrame::Binary(b) => {
                        ws.send(WsMessage::Binary(b.into())).await.unwrap();
                    }
                    ProtectedWireFrame::Base64Text(t) => {
                        ws.send(WsMessage::Text(t.into())).await.unwrap();
                    }
                }
            }
        }
    })
}

fn daemon_pk_b64(secret: [u8; 32]) -> String {
    let kp = NoiseKeyPair::from_secret_bytes(secret);
    STANDARD.encode(kp.public_key())
}

fn relay_uri(endpoint: &str, server_id: &str, pk_b64: &str) -> String {
    let encoded_pk = pk_b64
        .replace('+', "%2B")
        .replace('/', "%2F")
        .replace('=', "%3D");
    format!("relay://{endpoint}/{server_id}?key={encoded_pk}&security=protected")
}

#[test]
fn relay_slot_is_active_and_uri_parser_rejects_downgrade_or_bad_scheme() {
    assert!(validate_transport_slot(TransportKind::Relay).is_ok());
    assert!(validate_transport_slot(TransportKind::ConnectedHost).is_ok());
    assert!(validate_transport_slot(TransportKind::SshTunnel).is_ok());

    let pk = daemon_pk_b64([0x33u8; 32]);
    let ok = parse_relay_target(&relay_uri("127.0.0.1:9000", "srv_test", &pk)).unwrap();
    assert_eq!(ok.server_id, "srv_test");
    assert_eq!(ok.daemon_public_key_b64, pk);
    assert_eq!(ok.minimum_security_mode, "protected");
    assert!(ok.ws_url.starts_with("ws://127.0.0.1:9000/ws?"));

    // Missing or downgraded security parameter MUST fail with 4002.
    let encoded_pk = pk
        .replace('+', "%2B")
        .replace('/', "%2F")
        .replace('=', "%3D");
    let no_sec = format!("relay://127.0.0.1:9000/srv_test?key={encoded_pk}");
    let err = parse_relay_target(&no_sec).unwrap_err();
    assert!(err.contains("4002"), "expected 4002 in error: {err}");

    let downgraded =
        format!("relay://127.0.0.1:9000/srv_test?key={encoded_pk}&security=legacy&password=pw123");
    let err = parse_relay_target(&downgraded).unwrap_err();
    assert!(err.contains("4002"), "expected 4002 in error: {err}");
    assert!(!err.contains("pw123"), "error must redact password: {err}");
}

#[tokio::test]
async fn relay_noise_nk_roundtrip_zero_knowledge_pinning_and_revoke_before_delete() {
    let relay = LocalRelay::start().await;
    let secret = [0x42u8; 32];
    let pk_b64 = daemon_pk_b64(secret);
    let revoked = Arc::new(Mutex::new(Vec::new()));
    let _daemon = spawn_mock_relay_daemon(
        relay.endpoint(),
        "srv_rk1".to_owned(),
        secret,
        MockDaemonMode::Normal,
        Arc::clone(&revoked),
    );

    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let device_pk = store.begin_pairing("host_r1").unwrap();
    store.commit_admission("host_r1", "cred_rk1").unwrap();
    store.save_host_password("host_r1", "pw_rk1").unwrap();

    let (event_tx, _event_rx) = mpsc::unbounded_channel::<ConnectionEvent>();
    let uri = relay_uri(&relay.endpoint(), "srv_rk1", &pk_b64);
    let (conn, info) = connect_relay_ws("host_r1", &uri, "client-r1", None, &store, event_tx)
        .await
        .expect("relay Noise NK connect succeeds");

    assert_eq!(info.server_id, "srv_rk1");
    let pin = store
        .daemon_security_pin("srv_rk1")
        .unwrap()
        .expect("daemon pin persisted after admission");
    assert_eq!(pin.daemon_public_key_b64, pk_b64);
    assert_eq!(pin.minimum_security_mode, "protected");

    let resp = conn
        .send_rpc(
            json!({ "type": "relay.echo.request", "marker": "TOP_SECRET_MARKER_XYZ" }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("encrypted RPC round-trip succeeds");
    assert_eq!(
        resp.get("payload")
            .and_then(|p| p.get("echo"))
            .and_then(Value::as_str),
        Some("secret-rpc-payload-42")
    );

    // Zero-knowledge assertion: Relay must NEVER observe plaintext RPC markers or passwords.
    for text in relay.observed_text() {
        assert!(!text.contains("TOP_SECRET_MARKER_XYZ"));
        assert!(!text.contains("secret-rpc-payload-42"));
        assert!(!text.contains("pw_rk1"));
    }

    // Online revoke-before-delete over Relay.
    let revoke_res = conn
        .send_rpc(
            json!({ "type": "access.credential.revoke.request", "credentialId": "cred_rk1" }),
            false,
            Duration::from_secs(5),
        )
        .await;
    assert!(revoke_res.is_ok());
    let removed = store
        .remove_host("host_r1", false, |cid| {
            assert_eq!(cid, "cred_rk1");
            Ok(())
        })
        .unwrap();
    assert!(removed);
    assert_eq!(*revoked.lock().unwrap(), vec!["cred_rk1"]);
    assert_eq!(store.public_key("host_r1").unwrap(), None);
    assert_ne!(device_pk, "");

    conn.close();
}

#[tokio::test]
async fn relay_downgrade_and_pin_mismatch_close_4002_without_deleting_existing_keys() {
    let relay = LocalRelay::start().await;
    let secret = [0x61u8; 32];
    let pk_b64 = daemon_pk_b64(secret);
    let wrong_pk_b64 = daemon_pk_b64([0x62u8; 32]);
    let revoked = Arc::new(Mutex::new(Vec::new()));

    // Pre-admit keypair and pin in SecureStore.
    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let existing_pk = store.begin_pairing("host_dg").unwrap();
    store.commit_admission("host_dg", "cred_dg").unwrap();
    store.save_host_password("host_dg", "keep_me").unwrap();
    store
        .pin_daemon_security("srv_dg", &pk_b64, "protected")
        .unwrap();

    // 1. Pin mismatch fails with 4002 and keeps existing admitted key + pin intact.
    let (tx1, _rx1) = mpsc::unbounded_channel();
    let bad_uri = relay_uri(&relay.endpoint(), "srv_dg", &wrong_pk_b64);
    let err = match connect_relay_ws("host_dg", &bad_uri, "c1", None, &store, tx1).await {
        Ok(_) => panic!("pin mismatch must fail"),
        Err(e) => e,
    };
    assert!(err.contains("4002"), "expected 4002: {err}");
    assert_eq!(
        store.public_key("host_dg").unwrap().as_deref(),
        Some(existing_pk.as_str())
    );
    assert!(store.has_host_password("host_dg").unwrap());
    assert_eq!(
        store
            .daemon_security_pin("srv_dg")
            .unwrap()
            .unwrap()
            .daemon_public_key_b64,
        pk_b64
    );

    // 2. Non-protected `e2ee_ready` downgrade closes socket with exact code 4002.
    let _daemon = spawn_mock_relay_daemon(
        relay.endpoint(),
        "srv_dg".to_owned(),
        secret,
        MockDaemonMode::DowngradeReady,
        revoked,
    );
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let ok_uri = relay_uri(&relay.endpoint(), "srv_dg", &pk_b64);
    let err = match connect_relay_ws("host_dg", &ok_uri, "c2", None, &store, tx2).await {
        Ok(_) => panic!("downgraded ready must fail"),
        Err(e) => e,
    };
    assert!(err.contains("4002"), "expected 4002: {err}");

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        relay
            .client_close_codes()
            .contains(&RelayClientCloseCode::ProtectedHandshakeFailed.code()),
        "expected RFC 6455 close 4002, observed {:?}",
        relay.client_close_codes()
    );
    // Existing admitted credentials MUST survive rejection!
    assert_eq!(
        store.public_key("host_dg").unwrap().as_deref(),
        Some(existing_pk.as_str())
    );
    assert_eq!(
        store.persisted_credential_id("host_dg").unwrap().as_deref(),
        Some("cred_dg")
    );
    assert!(store.has_host_password("host_dg").unwrap());
}

#[tokio::test]
async fn relay_tampered_record_and_plaintext_injection_close_4003_and_return_unknown_outcome() {
    for mode in [
        MockDaemonMode::TamperFirstReply,
        MockDaemonMode::InjectPlaintextAfterHandshake,
    ] {
        let relay = LocalRelay::start().await;
        let secret = [0x71u8; 32];
        let pk_b64 = daemon_pk_b64(secret);
        let server_id = format!(
            "srv_rec_{}",
            if matches!(mode, MockDaemonMode::TamperFirstReply) {
                "tamper"
            } else {
                "plain"
            }
        );
        let _daemon = spawn_mock_relay_daemon(
            relay.endpoint(),
            server_id.clone(),
            secret,
            mode,
            Arc::new(Mutex::new(Vec::new())),
        );

        let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let uri = relay_uri(&relay.endpoint(), &server_id, &pk_b64);
        let (conn, _) = connect_relay_ws("host_rec", &uri, "c_rec", None, &store, tx)
            .await
            .expect("initial handshake succeeds");

        let rpc_err = conn
            .send_rpc(
                json!({ "type": "write.test" }),
                false,
                Duration::from_secs(5),
            )
            .await
            .expect_err("tampered/plaintext frame must abort RPC");
        assert!(rpc_err.contains("DAEMON_CONNECTION_LOST"), "got: {rpc_err}");
        assert!(
            rpc_err.contains("\"outcome\":\"unknown\""),
            "got: {rpc_err}"
        );
        assert!(rpc_err.contains("\"retryable\":false"), "got: {rpc_err}");

        // Reader must emit Disconnected and close with browser-safe 4003.
        let mut saw_disconnect = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            if matches!(ev, ConnectionEvent::Disconnected { .. }) {
                saw_disconnect = true;
                break;
            }
        }
        assert!(saw_disconnect, "expected Disconnected event");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            relay
                .client_close_codes()
                .contains(&RelayClientCloseCode::ProtectedRecordFailed.code()),
            "expected RFC 6455 close 4003, observed {:?}",
            relay.client_close_codes()
        );
    }
}
