//! Built-in `network-tunnel` binary WebSocket service with one-time ticket issuance,
//! 16-byte big-endian flow-control multiplexing, single-stream fault isolation,
//! post-DNS SSRF / cloud-metadata (IMDSv2) blocking, and real-time `4401` revocation.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::{SinkExt, StreamExt};
use lyrel_protocol::binary::network_tunnel::{
    NETWORK_TUNNEL_HEADER_BYTES, NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES,
    NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES, NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS,
    NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES, NETWORK_TUNNEL_MAX_WINDOW_BYTES,
    NETWORK_TUNNEL_PROTOCOL_VERSION, NetworkTunnelCloseReason, NetworkTunnelCodecErrorCode,
    NetworkTunnelFrame, NetworkTunnelFrameType, decode_network_tunnel_frame,
    encode_network_tunnel_frame,
};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::DaemonPermission;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::access::AdmissionSessionKind;
use crate::revocation::{RevocationBus, RevocationEvent};

/// Dedicated WebSocket endpoint path for the binary `network-tunnel` transport.
pub const NETWORK_TUNNEL_WS_PATH: &str = "/ws/tunnel";

/// Default one-time ticket TTL in milliseconds (`30s`).
pub const DEFAULT_TICKET_TTL_MS: u64 = 30_000;
/// Default cap on pending unredeemed tunnel tickets.
pub const DEFAULT_MAX_PENDING_TICKETS: usize = 1024;
/// Default TCP connect timeout per stream (`15s`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default per-stream idle timeout (`45s`).
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// Default idle sweep interval (`15s`).
pub const DEFAULT_IDLE_SWEEP_INTERVAL: Duration = Duration::from_secs(15);
/// Default timeout waiting for the initial `tunnel_hello` frame (`15s`).
pub const DEFAULT_HELLO_TIMEOUT: Duration = Duration::from_secs(15);
/// Default per-connection outbound buffer cap (`64 MiB`).
pub const DEFAULT_MAX_OUTBOUND_BUFFERED_BYTES: usize = 64 * 1024 * 1024;

/// Number of raw entropy bytes generated per one-time tunnel ticket.
const TICKET_ENTROPY_BYTES: usize = 32;

/// Boxed async DNS resolution future returned by [`TunnelDnsResolver`].
pub type DnsResolveFuture = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;

/// Pluggable DNS resolver used by `network-tunnel` before SSRF/IMDSv2 validation.
///
/// Production code uses [`SystemDnsResolver`] (`tokio::net::lookup_host`).
/// Tests inject deterministic resolvers to verify mixed safe+blocked answers,
/// DNS failures, and TOCTOU-free direct `SocketAddr` dialing offline.
pub trait TunnelDnsResolver: Send + Sync {
    /// Resolves `host` for `port` into candidate IP addresses.
    fn resolve(&self, host: &str, port: u16) -> DnsResolveFuture;
}

/// Default production DNS resolver backed by `tokio::net::lookup_host`.
#[derive(Debug, Default)]
pub struct SystemDnsResolver;

impl TunnelDnsResolver for SystemDnsResolver {
    fn resolve(&self, host: &str, port: u16) -> DnsResolveFuture {
        let host = host.to_owned();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), port)).await?;
            Ok(addrs.map(|sa| sa.ip()).collect())
        })
    }
}

/// Runtime configuration and limits for [`NetworkTunnelService`].
#[derive(Clone)]
pub struct NetworkTunnelConfig {
    /// One-time ticket lifetime before expiry.
    pub ticket_ttl: Duration,
    /// Maximum number of pending unredeemed tickets.
    pub max_pending_tickets: usize,
    /// Initial per-stream flow-control window in bytes (`512 KiB`).
    pub initial_stream_window_bytes: u32,
    /// Initial connection-level flow-control window in bytes (`4 MiB`).
    pub initial_connection_window_bytes: u32,
    /// Maximum permitted flow-control window (`0x7fffffff`).
    pub max_window_bytes: u32,
    /// Maximum concurrent streams per tunnel connection (`256`).
    pub max_concurrent_streams: u32,
    /// Maximum `Data` frame payload bytes (`64 KiB`).
    pub max_data_payload_bytes: usize,
    /// Per-stream DNS + TCP connect timeout (`15s`).
    pub connect_timeout: Duration,
    /// Per-stream idle timeout (`45s`).
    pub idle_timeout: Duration,
    /// Sweep interval for enforcing [`Self::idle_timeout`] (`15s`).
    pub idle_sweep_interval: Duration,
    /// Timeout waiting for `tunnel_hello` after WS upgrade (`15s`).
    pub hello_timeout: Duration,
    /// Maximum buffered outbound bytes per tunnel WebSocket (`64 MiB`).
    pub max_outbound_buffered_bytes: usize,
    /// DNS resolver used before post-DNS IP validation and direct dialing.
    pub dns_resolver: Arc<dyn TunnelDnsResolver>,
}

impl fmt::Debug for NetworkTunnelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkTunnelConfig")
            .field("ticket_ttl", &self.ticket_ttl)
            .field("max_pending_tickets", &self.max_pending_tickets)
            .field(
                "initial_stream_window_bytes",
                &self.initial_stream_window_bytes,
            )
            .field(
                "initial_connection_window_bytes",
                &self.initial_connection_window_bytes,
            )
            .field("max_window_bytes", &self.max_window_bytes)
            .field("max_concurrent_streams", &self.max_concurrent_streams)
            .field("max_data_payload_bytes", &self.max_data_payload_bytes)
            .field("connect_timeout", &self.connect_timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("idle_sweep_interval", &self.idle_sweep_interval)
            .field("hello_timeout", &self.hello_timeout)
            .field(
                "max_outbound_buffered_bytes",
                &self.max_outbound_buffered_bytes,
            )
            .finish_non_exhaustive()
    }
}

impl Default for NetworkTunnelConfig {
    fn default() -> Self {
        Self {
            ticket_ttl: Duration::from_millis(DEFAULT_TICKET_TTL_MS),
            max_pending_tickets: DEFAULT_MAX_PENDING_TICKETS,
            initial_stream_window_bytes: NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES,
            initial_connection_window_bytes: NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES,
            max_window_bytes: NETWORK_TUNNEL_MAX_WINDOW_BYTES,
            max_concurrent_streams: NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS,
            max_data_payload_bytes: NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            idle_sweep_interval: DEFAULT_IDLE_SWEEP_INTERVAL,
            hello_timeout: DEFAULT_HELLO_TIMEOUT,
            max_outbound_buffered_bytes: DEFAULT_MAX_OUTBOUND_BUFFERED_BYTES,
            dns_resolver: Arc::new(SystemDnsResolver),
        }
    }
}

