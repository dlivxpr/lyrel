//! **Connected host** registry, single-physical-link multiplexer, zero-copy `0x30` binary router,
//! identity pinning, permission intersection, and cross-host `agent_subscriptions` recovery.
//!
//! Security & protocol invariants:
//! - Registry persisted atomically to `$LYREL_HOME/hosts.json` (`0600` / owner-only via `atomic_fs`).
//!   Secrets (`connection`, passwords, invite tokens, private keys) are NEVER logged or returned
//!   in `HostSummary`.
//! - Ownership split on `hosts.update`: `tunnel.manage` may update `label` and `enabled`;
//!   changing `connection`, `metadata`, or `replaceIdentity` requires the original `producer`
//!   (`source.id`) OR `access.manage`. Routed registrations record
//!   `route:<principal>:<serverId>:<producer>` via `format_routed_source_id`.
//! - Exactly ONE physical link per enabled **Connected host** (requiring both peers to advertise
//!   `connectedHosts` and `hostMultiplexing`; supports Direct WS and Relay Noise `NK` candidates).
//! - Binary frames traverse zero-copy `0x30` `host-route` frames (`<= 100 MiB - 259` bytes), NEVER
//!   base64-encoded, and never double-compressed when an inner `0x31` frame carries `FLAG_ENCODED`.
//! - Per-virtual-channel buffer limit & flow-control window: single channel overflow emits
//!   `hosts.route.closed { code: "resource_limit" }` ONLY for that channel and NEVER tears down
//!   the shared physical link or sibling sessions.
//! - Pinned remote identity (`serverId` + public key): mismatch, duplicate, self-host, auth
//!   failure, or missing capability halts in `error` awaiting explicit `replaceIdentity`.
//!   Transient network loss transitions to `offline` with exponential backoff retry.
//! - Target Daemon B intersects `physical link Principal permissions ∩ forwarded caller grants`.
//! - **Hard forbid second hop**: any `hosts.route.open` or `hosts.link.open` arriving on an
//!   already-routed session is rejected unconditionally with `unsupported_capability`.
//! - **Hard forbid reverse implicit auth**: outbound link A → B never accepts unsolicited RPCs or
//!   route-open requests from B back into A.
//! - Subscribes to `RevocationBus`: revoking a principal/session/credential/password/relay
//!   immediately closes affected routed channels.
//! - In-flight non-idempotent routed writes encountering a physical link drop return
//!   `rpc_error` with `code: "DAEMON_CONNECTION_LOST"`, `outcome: "unknown"`, `serverId`, and
//!   `retryable: false` — NEVER automatically replayed.

mod client;
mod host_link_endpoint;

pub use client::ConnectedHostsService;
pub use host_link_endpoint::{HostLinkEndpoint, compute_routed_source_id};

use std::collections::HashSet;
use std::time::Duration;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::hosts_hub::{
    HostErrorCode, MAX_HOST_LINK_CHANNELS, MAX_HOST_ROUTED_SESSIONS_PER_CALLER,
};

use crate::access::AccessCallerContext;
use crate::owned_subscriptions::SourceId;

/// Persisted **Connected host** registry filename under `$LYREL_HOME`.
pub const HOSTS_REGISTRY_FILE: &str = "hosts.json";

/// Maximum number of saved **Connected host** registrations.
pub const MAX_HOST_REGISTRATIONS: usize = 128;

/// Default per-virtual-channel outbound pending byte limit (`4 MiB`).
pub const DEFAULT_CHANNEL_BUFFERED_BYTES_LIMIT: usize = 4 * 1024 * 1024;

/// Default maximum in-flight unacknowledged frames per flow-controlled virtual channel.
pub const DEFAULT_FLOW_CONTROL_WINDOW_BYTES: usize = 2 * 1024 * 1024;

/// Error code emitted when a physical link drops while non-idempotent writes are in flight.
pub const CODE_DAEMON_CONNECTION_LOST: &str = "DAEMON_CONNECTION_LOST";

pub(super) const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_millis(150);
pub(super) const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(15);
pub(super) const DEFAULT_LINK_RPC_TIMEOUT: Duration = Duration::from_secs(15);

