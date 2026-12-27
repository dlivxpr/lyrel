//! Opt-in outbound **Relay** transport controller and Noise `NK` responder adapter.
//!
//! Security & privacy invariants:
//! - Disabled by default (`enabled: false`): ZERO outbound network connections until explicitly
//!   enabled and authorized via [`RelayController::enable`].
//! - Persists ONLY non-secret configuration atomically under `$LYREL_HOME/relay.json` (`0600` /
//!   owner-only). Noise private keys, invite tokens, and host passwords are NEVER stored or logged.
//! - Independent `useTls` (actual outbound WS transport) and `publicUseTls` (advertised pairing
//!   offer URL).
//! - Honors daemon-owned outbound proxy policy ([`ProxyConfig`]).
//! - Strictly enforces `Noise_NK_25519_ChaChaPoly_SHA256` (prologue `paseo-relay-e2ee/1`) via
//!   `lyrel-crypto`: zero legacy NaCl `box`, zero `requireProtectedSecurity: false` fallback.
//! - Exact close codes:
//!   - Missing `protected` on `e2ee_hello` or non-handshake pre-auth frame → `1008`
//!   - Exact duplicate `e2ee_hello` → idempotently resend cached `e2ee_ready` without resetting nonces
//!   - Mismatched retry `e2ee_hello` transcript → `1008` (`REHANDSHAKE_MISMATCH_CLOSE_REASON`)
//!   - AEAD failure, framing/chunk violation, nonce exhaustion, or plaintext JSON post-handshake →
//!     `1011` and immediate key `zeroize`
//!   - `Access` / `RevocationBus` revocation → `4401` (forwarded from `run_session_loop`)

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::Message as AxumWsMessage;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::error::CryptoError;
use lyrel_crypto::noise::NoiseKeyPair;
use lyrel_crypto::secure_channel::{
    DEFAULT_MAX_FRAME_BYTES, DaemonHandshake, DecodedApplicationFrame, ProtectedChannel,
    ProtectedWireFrame, REHANDSHAKE_MISMATCH_CLOSE_REASON, RetryOutcome,
};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::compat::validate_lyrel_extension_tag;
use lyrel_protocol::connection_offer::{
    ConnectionOffer, DEFAULT_RELAY_ENDPOINT, OFFER_FRAGMENT_PREFIX, encode_connection_offer,
    is_relay_preimage_route_id,
};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::frame_transport::TransportFrame;
use lyrel_protocol::invite_links::{RelayRole, build_relay_websocket_url, parse_host_port};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as TungsteniteCloseFrame;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, client_async, client_async_tls};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::access::AccessTransport;
use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_file_atomic};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::http_server::SharedDaemonState;
use crate::proxy::{ProxyConfig, resolve_proxy_from_current_env};
use crate::ws_transport::{
    OutboundSender, ServerTimingConfig, SessionInbound, run_session_loop, send_rpc_error_pub,
    send_session_json_pub,
};

/// Persisted non-secret relay configuration filename under `$LYREL_HOME`.
pub const RELAY_CONFIG_FILE: &str = "relay.json";

/// Default pairing URL base carrying `#offer=<base64url>`.
pub const DEFAULT_PAIRING_BASE_URL: &str = "lyrel://pair";

const DEFAULT_RECONNECT_INITIAL: Duration = Duration::from_millis(250);
const DEFAULT_RECONNECT_MAX: Duration = Duration::from_secs(30);
const MAX_PROXY_RESPONSE_BYTES: usize = 16 * 1024;

type ClientWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Non-secret opt-in **Relay** configuration persisted to `$LYREL_HOME/relay.json`.
///
/// Explicitly omits Noise private keys, invite tokens, and host passwords.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayConfig {
    /// Opt-in flag. Defaults to `false` (zero outbound relay traffic).
    pub enabled: bool,
    /// Official or self-hosted `getpaseo/paseo-relay` `host:port` (IPv6 bracketed).
    #[serde(default = "default_relay_endpoint")]
    pub endpoint: String,
    /// TLS flag used for the **actual outbound WebSocket connection** to the relay.
    #[serde(default = "default_true")]
    pub use_tls: bool,
    /// TLS flag advertised in **public pairing offers / `InviteLinks`** (independent of `use_tls`).
    #[serde(default = "default_true")]
    pub public_use_tls: bool,
    /// Optional rotatable `v: 3` route ID (`^rt-[a-z2-7]{52}$`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
    /// Optional base URL prefixed to `#offer=...` when generating pairing links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_base_url: Option<String>,
}

fn default_relay_endpoint() -> String {
    DEFAULT_RELAY_ENDPOINT.to_owned()
}

const fn default_true() -> bool {
    true
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: default_relay_endpoint(),
            use_tls: true,
            public_use_tls: true,
            route_id: None,
            pairing_base_url: None,
        }
    }
}

/// Lifecycle state of the outbound **Relay** controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayConnectionState {
    /// Disabled (default): zero outbound connections.
    Disabled,
    /// Outbound WebSocket connection attempt in progress.
    Connecting,
    /// Connected to the relay rendezvous endpoint.
    Connected,
    /// Waiting to reconnect after a transient failure.
    Backoff,
    /// Terminal or configuration error.
    Error,
}