/// Authenticated caller metadata bound to a one-time `network-tunnel` ticket.
#[derive(Debug, Clone)]
pub struct TunnelTicketBinding {
    /// Owning **Principal** / account ID.
    pub principal_id: String,
    /// Explicit additive permissions held by the calling session.
    pub permissions: Vec<DaemonPermission>,
    /// Public session ID (`sess_<n>`) that requested the ticket.
    pub session_id: String,
    /// Enrolled device credential ID if authenticated with a device key.
    pub credential_id: Option<String>,
    /// Original admission mechanism of the calling session.
    pub admission: AdmissionSessionKind,
    /// `true` when admitted solely via host password (revoked on password change/removal).
    pub is_password_only: bool,
    /// `true` when admitted over unprotected relay (revoked on `UnprotectedRelayRevoked`).
    pub is_unprotected_relay: bool,
}

impl TunnelTicketBinding {
    fn matches_revocation(&self, event: &RevocationEvent) -> bool {
        event.matches(
            &self.principal_id,
            &self.session_id,
            self.credential_id.as_deref(),
            self.is_password_only,
            self.is_unprotected_relay,
        )
    }
}

/// One-time ticket returned by [`NetworkTunnelService::issue_ticket`].
///
/// Custom [`fmt::Debug`] redacts the ticket string so it is never leaked into logs.
pub struct IssuedTunnelTicket {
    /// High-entropy base64url ticket string (never log).
    ticket: String,
    /// Expiry timestamp in UTC.
    pub expires_at: DateTime<Utc>,
    /// Configured TTL in milliseconds.
    pub ttl_ms: u64,
}

impl IssuedTunnelTicket {
    /// Returns the raw ticket string for direct transmission in `create_ticket.response`.
    pub fn expose_secret(&self) -> &str {
        &self.ticket
    }
}

impl fmt::Debug for IssuedTunnelTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedTunnelTicket")
            .field("ticket", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("ttl_ms", &self.ttl_ms)
            .finish()
    }
}

/// Stable error returned when issuing or redeeming a `network-tunnel` ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelTicketError {
    /// Pending ticket table is at its configured maximum (`1024` default).
    CapacityExceeded,
    /// OS CSPRNG failed while generating ticket entropy.
    EntropyUnavailable,
    /// Ticket was unknown, malformed, already consumed, or invalidated by revocation.
    InvalidTicket,
    /// Ticket existed but passed its TTL deadline.
    Expired,
}

impl TunnelTicketError {
    /// Stable snake_case error code for RPC and `tunnel_error` payloads.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::CapacityExceeded => "tunnel_ticket_limit_exceeded",
            Self::EntropyUnavailable => "tunnel_ticket_entropy_unavailable",
            Self::InvalidTicket => "invalid_ticket",
            Self::Expired => "ticket_expired",
        }
    }

    /// Secret-free human-readable description.
    pub const fn message(&self) -> &'static str {
        match self {
            Self::CapacityExceeded => "Maximum pending network tunnel tickets reached",
            Self::EntropyUnavailable => "Unable to generate secure tunnel ticket",
            Self::InvalidTicket => "Invalid or already consumed tunnel ticket",
            Self::Expired => "Network tunnel ticket expired",
        }
    }
}

struct PendingTicket {
    binding: TunnelTicketBinding,
    expires_at: Instant,
}

impl fmt::Debug for PendingTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingTicket")
            .field("principal_id", &self.binding.principal_id)
            .field("session_id", &self.binding.session_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

struct ActiveTunnelEntry {
    binding: TunnelTicketBinding,
    cancel: CancellationToken,
    revoked_reason: Arc<Mutex<Option<String>>>,
}

struct TunnelRegistry {
    next_id: u64,
    pending: HashMap<[u8; 32], PendingTicket>,
    active: HashMap<u64, ActiveTunnelEntry>,
    sync_rev_rx: broadcast::Receiver<RevocationEvent>,
}

impl TunnelRegistry {
    fn drain_revocations(&mut self) {
        loop {
            match self.sync_rev_rx.try_recv() {
                Ok(evt) => self.apply_revocation(&evt),
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Closed) => break,
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    // Fail closed if any revocation event was dropped.
                    self.pending.clear();
                    for (_, entry) in self.active.drain() {
                        *entry
                            .revoked_reason
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some("Revocation stream lagged".to_owned());
                        entry.cancel.cancel();
                    }
                    break;
                }
            }
        }
    }

    fn apply_revocation(&mut self, event: &RevocationEvent) {
        self.pending
            .retain(|_, entry| !entry.binding.matches_revocation(event));
        let mut to_remove = Vec::new();
        for (&id, entry) in &self.active {
            if entry.binding.matches_revocation(event) {
                *entry
                    .revoked_reason
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(event.reason().to_owned());
                entry.cancel.cancel();
                to_remove.push(id);
            }
        }
        for id in to_remove {
            self.active.remove(&id);
        }
    }

    fn evict_expired(&mut self, now: Instant) {
        self.pending.retain(|_, entry| now < entry.expires_at);
    }
}

/// Shared daemon service managing `network-tunnel` tickets, SSRF validation,
/// active tunnel tracking, and real-time revocation teardown.
pub struct NetworkTunnelService {
    config: NetworkTunnelConfig,
    revocation: Arc<RevocationBus>,
    registry: Mutex<TunnelRegistry>,
    watcher_rx: Mutex<Option<broadcast::Receiver<RevocationEvent>>>,
}

impl fmt::Debug for NetworkTunnelService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkTunnelService")
            .field("config", &self.config)
            .finish()
    }
}

struct RedeemedTunnel {
    id: u64,
    cancel: CancellationToken,
    revoked_reason: Arc<Mutex<Option<String>>>,
}

impl NetworkTunnelService {
    /// Creates a new service subscribed to `revocation` from construction time.
    ///
    /// Safe to call outside a Tokio runtime; call [`Self::ensure_revocation_watcher_started`]
    /// once a runtime is active (also invoked automatically by `DaemonHttpServer::from_listener`).
    pub fn new(revocation: Arc<RevocationBus>, config: NetworkTunnelConfig) -> Arc<Self> {
        let sync_rev_rx = revocation.subscribe();
        let watcher_rx = revocation.subscribe();
        Arc::new(Self {
            config,
            revocation,
            registry: Mutex::new(TunnelRegistry {
                next_id: 1,
                pending: HashMap::new(),
                active: HashMap::new(),
                sync_rev_rx,
            }),
            watcher_rx: Mutex::new(Some(watcher_rx)),
        })
    }

    /// Returns the immutable tunnel configuration.
    pub fn config(&self) -> &NetworkTunnelConfig {
        &self.config
    }

