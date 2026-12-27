//! Per-remote-host single loopback SOCKS5 proxy multiplexing over Slice 4 `network-tunnel`.
//!
//! Multiple browser profiles targeting the same remote host SHARE a single
//! `127.0.0.1:<ephemeralPort>` listener and a single 16-byte binary frame WebSocket tunnel.
//! Tickets, proxy secrets, and cookies are never logged or exposed via `Debug`.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_protocol::binary::network_tunnel::{
    NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES, NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES,
    NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES, NetworkTunnelCloseReason, NetworkTunnelFrame,
    decode_network_tunnel_frame, encode_network_tunnel_frame,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, oneshot};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Connection parameters for opening a remote `network-tunnel` WebSocket.
///
/// Custom [`fmt::Debug`] redacts the one-time ticket string so secrets are never logged.
#[derive(Clone)]
pub struct TunnelTicketSpec {
    /// Dedicated `/ws/tunnel` WebSocket URL (`ws://` or `wss://`).
    pub ws_url: String,
    /// Single-use high-entropy tunnel ticket (redacted in `Debug`).
    ticket: String,
}

impl TunnelTicketSpec {
    /// Constructs a new [`TunnelTicketSpec`].
    pub fn new(ws_url: impl Into<String>, ticket: impl Into<String>) -> Self {
        Self {
            ws_url: ws_url.into(),
            ticket: ticket.into(),
        }
    }

    fn expose_ticket(&self) -> &str {
        &self.ticket
    }
}

impl fmt::Debug for TunnelTicketSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelTicketSpec")
            .field("ws_url", &self.ws_url)
            .field("ticket", &"[REDACTED]")
            .finish()
    }
}

/// Errors produced by [`RemoteBrowserProxyPool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserProxyError {
    /// Stable programmatic error code.
    pub code: &'static str,
    /// Secret-free diagnostic message.
    pub message: String,
}

impl BrowserProxyError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for BrowserProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for BrowserProxyError {}

struct PendingOpen {
    reply_tx: oneshot::Sender<Result<u32, NetworkTunnelCloseReason>>,
}

struct ActiveStream {
    data_tx: mpsc::UnboundedSender<StreamEvent>,
    send_window: u64,
    closed: bool,
}

enum StreamEvent {
    Data(Bytes),
    HalfClose,
    Closed,
}

struct MuxState {
    conn_send_window: u64,
    pending_opens: HashMap<u32, PendingOpen>,
    streams: HashMap<u32, ActiveStream>,
    dead: bool,
    close_code: Option<u16>,
}

struct TunnelMux {
    outbound_tx: mpsc::UnboundedSender<WsMessage>,
    next_stream_id: AtomicU32,
    state: Arc<Mutex<MuxState>>,
    window_notify: Arc<Notify>,
    alive: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
}