/// Secret-free snapshot of **Relay** configuration and live connection state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayStatus {
    /// Whether outbound relay connectivity is enabled.
    pub enabled: bool,
    /// Current connection state.
    pub state: RelayConnectionState,
    /// Configured relay endpoint (`host:port`).
    pub endpoint: String,
    /// TLS flag for actual outbound relay connections.
    pub use_tls: bool,
    /// TLS flag advertised in pairing offers.
    pub public_use_tls: bool,
    /// Protected pairing URL carrying `#offer=` when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_url: Option<String>,
    /// Optional redacted last connection error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Typed errors returned by [`RelayController`] and outbound relay transport helpers.
#[derive(Debug, Error)]
pub enum RelayError {
    /// Relay configuration validation failed.
    #[error("invalid relay configuration: {0}")]
    InvalidConfig(String),
    /// Atomic persistence error reading or writing `relay.json`.
    #[error(transparent)]
    AtomicFs(#[from] AtomicFsError),
    /// Proxy URL or HTTP `CONNECT` handshake error (redacted; never includes credentials).
    #[error("relay proxy error: {0}")]
    Proxy(String),
    /// Underlying network or WebSocket error (redacted).
    #[error("relay transport error: {0}")]
    Transport(String),
    /// Cryptographic RNG failure.
    #[error("system randomness unavailable")]
    EntropyUnavailable,
}

impl RelayError {
    /// Stable programmatic error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_relay_config",
            Self::AtomicFs(_) => "relay_config_io_error",
            Self::Proxy(_) => "relay_proxy_error",
            Self::Transport(_) => "relay_transport_error",
            Self::EntropyUnavailable => "relay_entropy_unavailable",
        }
    }
}

/// Resolved outbound dial target honoring [`ProxyConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConnectPlan {
    /// Relay WebSocket URL (`ws://` or `wss://`, derived from `use_tls`).
    pub ws_url: String,
    /// Optional proxy URL selected by [`ProxyConfig`] (`None` when bypassed or unset).
    pub proxy_url: Option<String>,
}

/// Computes the outbound relay WebSocket URL and proxy decision without leaking credentials.
pub fn plan_relay_connect(
    config: &RelayConfig,
    server_id: &str,
    connection_id: Option<&str>,
    proxy: &ProxyConfig,
) -> Result<RelayConnectPlan, RelayError> {
    validate_relay_config(config)?;
    let ws_url = build_relay_websocket_url(
        &config.endpoint,
        config.use_tls,
        server_id,
        config.route_id.as_deref(),
        RelayRole::Server,
        connection_id,
        Some("2"),
    )
    .map_err(|err| RelayError::InvalidConfig(err.message))?;
    let proxy_url = proxy.proxy_for_url(&ws_url).map(ToOwned::to_owned);
    Ok(RelayConnectPlan { ws_url, proxy_url })
}