    /// Starts the background revocation watcher task if a Tokio runtime is active
    /// and it has not already been started.
    pub fn ensure_revocation_watcher_started(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let Some(mut rx) = self
            .watcher_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let Some(svc) = weak.upgrade() else { break };
                        let mut reg = svc.registry.lock().unwrap_or_else(|e| e.into_inner());
                        reg.apply_revocation(&event);
                        reg.drain_revocations();
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Some(svc) = weak.upgrade() else { break };
                        let mut reg = svc.registry.lock().unwrap_or_else(|e| e.into_inner());
                        reg.drain_revocations();
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    /// Issues a single-use high-entropy tunnel ticket bound to `binding`.
    pub fn issue_ticket(
        self: &Arc<Self>,
        binding: TunnelTicketBinding,
    ) -> Result<IssuedTunnelTicket, TunnelTicketError> {
        self.ensure_revocation_watcher_started();
        let mut raw = [0u8; TICKET_ENTROPY_BYTES];
        getrandom::fill(&mut raw).map_err(|_| TunnelTicketError::EntropyUnavailable)?;
        let ticket = URL_SAFE_NO_PAD.encode(raw);
        let key = hash_ticket(&ticket);
        // Best-effort clear stack buffer.
        raw.fill(0);

        let now = Instant::now();
        let ttl = self.config.ticket_ttl;
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        let expires_at_wall = Utc::now()
            + chrono::Duration::from_std(ttl).unwrap_or_else(|_| chrono::Duration::seconds(30));

        let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.drain_revocations();
        reg.evict_expired(now);
        if reg.pending.len() >= self.config.max_pending_tickets {
            return Err(TunnelTicketError::CapacityExceeded);
        }
        reg.pending.insert(
            key,
            PendingTicket {
                binding,
                expires_at: now + ttl,
            },
        );

        Ok(IssuedTunnelTicket {
            ticket,
            expires_at: expires_at_wall,
            ttl_ms,
        })
    }

    /// Atomically consumes a ticket and registers a live tunnel entry if valid.
    fn redeem_and_register(&self, ticket: &str) -> Result<RedeemedTunnel, TunnelTicketError> {
        if ticket.is_empty() || ticket.len() > 256 {
            return Err(TunnelTicketError::InvalidTicket);
        }
        let key = hash_ticket(ticket);
        let now = Instant::now();
        let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.drain_revocations();
        // Always consume immediately so replays never succeed.
        let Some(pending) = reg.pending.remove(&key) else {
            return Err(TunnelTicketError::InvalidTicket);
        };
        if now >= pending.expires_at {
            return Err(TunnelTicketError::Expired);
        }
        let id = reg.next_id;
        reg.next_id += 1;
        let cancel = CancellationToken::new();
        let revoked_reason = Arc::new(Mutex::new(None));
        reg.active.insert(
            id,
            ActiveTunnelEntry {
                binding: pending.binding,
                cancel: cancel.clone(),
                revoked_reason: Arc::clone(&revoked_reason),
            },
        );
        Ok(RedeemedTunnel {
            id,
            cancel,
            revoked_reason,
        })
    }

    fn unregister_active(&self, id: u64) {
        let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.active.remove(&id);
    }

    /// Returns the number of currently unredeemed tickets (after draining revocations & expiries).
    pub fn pending_ticket_count(&self) -> usize {
        let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.drain_revocations();
        reg.evict_expired(Instant::now());
        reg.pending.len()
    }

    /// Returns the number of currently active binary tunnel WebSocket sessions.
    pub fn active_tunnel_count(&self) -> usize {
        let mut reg = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        reg.drain_revocations();
        reg.active.len()
    }

    /// Builds the JSON payload for `network.tunnel.create_ticket.response`.
    pub fn format_create_ticket_response(request_id: &str, issued: &IssuedTunnelTicket) -> Value {
        json!({
            "requestId": request_id,
            "ticket": issued.expose_secret(),
            "expiresAt": issued.expires_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "expiresAtMs": issued.expires_at.timestamp_millis(),
            "ttlMs": issued.ttl_ms,
            "path": NETWORK_TUNNEL_WS_PATH,
        })
    }

    /// Reference to the attached revocation bus.
    pub fn revocation_bus(&self) -> &Arc<RevocationBus> {
        &self.revocation
    }
}

fn hash_ticket(ticket: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(ticket.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Normalizes a tunnel target hostname: strips optional IPv6 brackets, strips all trailing
/// dots, and converts ASCII letters to lowercase.
pub fn normalize_tunnel_host(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_ascii_whitespace() || c.is_control())
    {
        return None;
    }
    let unbracketed = if let Some(inner) = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        inner
    } else if raw.contains('[') || raw.contains(']') {
        return None;
    } else {
        raw
    };
    let normalized = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    Some(normalized)
}

/// Returns `true` if `normalized_host` is a hard-blocked cloud metadata domain or subdomain.
pub fn is_blocked_metadata_hostname(normalized_host: &str) -> bool {
    const BLOCKED_DOMAINS: &[&str] = &["metadata.google.internal", "metadata.goog"];
    BLOCKED_DOMAINS.iter().any(|domain| {
        normalized_host == *domain
            || (normalized_host.len() > domain.len()
                && normalized_host.ends_with(domain)
                && normalized_host.as_bytes()[normalized_host.len() - domain.len() - 1] == b'.')
    })
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    // 169.254.0.0/16 (link-local & AWS/GCP/Azure IMDSv2)
    if octets[0] == 169 && octets[1] == 254 {
        return true;
    }
    // 100.100.100.200/32 (Alibaba Cloud metadata)
    if octets == [100, 100, 100, 200] {
        return true;
    }
    false
}

/// Returns `true` if `ip` matches any hard-blocked SSRF / cloud-metadata (IMDSv2) rule.
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => {
            // ::ffff:0:0/96 (IPv4-mapped IPv6): unpack and apply all IPv4 rules.
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ipv4(mapped);
            }
            let segs = v6.segments();
            // fe80::/10 (IPv6 link-local)
            if (segs[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // fd00:ec2::254/128 (AWS EC2 IPv6 IMDSv2)
            if v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254) {
                return true;
            }
            false
        }
    }
}