impl TunnelMux {
    async fn connect(spec: &TunnelTicketSpec) -> Result<Arc<Self>, BrowserProxyError> {
        let (mut ws, _) = connect_async(&spec.ws_url).await.map_err(|err| {
            BrowserProxyError::new(
                "proxy_tunnel_connect_failed",
                format!("tunnel connect failed: {err}"),
            )
        })?;

        let hello = json!({
            "type": "tunnel_hello",
            "ticket": spec.expose_ticket(),
        });
        ws.send(WsMessage::Text(hello.to_string().into()))
            .await
            .map_err(|err| {
                BrowserProxyError::new(
                    "proxy_tunnel_hello_failed",
                    format!("tunnel hello failed: {err}"),
                )
            })?;

        let first = ws
            .next()
            .await
            .ok_or_else(|| {
                BrowserProxyError::new("proxy_tunnel_closed", "tunnel closed before ready")
            })?
            .map_err(|err| {
                BrowserProxyError::new("proxy_tunnel_error", format!("tunnel read failed: {err}"))
            })?;

        let ready_text = first.into_text().map_err(|_| {
            BrowserProxyError::new("proxy_tunnel_protocol", "expected JSON tunnel_ready frame")
        })?;
        let ready_json: Value = serde_json::from_str(&ready_text).map_err(|_| {
            BrowserProxyError::new("proxy_tunnel_protocol", "malformed tunnel_ready JSON")
        })?;

        if ready_json.get("type").and_then(Value::as_str) != Some("tunnel_ready") {
            let code = ready_json
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("tunnel_rejected");
            return Err(BrowserProxyError::new(
                "proxy_tunnel_rejected",
                format!("network-tunnel rejected handshake ({code})"),
            ));
        }

        let initial_conn_win = ready_json
            .get("initialConnectionWindowBytes")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES));

        let (mut ws_sink, mut ws_stream) = ws.split();
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<WsMessage>();
        let state = Arc::new(Mutex::new(MuxState {
            conn_send_window: initial_conn_win,
            pending_opens: HashMap::new(),
            streams: HashMap::new(),
            dead: false,
            close_code: None,
        }));
        let window_notify = Arc::new(Notify::new());
        let alive = Arc::new(AtomicBool::new(true));
        let shutdown_notify = Arc::new(Notify::new());

        let writer_shutdown = Arc::clone(&shutdown_notify);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = writer_shutdown.notified() => break,
                    msg = outbound_rx.recv() => {
                        let Some(msg) = msg else { break };
                        if ws_sink.send(msg).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = ws_sink.close().await;
        });

        let mux = Arc::new(Self {
            outbound_tx,
            next_stream_id: AtomicU32::new(1),
            state: Arc::clone(&state),
            window_notify: Arc::clone(&window_notify),
            alive: Arc::clone(&alive),
            shutdown_notify: Arc::clone(&shutdown_notify),
        });

        let reader_mux = Arc::clone(&mux);
        tokio::spawn(async move {
            let mut close_code = None;
            loop {
                let item = tokio::select! {
                    _ = reader_mux.shutdown_notify.notified() => break,
                    item = ws_stream.next() => item,
                };
                let Some(Ok(msg)) = item else {
                    break;
                };
                match msg {
                    WsMessage::Binary(raw) => {
                        if let Ok(frame) = decode_network_tunnel_frame(raw) {
                            reader_mux.handle_inbound(frame);
                        }
                    }
                    WsMessage::Close(frame) => {
                        close_code = frame.map(|f| u16::from(f.code));
                        break;
                    }
                    WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
                    WsMessage::Text(_) => break,
                }
            }
            reader_mux.mark_dead(close_code);
        });

        Ok(mux)
    }

    fn send_frame(&self, frame: &NetworkTunnelFrame) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        let Ok(bytes) = encode_network_tunnel_frame(frame) else {
            return false;
        };
        self.outbound_tx.send(WsMessage::Binary(bytes)).is_ok()
    }

    fn handle_inbound(&self, frame: NetworkTunnelFrame) {
        match frame {
            NetworkTunnelFrame::Opened {
                stream_id,
                initial_window_bytes,
                ..
            } => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pending) = st.pending_opens.remove(&stream_id) {
                    let _ = pending.reply_tx.send(Ok(initial_window_bytes));
                }
            }
            NetworkTunnelFrame::Data {
                stream_id, data, ..
            } => {
                let tx = {
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.streams.get(&stream_id).map(|s| s.data_tx.clone())
                };
                if let Some(tx) = tx {
                    let _ = tx.send(StreamEvent::Data(data));
                }
            }
            NetworkTunnelFrame::WindowUpdate {
                stream_id,
                credit_bytes,
                ..
            } => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if stream_id == 0 {
                    st.conn_send_window =
                        st.conn_send_window.saturating_add(u64::from(credit_bytes));
                } else if let Some(stream) = st.streams.get_mut(&stream_id) {
                    stream.send_window = stream.send_window.saturating_add(u64::from(credit_bytes));
                }
                self.window_notify.notify_waiters();
            }
            NetworkTunnelFrame::HalfClose { stream_id, .. } => {
                let tx = {
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.streams.get(&stream_id).map(|s| s.data_tx.clone())
                };
                if let Some(tx) = tx {
                    let _ = tx.send(StreamEvent::HalfClose);
                }
            }
            NetworkTunnelFrame::Close {
                stream_id, reason, ..
            } => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pending) = st.pending_opens.remove(&stream_id) {
                    let _ = pending.reply_tx.send(Err(reason));
                }
                if let Some(mut stream) = st.streams.remove(&stream_id) {
                    stream.closed = true;
                    let _ = stream.data_tx.send(StreamEvent::Closed);
                }
                self.window_notify.notify_waiters();
            }
            NetworkTunnelFrame::Ping { payload, flags } => {
                let _ = self.send_frame(&NetworkTunnelFrame::Pong { payload, flags });
            }
            NetworkTunnelFrame::Pong { .. } | NetworkTunnelFrame::Open { .. } => {}
        }
    }

    fn mark_dead(&self, close_code: Option<u16>) {
        self.alive.store(false, Ordering::Release);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.dead {
            return;
        }
        st.dead = true;
        st.close_code = close_code;
        for (_, pending) in st.pending_opens.drain() {
            let _ = pending.reply_tx.send(Err(NetworkTunnelCloseReason::Reset));
        }
        for (_, mut stream) in st.streams.drain() {
            stream.closed = true;
            let _ = stream.data_tx.send(StreamEvent::Closed);
        }
        drop(st);
        self.window_notify.notify_waiters();
        self.shutdown_notify.notify_waiters();
    }

    async fn open_stream(
        &self,
        host: String,
        port: u16,
    ) -> Result<(u32, mpsc::UnboundedReceiver<StreamEvent>), NetworkTunnelCloseReason> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(NetworkTunnelCloseReason::Reset);
        }
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        let (data_tx, data_rx) = mpsc::unbounded_channel();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.dead {
                return Err(NetworkTunnelCloseReason::Reset);
            }
            st.pending_opens.insert(stream_id, PendingOpen { reply_tx });
            st.streams.insert(
                stream_id,
                ActiveStream {
                    data_tx,
                    send_window: u64::from(NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES),
                    closed: false,
                },
            );
        }

        if !self.send_frame(&NetworkTunnelFrame::Open {
            stream_id,
            host,
            port,
            flags: 0,
        }) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_opens.remove(&stream_id);
            st.streams.remove(&stream_id);
            return Err(NetworkTunnelCloseReason::Reset);
        }

        match reply_rx.await {
            Ok(Ok(initial_win)) => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(stream) = st.streams.get_mut(&stream_id) {
                    stream.send_window = u64::from(initial_win);
                }
                Ok((stream_id, data_rx))
            }
            Ok(Err(reason)) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .streams
                    .remove(&stream_id);
                Err(reason)
            }
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .streams
                    .remove(&stream_id);
                Err(NetworkTunnelCloseReason::Reset)
            }
        }
    }

    async fn send_stream_data(&self, stream_id: u32, payload: &[u8]) -> bool {
        let mut offset = 0usize;
        while offset < payload.len() {
            let want = (payload.len() - offset).min(NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES);
            let granted = loop {
                let notified = self.window_notify.notified();
                {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.dead {
                        return false;
                    }
                    let Some(stream_win) = st.streams.get(&stream_id).map(|s| s.send_window) else {
                        return false;
                    };
                    let avail = st.conn_send_window.min(stream_win);
                    if avail > 0 {
                        let take = (want as u64).min(avail);
                        st.conn_send_window -= take;
                        if let Some(stream) = st.streams.get_mut(&stream_id) {
                            stream.send_window -= take;
                        }
                        break take as usize;
                    }
                }
                notified.await;
            };
            let chunk = Bytes::copy_from_slice(&payload[offset..offset + granted]);
            if !self.send_frame(&NetworkTunnelFrame::Data {
                stream_id,
                data: chunk,
                flags: 0,
            }) {
                return false;
            }
            offset += granted;
        }
        true
    }

    fn close_stream(&self, stream_id: u32) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .streams
            .remove(&stream_id);
        let _ = self.send_frame(&NetworkTunnelFrame::Close {
            stream_id,
            reason: NetworkTunnelCloseReason::Normal,
            message: None,
            flags: 0,
        });
    }

    fn shutdown(&self) {
        self.mark_dead(None);
    }
}