/// Validates non-secret relay configuration fields.
pub fn validate_relay_config(config: &RelayConfig) -> Result<(), RelayError> {
    parse_host_port(&config.endpoint).map_err(|err| RelayError::InvalidConfig(err.message))?;
    if let Some(ref route_id) = config.route_id
        && !is_relay_preimage_route_id(route_id)
    {
        return Err(RelayError::InvalidConfig(
            "routeId must match ^rt-[a-z2-7]{52}$".to_owned(),
        ));
    }
    if let Some(ref base) = config.pairing_base_url {
        let trimmed = base.trim();
        if trimmed.is_empty() || trimmed.contains('#') {
            return Err(RelayError::InvalidConfig(
                "pairingBaseUrl must be non-empty and must not contain '#'".to_owned(),
            ));
        }
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("https://")
            && !lower.starts_with("http://")
            && !lower.starts_with("lyrel://pair")
            && !lower.starts_with("paseo://pair")
        {
            return Err(RelayError::InvalidConfig(
                "pairingBaseUrl scheme must be https://, loopback http://, lyrel://pair, or paseo://pair".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Builds the protected `#offer=` pairing URL using `config.public_use_tls` (independent of `use_tls`).
pub fn compose_relay_pairing_url(
    config: &RelayConfig,
    server_id: &str,
    noise_public_key_b64: &str,
) -> Result<String, RelayError> {
    validate_relay_config(config)?;
    let offer = match config.route_id.as_deref() {
        Some(route_id) => ConnectionOffer::new_v3(
            server_id,
            noise_public_key_b64,
            &config.endpoint,
            Some(config.public_use_tls),
            route_id,
            None,
        ),
        None => ConnectionOffer::new_v2(
            server_id,
            noise_public_key_b64,
            &config.endpoint,
            Some(config.public_use_tls),
            None,
        ),
    }
    .map_err(|err| RelayError::InvalidConfig(err.message))?;
    let encoded =
        encode_connection_offer(&offer).map_err(|err| RelayError::InvalidConfig(err.message))?;
    let base = config
        .pairing_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PAIRING_BASE_URL);
    Ok(format!("{base}{OFFER_FRAGMENT_PREFIX}{encoded}"))
}

/// Loads `$LYREL_HOME/relay.json` if present; returns `RelayConfig::default()` (`enabled: false`)
/// when the file does not exist.
pub fn load_relay_config(lyrel_home: &std::path::Path) -> Result<RelayConfig, RelayError> {
    let path = lyrel_home.join(RELAY_CONFIG_FILE);
    if !path.exists() {
        return Ok(RelayConfig::default());
    }
    let bytes = read_file_with_retry(&path)?;
    let cfg: RelayConfig = serde_json::from_slice(&bytes).map_err(AtomicFsError::from)?;
    validate_relay_config(&cfg)?;
    Ok(cfg)
}

/// Atomically persists non-secret [`RelayConfig`] to `$LYREL_HOME/relay.json` (`0600` / owner-only).
pub fn save_relay_config(
    lyrel_home: &std::path::Path,
    config: &RelayConfig,
) -> Result<(), RelayError> {
    validate_relay_config(config)?;
    let bytes = serde_json::to_vec_pretty(config).map_err(AtomicFsError::from)?;
    write_file_atomic(&lyrel_home.join(RELAY_CONFIG_FILE), &bytes)?;
    Ok(())
}

/// Maps a [`CryptoError`] to the daemon-side WebSocket close code (`1008` or `1011`).
///
/// Note: daemon never emits browser-safe `4002`/`4003`; policy/re-handshake/handshake mismatches
/// close with `1008` and all record/AEAD/framing/nonce failures close with `1011`.
pub const fn daemon_close_code_for_crypto_error(err: &CryptoError) -> u16 {
    match err.code().ws_close_code() {
        1008 | 4002 => DaemonCloseCode::PolicyViolation.code(),
        _ => DaemonCloseCode::InternalError.code(),
    }
}

struct RelayInner {
    config: RelayConfig,
    conn_state: RelayConnectionState,
    last_error: Option<String>,
    task_cancel: Option<CancellationToken>,
    task_handle: Option<JoinHandle<()>>,
}

/// Opt-in outbound **Relay** controller attached to a [`SharedDaemonState`].
pub struct RelayController {
    lyrel_home: PathBuf,
    state: Arc<SharedDaemonState>,
    static_keypair: NoiseKeyPair,
    proxy: ProxyConfig,
    timing: ServerTimingConfig,
    max_frame_bytes: usize,
    reconnect_initial: Duration,
    reconnect_max: Duration,
    inner: Mutex<RelayInner>,
}

impl fmt::Debug for RelayController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("RelayController")
            .field("lyrel_home", &self.lyrel_home)
            .field("enabled", &guard.config.enabled)
            .field("endpoint", &guard.config.endpoint)
            .field("use_tls", &guard.config.use_tls)
            .field("public_use_tls", &guard.config.public_use_tls)
            .field("conn_state", &guard.conn_state)
            .field("static_keypair", &"<redacted>")
            .finish()
    }
}

impl RelayController {
    /// Creates a new controller loading `$LYREL_HOME/relay.json` (defaults to `enabled: false`).
    ///
    /// Does NOT initiate any outbound network connection; call [`Self::start_if_enabled`] or
    /// [`Self::enable`] explicitly after user opt-in/authorization.
    pub fn new(lyrel_home: PathBuf, state: Arc<SharedDaemonState>) -> Result<Self, RelayError> {
        let config = load_relay_config(&lyrel_home)?;
        let static_keypair = generate_noise_keypair()?;
        let proxy = resolve_proxy_from_current_env().config;
        Ok(Self {
            lyrel_home,
            state,
            static_keypair,
            proxy,
            timing: ServerTimingConfig::default(),
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            reconnect_initial: DEFAULT_RECONNECT_INITIAL,
            reconnect_max: DEFAULT_RECONNECT_MAX,
            inner: Mutex::new(RelayInner {
                config,
                conn_state: RelayConnectionState::Disabled,
                last_error: None,
                task_cancel: None,
                task_handle: None,
            }),
        })
    }

    /// Injects an explicit Noise `NK` static X25519 key pair (useful for deterministic tests or
    /// externally persisted daemon keys; never written to `relay.json`).
    pub fn with_static_keypair(mut self, keypair: NoiseKeyPair) -> Self {
        self.static_keypair = keypair;
        self
    }

    /// Injects an explicit outbound [`ProxyConfig`].
    pub fn with_proxy_config(mut self, proxy: ProxyConfig) -> Self {
        self.proxy = proxy;
        self
    }

    /// Overrides the WebSocket timing/watermark configuration passed to `run_session_loop`.
    pub fn with_timing_config(mut self, timing: ServerTimingConfig) -> Self {
        self.timing = timing;
        self
    }

    /// Overrides the maximum reassembled protected frame size (default `32 MiB`).
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    /// Overrides the reconnect exponential backoff bounds.
    pub fn with_reconnect_backoff(mut self, initial: Duration, max: Duration) -> Self {
        self.reconnect_initial = initial.max(Duration::from_millis(10));
        self.reconnect_max = max.max(self.reconnect_initial);
        self
    }

    /// Returns the base64-encoded Noise `NK` static **public** key advertised in offers.
    pub fn noise_public_key_b64(&self) -> String {
        STANDARD.encode(self.static_keypair.public_key())
    }

    /// Returns a clone of the current non-secret [`RelayConfig`].
    pub fn config(&self) -> RelayConfig {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .clone()
    }

    /// Returns the current protected pairing URL (`#offer=`), or `None` when disabled.
    pub fn pairing_url(&self) -> Option<String> {
        let cfg = self.config();
        if !cfg.enabled {
            return None;
        }
        compose_relay_pairing_url(
            &cfg,
            self.state.access.server_id(),
            &self.noise_public_key_b64(),
        )
        .ok()
    }

    /// Builds the outbound relay WebSocket URL using `use_tls` (independent of `public_use_tls`).
    pub fn build_server_ws_url(&self) -> Result<String, RelayError> {
        let cfg = self.config();
        Ok(plan_relay_connect(&cfg, self.state.access.server_id(), None, &self.proxy)?.ws_url)
    }

    /// Returns a secret-free status snapshot.
    pub fn status(&self) -> RelayStatus {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let pairing_url = if guard.config.enabled {
            compose_relay_pairing_url(
                &guard.config,
                self.state.access.server_id(),
                &self.noise_public_key_b64(),
            )
            .ok()
        } else {
            None
        };
        RelayStatus {
            enabled: guard.config.enabled,
            state: guard.conn_state,
            endpoint: guard.config.endpoint.clone(),
            use_tls: guard.config.use_tls,
            public_use_tls: guard.config.public_use_tls,
            pairing_url,
            last_error: guard.last_error.clone(),
        }
    }

    /// Starts the outbound relay loop **only** when persisted config has `enabled: true`.
    ///
    /// When `enabled: false` (default), this is a strict no-op with zero network traffic.
    pub fn start_if_enabled(self: &Arc<Self>) -> Result<(), RelayError> {
        let cfg = self.config();
        if !cfg.enabled {
            self.state.set_relay_pairing_url(None);
            return Ok(());
        }
        let pairing_url = compose_relay_pairing_url(
            &cfg,
            self.state.access.server_id(),
            &self.noise_public_key_b64(),
        )?;
        self.state.set_relay_pairing_url(Some(pairing_url));
        self.restart_worker(cfg);
        Ok(())
    }

    /// Opt-in enable: validates and atomically persists `config` (`enabled: true`) to `relay.json`,
    /// publishes the protected pairing offer URL onto `SharedDaemonState`, and starts the outbound
    /// relay loop.
    pub fn enable(self: &Arc<Self>, mut config: RelayConfig) -> Result<RelayStatus, RelayError> {
        config.enabled = true;
        validate_relay_config(&config)?;
        let pairing_url = compose_relay_pairing_url(
            &config,
            self.state.access.server_id(),
            &self.noise_public_key_b64(),
        )?;
        save_relay_config(&self.lyrel_home, &config)?;
        self.state.set_relay_pairing_url(Some(pairing_url));
        self.restart_worker(config);
        Ok(self.status())
    }

    /// Opt-out disable: persists `enabled: false` to `relay.json`, clears `relay_pairing_url`, and
    /// cancels any active outbound relay connection immediately.
    pub fn disable(&self) -> Result<RelayStatus, RelayError> {
        let mut next = self.config();
        next.enabled = false;
        self.save_disabled_config(next)
    }

    /// Validates and persists non-secret relay settings with `enabled: false`, clearing any
    /// active pairing URL and cancelling any outbound relay connection.
    pub fn save_disabled_config(&self, mut config: RelayConfig) -> Result<RelayStatus, RelayError> {
        config.enabled = false;
        validate_relay_config(&config)?;
        let (prev_cancel, prev_handle) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            save_relay_config(&self.lyrel_home, &config)?;
            guard.config = config;
            guard.conn_state = RelayConnectionState::Disabled;
            guard.last_error = None;
            (guard.task_cancel.take(), guard.task_handle.take())
        };
        self.state.set_relay_pairing_url(None);
        if let Some(cancel) = prev_cancel {
            cancel.cancel();
        }
        if let Some(handle) = prev_handle {
            handle.abort();
        }
        Ok(self.status())
    }

    /// Stops any active outbound relay task cleanly without modifying persisted `relay.json`.
    pub async fn shutdown(&self) {
        let (prev_cancel, prev_handle) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.conn_state = RelayConnectionState::Disabled;
            (guard.task_cancel.take(), guard.task_handle.take())
        };
        if let Some(cancel) = prev_cancel {
            cancel.cancel();
        }
        if let Some(handle) = prev_handle {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
    }

    fn restart_worker(self: &Arc<Self>, config: RelayConfig) {
        let (prev_cancel, prev_handle) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.config = config.clone();
            guard.conn_state = RelayConnectionState::Connecting;
            guard.last_error = None;
            (guard.task_cancel.take(), guard.task_handle.take())
        };
        if let Some(cancel) = prev_cancel {
            cancel.cancel();
        }
        if let Some(handle) = prev_handle {
            handle.abort();
        }

        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let this = Arc::clone(self);
        let handle = tokio::spawn(async move {
            this.run_loop(config, worker_cancel).await;
        });

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.task_cancel = Some(cancel);
        guard.task_handle = Some(handle);
    }

    fn set_state(&self, conn_state: RelayConnectionState, last_error: Option<String>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.conn_state = conn_state;
        guard.last_error = last_error;
    }

    async fn run_loop(self: Arc<Self>, config: RelayConfig, cancel: CancellationToken) {
        let mut backoff = self.reconnect_initial;
        let shutdown = self.state.daemon_shutdown.clone();

        loop {
            if cancel.is_cancelled() || shutdown.is_cancelled() {
                break;
            }

            let plan =
                match plan_relay_connect(&config, self.state.access.server_id(), None, &self.proxy)
                {
                    Ok(p) => p,
                    Err(err) => {
                        self.set_state(RelayConnectionState::Error, Some(err.to_string()));
                        break;
                    }
                };

            self.set_state(RelayConnectionState::Connecting, None);
            let connect_res = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = shutdown.cancelled() => break,
                res = connect_relay_ws(&plan) => res,
            };

            match connect_res {
                Ok(ws) => {
                    backoff = self.reconnect_initial;
                    self.set_state(RelayConnectionState::Connected, None);
                    let session_shutdown = cancel.child_token();
                    let daemon_cancel = shutdown.clone();
                    let stop_relay = session_shutdown.clone();
                    let forward_shutdown = tokio::spawn(async move {
                        tokio::select! {
                            _ = daemon_cancel.cancelled() => stop_relay.cancel(),
                            _ = stop_relay.cancelled() => {}
                        }
                    });
                    serve_relay_websocket(
                        ws,
                        Arc::clone(&self.state),
                        self.static_keypair.clone(),
                        self.timing,
                        self.max_frame_bytes,
                        session_shutdown,
                    )
                    .await;
                    forward_shutdown.abort();
                }
                Err(err) => {
                    self.set_state(RelayConnectionState::Backoff, Some(err.to_string()));
                }
            }

            if cancel.is_cancelled() || shutdown.is_cancelled() {
                break;
            }

            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.conn_state = RelayConnectionState::Backoff;
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff.saturating_mul(2)).min(self.reconnect_max);
        }
    }
}