/// Validates hostname, resolves DNS once, verifies EVERY returned IP against SSRF/IMDSv2
/// rules, and returns the exact validated [`SocketAddr`]s to dial directly (no re-resolution).
pub async fn resolve_and_validate_target(
    raw_host: &str,
    port: u16,
    resolver: &dyn TunnelDnsResolver,
) -> Result<Vec<SocketAddr>, (NetworkTunnelCloseReason, &'static str)> {
    let Some(normalized) = normalize_tunnel_host(raw_host) else {
        return Err((
            NetworkTunnelCloseReason::PolicyDenied,
            "Invalid tunnel target hostname",
        ));
    };

    if is_blocked_metadata_hostname(&normalized) {
        return Err((
            NetworkTunnelCloseReason::PolicyDenied,
            "Target metadata hostname is blocked by policy",
        ));
    }

    // Reject IPv6 zone-scoped literals explicitly (e.g. `fe80::1%eth0`).
    if let Some((prefix, _zone)) = normalized.split_once('%') {
        if let Ok(ip) = prefix.parse::<IpAddr>()
            && is_blocked_ip(ip)
        {
            return Err((
                NetworkTunnelCloseReason::PolicyDenied,
                "Target IP address is blocked by policy",
            ));
        }
        return Err((
            NetworkTunnelCloseReason::PolicyDenied,
            "Zone-scoped IP literals are blocked by policy",
        ));
    }

    if let Ok(ip) = normalized.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err((
                NetworkTunnelCloseReason::PolicyDenied,
                "Target IP address is blocked by policy",
            ));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let ips = resolver.resolve(&normalized, port).await.map_err(|_| {
        (
            NetworkTunnelCloseReason::DnsFailed,
            "Failed to resolve tunnel target host",
        )
    })?;
    if ips.is_empty() {
        return Err((
            NetworkTunnelCloseReason::DnsFailed,
            "DNS returned no addresses for tunnel target host",
        ));
    }

    // Validate EVERY resolved IP before dialing ANY of them (mixed safe+blocked MUST fail).
    for ip in &ips {
        if is_blocked_ip(*ip) {
            return Err((
                NetworkTunnelCloseReason::PolicyDenied,
                "Resolved target IP address is blocked by policy",
            ));
        }
    }

    Ok(ips
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect())
}

fn map_connect_io_error(err: &io::Error) -> NetworkTunnelCloseReason {
    match err.kind() {
        io::ErrorKind::ConnectionRefused => NetworkTunnelCloseReason::ConnectRefused,
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            NetworkTunnelCloseReason::HostUnreachable
        }
        io::ErrorKind::TimedOut => NetworkTunnelCloseReason::Timeout,
        io::ErrorKind::PermissionDenied => NetworkTunnelCloseReason::PolicyDenied,
        _ => NetworkTunnelCloseReason::ConnectRefused,
    }
}

async fn resolve_and_dial_target(
    host: &str,
    port: u16,
    resolver: &dyn TunnelDnsResolver,
) -> Result<TcpStream, (NetworkTunnelCloseReason, String)> {
    let addrs = resolve_and_validate_target(host, port, resolver)
        .await
        .map_err(|(reason, msg)| (reason, msg.to_owned()))?;

    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }
    let reason = last_err
        .as_ref()
        .map(map_connect_io_error)
        .unwrap_or(NetworkTunnelCloseReason::ConnectRefused);
    let msg = match reason {
        NetworkTunnelCloseReason::ConnectRefused => "Target refused TCP connection",
        NetworkTunnelCloseReason::HostUnreachable => "Target host unreachable",
        NetworkTunnelCloseReason::Timeout => "Target connection timed out",
        NetworkTunnelCloseReason::PolicyDenied => "Target connection denied by policy",
        _ => "Target connection failed",
    };
    Err((reason, msg.to_owned()))
}

#[derive(Deserialize)]
struct TunnelHelloFrame {
    #[serde(rename = "type")]
    msg_type: String,
    ticket: String,
}

#[derive(Clone)]
struct TunnelOutbound {
    tx: mpsc::UnboundedSender<(WsMessage, usize)>,
    buffered_bytes: Arc<AtomicUsize>,
    max_buffered_bytes: usize,
    overflow_cancel: CancellationToken,
}

impl TunnelOutbound {
    fn send_ws(&self, msg: WsMessage, size: usize) -> bool {
        let prev = self.buffered_bytes.fetch_add(size, Ordering::Relaxed);
        if prev.saturating_add(size) > self.max_buffered_bytes {
            self.buffered_bytes.fetch_sub(size, Ordering::Relaxed);
            self.overflow_cancel.cancel();
            return false;
        }
        if self.tx.send((msg, size)).is_err() {
            self.buffered_bytes.fetch_sub(size, Ordering::Relaxed);
            return false;
        }
        true
    }

    fn send_frame(&self, frame: &NetworkTunnelFrame) -> bool {
        let Ok(encoded) = encode_network_tunnel_frame(frame) else {
            return false;
        };
        let len = encoded.len();
        self.send_ws(WsMessage::Binary(encoded), len)
    }

    fn send_close_frame(&self, stream_id: u32, reason: NetworkTunnelCloseReason, message: &str) {
        let msg = if message.is_empty() {
            None
        } else {
            Some(message.to_owned())
        };
        let _ = self.send_frame(&NetworkTunnelFrame::Close {
            stream_id,
            reason,
            message: msg,
            flags: 0,
        });
    }
}

enum StreamInbound {
    Data(Bytes),
    HalfClose,
}

struct StreamFlowEntry {
    connected: bool,
    send_window: u64,
    recv_window: u64,
    in_flight_recv_bytes: u64,
    client_half_closed: bool,
    target_half_closed: bool,
    last_activity: Instant,
    data_tx: mpsc::UnboundedSender<StreamInbound>,
    cancel: CancellationToken,
}

struct TunnelFlowState {
    conn_send_window: u64,
    conn_recv_window: u64,
    max_window_bytes: u64,
    initial_stream_window_bytes: u64,
    initial_connection_window_bytes: u64,
    streams: HashMap<u32, StreamFlowEntry>,
}

impl TunnelFlowState {
    fn remove_stream_and_refund(&mut self, stream_id: u32) -> Option<(StreamFlowEntry, u64)> {
        let entry = self.streams.remove(&stream_id)?;
        let refund = entry.in_flight_recv_bytes;
        if refund > 0 {
            self.conn_recv_window = self
                .conn_recv_window
                .saturating_add(refund)
                .min(self.initial_connection_window_bytes);
        }
        entry.cancel.cancel();
        Some((entry, refund))
    }
}

/// Checks whether a failed decode was specifically an oversized `Data` frame with a valid
/// 16-byte header and non-zero `streamId`, so we can isolate the violation to that stream.
fn extract_oversized_data_stream_id(raw: &Bytes) -> Option<u32> {
    if raw.len() < NETWORK_TUNNEL_HEADER_BYTES {
        return None;
    }
    let version = raw[0];
    let frame_type = raw[1];
    let stream_id = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let payload_len = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
    let reserved = u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
    if version == NETWORK_TUNNEL_PROTOCOL_VERSION
        && frame_type == NetworkTunnelFrameType::Data as u8
        && reserved == 0
        && stream_id >= 1
        && payload_len == raw.len() - NETWORK_TUNNEL_HEADER_BYTES
        && payload_len > NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES
    {
        Some(stream_id)
    } else {
        None
    }
}