/// Active loopback SOCKS5 proxy shared by all profiles targeting one remote host.
struct HostSocks5Entry {
    local_addr: SocketAddr,
    mux: Arc<TunnelMux>,
    profiles: Mutex<HashSet<String>>,
    stop_notify: Arc<Notify>,
}

impl HostSocks5Entry {
    fn is_alive(&self) -> bool {
        self.mux.alive.load(Ordering::Acquire)
    }
}

/// Pool managing one loopback SOCKS5 proxy listener per remote host.
#[derive(Clone, Default)]
pub struct RemoteBrowserProxyPool {
    hosts: Arc<AsyncMutex<HashMap<String, Arc<HostSocks5Entry>>>>,
}

impl fmt::Debug for RemoteBrowserProxyPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteBrowserProxyPool").finish()
    }
}

impl RemoteBrowserProxyPool {
    /// Creates an empty proxy pool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensures a single loopback `127.0.0.1:<ephemeralPort>` SOCKS5 proxy exists for `host_id`.
    ///
    /// Additional `profile_id` calls for the same `host_id` reuse the existing listener port
    /// and underlying `network-tunnel` binary WebSocket connection.
    pub async fn ensure_proxy(
        &self,
        host_id: &str,
        profile_id: &str,
        spec: TunnelTicketSpec,
    ) -> Result<SocketAddr, BrowserProxyError> {
        let mut map = self.hosts.lock().await;
        if let Some(existing) = map.get(host_id) {
            if existing.is_alive() {
                existing
                    .profiles
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(profile_id.to_owned());
                return Ok(existing.local_addr);
            }
            existing.stop_notify.notify_waiters();
            map.remove(host_id);
        }

        let mux = TunnelMux::connect(&spec).await?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|err| {
                mux.shutdown();
                BrowserProxyError::new(
                    "proxy_bind_failed",
                    format!("failed to bind loopback SOCKS5 listener: {err}"),
                )
            })?;
        let local_addr = listener.local_addr().map_err(|err| {
            mux.shutdown();
            BrowserProxyError::new("proxy_bind_failed", format!("failed to query port: {err}"))
        })?;