/// Connects to the relay WebSocket endpoint, honoring [`ProxyConfig`] via HTTP `CONNECT` when set.
pub async fn connect_relay_ws(plan: &RelayConnectPlan) -> Result<ClientWs, RelayError> {
    let target_url = Url::parse(&plan.ws_url)
        .map_err(|_| RelayError::InvalidConfig("malformed relay WebSocket URL".to_owned()))?;
    let host = target_url
        .host_str()
        .ok_or_else(|| RelayError::InvalidConfig("relay WebSocket URL missing host".to_owned()))?;
    let port = target_url
        .port_or_known_default()
        .ok_or_else(|| RelayError::InvalidConfig("relay WebSocket URL missing port".to_owned()))?;

    let tcp = if let Some(ref proxy_url) = plan.proxy_url {
        connect_via_http_proxy(proxy_url, host, port).await?
    } else {
        TcpStream::connect((host, port))
            .await
            .map_err(|err| RelayError::Transport(format!("TCP connect failed: {err}")))?
    };

    let (ws, _) = if target_url.scheme() == "wss" {
        client_async_tls(&plan.ws_url, tcp)
            .await
            .map_err(|err| RelayError::Transport(format!("WSS handshake failed: {err}")))?
    } else {
        client_async(&plan.ws_url, MaybeTlsStream::Plain(tcp))
            .await
            .map_err(|err| RelayError::Transport(format!("WS handshake failed: {err}")))?
    };
    Ok(ws)
}