/// Handles one upgraded `/ws/tunnel` binary WebSocket connection end-to-end.
pub async fn handle_tunnel_ws_connection(
    socket: WebSocket,
    service: Arc<NetworkTunnelService>,
    shutdown: CancellationToken,
) {
    service.ensure_revocation_watcher_started();
    let cfg = service.config().clone();
    let (mut ws_sink, mut ws_stream) = socket.split();

    // Wait for initial `tunnel_hello { ticket }` JSON frame within hello timeout.
    let hello_msg = tokio::select! {
        _ = shutdown.cancelled() => {
            send_ws_close(&mut ws_sink, DaemonCloseCode::ServerShutdown.code(), DaemonCloseCode::ServerShutdown.reason()).await;
            return;
        }
        _ = tokio::time::sleep(cfg.hello_timeout) => {
            send_ws_close(&mut ws_sink, DaemonCloseCode::HelloTimeout.code(), "Tunnel hello timed out").await;
            return;
        }
        item = ws_stream.next() => item,
    };

    let Some(Ok(WsMessage::Text(hello_text))) = hello_msg else {
        let err = json!({
            "type": "tunnel_error",
            "code": "invalid_tunnel_hello",
            "message": "Expected initial tunnel_hello text frame",
        });
        let _ = ws_sink.send(WsMessage::Text(err.to_string().into())).await;
        send_ws_close(
            &mut ws_sink,
            DaemonCloseCode::InvalidHello.code(),
            "Expected initial tunnel_hello text frame",
        )
        .await;
        return;
    };

    let parsed_hello: TunnelHelloFrame = match serde_json::from_str::<TunnelHelloFrame>(&hello_text)
    {
        Ok(h) if h.msg_type == "tunnel_hello" => h,
        _ => {
            let err = json!({
                "type": "tunnel_error",
                "code": "invalid_tunnel_hello",
                "message": "Malformed tunnel_hello message",
            });
            let _ = ws_sink.send(WsMessage::Text(err.to_string().into())).await;
            send_ws_close(
                &mut ws_sink,
                DaemonCloseCode::InvalidHello.code(),
                "Malformed tunnel_hello message",
            )
            .await;
            return;
        }
    };

    let RedeemedTunnel {
        id: tunnel_id,
        cancel: tunnel_cancel,
        revoked_reason,
    } = match service.redeem_and_register(&parsed_hello.ticket) {
        Ok(admitted) => admitted,
        Err(err) => {
            let err_payload = json!({
                "type": "tunnel_error",
                "code": err.code(),
                "message": err.message(),
            });
            let _ = ws_sink
                .send(WsMessage::Text(err_payload.to_string().into()))
                .await;
            send_ws_close(
                &mut ws_sink,
                DaemonCloseCode::DaemonAuthFailed.code(),
                err.message(),
            )
            .await;
            return;
        }
    };

    // Guard against unregistration leak on any exit path.
    struct ActiveGuard {
        service: Arc<NetworkTunnelService>,
        id: u64,
    }
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            self.service.unregister_active(self.id);
        }
    }
    let _active_guard = ActiveGuard {
        service: Arc::clone(&service),
        id: tunnel_id,
    };

    // Reply `tunnel_ready` before switching strictly to binary frames.
    let ready = json!({
        "type": "tunnel_ready",
        "maxFramePayloadBytes": cfg.max_data_payload_bytes,
        "initialStreamWindowBytes": cfg.initial_stream_window_bytes,
        "initialConnectionWindowBytes": cfg.initial_connection_window_bytes,
    });
    if ws_sink
        .send(WsMessage::Text(ready.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let overflow_cancel = CancellationToken::new();
    let buffered_bytes = Arc::new(AtomicUsize::new(0));
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(WsMessage, usize)>();
    let outbound = TunnelOutbound {
        tx: out_tx,
        buffered_bytes: Arc::clone(&buffered_bytes),
        max_buffered_bytes: cfg.max_outbound_buffered_bytes,
        overflow_cancel: overflow_cancel.clone(),
    };

    let close_slot: Arc<Mutex<Option<(u16, String)>>> = Arc::new(Mutex::new(None));
    let writer_close_slot = Arc::clone(&close_slot);
    let writer_cancel = CancellationToken::new();
    let writer_cancel_task = writer_cancel.clone();
    let writer_buffered = Arc::clone(&buffered_bytes);
    let writer_task: JoinHandle<()> = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = writer_cancel_task.cancelled() => break,
                item = out_rx.recv() => {
                    let Some((msg, size)) = item else { break };
                    writer_buffered.fetch_sub(size, Ordering::Relaxed);
                    if ws_sink.send(msg).await.is_err() {
                        return;
                    }
                }
            }
        }
        let pending_close = writer_close_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((code, reason)) = pending_close {
            send_ws_close(&mut ws_sink, code, &reason).await;
        }
    });

    let flow = Arc::new(Mutex::new(TunnelFlowState {
        conn_send_window: u64::from(cfg.initial_connection_window_bytes),
        conn_recv_window: u64::from(cfg.initial_connection_window_bytes),
        max_window_bytes: u64::from(cfg.max_window_bytes),
        initial_stream_window_bytes: u64::from(cfg.initial_stream_window_bytes),
        initial_connection_window_bytes: u64::from(cfg.initial_connection_window_bytes),
        streams: HashMap::new(),
    }));
    let window_notify = Arc::new(Notify::new());
    let mut idle_sweep = tokio::time::interval(cfg.idle_sweep_interval);
    idle_sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Skip the immediate first tick so newly opened streams aren't swept at t=0.
    idle_sweep.tick().await;

    let close_reason: Option<(u16, String)> = loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                break Some((
                    DaemonCloseCode::ServerShutdown.code(),
                    DaemonCloseCode::ServerShutdown.reason().to_owned(),
                ));
            }
            _ = tunnel_cancel.cancelled() => {
                let reason = revoked_reason
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .unwrap_or_else(|| "Tunnel session revoked".to_owned());
                break Some((DaemonCloseCode::DaemonAuthFailed.code(), reason));
            }
            _ = overflow_cancel.cancelled() => {
                break Some((
                    DaemonCloseCode::InternalError.code(),
                    "Tunnel outbound buffer exceeded".to_owned(),
                ));
            }
            _ = idle_sweep.tick() => {
                let now = Instant::now();
                let mut timed_out = Vec::new();
                let mut refunded_total = 0u64;
                {
                    let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
                    let ids: Vec<u32> = st
                        .streams
                        .iter()
                        .filter(|(_, s)| {
                            s.connected && now.duration_since(s.last_activity) >= cfg.idle_timeout
                        })
                        .map(|(&id, _)| id)
                        .collect();
                    for id in ids {
                        if let Some((_, refund)) = st.remove_stream_and_refund(id) {
                            refunded_total = refunded_total.saturating_add(refund);
                            timed_out.push(id);
                        }
                    }
                }
                if refunded_total > 0 {
                    send_conn_window_credit(&outbound, refunded_total);
                }
                for id in timed_out {
                    outbound.send_close_frame(
                        id,
                        NetworkTunnelCloseReason::Timeout,
                        "Stream idle timeout",
                    );
                }
            }
            maybe_item = ws_stream.next() => {
                let Some(item) = maybe_item else {
                    break None;
                };
                let ws_msg = match item {
                    Ok(m) => m,
                    Err(_) => break None,
                };
                match ws_msg {
                    WsMessage::Binary(raw) => {
                        if let Some(conn_err) = handle_inbound_binary_frame(
                            raw,
                            &cfg,
                            &flow,
                            &window_notify,
                            &outbound,
                        ) {
                            break Some(conn_err);
                        }
                    }
                    WsMessage::Text(_) => {
                        break Some((
                            DaemonCloseCode::ProtocolError.code(),
                            "Unexpected text frame in binary tunnel mode".to_owned(),
                        ));
                    }
                    WsMessage::Close(_) => {
                        break None;
                    }
                    WsMessage::Ping(_) | WsMessage::Pong(_) => {
                        // Handled by Tungstenite/Axum control layer.
                    }
                }
            }
        }
    };

    // Cancel every open stream before exiting.
    {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        for (_, entry) in st.streams.drain() {
            entry.cancel.cancel();
        }
    }
    if let Some(pair) = close_reason {
        *close_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(pair);
    }
    writer_cancel.cancel();
    drop(outbound);
    let _ = writer_task.await;
}

