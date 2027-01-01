//! Lightweight isolated local **Relay** fixture for black-box E2E tests.
//!
//! Pairs one `role=server` WebSocket and one `role=client` WebSocket per `serverId` slot on a
//! loopback ephemeral port (`127.0.0.1:0`), forwarding text/binary/close frames transparently
//! (preserving RFC 6455 close codes and reasons) while recording raw wire payloads so tests can
//! prove zero-knowledge encryption (the relay never sees plaintext RPC JSON).
//!
//! This is strictly an in-process test fixture, NOT a multi-tenant SaaS relay backend.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Observed frame captured inside the relay fixture for zero-knowledge assertions.
#[derive(Debug, Clone)]
pub enum ObservedRelayFrame {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Default)]
struct Slot {
    server_tx: Option<mpsc::UnboundedSender<Message>>,
    client_tx: Option<mpsc::UnboundedSender<Message>>,
    /// Frames sent by the peer that arrived before the opposite side attached.
    pending_for_server: Vec<Message>,
    pending_for_client: Vec<Message>,
}

struct RelayFixtureState {
    slots: Mutex<HashMap<String, Slot>>,
    server_connects: AtomicUsize,
    client_connects: AtomicUsize,
    observed_frames: Mutex<Vec<ObservedRelayFrame>>,
    observed_server_queries: Mutex<Vec<RelayQuery>>,
    shutdown: CancellationToken,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RelayQuery {
    #[serde(rename = "serverId")]
    pub server_id: String,
    pub role: String,
    #[serde(default)]
    pub v: Option<String>,
    #[serde(rename = "connectionId", default)]
    pub connection_id: Option<String>,
}

/// Running local loopback test relay server.
pub struct TestRelayFixture {
    addr: SocketAddr,
    state: Arc<RelayFixtureState>,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl TestRelayFixture {
    /// Starts a new relay fixture bound to `127.0.0.1:0`.
    pub async fn start() -> Self {
        let shutdown = CancellationToken::new();
        let state = Arc::new(RelayFixtureState {
            slots: Mutex::new(HashMap::new()),
            server_connects: AtomicUsize::new(0),
            client_connects: AtomicUsize::new(0),
            observed_frames: Mutex::new(Vec::new()),
            observed_server_queries: Mutex::new(Vec::new()),
            shutdown: shutdown.clone(),
        });
        let app = Router::new()
            .route("/ws", get(ws_handler))
            .with_state(Arc::clone(&state));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test relay listener");
        let addr = listener.local_addr().expect("relay local addr");
        let stop = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    stop.cancelled().await;
                })
                .await;
        });
        Self {
            addr,
            state,
            shutdown,
            task,
        }
    }

    /// Returns the `host:port` endpoint string suitable for `RelayConfig.endpoint`.
    pub fn endpoint(&self) -> String {
        self.addr.to_string()
    }

    /// Returns the local socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Total number of `role=server` connections accepted by this relay.
    pub fn server_connect_count(&self) -> usize {
        self.state.server_connects.load(Ordering::SeqCst)
    }

    /// Total number of `role=client` connections accepted by this relay.
    pub fn client_connect_count(&self) -> usize {
        self.state.client_connects.load(Ordering::SeqCst)
    }

    /// Snapshot of all raw frames relayed in either direction.
    pub fn observed_frames(&self) -> Vec<ObservedRelayFrame> {
        self.state
            .observed_frames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Snapshot of query parameters received from `role=server` connections.
    pub fn observed_server_queries(&self) -> Vec<RelayQuery> {
        self.state
            .observed_server_queries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Shuts down the relay fixture cleanly.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.task).await;
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<RelayQuery>,
    State(state): State<Arc<RelayFixtureState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_peer(socket, query, state))
}

async fn handle_peer(socket: WebSocket, query: RelayQuery, state: Arc<RelayFixtureState>) {
    let is_server = query.role == "server";
    if is_server {
        state.server_connects.fetch_add(1, Ordering::SeqCst);
        state
            .observed_server_queries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(query.clone());
    } else {
        state.client_connects.fetch_add(1, Ordering::SeqCst);
    }

    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();

    let initial_pending = {
        let mut slots = state.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = slots.entry(query.server_id.clone()).or_default();
        if is_server {
            slot.server_tx = Some(tx.clone());
            std::mem::take(&mut slot.pending_for_server)
        } else {
            slot.client_tx = Some(tx.clone());
            std::mem::take(&mut slot.pending_for_client)
        }
    };

    for msg in initial_pending {
        let _ = tx.send(msg);
    }

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let is_close = matches!(msg, Message::Close(_));
            if sink.send(msg).await.is_err() || is_close {
                break;
            }
        }
        let _ = sink.close().await;
    });

    let shutdown = state.shutdown.clone();
    loop {
        let next = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            maybe = stream.next() => maybe,
        };
        let Some(Ok(msg)) = next else { break };
        match &msg {
            Message::Text(text) => {
                state
                    .observed_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ObservedRelayFrame::Text(text.to_string()));
            }
            Message::Binary(bin) => {
                state
                    .observed_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ObservedRelayFrame::Binary(bin.to_vec()));
            }
            Message::Close(_) | Message::Ping(_) | Message::Pong(_) => {}
        }

        let is_close = matches!(msg, Message::Close(_));
        let forwarded = match msg {
            Message::Close(Some(CloseFrame { code, reason })) => {
                Message::Close(Some(CloseFrame { code, reason }))
            }
            other => other,
        };
        if matches!(forwarded, Message::Ping(_) | Message::Pong(_)) {
            continue;
        }

        {
            let mut slots = state.slots.lock().unwrap_or_else(|e| e.into_inner());
            let slot = slots.entry(query.server_id.clone()).or_default();
            if is_server {
                if let Some(ref peer) = slot.client_tx {
                    let _ = peer.send(forwarded);
                } else if !is_close {
                    slot.pending_for_client.push(forwarded);
                }
            } else if let Some(ref peer) = slot.server_tx {
                let _ = peer.send(forwarded);
            } else if !is_close {
                slot.pending_for_server.push(forwarded);
            }
        }

        if is_close {
            break;
        }
    }

    {
        let mut slots = state.slots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = slots.get_mut(&query.server_id) {
            if is_server {
                slot.server_tx = None;
            } else {
                slot.client_tx = None;
            }
            if slot.server_tx.is_none() && slot.client_tx.is_none() {
                slots.remove(&query.server_id);
            }
        }
    }

    drop(tx);
    let _ = writer.await;
}