async fn connect_via_http_proxy(
    proxy_url_raw: &str,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, RelayError> {
    let proxy_url = Url::parse(proxy_url_raw)
        .map_err(|_| RelayError::Proxy("malformed proxy URL".to_owned()))?;
    if proxy_url.scheme() != "http" {
        return Err(RelayError::Proxy(
            "only http:// CONNECT proxies are supported for outbound relay".to_owned(),
        ));
    }
    let proxy_host = proxy_url
        .host_str()
        .ok_or_else(|| RelayError::Proxy("proxy URL missing host".to_owned()))?;
    let proxy_port = proxy_url.port_or_known_default().unwrap_or(80);

    let mut stream = TcpStream::connect((proxy_host, proxy_port))
        .await
        .map_err(|err| RelayError::Proxy(format!("proxy TCP connect failed: {err}")))?;

    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };

    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !proxy_url.username().is_empty() || proxy_url.password().is_some() {
        let user = proxy_url.username();
        let pass = proxy_url.password().unwrap_or("");
        let encoded = STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|err| RelayError::Proxy(format!("failed to send CONNECT request: {err}")))?;

    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 256];
    loop {
        if buf.len() >= MAX_PROXY_RESPONSE_BYTES {
            return Err(RelayError::Proxy(
                "proxy response headers exceeded limit".to_owned(),
            ));
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|err| RelayError::Proxy(format!("failed reading proxy response: {err}")))?;
        if n == 0 {
            return Err(RelayError::Proxy(
                "proxy closed connection before CONNECT completed".to_owned(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(end) = find_header_end(&buf) {
            let status_line = std::str::from_utf8(&buf[..end])
                .ok()
                .and_then(|s| s.lines().next())
                .unwrap_or("");
            let code = status_line
                .split_whitespace()
                .nth(1)
                .and_then(|c| c.parse::<u16>().ok());
            match code {
                Some(200..=299) => return Ok(stream),
                Some(status) => {
                    return Err(RelayError::Proxy(format!(
                        "proxy rejected CONNECT with HTTP {status}"
                    )));
                }
                None => {
                    return Err(RelayError::Proxy(
                        "malformed HTTP response from proxy".to_owned(),
                    ));
                }
            }
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

enum RawRelayOut {
    Text(String),
    Close(u16, String, tokio::sync::oneshot::Sender<()>),
}

async fn send_close_and_wait(
    raw_tx: &mpsc::UnboundedSender<RawRelayOut>,
    code: u16,
    reason: String,
) {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    if raw_tx
        .send(RawRelayOut::Close(code, reason, done_tx))
        .is_ok()
    {
        let _ = tokio::time::timeout(Duration::from_millis(500), done_rx).await;
    }
}

/// Runs the Noise `NK` responder handshake on a connected relay WebSocket and, once established,
/// bridges decrypted frames straight into [`run_session_loop`] with [`AccessTransport::Relay`].
pub async fn serve_relay_websocket(
    ws: ClientWs,
    state: Arc<SharedDaemonState>,
    local_static: NoiseKeyPair,
    timing: ServerTimingConfig,
    max_frame_bytes: usize,
    shutdown: CancellationToken,
) {
    let (mut ws_sink, mut ws_stream) = ws.split();

    // Step 1: Wait for protected `e2ee_hello` before hello timeout.
    let hello_msg = tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            send_tungstenite_close(
                &mut ws_sink,
                DaemonCloseCode::ServerShutdown.code(),
                DaemonCloseCode::ServerShutdown.reason(),
            )
            .await;
            return;
        }
        res = tokio::time::timeout(timing.hello_timeout, ws_stream.next()) => {
            match res {
                Ok(Some(Ok(msg))) => msg,
                Ok(None) | Ok(Some(Err(_))) => return,
                Err(_) => {
                    send_tungstenite_close(
                        &mut ws_sink,
                        DaemonCloseCode::HelloTimeout.code(),
                        DaemonCloseCode::HelloTimeout.reason(),
                    )
                    .await;
                    return;
                }
            }
        }
    };

    let hello_text = match hello_msg {
        TungsteniteMessage::Text(text) => text.to_string(),
        TungsteniteMessage::Close(_) => return,
        _ => {
            send_tungstenite_close(
                &mut ws_sink,
                DaemonCloseCode::PolicyViolation.code(),
                "Protected e2ee_hello required",
            )
            .await;
            return;
        }
    };

    let ephemeral = match generate_noise_keypair() {
        Ok(k) => k,
        Err(_) => {
            send_tungstenite_close(
                &mut ws_sink,
                DaemonCloseCode::InternalError.code(),
                "Entropy unavailable",
            )
            .await;
            return;
        }
    };

    let (channel, ready_json) =
        match DaemonHandshake::accept_hello(local_static, ephemeral, &hello_text) {
            Ok((ch, ready)) => (ch.with_max_frame_bytes(max_frame_bytes), ready),
            Err(err) => {
                let code = daemon_close_code_for_crypto_error(&err);
                send_tungstenite_close(&mut ws_sink, code, err.message()).await;
                return;
            }
        };

    if ws_sink
        .send(TungsteniteMessage::Text(ready_json.into()))
        .await
        .is_err()
    {
        let mut ch = channel;
        ch.close();
        return;
    }

    // Step 2: Hand decrypted frames into the shared daemon session engine (`AccessTransport::Relay`).
    let binary_mode = channel.params().binary_ciphertext;
    let channel = Arc::new(Mutex::new(channel));
    let hard_close = CancellationToken::new();

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(AxumWsMessage, usize)>();
    let sender = OutboundSender::new(
        out_tx,
        timing.max_outbound_buffered_bytes,
        hard_close.clone(),
    );
    let buffered_counter = sender.buffered_counter();

    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<RawRelayOut>();

    let writer_hard_close = hard_close.clone();
    let writer_channel = Arc::clone(&channel);
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = writer_hard_close.cancelled() => break,
                raw = raw_rx.recv() => {
                    let Some(item) = raw else { break };
                    match item {
                        RawRelayOut::Text(text) => {
                            if ws_sink.send(TungsteniteMessage::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        RawRelayOut::Close(code, reason, done_tx) => {
                            writer_channel.lock().unwrap_or_else(|e| e.into_inner()).close();
                            send_tungstenite_close(&mut ws_sink, code, &reason).await;
                            let _ = done_tx.send(());
                            return;
                        }
                    }
                }
                maybe = out_rx.recv() => {
                    let Some((msg, byte_len)) = maybe else { break };
                    let send_res = match msg {
                        AxumWsMessage::Text(text) => {
                            let enc = writer_channel
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .encrypt_text(&text);
                            match enc {
                                Ok(ProtectedWireFrame::Binary(bin)) => {
                                    ws_sink.send(TungsteniteMessage::Binary(Bytes::from(bin))).await
                                }
                                Ok(ProtectedWireFrame::Base64Text(b64)) => {
                                    ws_sink.send(TungsteniteMessage::Text(b64.into())).await
                                }
                                Err(err) => {
                                    writer_channel.lock().unwrap_or_else(|e| e.into_inner()).close();
                                    let code = daemon_close_code_for_crypto_error(&err);
                                    send_tungstenite_close(&mut ws_sink, code, err.message()).await;
                                    return;
                                }
                            }
                        }
                        AxumWsMessage::Binary(bin) => {
                            let enc = writer_channel
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .encrypt_binary(&bin);
                            match enc {
                                Ok(ProtectedWireFrame::Binary(ct)) => {
                                    ws_sink.send(TungsteniteMessage::Binary(Bytes::from(ct))).await
                                }
                                Ok(ProtectedWireFrame::Base64Text(b64)) => {
                                    ws_sink.send(TungsteniteMessage::Text(b64.into())).await
                                }
                                Err(err) => {
                                    writer_channel.lock().unwrap_or_else(|e| e.into_inner()).close();
                                    let code = daemon_close_code_for_crypto_error(&err);
                                    send_tungstenite_close(&mut ws_sink, code, err.message()).await;
                                    return;
                                }
                            }
                        }
                        AxumWsMessage::Close(frame_opt) => {
                            writer_channel.lock().unwrap_or_else(|e| e.into_inner()).close();
                            if let Some(frame) = frame_opt {
                                send_tungstenite_close(&mut ws_sink, frame.code, &frame.reason).await;
                            } else {
                                let _ = ws_sink.close().await;
                            }
                            return;
                        }
                        AxumWsMessage::Ping(_) | AxumWsMessage::Pong(_) => Ok(()),
                    };
                    if byte_len > 0 {
                        buffered_counter.fetch_sub(byte_len, Ordering::AcqRel);
                    }
                    if send_res.is_err() {
                        break;
                    }
                }
            }
        }
        writer_channel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .close();
        let _ = ws_sink.close().await;
    });

    let (in_tx, in_rx) = mpsc::unbounded_channel::<SessionInbound>();
    let reader_hard_close = hard_close.clone();
    let reader_shutdown = shutdown.clone();
    let reader_channel = Arc::clone(&channel);
    let max_msg_bytes = timing.max_message_bytes;
    let reader_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = reader_hard_close.cancelled() => break,
                _ = reader_shutdown.cancelled() => break,
                maybe = ws_stream.next() => {
                    match maybe {
                        Some(Ok(TungsteniteMessage::Text(text))) => {
                            let text_str = text.to_string();
                            // Always handle `e2ee_hello` retries first (even in `binaryCiphertext` mode).
                            if is_e2ee_hello_json(&text_str) {
                                let outcome = reader_channel
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .handle_rehandshake_hello(&text_str);
                                match outcome {
                                    Ok(RetryOutcome::ResendReady(cached_ready)) => {
                                        let _ = raw_tx.send(RawRelayOut::Text(cached_ready));
                                        continue;
                                    }
                                    Ok(RetryOutcome::Ignore) => continue,
                                    Err(_) => {
                                        reader_channel
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .close();
                                        send_close_and_wait(
                                            &raw_tx,
                                            DaemonCloseCode::PolicyViolation.code(),
                                            REHANDSHAKE_MISMATCH_CLOSE_REASON.to_owned(),
                                        )
                                        .await;
                                        let _ = in_tx.send(SessionInbound::PeerClosed);
                                        break;
                                    }
                                }
                            }
                            if binary_mode {
                                reader_channel
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .close();
                                send_close_and_wait(
                                    &raw_tx,
                                    DaemonCloseCode::InternalError.code(),
                                    "Unexpected plaintext frame on protected binary channel".to_owned(),
                                )
                                .await;
                                let _ = in_tx.send(SessionInbound::PeerClosed);
                                break;
                            }
                            if text_str.len() > max_msg_bytes || looks_like_plaintext_json(&text_str) {
                                reader_channel
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .close();
                                send_close_and_wait(
                                    &raw_tx,
                                    DaemonCloseCode::InternalError.code(),
                                    "Plaintext JSON or oversized frame rejected".to_owned(),
                                )
                                .await;
                                let _ = in_tx.send(SessionInbound::PeerClosed);
                                break;
                            }
                            let decoded = reader_channel
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .decrypt_frame(&ProtectedWireFrame::Base64Text(text_str));
                            if !forward_decoded(decoded, &in_tx, &raw_tx, &reader_channel).await {
                                break;
                            }
                        }
                        Some(Ok(TungsteniteMessage::Binary(bin))) => {
                            if !binary_mode || bin.len() > max_msg_bytes {
                                reader_channel
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .close();
                                send_close_and_wait(
                                    &raw_tx,
                                    DaemonCloseCode::InternalError.code(),
                                    "Protected binary framing violation".to_owned(),
                                )
                                .await;
                                let _ = in_tx.send(SessionInbound::PeerClosed);
                                break;
                            }
                            let decoded = reader_channel
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .decrypt_frame(&ProtectedWireFrame::Binary(bin.to_vec()));
                            if !forward_decoded(decoded, &in_tx, &raw_tx, &reader_channel).await {
                                break;
                            }
                        }
                        Some(Ok(TungsteniteMessage::Close(_))) | None | Some(Err(_)) => {
                            reader_channel
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .close();
                            let _ = in_tx.send(SessionInbound::PeerClosed);
                            break;
                        }
                        Some(Ok(TungsteniteMessage::Ping(_)))
                        | Some(Ok(TungsteniteMessage::Pong(_)))
                        | Some(Ok(TungsteniteMessage::Frame(_))) => {}
                    }
                }
            }
        }
    });

    run_session_loop(
        in_rx,
        sender,
        hard_close,
        writer_task,
        reader_task,
        state,
        timing,
        shutdown,
        AccessTransport::Relay,
    )
    .await;

    // Guarantee transport keys and retry transcript are zeroized on every exit path.
    channel.lock().unwrap_or_else(|e| e.into_inner()).close();
}