fn handle_inbound_binary_frame(
    raw: Bytes,
    cfg: &NetworkTunnelConfig,
    flow: &Arc<Mutex<TunnelFlowState>>,
    window_notify: &Arc<Notify>,
    outbound: &TunnelOutbound,
) -> Option<(u16, String)> {
    let frame = match decode_network_tunnel_frame(raw.clone()) {
        Ok(f) => f,
        Err(err) => {
            if err.code == NetworkTunnelCodecErrorCode::PayloadTooLarge
                && let Some(stream_id) = extract_oversized_data_stream_id(&raw)
            {
                let refund = {
                    let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
                    st.remove_stream_and_refund(stream_id)
                        .map(|(_, r)| r)
                        .unwrap_or(0)
                };
                if refund > 0 {
                    send_conn_window_credit(outbound, refund);
                }
                outbound.send_close_frame(
                    stream_id,
                    NetworkTunnelCloseReason::FlowControlError,
                    "Data payload exceeds 64 KiB limit",
                );
                return None;
            }
            return Some((
                DaemonCloseCode::ProtocolError.code(),
                format!("Invalid tunnel frame: {}", err.code.as_str()),
            ));
        }
    };

    match frame {
        NetworkTunnelFrame::Ping { payload, flags } => {
            let _ = outbound.send_frame(&NetworkTunnelFrame::Pong { payload, flags });
        }
        NetworkTunnelFrame::Pong { .. } => {}
        NetworkTunnelFrame::Open {
            stream_id,
            host,
            port,
            ..
        } => {
            handle_open_stream(stream_id, host, port, cfg, flow, window_notify, outbound);
        }
        NetworkTunnelFrame::Data {
            stream_id, data, ..
        } => {
            handle_stream_data(stream_id, data, cfg, flow, outbound);
        }
        NetworkTunnelFrame::WindowUpdate {
            stream_id,
            credit_bytes,
            ..
        } => {
            return handle_window_update(stream_id, credit_bytes, flow, window_notify, outbound);
        }
        NetworkTunnelFrame::HalfClose { stream_id, .. } => {
            handle_half_close(stream_id, flow, outbound);
        }
        NetworkTunnelFrame::Close { stream_id, .. } => {
            let refund = {
                let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
                st.remove_stream_and_refund(stream_id)
                    .map(|(_, r)| r)
                    .unwrap_or(0)
            };
            if refund > 0 {
                send_conn_window_credit(outbound, refund);
            }
        }
        NetworkTunnelFrame::Opened { .. } => {
            return Some((
                DaemonCloseCode::ProtocolError.code(),
                "Unexpected Opened frame from client".to_owned(),
            ));
        }
    }
    None
}

fn handle_open_stream(
    stream_id: u32,
    host: String,
    port: u16,
    cfg: &NetworkTunnelConfig,
    flow: &Arc<Mutex<TunnelFlowState>>,
    window_notify: &Arc<Notify>,
    outbound: &TunnelOutbound,
) {
    let (data_tx, data_rx) = mpsc::unbounded_channel();
    let stream_cancel = CancellationToken::new();
    {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        if st.streams.contains_key(&stream_id) {
            outbound.send_close_frame(
                stream_id,
                NetworkTunnelCloseReason::ProtocolError,
                "Duplicate stream ID",
            );
            return;
        }
        if st.streams.len() >= cfg.max_concurrent_streams as usize {
            outbound.send_close_frame(
                stream_id,
                NetworkTunnelCloseReason::StreamLimitExceeded,
                "Maximum concurrent streams exceeded",
            );
            return;
        }
        st.streams.insert(
            stream_id,
            StreamFlowEntry {
                connected: false,
                send_window: u64::from(cfg.initial_stream_window_bytes),
                recv_window: u64::from(cfg.initial_stream_window_bytes),
                in_flight_recv_bytes: 0,
                client_half_closed: false,
                target_half_closed: false,
                last_activity: Instant::now(),
                data_tx,
                cancel: stream_cancel.clone(),
            },
        );
    }

    let resolver = Arc::clone(&cfg.dns_resolver);
    let connect_timeout = cfg.connect_timeout;
    let initial_stream_window = cfg.initial_stream_window_bytes;
    let max_data_payload = cfg.max_data_payload_bytes;
    let flow_clone = Arc::clone(flow);
    let notify_clone = Arc::clone(window_notify);
    let out_clone = outbound.clone();

    tokio::spawn(async move {
        let connect_result = tokio::select! {
            _ = stream_cancel.cancelled() => return,
            res = tokio::time::timeout(
                connect_timeout,
                resolve_and_dial_target(&host, port, resolver.as_ref()),
            ) => res,
        };

        let tcp_stream = match connect_result {
            Ok(Ok(stream)) => stream,
            Ok(Err((reason, msg))) => {
                close_and_remove_stream(stream_id, reason, &msg, &flow_clone, &out_clone);
                return;
            }
            Err(_elapsed) => {
                close_and_remove_stream(
                    stream_id,
                    NetworkTunnelCloseReason::Timeout,
                    "Target connection timed out",
                    &flow_clone,
                    &out_clone,
                );
                return;
            }
        };

        // Ensure stream was not closed while connecting.
        {
            let mut st = flow_clone.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = st.streams.get_mut(&stream_id) else {
                return;
            };
            entry.connected = true;
            entry.last_activity = Instant::now();
        }

        if !out_clone.send_frame(&NetworkTunnelFrame::Opened {
            stream_id,
            initial_window_bytes: initial_stream_window,
            flags: 0,
        }) {
            close_and_remove_stream(
                stream_id,
                NetworkTunnelCloseReason::InternalError,
                "Failed to send Opened frame",
                &flow_clone,
                &out_clone,
            );
            return;
        }

        let (read_half, write_half) = tcp_stream.into_split();
        let writer_flow = Arc::clone(&flow_clone);
        let writer_out = out_clone.clone();
        let writer_cancel = stream_cancel.clone();
        let writer = tokio::spawn(run_stream_writer(
            stream_id,
            write_half,
            data_rx,
            writer_flow,
            writer_out,
            writer_cancel,
        ));

        let reader = tokio::spawn(run_stream_reader(
            stream_id,
            read_half,
            max_data_payload,
            flow_clone,
            notify_clone,
            out_clone,
            stream_cancel,
        ));

        let _ = tokio::join!(writer, reader);
    });
}