/// Tunable configuration for [`ConnectedHostsService`].
#[derive(Debug, Clone)]
pub struct ConnectedHostsConfig {
    /// Maximum registered hosts in `hosts.json`.
    pub max_registrations: usize,
    /// Maximum concurrent virtual channels per physical link.
    pub max_channels_per_link: usize,
    /// Maximum concurrent routed sessions opened by one caller.
    pub max_routed_sessions_per_caller: usize,
    /// Per-virtual-channel buffered byte limit before closing ONLY that channel.
    pub max_channel_buffered_bytes: usize,
    /// Initial reconnect backoff for transient `offline` errors.
    pub initial_backoff: Duration,
    /// Maximum reconnect backoff for transient `offline` errors.
    pub max_backoff: Duration,
}

impl Default for ConnectedHostsConfig {
    fn default() -> Self {
        Self {
            max_registrations: MAX_HOST_REGISTRATIONS,
            max_channels_per_link: MAX_HOST_LINK_CHANNELS,
            max_routed_sessions_per_caller: MAX_HOST_ROUTED_SESSIONS_PER_CALLER,
            max_channel_buffered_bytes: DEFAULT_CHANNEL_BUFFERED_BYTES_LIMIT,
            initial_backoff: DEFAULT_INITIAL_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
        }
    }
}

/// Authenticated actor descriptor for **Connected host** registry mutations.
#[derive(Debug, Clone)]
pub struct HostActor {
    /// Owning source ID (`account_id` or `route:<principal>:<serverId>:<producer>`).
    pub source_id: String,
    /// `true` when caller holds `access.manage` (can override connection/metadata ownership).
    pub manage_sources: bool,
}

/// Structured error returned by [`ConnectedHostsService`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedHostError {
    /// Stable snake_case wire code.
    pub code: String,
    /// Secret-free diagnostic message.
    pub message: String,
    /// Optional target `serverId`.
    pub server_id: Option<String>,
}

impl ConnectedHostError {
    /// Creates a new error from a typed [`HostErrorCode`].
    pub fn typed(code: HostErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code.as_str().to_owned(),
            message: message.into(),
            server_id: None,
        }
    }

    /// Creates a custom-coded error.
    pub fn custom(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            server_id: None,
        }
    }
}

impl std::fmt::Display for ConnectedHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConnectedHostError {}

/// Context attached to an inbound routed virtual session hosted inside Daemon B.
#[derive(Debug, Clone)]
pub struct RoutedSessionContext {
    /// Authenticated principal ID of the parent physical link on Daemon B.
    pub parent_principal_id: String,
    /// Effective permission ceiling captured from the parent physical link.
    pub parent_permissions: Vec<DaemonPermission>,
    /// Parent physical link's `SourceId`.
    pub parent_source_id: SourceId,
    /// Parent physical link's public session ID.
    pub parent_session_id: String,
    /// Parent physical link's device credential ID, if any.
    pub parent_credential_id: Option<String>,
    /// Peer daemon `serverId` advertised on the parent physical link.
    pub peer_server_id: String,
    /// Assigned remote route identifier on the parent physical link.
    pub route_id: String,
}

/// Computes the exact intersection `a ∩ b`, preserving order from `a`.
pub fn intersect_permissions(
    a: &[DaemonPermission],
    b: &[DaemonPermission],
) -> Vec<DaemonPermission> {
    let allowed: HashSet<DaemonPermission> = b.iter().copied().collect();
    a.iter().copied().filter(|p| allowed.contains(p)).collect()
}

/// Computes the effective permissions forwarded when an external MCP caller invokes a tool or
/// session routed to a **Connected host**.
///
/// Strictly intersects the external token's own grants with the physical link ceiling so external
/// requests can never escalate to daemon owner permissions.
pub fn effective_external_route_permissions(
    external_token_permissions: &[DaemonPermission],
    physical_link_permissions: &[DaemonPermission],
) -> Vec<DaemonPermission> {
    intersect_permissions(external_token_permissions, physical_link_permissions)
}

/// Convenience helper for converting a caller context into a [`HostActor`].
pub fn actor_for_caller(
    caller: &AccessCallerContext,
    routed_source_id: Option<&str>,
    manage_sources: bool,
) -> HostActor {
    HostActor {
        source_id: routed_source_id.unwrap_or(&caller.account_id).to_owned(),
        manage_sources,
    }
}