        let stop_notify = Arc::new(Notify::new());
        let mut profiles = HashSet::new();
        profiles.insert(profile_id.to_owned());
        let entry = Arc::new(HostSocks5Entry {
            local_addr,
            mux: Arc::clone(&mux),
            profiles: Mutex::new(profiles),
            stop_notify: Arc::clone(&stop_notify),
        });
        map.insert(host_id.to_owned(), Arc::clone(&entry));

        let pool_hosts = Arc::clone(&self.hosts);
        let host_key = host_id.to_owned();
        let accept_mux = Arc::clone(&mux);
        let accept_stop = Arc::clone(&stop_notify);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_stop.notified() => break,
                    _ = accept_mux.shutdown_notify.notified() => break,
                    accepted = listener.accept() => {
                        let Ok((client, _)) = accepted else { break };
                        let conn_mux = Arc::clone(&accept_mux);
                        tokio::spawn(async move {
                            let _ = handle_socks5_client(client, conn_mux).await;
                        });
                    }
                }
            }
            drop(listener);
            let mut guard = pool_hosts.lock().await;
            if let Some(cur) = guard.get(&host_key)
                && Arc::ptr_eq(cur, &entry)
            {
                guard.remove(&host_key);
            }
        });

        Ok(local_addr)
    }

    /// Returns `true` when `host_id` has an active, non-revoked loopback proxy.
    pub fn is_active(&self, host_id: &str) -> bool {
        let Ok(guard) = self.hosts.try_lock() else {
            return false;
        };
        guard.get(host_id).is_some_and(|e| e.is_alive())
    }

    /// Returns the bound loopback socket address for `host_id` if currently active.
    pub fn local_addr(&self, host_id: &str) -> Option<SocketAddr> {
        let guard = self.hosts.try_lock().ok()?;
        guard
            .get(host_id)
            .filter(|e| e.is_alive())
            .map(|e| e.local_addr)
    }

    /// Closes and removes the proxy for `host_id` if present.
    pub async fn close_host(&self, host_id: &str) {
        let removed = self.hosts.lock().await.remove(host_id);
        if let Some(entry) = removed {
            entry.mux.shutdown();
            entry.stop_notify.notify_waiters();
        }
    }
}