fn handle_stream_data(
    stream_id: u32,
    data: Bytes,
    cfg: &NetworkTunnelConfig,
    flow: &Arc<Mutex<TunnelFlowState>>,
    outbound: &TunnelOutbound,
) {
    if data.len() > cfg.max_data_payload_bytes {
        let refund = {
            let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
            st.remove_stream_and_refund(stream_id)
                .map(|(_, r)| r)
                .unwrap_or(0)
        };
        if refund > 0 {
            send_conn_window_credit(outbound, refund);
        }
        outbound.send_close_frame(
            stream_id,
            NetworkTunnelCloseReason::FlowControlError,
            "Data payload exceeds 64 KiB limit",
        );
        return;
    }
    let len_u64 = data.len() as u64;
    let action = {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = st.streams.get(&stream_id) else {
            outbound.send_close_frame(
                stream_id,
                NetworkTunnelCloseReason::Reset,
                "Unknown stream ID",
            );
            return;
        };
        if entry.client_half_closed {
            let refund = st
                .remove_stream_and_refund(stream_id)
                .map(|(_, r)| r)
                .unwrap_or(0);
            Err((
                NetworkTunnelCloseReason::ProtocolError,
                "Data received after HalfClose",
                refund,
            ))
        } else if entry.recv_window < len_u64 || st.conn_recv_window < len_u64 {
            let refund = st
                .remove_stream_and_refund(stream_id)
                .map(|(_, r)| r)
                .unwrap_or(0);
            Err((
                NetworkTunnelCloseReason::FlowControlError,
                "Receive flow-control window exceeded",
                refund,
            ))
        } else {
            st.conn_recv_window -= len_u64;
            let entry = st.streams.get_mut(&stream_id).expect("checked above");
            entry.recv_window -= len_u64;
            entry.in_flight_recv_bytes = entry.in_flight_recv_bytes.saturating_add(len_u64);
            entry.last_activity = Instant::now();
            Ok(entry.data_tx.clone())
        }
    };

    match action {
        Ok(tx) => {
            if tx.send(StreamInbound::Data(data)).is_err() {
                close_and_remove_stream(
                    stream_id,
                    NetworkTunnelCloseReason::RemoteClosed,
                    "Target writer closed",
                    flow,
                    outbound,
                );
            }
        }
        Err((reason, msg, refund)) => {
            if refund > 0 {
                send_conn_window_credit(outbound, refund);
            }
            outbound.send_close_frame(stream_id, reason, msg);
        }
    }
}

fn handle_window_update(
    stream_id: u32,
    credit_bytes: u32,
    flow: &Arc<Mutex<TunnelFlowState>>,
    window_notify: &Arc<Notify>,
    outbound: &TunnelOutbound,
) -> Option<(u16, String)> {
    let credit = u64::from(credit_bytes);
    if stream_id == 0 {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        let next = st.conn_send_window.saturating_add(credit);
        if next > st.max_window_bytes {
            return Some((
                DaemonCloseCode::ProtocolError.code(),
                "Connection flow-control window overflow".to_owned(),
            ));
        }
        st.conn_send_window = next;
        window_notify.notify_waiters();
        return None;
    }

    let overflow_refund = {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        let max_win = st.max_window_bytes;
        let entry = st.streams.get_mut(&stream_id)?;
        let next = entry.send_window.saturating_add(credit);
        if next > max_win {
            Some(
                st.remove_stream_and_refund(stream_id)
                    .map(|(_, r)| r)
                    .unwrap_or(0),
            )
        } else {
            entry.send_window = next;
            entry.last_activity = Instant::now();
            window_notify.notify_waiters();
            None
        }
    };

    if let Some(refund) = overflow_refund {
        if refund > 0 {
            send_conn_window_credit(outbound, refund);
        }
        outbound.send_close_frame(
            stream_id,
            NetworkTunnelCloseReason::FlowControlError,
            "Stream flow-control window overflow",
        );
    }
    None
}

fn handle_half_close(
    stream_id: u32,
    flow: &Arc<Mutex<TunnelFlowState>>,
    outbound: &TunnelOutbound,
) {
    let mut should_close_fully = false;
    let mut refund = 0u64;
    let mut tx_opt = None;
    {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.streams.get_mut(&stream_id) {
            entry.client_half_closed = true;
            entry.last_activity = Instant::now();
            if entry.target_half_closed {
                should_close_fully = true;
                refund = st
                    .remove_stream_and_refund(stream_id)
                    .map(|(_, r)| r)
                    .unwrap_or(0);
            } else {
                tx_opt = Some(entry.data_tx.clone());
            }
        }
    }

    if let Some(tx) = tx_opt {
        let _ = tx.send(StreamInbound::HalfClose);
    }
    if should_close_fully {
        if refund > 0 {
            send_conn_window_credit(outbound, refund);
        }
        outbound.send_close_frame(stream_id, NetworkTunnelCloseReason::Normal, "");
    }
}

