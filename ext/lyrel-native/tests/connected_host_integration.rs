//! Integration tests for `TransportKind::ConnectedHost` (single-hop `hosts.route.open`,
//! zero-copy `0x30` binary routing, routed session/RPC parity, second-hop rejection,
//! single-route close isolation, and `DAEMON_CONNECTION_LOST (outcome: "unknown")` on parent drop).

#![cfg(not(target_arch = "wasm32"))]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_native::secure_store::{MemorySecureStoreBackend, SecureStoreManager};
use lyrel_native::transport::native_ws::{ConnectionEvent, connect_direct_ws, connect_routed_host};
use lyrel_native::transport::parse_connected_host_target;
use lyrel_protocol::binary::host_route::{
    HOST_ROUTE_OPCODE, decode_host_route_frame, encode_host_route_frame,
};
use lyrel_protocol::binary::terminal::{
    TerminalStreamFrame, TerminalStreamOpcode, decode_terminal_stream_frame,
    encode_terminal_stream_frame,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[test]
fn parse_connected_host_target_validates_format() {
    let ok = parse_connected_host_target("connected://parent_1/srv_remote_b").unwrap();
    assert_eq!(ok.parent_host_id, "parent_1");
    assert_eq!(ok.target_server_id, "srv_remote_b");

    assert!(parse_connected_host_target("ws://127.0.0.1:6789/ws").is_err());
    assert!(parse_connected_host_target("connected://parent_only").is_err());
    assert!(parse_connected_host_target("connected:///srv_b").is_err());
    assert!(parse_connected_host_target("connected://parent/").is_err());
    assert!(parse_connected_host_target("connected://parent/a/b").is_err());
    assert!(parse_connected_host_target("connected://../srv_b").is_err());
}

struct MockParentStats {
    raw_0x30_from_client: Mutex<Vec<Vec<u8>>>,
    saw_base64_route_frame: Mutex<bool>,
    non_idempotent_received: AtomicUsize,
}

async fn spawn_mock_parent_daemon(
    drop_on_write: bool,
    stats: Arc<MockParentStats>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/ws");
    let task = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(mut ws) = accept_async(stream).await else {
            return;
        };
        let mut active_route_id: Option<String> = None;

        while let Some(Ok(frame)) = ws.next().await {
            match frame {
                WsMessage::Text(text) => {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match val.get("type").and_then(Value::as_str) {
                        Some("hello") => {
                            let info = json!({
                                "type": "session",
                                "message": {
                                    "type": "status",
                                    "payload": {
                                        "status": "server_info",
                                        "serverId": "srv_parent_a",
                                        "accountId": "owner",
                                        "subscriptionOwnership": "modern",
                                    }
                                }
                            });
                            let _ = ws.send(WsMessage::Text(info.to_string().into())).await;
                        }
                        Some("session") => {
                            let msg = val.get("message").cloned().unwrap_or(Value::Null);
                            let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
                            let req_id = msg.get("requestId").and_then(Value::as_str).unwrap_or("");
                            match mtype {
                                "hosts.route.open.request" => {
                                    let rid = "rt_b_001".to_owned();
                                    active_route_id = Some(rid.clone());
                                    let resp = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "hosts.route.open.response",
                                            "payload": {
                                                "requestId": req_id,
                                                "routeId": rid,
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(resp.to_string().into())).await;
                                }
                                "hosts.route.frame.request" => {
                                    if msg.get("binary").and_then(Value::as_bool) == Some(true) {
                                        *stats.saw_base64_route_frame.lock().unwrap() = true;
                                    }
                                    let rid =
                                        msg.get("routeId").and_then(Value::as_str).unwrap_or("");
                                    let data =
                                        msg.get("data").and_then(Value::as_str).unwrap_or("");
                                    let Ok(inner) = serde_json::from_str::<Value>(data) else {
                                        continue;
                                    };
                                    match inner.get("type").and_then(Value::as_str) {
                                        Some("hello") => {
                                            let server_info = json!({
                                                "type": "session",
                                                "message": {
                                                    "type": "status",
                                                    "payload": {
                                                        "status": "server_info",
                                                        "serverId": "srv_remote_b",
                                                        "accountId": "owner",
                                                        "subscriptionOwnership": "modern",
                                                    }
                                                }
                                            });
                                            let wrapped = json!({
                                                "type": "session",
                                                "message": {
                                                    "type": "hosts.route.frame",
                                                    "payload": {
                                                        "subscriptionId": rid,
                                                        "data": server_info.to_string(),
                                                        "binary": false,
                                                    }
                                                }
                                            });
                                            let _ = ws
                                                .send(WsMessage::Text(wrapped.to_string().into()))
                                                .await;
                                        }
                                        Some("session") => {
                                            let sm = inner
                                                .get("message")
                                                .cloned()
                                                .unwrap_or(Value::Null);
                                            let stype = sm
                                                .get("type")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            let sreq = sm
                                                .get("requestId")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            if stype == "write.non_idempotent" {
                                                stats
                                                    .non_idempotent_received
                                                    .fetch_add(1, Ordering::SeqCst);
                                                if drop_on_write {
                                                    // Abruptly drop parent physical link!
                                                    let _ = ws.close(None).await;
                                                    return;
                                                }
                                            }
                                            let reply_inner =
                                                if stype == "subscribe_terminal_request" {
                                                    json!({
                                                        "type": "session",
                                                        "message": {
                                                            "type": "subscribe_terminal_response",
                                                            "payload": {
                                                                "requestId": sreq,
                                                                "terminalId": "term_b1",
                                                                "slot": 7,
                                                            }
                                                        }
                                                    })
                                                } else if stype == "close_only_route" {
                                                    let closed = json!({
                                                        "type": "session",
                                                        "message": {
                                                            "type": "hosts.route.closed",
                                                            "payload": {
                                                                "subscriptionId": rid,
                                                                "code": "host_offline",
                                                                "message": "remote B restarted",
                                                            }
                                                        }
                                                    });
                                                    let _ = ws
                                                        .send(WsMessage::Text(
                                                            closed.to_string().into(),
                                                        ))
                                                        .await;
                                                    continue;
                                                } else {
                                                    json!({
                                                        "type": "session",
                                                        "message": {
                                                            "type": "remote.echo.response",
                                                            "payload": {
                                                                "requestId": sreq,
                                                                "from": "srv_remote_b",
                                                            }
                                                        }
                                                    })
                                                };
                                            let wrapped = json!({
                                                "type": "session",
                                                "message": {
                                                    "type": "hosts.route.frame",
                                                    "payload": {
                                                        "subscriptionId": rid,
                                                        "data": reply_inner.to_string(),
                                                        "binary": false,
                                                    }
                                                }
                                            });
                                            let _ = ws
                                                .send(WsMessage::Text(wrapped.to_string().into()))
                                                .await;
                                        }
                                        _ => {}
                                    }
                                }
                                "parent.ping.request" => {
                                    let resp = json!({
                                        "type": "session",
                                        "message": {
                                            "type": "parent.ping.response",
                                            "payload": {
                                                "requestId": req_id,
                                                "alive": true,
                                            }
                                        }
                                    });
                                    let _ = ws.send(WsMessage::Text(resp.to_string().into())).await;
                                }
                                "hosts.route.close.request" => {
                                    active_route_id = None;
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                WsMessage::Binary(bin) => {
                    assert_eq!(
                        bin.first(),
                        Some(&HOST_ROUTE_OPCODE),
                        "binary must use 0x30"
                    );
                    let decoded = decode_host_route_frame(bin).expect("valid 0x30 frame");
                    stats
                        .raw_0x30_from_client
                        .lock()
                        .unwrap()
                        .push(decoded.payload.to_vec());
                    // Echo back terminal output wrapped in 0x30 zero-copy!
                    if let Ok(term_in) = decode_terminal_stream_frame(decoded.payload) {
                        assert_eq!(term_in.opcode, TerminalStreamOpcode::Input);
                        let term_out = encode_terminal_stream_frame(&TerminalStreamFrame {
                            opcode: TerminalStreamOpcode::Output,
                            slot: term_in.slot,
                            payload: term_in.payload,
                        });
                        let rid = active_route_id.as_deref().unwrap_or(&decoded.route_id);
                        let wrapped = encode_host_route_frame(rid, &term_out).unwrap();
                        let _ = ws.send(WsMessage::Binary(wrapped)).await;
                    }
                }
                WsMessage::Close(_) => break,
                _ => {}
            }
        }
    });
    (ws_url, task)
}

#[tokio::test]
async fn connected_host_rpc_zero_copy_0x30_binary_second_hop_reject_and_route_close_isolation() {
    let stats = Arc::new(MockParentStats {
        raw_0x30_from_client: Mutex::new(Vec::new()),
        saw_base64_route_frame: Mutex::new(false),
        non_idempotent_received: AtomicUsize::new(0),
    });
    let (parent_url, parent_task) = spawn_mock_parent_daemon(false, Arc::clone(&stats)).await;
    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));

    let (parent_tx, _parent_rx) = mpsc::unbounded_channel();
    let (parent_conn, parent_info) =
        connect_direct_ws("parent_a", &parent_url, "c_parent", None, &store, parent_tx)
            .await
            .expect("parent connect");
    assert_eq!(parent_info.server_id, "srv_parent_a");

    let (routed_tx, mut routed_rx) = mpsc::unbounded_channel();
    let (routed_conn, routed_info) = connect_routed_host(
        "routed_b",
        &parent_conn,
        "srv_remote_b",
        "c_routed",
        None,
        &store,
        routed_tx,
    )
    .await
    .expect("routed host connect");
    assert_eq!(routed_info.server_id, "srv_remote_b");

    // Second-hop routing MUST be rejected unconditionally!
    let (hop2_tx, _hop2_rx) = mpsc::unbounded_channel();
    let hop2_err = match connect_routed_host(
        "routed_c",
        &routed_conn,
        "srv_remote_c",
        "c_hop2",
        None,
        &store,
        hop2_tx,
    )
    .await
    {
        Ok(_) => panic!("second hop must be rejected"),
        Err(e) => e,
    };
    assert!(
        hop2_err.contains("unsupported_capability"),
        "got: {hop2_err}"
    );

    // Routed JSON RPC parity.
    let echo = routed_conn
        .send_rpc(
            json!({ "type": "remote.echo.request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("routed JSON RPC");
    assert_eq!(
        echo.get("payload")
            .and_then(|p| p.get("from"))
            .and_then(Value::as_str),
        Some("srv_remote_b")
    );

    // Subscribe terminal & test zero-copy 0x30 binary round-trip (NO base64!).
    let sub = routed_conn
        .send_rpc(
            json!({ "type": "subscribe_terminal_request", "terminalId": "term_b1" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("routed terminal subscribe");
    assert_eq!(
        sub.get("payload")
            .and_then(|p| p.get("slot"))
            .and_then(Value::as_u64),
        Some(7)
    );

    routed_conn
        .send_terminal_input("term_b1", b"echo hello-0x30\n")
        .expect("send binary terminal input over 0x30");

    let mut saw_output = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), routed_rx.recv()).await {
        if let ConnectionEvent::TerminalStream(tev) = ev
            && tev.kind == "output"
        {
            assert_eq!(tev.terminal_id, "term_b1");
            assert_eq!(tev.data.as_deref(), Some("echo hello-0x30\n"));
            saw_output = true;
            break;
        }
    }
    assert!(saw_output, "expected routed 0x30 binary terminal output");
    assert!(
        !*stats.saw_base64_route_frame.lock().unwrap(),
        "must never base64 binary frames"
    );
    assert_eq!(stats.raw_0x30_from_client.lock().unwrap().len(), 1);

    // Single route close MUST leave parent physical link healthy!
    let _ = routed_conn.send_session_notification(json!({ "type": "close_only_route" }));
    let mut saw_disconnect = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), routed_rx.recv()).await {
        if matches!(ev, ConnectionEvent::Disconnected { .. }) {
            saw_disconnect = true;
            break;
        }
    }
    assert!(
        saw_disconnect,
        "expected routed disconnect on hosts.route.closed"
    );
    assert!(!routed_conn.is_alive());
    assert!(
        parent_conn.is_alive(),
        "parent physical link must stay alive"
    );

    let parent_pong = parent_conn
        .send_rpc(
            json!({ "type": "parent.ping.request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("parent still responds");
    assert_eq!(
        parent_pong
            .get("payload")
            .and_then(|p| p.get("alive"))
            .and_then(Value::as_bool),
        Some(true)
    );

    parent_conn.close();
    parent_task.abort();
}

#[tokio::test]
async fn connected_host_parent_drop_returns_daemon_connection_lost_unknown_no_replay() {
    let stats = Arc::new(MockParentStats {
        raw_0x30_from_client: Mutex::new(Vec::new()),
        saw_base64_route_frame: Mutex::new(false),
        non_idempotent_received: AtomicUsize::new(0),
    });
    let (parent_url, parent_task) = spawn_mock_parent_daemon(true, Arc::clone(&stats)).await;
    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));

    let (parent_tx, _parent_rx) = mpsc::unbounded_channel();
    let (parent_conn, _) =
        connect_direct_ws("parent_drop", &parent_url, "c_p", None, &store, parent_tx)
            .await
            .unwrap();
    let (routed_tx, _routed_rx) = mpsc::unbounded_channel();
    let (routed_conn, _) = connect_routed_host(
        "routed_drop",
        &parent_conn,
        "srv_remote_b",
        "c_r",
        None,
        &store,
        routed_tx,
    )
    .await
    .unwrap();

    let err = routed_conn
        .send_rpc(
            json!({ "type": "write.non_idempotent" }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect_err("parent drop must fail pending non-idempotent write");

    assert!(err.contains("DAEMON_CONNECTION_LOST"), "got: {err}");
    assert!(err.contains("\"outcome\":\"unknown\""), "got: {err}");
    assert!(err.contains("\"serverId\":\"srv_remote_b\""), "got: {err}");
    assert!(err.contains("\"retryable\":false"), "got: {err}");
    assert_eq!(
        stats.non_idempotent_received.load(Ordering::SeqCst),
        1,
        "non-idempotent write must NEVER be auto-replayed"
    );
    // Keep Bytes imported cleanly for codec check.
    let _ = Bytes::new();
    parent_task.abort();
}