async fn handle_socks5_client(mut client: TcpStream, mux: Arc<TunnelMux>) -> io::Result<()> {
    let _ = client.set_nodelay(true);

    // 1. Greeting: [VER=5, NMETHODS, METHODS...]
    let mut header = [0u8; 2];
    client.read_exact(&mut header).await?;
    if header[0] != 0x05 {
        return Ok(());
    }
    let mut methods = vec![0u8; header[1] as usize];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        let _ = client.write_all(&[0x05, 0xff]).await;
        return Ok(());
    }
    client.write_all(&[0x05, 0x00]).await?;

    // 2. Request: [VER=5, CMD, RSV=0, ATYP, DST.ADDR, DST.PORT]
    let mut req_hdr = [0u8; 4];
    client.read_exact(&mut req_hdr).await?;
    if req_hdr[0] != 0x05 || req_hdr[1] != 0x01 {
        send_socks5_reply(&mut client, 0x07).await?;
        return Ok(());
    }
    let host = match req_hdr[3] {
        0x01 => {
            let mut addr = [0u8; 4];
            client.read_exact(&mut addr).await?;
            IpAddr::V4(Ipv4Addr::from(addr)).to_string()
        }
        0x03 => {
            let mut len_buf = [0u8; 1];
            client.read_exact(&mut len_buf).await?;
            let mut domain = vec![0u8; len_buf[0] as usize];
            client.read_exact(&mut domain).await?;
            match String::from_utf8(domain) {
                Ok(s) => s,
                Err(_) => {
                    send_socks5_reply(&mut client, 0x01).await?;
                    return Ok(());
                }
            }
        }
        0x04 => {
            let mut addr = [0u8; 16];
            client.read_exact(&mut addr).await?;
            IpAddr::V6(Ipv6Addr::from(addr)).to_string()
        }
        _ => {
            send_socks5_reply(&mut client, 0x08).await?;
            return Ok(());
        }
    };
    let mut port_buf = [0u8; 2];
    client.read_exact(&mut port_buf).await?;
    let port = u16::from_be_bytes(port_buf);

    // 3. Open tunneled stream (remote daemon enforces post-DNS SSRF/IMDSv2 blocking).
    let (stream_id, mut data_rx) = match mux.open_stream(host, port).await {
        Ok(opened) => opened,
        Err(reason) => {
            let rep = map_close_reason_to_socks5_reply(reason);
            let _ = send_socks5_reply(&mut client, rep).await;
            return Ok(());
        }
    };

    send_socks5_reply(&mut client, 0x00).await?;

    let (mut read_half, mut write_half) = client.into_split();
    let mux_up = Arc::clone(&mux);
    let upload = tokio::spawn(async move {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match read_half.read(&mut buf).await {
                Ok(0) => {
                    let _ = mux_up.send_frame(&NetworkTunnelFrame::HalfClose {
                        stream_id,
                        flags: 0,
                    });
                    break;
                }
                Ok(n) => {
                    if !mux_up.send_stream_data(stream_id, &buf[..n]).await {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mux_down = Arc::clone(&mux);
    let download = tokio::spawn(async move {
        while let Some(evt) = data_rx.recv().await {
            match evt {
                StreamEvent::Data(bytes) => {
                    let len = bytes.len() as u32;
                    if write_half.write_all(&bytes).await.is_err() {
                        break;
                    }
                    if len > 0 {
                        let _ = mux_down.send_frame(&NetworkTunnelFrame::WindowUpdate {
                            stream_id: 0,
                            credit_bytes: len,
                            flags: 0,
                        });
                        let _ = mux_down.send_frame(&NetworkTunnelFrame::WindowUpdate {
                            stream_id,
                            credit_bytes: len,
                            flags: 0,
                        });
                    }
                }
                StreamEvent::HalfClose => {
                    let _ = write_half.shutdown().await;
                }
                StreamEvent::Closed => break,
            }
        }
    });

    // Wait for download to complete even after client sends EOF (TCP half-close).
    // If the tunnel dies or closes, `download` receives `StreamEvent::Closed` and exits.
    let _ = download.await;
    upload.abort();
    mux.close_stream(stream_id);
    Ok(())
}

async fn send_socks5_reply(stream: &mut TcpStream, rep: u8) -> io::Result<()> {
    // [VER=5, REP, RSV=0, ATYP=IPv4, 0.0.0.0:0]
    stream
        .write_all(&[0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
}

const fn map_close_reason_to_socks5_reply(reason: NetworkTunnelCloseReason) -> u8 {
    match reason {
        NetworkTunnelCloseReason::PolicyDenied => 0x02,
        NetworkTunnelCloseReason::HostUnreachable | NetworkTunnelCloseReason::DnsFailed => 0x04,
        NetworkTunnelCloseReason::ConnectRefused => 0x05,
        _ => 0x01,
    }
}