async fn run_stream_writer(
    stream_id: u32,
    mut write_half: tokio::net::tcp::OwnedWriteHalf,
    mut data_rx: mpsc::UnboundedReceiver<StreamInbound>,
    flow: Arc<Mutex<TunnelFlowState>>,
    outbound: TunnelOutbound,
    cancel: CancellationToken,
) {
    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => return,
            item = data_rx.recv() => item,
        };
        let Some(item) = next else { return };
        match item {
            StreamInbound::Data(bytes) => {
                if bytes.is_empty() {
                    continue;
                }
                let write_res = tokio::select! {
                    _ = cancel.cancelled() => return,
                    res = write_half.write_all(&bytes) => res,
                };
                if write_res.is_err() {
                    close_and_remove_stream(
                        stream_id,
                        NetworkTunnelCloseReason::RemoteClosed,
                        "Target TCP write failed",
                        &flow,
                        &outbound,
                    );
                    return;
                }
                let written = bytes.len() as u64;
                let stream_still_open = {
                    let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
                    let max_conn = st.initial_connection_window_bytes;
                    let max_stream = st.initial_stream_window_bytes;
                    if let Some(entry) = st.streams.get_mut(&stream_id) {
                        entry.recv_window =
                            entry.recv_window.saturating_add(written).min(max_stream);
                        entry.in_flight_recv_bytes =
                            entry.in_flight_recv_bytes.saturating_sub(written);
                        entry.last_activity = Instant::now();
                        st.conn_recv_window =
                            st.conn_recv_window.saturating_add(written).min(max_conn);
                        true
                    } else {
                        false
                    }
                };
                if stream_still_open {
                    send_conn_window_credit(&outbound, written);
                    send_stream_window_credit(&outbound, stream_id, written);
                }
            }
            StreamInbound::HalfClose => {
                let _ = write_half.shutdown().await;
            }
        }
    }
}

async fn run_stream_reader(
    stream_id: u32,
    mut read_half: tokio::net::tcp::OwnedReadHalf,
    max_data_payload: usize,
    flow: Arc<Mutex<TunnelFlowState>>,
    window_notify: Arc<Notify>,
    outbound: TunnelOutbound,
    cancel: CancellationToken,
) {
    let mut buf = vec![0u8; max_data_payload];
    loop {
        let read_limit =
            wait_for_send_window(stream_id, max_data_payload, &flow, &window_notify, &cancel).await;
        let Some(limit) = read_limit else { return };

        let read_res = tokio::select! {
            _ = cancel.cancelled() => return,
            res = read_half.read(&mut buf[..limit]) => res,
        };
        let n = match read_res {
            Ok(0) => {
                let (close_fully, refund) = {
                    let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = st.streams.get_mut(&stream_id) {
                        entry.target_half_closed = true;
                        entry.last_activity = Instant::now();
                        if entry.client_half_closed {
                            let r = st
                                .remove_stream_and_refund(stream_id)
                                .map(|(_, r)| r)
                                .unwrap_or(0);
                            (true, r)
                        } else {
                            (false, 0)
                        }
                    } else {
                        return;
                    }
                };
                if close_fully {
                    if refund > 0 {
                        send_conn_window_credit(&outbound, refund);
                    }
                    outbound.send_close_frame(stream_id, NetworkTunnelCloseReason::Normal, "");
                } else {
                    let _ = outbound.send_frame(&NetworkTunnelFrame::HalfClose {
                        stream_id,
                        flags: 0,
                    });
                }
                return;
            }
            Ok(n) => n,
            Err(_) => {
                close_and_remove_stream(
                    stream_id,
                    NetworkTunnelCloseReason::RemoteClosed,
                    "Target TCP read failed",
                    &flow,
                    &outbound,
                );
                return;
            }
        };

        let mut offset = 0usize;
        while offset < n {
            let chunk_cap = wait_for_send_window(
                stream_id,
                (n - offset).min(max_data_payload),
                &flow,
                &window_notify,
                &cancel,
            )
            .await;
            let Some(cap) = chunk_cap else { return };
            let end = offset + cap;
            let chunk = Bytes::copy_from_slice(&buf[offset..end]);
            let consumed = chunk.len() as u64;
            {
                let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry_window) = st.streams.get(&stream_id).map(|e| e.send_window) else {
                    return;
                };
                if st.conn_send_window < consumed || entry_window < consumed {
                    continue;
                }
                st.conn_send_window -= consumed;
                let entry = st.streams.get_mut(&stream_id).expect("checked above");
                entry.send_window -= consumed;
                entry.last_activity = Instant::now();
            }
            if !outbound.send_frame(&NetworkTunnelFrame::Data {
                stream_id,
                data: chunk,
                flags: 0,
            }) {
                return;
            }
            offset = end;
        }
    }
}

async fn wait_for_send_window(
    stream_id: u32,
    max_chunk: usize,
    flow: &Arc<Mutex<TunnelFlowState>>,
    window_notify: &Arc<Notify>,
    cancel: &CancellationToken,
) -> Option<usize> {
    loop {
        let notified = window_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let st = flow.lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.streams.get(&stream_id)?;
            let avail = entry
                .send_window
                .min(st.conn_send_window)
                .min(max_chunk as u64);
            if avail > 0 {
                return Some(avail as usize);
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => return None,
            _ = notified => {}
        }
    }
}

fn close_and_remove_stream(
    stream_id: u32,
    reason: NetworkTunnelCloseReason,
    message: &str,
    flow: &Arc<Mutex<TunnelFlowState>>,
    outbound: &TunnelOutbound,
) {
    let removed = {
        let mut st = flow.lock().unwrap_or_else(|e| e.into_inner());
        st.remove_stream_and_refund(stream_id)
    };
    if let Some((_, refund)) = removed {
        if refund > 0 {
            send_conn_window_credit(outbound, refund);
        }
        outbound.send_close_frame(stream_id, reason, message);
    }
}

fn send_conn_window_credit(outbound: &TunnelOutbound, mut remaining: u64) {
    while remaining > 0 {
        let step = remaining.min(u64::from(u32::MAX)) as u32;
        let _ = outbound.send_frame(&NetworkTunnelFrame::WindowUpdate {
            stream_id: 0,
            credit_bytes: step,
            flags: 0,
        });
        remaining -= u64::from(step);
    }
}

fn send_stream_window_credit(outbound: &TunnelOutbound, stream_id: u32, mut remaining: u64) {
    while remaining > 0 {
        let step = remaining.min(u64::from(u32::MAX)) as u32;
        let _ = outbound.send_frame(&NetworkTunnelFrame::WindowUpdate {
            stream_id,
            credit_bytes: step,
            flags: 0,
        });
        remaining -= u64::from(step);
    }
}

async fn send_ws_close(
    ws_sink: &mut futures_util::stream::SplitSink<WebSocket, WsMessage>,
    code: u16,
    reason: &str,
) {
    let _ = ws_sink
        .send(WsMessage::Close(Some(CloseFrame {
            code,
            reason: reason.to_owned().into(),
        })))
        .await;
    let _ = ws_sink.close().await;
}