async fn forward_decoded(
    decoded: Result<DecodedApplicationFrame, CryptoError>,
    in_tx: &mpsc::UnboundedSender<SessionInbound>,
    raw_tx: &mpsc::UnboundedSender<RawRelayOut>,
    channel: &Arc<Mutex<ProtectedChannel>>,
) -> bool {
    match decoded {
        Ok(DecodedApplicationFrame::Text(text)) => in_tx
            .send(SessionInbound::Frame(TransportFrame::Text(text)))
            .is_ok(),
        Ok(DecodedApplicationFrame::Binary(bin)) => in_tx
            .send(SessionInbound::Frame(TransportFrame::Binary(Bytes::from(
                bin,
            ))))
            .is_ok(),
        Err(err) => {
            channel.lock().unwrap_or_else(|e| e.into_inner()).close();
            let code = daemon_close_code_for_crypto_error(&err);
            send_close_and_wait(raw_tx, code, err.message().to_owned()).await;
            let _ = in_tx.send(SessionInbound::PeerClosed);
            false
        }
    }
}

fn is_e2ee_hello_json(text: &str) -> bool {
    let trimmed = text.trim_start();
    if !trimmed.starts_with('{') {
        return false;
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return false;
    };
    val.get("type").and_then(Value::as_str) == Some("e2ee_hello")
}

fn looks_like_plaintext_json(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with('{') || trimmed.starts_with('[')
}

async fn send_tungstenite_close<S>(sink: &mut S, code: u16, reason: &str)
where
    S: SinkExt<TungsteniteMessage> + Unpin,
{
    let _ = tokio::time::timeout(
        Duration::from_millis(250),
        sink.send(TungsteniteMessage::Close(Some(TungsteniteCloseFrame {
            code: code.into(),
            reason: reason.to_owned().into(),
        }))),
    )
    .await;
    let _ = tokio::time::timeout(Duration::from_millis(250), sink.close()).await;
}

fn generate_noise_keypair() -> Result<NoiseKeyPair, RelayError> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|_| RelayError::EntropyUnavailable)?;
    Ok(NoiseKeyPair::from_secret_bytes(secret))
}

/// Checks and dispatches `lyrel.relay.*` extension tags before standard protocol decoding.
///
/// Requires `DaemonPermission::AccessManage` because outbound relay configuration controls
/// remote exposure and pairing offer publication.
pub fn try_handle_lyrel_relay_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.relay.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    if !authz.allows_permission_for(DaemonPermission::AccessManage, &ResourceTarget::Global) {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "access.manage permission is required for relay configuration",
        );
        return true;
    }
    let relay = match state.relay_controller() {
        Ok(ctrl) => ctrl,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "relay_error",
                &err.to_string(),
            );
            return true;
        }
    };

    match tag {
        "lyrel.relay.status.get.request" => {
            let status = relay.status();
            send_session_json_pub(
                sender,
                &serde_json::json!({
                    "type": "lyrel.relay.status.get.response",
                    "payload": {
                        "requestId": request_id,
                        "status": status,
                    }
                }),
            );
        }
        "lyrel.relay.config.update.request" => {
            let Some(enabled) = raw_json.get("enabled").and_then(Value::as_bool) else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_config",
                    "enabled boolean is required",
                );
                return true;
            };
            let mut next = relay.config();
            if let Some(ep) = raw_json.get("endpoint").and_then(Value::as_str) {
                next.endpoint = ep.trim().to_owned();
            }
            if let Some(use_tls) = raw_json.get("useTls").and_then(Value::as_bool) {
                next.use_tls = use_tls;
            }
            if let Some(public_use_tls) = raw_json.get("publicUseTls").and_then(Value::as_bool) {
                next.public_use_tls = public_use_tls;
            }
            if let Some(route_val) = raw_json.get("routeId") {
                next.route_id = route_val
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
            if let Some(base_val) = raw_json.get("pairingBaseUrl") {
                next.pairing_base_url = base_val
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }

            let result = if enabled {
                relay.enable(next)
            } else {
                relay.save_disabled_config(next)
            };
            match result {
                Ok(status) => send_session_json_pub(
                    sender,
                    &serde_json::json!({
                        "type": "lyrel.relay.config.update.response",
                        "payload": {
                            "requestId": request_id,
                            "status": status,
                        }
                    }),
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_config",
                    &err.to_string(),
                ),
            }
        }
        _ => send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "unknown_message",
            "Unknown lyrel.relay operation",
        ),
    }
    true
}
