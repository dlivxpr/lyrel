//! Shared pure-Rust `TunnelProvider` abstraction, `TunnelManager`, and built-in tunnel
//! providers (`cloudflared-tunnel` and `tailscale-funnel`).
//!
//! Security & lifecycle invariants:
//! - Both providers spawn strictly with `shell: false` via [`ManagedProcessLedger::build_command`]
//!   and register spawned child PIDs in [`ManagedProcessLedger`].
//! - `cloudflared-tunnel` supports quick tunnels only (`--no-autoupdate --url`), ignores
//!   `api.trycloudflare.com` error echoes, and reports `stability: ephemeral`.
//! - `tailscale-funnel` runs strictly in the foreground (**never** `--bg`), fails closed when
//!   `tailscale funnel status --json` fails or is malformed, allocates from `[443, 8443, 10000]`
//!   under a mutex-guarded port lock, and reports `stability: stable`.
//! - Only explicit `close_exposure` (or daemon `shutdown`) transitions an exposure to `closed`;
//!   spawn failures, unavailable binaries, timeouts, and premature exits transition to `error`.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use lyrel_protocol::session::tunnels::{
    TunnelExposure, TunnelExposureState, TunnelExposureTarget, TunnelProviderAvailability,
    TunnelProviderInfo, TunnelStability,
};
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command as TokioCommand};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::managed_processes::ManagedProcessLedger;

/// Provider identifier for the built-in Cloudflare quick tunnel provider.
pub const CLOUDFLARED_PROVIDER_ID: &str = "cloudflared";
/// Built-in plugin/module identifier for Cloudflare Tunnel.
pub const CLOUDFLARED_PLUGIN_ID: &str = "cloudflared-tunnel";
/// Display label for Cloudflare Tunnel.
pub const CLOUDFLARED_LABEL: &str = "Cloudflare Tunnel";

/// Provider identifier for the built-in Tailscale Funnel provider.
pub const TAILSCALE_PROVIDER_ID: &str = "tailscale-funnel";
/// Built-in plugin/module identifier for Tailscale Funnel.
pub const TAILSCALE_PLUGIN_ID: &str = "tailscale-funnel";
/// Display label for Tailscale Funnel.
pub const TAILSCALE_LABEL: &str = "Tailscale Funnel";

/// Fixed Tailscale Funnel public port allocation pool (`[443, 8443, 10000]`).
pub const TAILSCALE_FUNNEL_PORTS: &[u16] = &[443, 8443, 10000];

/// Default availability/status CLI probe timeout (`5s`).
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Default wait between graceful `SIGTERM` and forced `SIGKILL` (`2s`).
pub const FORCE_KILL_DELAY: Duration = Duration::from_millis(2_000);
/// Default maximum wait for a spawned tunnel process to report its public URL (`30s`).
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(30);

const EXPOSURE_CHANNEL_CAPACITY: usize = 128;
const MAX_RECENT_STDERR_LINES: usize = 8;

/// Boxed `Send` future alias avoiding an extra `async-trait` dependency.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Structured error returned by tunnel providers and [`TunnelManager`].
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum TunnelError {
    /// Requested provider ID is not registered.
    #[error("unknown tunnel provider: {0}")]
    UnknownProvider(String),
    /// Provider CLI or service is unavailable.
    #[error("tunnel provider unavailable: {0}")]
    ProviderUnavailable(String),
    /// Exposure target failed validation.
    #[error("invalid tunnel target: {0}")]
    InvalidTarget(String),
    /// An active exposure with the requested ID is already open.
    #[error("tunnel exposure is already open: {0}")]
    ExposureAlreadyOpen(String),
    /// All Tailscale Funnel ports in the pool are occupied or reserved.
    #[error("{0}")]
    PortExhausted(String),
    /// Failed to query or parse provider status JSON (fail-closed).
    #[error("{0}")]
    StatusFailed(String),
    /// Failed to spawn the tunnel child process.
    #[error("failed to spawn tunnel process: {0}")]
    SpawnFailed(String),
    /// Tunnel exited prematurely or reported a fatal error before/after becoming ready.
    #[error("{0}")]
    OpenFailed(String),
    /// Timed out waiting for the tunnel to report readiness.
    #[error("{0}")]
    Timeout(String),
}

impl TunnelError {
    /// Stable snake_case error code surfaced in RPC errors and diagnostics.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownProvider(_) => "tunnel_provider_not_found",
            Self::ProviderUnavailable(_) => "tunnel_provider_unavailable",
            Self::InvalidTarget(_) => "invalid_tunnel_target",
            Self::ExposureAlreadyOpen(_) => "tunnel_exposure_already_open",
            Self::PortExhausted(_) => "tunnel_ports_exhausted",
            Self::StatusFailed(_) => "tunnel_status_error",
            Self::SpawnFailed(_) => "tunnel_spawn_failed",
            Self::OpenFailed(_) => "tunnel_open_failed",
            Self::Timeout(_) => "tunnel_timeout",
        }
    }
}

/// Lifecycle update emitted by a running [`TunnelSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelUpdate {
    /// Tunnel connection is being established (optional stability marker known upfront).
    Connecting {
        /// Address stability (`ephemeral` or `stable`), when declared by the provider.
        stability: Option<TunnelStability>,
        /// Optional human-readable detail.
        detail: Option<String>,
    },
    /// Public URL is live and forwarding traffic.
    Ready {
        /// Public HTTPS URL assigned by the provider.
        url: String,
        /// Address stability (`ephemeral` or `stable`).
        stability: TunnelStability,
        /// Optional human-readable detail.
        detail: Option<String>,
    },
    /// Tunnel dropped temporarily and is reconnecting.
    Reconnecting {
        /// Optional detail.
        detail: Option<String>,
    },
    /// Non-terminal or fatal error reported by the provider.
    Error {
        /// Readable error message.
        message: String,
    },
    /// Tunnel process exited unexpectedly (must map to `error`, never `closed`).
    Exited {
        /// Readable exit description.
        message: String,
    },
}

/// Handle controlling one spawned tunnel subprocess and its cleanup task.
pub struct TunnelSession {
    close_token: CancellationToken,
    done: Arc<Notify>,
    finished: Arc<std::sync::atomic::AtomicBool>,
}

impl TunnelSession {
    /// Constructs a [`TunnelSession`] from explicit shutdown coordination primitives.
    pub fn from_parts(
        close_token: CancellationToken,
        done: Arc<Notify>,
        finished: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            close_token,
            done,
            finished,
        }
    }

    /// Requests graceful shutdown and waits until the child process exits and is unregistered.
    pub async fn close(&self) {
        self.close_token.cancel();
        while !self.finished.load(std::sync::atomic::Ordering::Acquire) {
            self.done.notified().await;
        }
    }
}

/// Reusable contract implemented by built-in and future plugin tunnel providers.
pub trait TunnelProvider: Send + Sync {
    /// Unique provider identifier (e.g. `"cloudflared"`, `"tailscale-funnel"`).
    fn id(&self) -> &str;

    /// Static provider descriptor (metadata only; availability defaults to probe result).
    fn static_info(&self) -> TunnelProviderInfo;

    /// Probes whether the provider binary/runtime is currently usable.
    fn availability(&self) -> BoxFuture<'_, TunnelProviderAvailability>;

    /// Returns the full [`TunnelProviderInfo`] combining metadata and live availability.
    fn info(&self) -> BoxFuture<'_, TunnelProviderInfo> {
        Box::pin(async move {
            let mut info = self.static_info();
            info.availability = self.availability().await;
            info
        })
    }

    /// Maximum time [`TunnelManager`] waits for the first [`TunnelUpdate::Ready`] event.
    fn ready_timeout(&self) -> Duration {
        DEFAULT_READY_TIMEOUT
    }

    /// Spawns a tunnel forwarding `target` and streams state updates into `events`.
    fn open(
        &self,
        target: TunnelExposureTarget,
        events: mpsc::UnboundedSender<TunnelUpdate>,
    ) -> BoxFuture<'_, Result<TunnelSession, TunnelError>>;
}

/// Configuration for [`CloudflaredTunnelProvider`].
#[derive(Debug, Clone)]
pub struct CloudflaredConfig {
    /// Executable name or absolute path (default `"cloudflared"`).
    pub binary_path: String,
    /// Timeout for `<binary> --version` (default `5s`).
    pub probe_timeout: Duration,
    /// Timeout waiting for `https://*.trycloudflare.com` (default `30s`).
    pub ready_timeout: Duration,
    /// Delay between `SIGTERM` and `SIGKILL` (default `2s`).
    pub force_kill_delay: Duration,
    /// Extra environment variables (used by tests for fake executables).
    pub extra_env: Vec<(String, String)>,
}

impl Default for CloudflaredConfig {
    fn default() -> Self {
        Self {
            binary_path: "cloudflared".to_owned(),
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            ready_timeout: DEFAULT_READY_TIMEOUT,
            force_kill_delay: FORCE_KILL_DELAY,
            extra_env: Vec::new(),
        }
    }
}

/// Built-in quick-tunnel provider backed by `cloudflared`.
///
/// Only quick tunnels are supported (`cloudflared tunnel --no-autoupdate --url http://<host>:<port>`).
/// Named-tunnel options are intentionally excluded.
pub struct CloudflaredTunnelProvider {
    config: CloudflaredConfig,
    ledger: Arc<ManagedProcessLedger>,
}

impl CloudflaredTunnelProvider {
    /// Creates a new Cloudflare quick-tunnel provider with explicit config and ledger.
    pub fn new(config: CloudflaredConfig, ledger: Arc<ManagedProcessLedger>) -> Self {
        Self { config, ledger }
    }

    /// Creates a provider using the default `"cloudflared"` binary on `PATH`.
    pub fn default_with_ledger(ledger: Arc<ManagedProcessLedger>) -> Self {
        Self::new(CloudflaredConfig::default(), ledger)
    }

    fn binary(&self) -> &str {
        let trimmed = self.config.binary_path.trim();
        if trimmed.is_empty() {
            "cloudflared"
        } else {
            trimmed
        }
    }
}

impl TunnelProvider for CloudflaredTunnelProvider {
    fn id(&self) -> &str {
        CLOUDFLARED_PROVIDER_ID
    }

    fn static_info(&self) -> TunnelProviderInfo {
        TunnelProviderInfo {
            id: CLOUDFLARED_PROVIDER_ID.to_owned(),
            plugin_id: CLOUDFLARED_PLUGIN_ID.to_owned(),
            label: CLOUDFLARED_LABEL.to_owned(),
            description: Some(
                "Temporary HTTPS quick tunnel via cloudflared (ephemeral URL).".to_owned(),
            ),
            docs_url: Some(
                "https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/"
                    .to_owned(),
            ),
            availability: TunnelProviderAvailability::Unavailable {
                reason: "Not checked".to_owned(),
                install_url: None,
                fix_hint: None,
            },
        }
    }

    fn availability(&self) -> BoxFuture<'_, TunnelProviderAvailability> {
        let binary = self.binary().to_owned();
        let timeout = self.config.probe_timeout;
        let extra_env = self.config.extra_env.clone();
        let ledger = Arc::clone(&self.ledger);
        Box::pin(async move {
            match run_probe(&ledger, &binary, &["--version".to_owned()], &extra_env, timeout).await {
                Ok(out) => {
                    let version = out
                        .stdout
                        .lines()
                        .chain(out.stderr.lines())
                        .find(|l| !l.trim().is_empty())
                        .map(|l| l.trim().to_owned());
                    TunnelProviderAvailability::Available { detail: version }
                }
                Err(reason) => TunnelProviderAvailability::Unavailable {
                    reason,
                    install_url: Some(
                        "https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/"
                            .to_owned(),
                    ),
                    fix_hint: Some("Install cloudflared or configure binaryPath.".to_owned()),
                },
            }
        })
    }

    fn ready_timeout(&self) -> Duration {
        self.config.ready_timeout
    }

    fn open(
        &self,
        target: TunnelExposureTarget,
        events: mpsc::UnboundedSender<TunnelUpdate>,
    ) -> BoxFuture<'_, Result<TunnelSession, TunnelError>> {
        let binary = self.binary().to_owned();
        let extra_env = self.config.extra_env.clone();
        let force_kill_delay = self.config.force_kill_delay;
        let ledger = Arc::clone(&self.ledger);
        Box::pin(async move {
            let target_url = format_http_target_url(&target.host, target.port);
            // Quick tunnel ONLY — no named-tunnel options.
            let args = vec![
                "tunnel".to_owned(),
                "--no-autoupdate".to_owned(),
                "--url".to_owned(),
                target_url,
            ];
            let child = spawn_managed_child(&ledger, &binary, &args, &extra_env)?;
            Ok(supervise_tunnel_child(
                child,
                TunnelChildSpec {
                    ledger,
                    provider_id: CLOUDFLARED_PROVIDER_ID,
                    binary,
                    args,
                    events,
                    force_kill_delay,
                    on_exit: None,
                },
                move |line, announced_ready| {
                    if !*announced_ready && let Some(url) = extract_trycloudflare_url(line) {
                        *announced_ready = true;
                        return Some(TunnelUpdate::Ready {
                            url,
                            stability: TunnelStability::Ephemeral,
                            detail: None,
                        });
                    }
                    None
                },
            ))
        })
    }
}

/// Process-wide mutex-guarded port reservation pool for Tailscale Funnel.
#[derive(Default)]
pub struct TailscalePortPool {
    /// Serializes `tailscale funnel status --json` -> select -> spawn -> reserve.
    probe_lock: AsyncMutex<()>,
    /// Synchronously released on child exit so `close_exposure` guarantees the port is free.
    reserved: Mutex<BTreeSet<u16>>,
}

impl TailscalePortPool {
    /// Creates an isolated port pool (useful for parallel tests).
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the process-wide shared pool used by production [`TailscaleFunnelProvider`].
    pub fn global() -> Arc<Self> {
        static GLOBAL: OnceLock<Arc<TailscalePortPool>> = OnceLock::new();
        Arc::clone(GLOBAL.get_or_init(|| Arc::new(Self::new())))
    }
}

/// Configuration for [`TailscaleFunnelProvider`].
#[derive(Debug, Clone)]
pub struct TailscaleFunnelConfig {
    /// Executable name or absolute path (default `"tailscale"`).
    pub binary_path: String,
    /// Timeout for `tailscale status --json` and `tailscale funnel status --json` (default `5s`).
    pub probe_timeout: Duration,
    /// Timeout waiting for `available on the internet` (default `30s`).
    pub ready_timeout: Duration,
    /// Delay between `SIGTERM` and `SIGKILL` (default `2s`).
    pub force_kill_delay: Duration,
    /// Candidate public ports (default `[443, 8443, 10000]`).
    pub ports: Vec<u16>,
    /// Extra environment variables (used by tests for fake executables).
    pub extra_env: Vec<(String, String)>,
}

impl Default for TailscaleFunnelConfig {
    fn default() -> Self {
        Self {
            binary_path: "tailscale".to_owned(),
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            ready_timeout: DEFAULT_READY_TIMEOUT,
            force_kill_delay: FORCE_KILL_DELAY,
            ports: TAILSCALE_FUNNEL_PORTS.to_vec(),
            extra_env: Vec::new(),
        }
    }
}

/// Built-in foreground-only Tailscale Funnel provider.
///
/// Strictly forbids `--bg` so a daemon crash cannot leave a public funnel dangling.
pub struct TailscaleFunnelProvider {
    config: TailscaleFunnelConfig,
    ledger: Arc<ManagedProcessLedger>,
    port_pool: Arc<TailscalePortPool>,
}

impl TailscaleFunnelProvider {
    /// Creates a new Tailscale Funnel provider with an isolated port pool.
    pub fn new(config: TailscaleFunnelConfig, ledger: Arc<ManagedProcessLedger>) -> Self {
        Self {
            config,
            ledger,
            port_pool: Arc::new(TailscalePortPool::new()),
        }
    }

    /// Creates a provider using the process-wide shared port pool.
    pub fn with_port_pool(
        config: TailscaleFunnelConfig,
        ledger: Arc<ManagedProcessLedger>,
        port_pool: Arc<TailscalePortPool>,
    ) -> Self {
        Self {
            config,
            ledger,
            port_pool,
        }
    }

    /// Creates a default provider wired to the process-wide shared port pool.
    pub fn default_with_ledger(ledger: Arc<ManagedProcessLedger>) -> Self {
        Self::with_port_pool(
            TailscaleFunnelConfig::default(),
            ledger,
            TailscalePortPool::global(),
        )
    }

    fn binary(&self) -> &str {
        let trimmed = self.config.binary_path.trim();
        if trimmed.is_empty() {
            "tailscale"
        } else {
            trimmed
        }
    }
}

impl TunnelProvider for TailscaleFunnelProvider {
    fn id(&self) -> &str {
        TAILSCALE_PROVIDER_ID
    }

    fn static_info(&self) -> TunnelProviderInfo {
        TunnelProviderInfo {
            id: TAILSCALE_PROVIDER_ID.to_owned(),
            plugin_id: TAILSCALE_PLUGIN_ID.to_owned(),
            label: TAILSCALE_LABEL.to_owned(),
            description: Some(
                "Stable foreground HTTPS tunnel via Tailscale Funnel (never uses --bg).".to_owned(),
            ),
            docs_url: Some("https://tailscale.com/kb/1223/funnel".to_owned()),
            availability: TunnelProviderAvailability::Unavailable {
                reason: "Not checked".to_owned(),
                install_url: None,
                fix_hint: None,
            },
        }
    }

    fn availability(&self) -> BoxFuture<'_, TunnelProviderAvailability> {
        let binary = self.binary().to_owned();
        let timeout = self.config.probe_timeout;
        let extra_env = self.config.extra_env.clone();
        let ledger = Arc::clone(&self.ledger);
        Box::pin(async move {
            match query_tailscale_status(&ledger, &binary, &extra_env, timeout).await {
                Ok(status) => TunnelProviderAvailability::Available {
                    detail: Some(status.dns_name),
                },
                Err(reason) => TunnelProviderAvailability::Unavailable {
                    reason,
                    install_url: Some("https://tailscale.com/download".to_owned()),
                    fix_hint: Some(
                        "Ensure Tailscale is installed, running, and has Funnel capability enabled."
                            .to_owned(),
                    ),
                },
            }
        })
    }

    fn ready_timeout(&self) -> Duration {
        self.config.ready_timeout
    }

    fn open(
        &self,
        target: TunnelExposureTarget,
        events: mpsc::UnboundedSender<TunnelUpdate>,
    ) -> BoxFuture<'_, Result<TunnelSession, TunnelError>> {
        let binary = self.binary().to_owned();
        let timeout = self.config.probe_timeout;
        let extra_env = self.config.extra_env.clone();
        let force_kill_delay = self.config.force_kill_delay;
        let ports = self.config.ports.clone();
        let ledger = Arc::clone(&self.ledger);
        let port_pool = Arc::clone(&self.port_pool);

        Box::pin(async move {
            let status = query_tailscale_status(&ledger, &binary, &extra_env, timeout)
                .await
                .map_err(TunnelError::ProviderUnavailable)?;

            // Hold the probe mutex across status inspection, selection, spawn, and reservation
            // so concurrent opens cannot pick the same public port.
            let _probe_guard = port_pool.probe_lock.lock().await;
            let funnel_out = run_probe(
                &ledger,
                &binary,
                &[
                    "funnel".to_owned(),
                    "status".to_owned(),
                    "--json".to_owned(),
                ],
                &extra_env,
                timeout,
            )
            .await
            .map_err(|err| {
                TunnelError::StatusFailed(format!(
                    "Failed to query tailscale funnel status --json: {err}"
                ))
            })?;

            let occupied = parse_occupied_tailscale_ports(&funnel_out.stdout).map_err(|err| {
                TunnelError::StatusFailed(format!(
                    "Invalid tailscale funnel status --json output: {err}"
                ))
            })?;

            let public_port = {
                let reserved = port_pool.reserved.lock().unwrap_or_else(|e| e.into_inner());
                select_free_tailscale_port(&ports, &occupied, &reserved)
            };
            let Some(public_port) = public_port else {
                return Err(TunnelError::PortExhausted(format!(
                    "All Tailscale Funnel ports ({ports:?}) are currently occupied."
                )));
            };

            let target_url = format_http_target_url(&target.host, target.port);
            // FOREGROUND ONLY — strictly NEVER pass `--bg`.
            let args = vec![
                "funnel".to_owned(),
                format!("--https={public_port}"),
                target_url,
            ];
            let child = spawn_managed_child(&ledger, &binary, &args, &extra_env)?;

            port_pool
                .reserved
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(public_port);
            drop(_probe_guard);

            let public_url = format_tailscale_public_url(&status.dns_name, public_port);
            let release_pool = Arc::clone(&port_pool);
            let on_exit: Box<dyn FnOnce() + Send> = Box::new(move || {
                // Release synchronously before task_done notifies close_exposure waiters.
                release_pool
                    .reserved
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&public_port);
            });

            Ok(supervise_tunnel_child(
                child,
                TunnelChildSpec {
                    ledger,
                    provider_id: TAILSCALE_PROVIDER_ID,
                    binary,
                    args,
                    events,
                    force_kill_delay,
                    on_exit: Some(on_exit),
                },
                move |line, announced_ready| {
                    if !*announced_ready
                        && line
                            .to_ascii_lowercase()
                            .contains("available on the internet")
                    {
                        *announced_ready = true;
                        return Some(TunnelUpdate::Ready {
                            url: public_url.clone(),
                            stability: TunnelStability::Stable,
                            detail: Some(format!("port {public_port}")),
                        });
                    }
                    None
                },
            ))
        })
    }
}

struct ActiveExposure {
    session: TunnelSession,
    monitor: JoinHandle<()>,
}

struct TunnelManagerState {
    exposures: HashMap<String, TunnelExposure>,
    active: HashMap<String, ActiveExposure>,
}

/// Manages registered [`TunnelProvider`]s, active exposures, deduplicated state transitions,
/// broadcast subscribers, and graceful shutdown cleanup.
pub struct TunnelManager {
    providers: Mutex<Vec<Arc<dyn TunnelProvider>>>,
    state: Mutex<TunnelManagerState>,
    events_tx: broadcast::Sender<TunnelExposure>,
}

impl TunnelManager {
    /// Creates an empty manager with no registered providers.
    pub fn new(_ledger: Arc<ManagedProcessLedger>) -> Self {
        let (events_tx, _) = broadcast::channel(EXPOSURE_CHANNEL_CAPACITY);
        Self {
            providers: Mutex::new(Vec::new()),
            state: Mutex::new(TunnelManagerState {
                exposures: HashMap::new(),
                active: HashMap::new(),
            }),
            events_tx,
        }
    }

    /// Creates a manager pre-registered with the built-in `cloudflared` and `tailscale-funnel` providers.
    pub fn with_builtin_providers(ledger: Arc<ManagedProcessLedger>) -> Self {
        Self::with_providers(
            Arc::clone(&ledger),
            vec![
                Arc::new(CloudflaredTunnelProvider::default_with_ledger(Arc::clone(
                    &ledger,
                ))),
                Arc::new(TailscaleFunnelProvider::default_with_ledger(ledger)),
            ],
        )
    }

    /// Creates a manager pre-registered with an explicit provider list.
    pub fn with_providers(
        ledger: Arc<ManagedProcessLedger>,
        providers: Vec<Arc<dyn TunnelProvider>>,
    ) -> Self {
        let mgr = Self::new(ledger);
        for provider in providers {
            mgr.register_provider(provider);
        }
        mgr
    }

    /// Registers or replaces a tunnel provider by ID.
    pub fn register_provider(&self, provider: Arc<dyn TunnelProvider>) {
        let mut guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|p| p.id() != provider.id());
        guard.push(provider);
    }

    /// Unregisters a tunnel provider by ID and immediately closes any active exposures owned by it.
    ///
    /// Returns the IDs of exposures that were closed.
    pub async fn unregister_provider(&self, provider_id: &str) -> Vec<String> {
        {
            let mut guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|p| p.id() != provider_id);
        }
        let target_ids: Vec<String> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .exposures
                .values()
                .filter(|exp| {
                    exp.provider_id == provider_id
                        && matches!(
                            exp.state,
                            TunnelExposureState::Connecting
                                | TunnelExposureState::Ready
                                | TunnelExposureState::Reconnecting
                        )
                })
                .map(|exp| exp.id.clone())
                .collect()
        };
        let mut closed = Vec::with_capacity(target_ids.len());
        for id in target_ids {
            if self.close_exposure(&id).await.unwrap_or(false) {
                closed.push(id);
            }
        }
        closed
    }

    /// Lists all registered tunnel providers with live availability checks.
    pub async fn list_providers(&self) -> Vec<TunnelProviderInfo> {
        let providers: Vec<Arc<dyn TunnelProvider>> = self
            .providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut infos = Vec::with_capacity(providers.len());
        for provider in providers {
            infos.push(provider.info().await);
        }
        infos
    }

    /// Returns a snapshot of all known exposures (active, errored, and recently closed).
    pub fn list_exposures(&self) -> Vec<TunnelExposure> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<TunnelExposure> = guard.exposures.values().cloned().collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    /// Returns a single exposure snapshot by ID.
    pub fn get_exposure(&self, id: &str) -> Option<TunnelExposure> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.exposures.get(id).cloned()
    }

    /// Subscribes to deduplicated [`TunnelExposure`] state change events.
    pub fn subscribe_exposures(&self) -> broadcast::Receiver<TunnelExposure> {
        self.events_tx.subscribe()
    }

    /// Opens an exposure through `provider_id` forwarding `target` and waits until `ready`.
    ///
    /// On failure or timeout, the exposure remains recorded in `error` state (never `closed`)
    /// so callers and UIs can surface the readable reason and retry with the same `provider_id`.
    pub async fn open_exposure(
        self: &Arc<Self>,
        id: Option<String>,
        provider_id: &str,
        target: TunnelExposureTarget,
    ) -> Result<TunnelExposure, TunnelError> {
        target
            .validate()
            .map_err(|err| TunnelError::InvalidTarget(err.to_string()))?;

        let provider = self
            .providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|p| p.id() == provider_id)
            .cloned()
            .ok_or_else(|| TunnelError::UnknownProvider(provider_id.to_owned()))?;

        let exposure_id = id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let now = now_iso();
        let initial = TunnelExposure {
            id: exposure_id.clone(),
            provider_id: provider_id.to_owned(),
            target: target.clone(),
            state: TunnelExposureState::Connecting,
            url: None,
            stability: None,
            detail: None,
            error: None,
            created_at: now.clone(),
            updated_at: now,
        };

        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.exposures.get(&exposure_id)
                && matches!(
                    existing.state,
                    TunnelExposureState::Connecting
                        | TunnelExposureState::Ready
                        | TunnelExposureState::Reconnecting
                )
            {
                return Err(TunnelError::ExposureAlreadyOpen(exposure_id));
            }
            guard.exposures.insert(exposure_id.clone(), initial.clone());
        }
        self.broadcast_exposure(initial);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let session = match provider.open(target, tx).await {
            Ok(s) => s,
            Err(err) => {
                self.record_error(&exposure_id, err.to_string());
                return Err(err);
            }
        };

        let ready_timeout = provider.ready_timeout();
        let deadline = tokio::time::Instant::now() + ready_timeout;
        let ready_update = loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(TunnelUpdate::Connecting { stability, detail })) => {
                    self.update_exposure(&exposure_id, |exp| {
                        exp.state = TunnelExposureState::Connecting;
                        if stability.is_some() {
                            exp.stability = stability;
                        }
                        exp.detail = detail;
                    });
                }
                Ok(Some(TunnelUpdate::Ready {
                    url,
                    stability,
                    detail,
                })) => break (url, stability, detail),
                Ok(Some(TunnelUpdate::Reconnecting { detail })) => {
                    self.update_exposure(&exposure_id, |exp| {
                        exp.state = TunnelExposureState::Reconnecting;
                        exp.detail = detail;
                    });
                }
                Ok(Some(TunnelUpdate::Error { message }))
                | Ok(Some(TunnelUpdate::Exited { message })) => {
                    session.close().await;
                    self.record_error(&exposure_id, message.clone());
                    return Err(TunnelError::OpenFailed(message));
                }
                Ok(None) => {
                    let msg = "Tunnel process exited before reporting a public URL.".to_owned();
                    session.close().await;
                    self.record_error(&exposure_id, msg.clone());
                    return Err(TunnelError::OpenFailed(msg));
                }
                Err(_) => {
                    let msg = format!(
                        "Timed out after {}ms waiting for tunnel to become ready.",
                        ready_timeout.as_millis()
                    );
                    session.close().await;
                    self.record_error(&exposure_id, msg.clone());
                    return Err(TunnelError::Timeout(msg));
                }
            }
        };

        let (url, stability, detail) = ready_update;
        // Keep monitoring unexpected exits / reconnects after readiness.
        let mgr = Arc::clone(self);
        let mon_id = exposure_id.clone();
        let monitor = tokio::spawn(async move {
            while let Some(update) = rx.recv().await {
                match update {
                    TunnelUpdate::Connecting { stability, detail } => {
                        mgr.update_if_not_closed(&mon_id, |exp| {
                            exp.state = TunnelExposureState::Connecting;
                            if stability.is_some() {
                                exp.stability = stability;
                            }
                            exp.detail = detail;
                        });
                    }
                    TunnelUpdate::Ready {
                        url,
                        stability,
                        detail,
                    } => {
                        mgr.update_if_not_closed(&mon_id, |exp| {
                            exp.state = TunnelExposureState::Ready;
                            exp.url = Some(url);
                            exp.stability = Some(stability);
                            exp.detail = detail;
                            exp.error = None;
                        });
                    }
                    TunnelUpdate::Reconnecting { detail } => {
                        mgr.update_if_not_closed(&mon_id, |exp| {
                            exp.state = TunnelExposureState::Reconnecting;
                            exp.detail = detail;
                        });
                    }
                    TunnelUpdate::Error { message } | TunnelUpdate::Exited { message } => {
                        mgr.update_if_not_closed(&mon_id, |exp| {
                            exp.state = TunnelExposureState::Error;
                            exp.url = None;
                            exp.error = Some(message);
                        });
                        // Drop active entry once the process has terminated unexpectedly.
                        let mut guard = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.active.remove(&mon_id);
                        break;
                    }
                }
            }
        });

        let ready_snap = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match guard.exposures.get_mut(&exposure_id) {
                Some(exp) if exp.state != TunnelExposureState::Closed => {
                    exp.state = TunnelExposureState::Ready;
                    exp.url = Some(url);
                    exp.stability = Some(stability);
                    exp.detail = detail;
                    exp.error = None;
                    exp.updated_at = now_iso();
                    let snap = exp.clone();
                    guard
                        .active
                        .insert(exposure_id, ActiveExposure { session, monitor });
                    Ok(snap)
                }
                _ => Err((session, monitor)),
            }
        };

        let ready_snap = match ready_snap {
            Ok(snap) => snap,
            Err((session, monitor)) => {
                monitor.abort();
                session.close().await;
                return Err(TunnelError::OpenFailed(
                    "Exposure was closed while opening.".to_owned(),
                ));
            }
        };

        self.broadcast_exposure(ready_snap.clone());
        Ok(ready_snap)
    }

    /// Explicitly closes an exposure, terminating its managed subprocess.
    ///
    /// Returns `Ok(true)` if an active or errored exposure transitioned to `closed`,
    /// or `Ok(false)` if unknown or already `closed`.
    pub async fn close_exposure(&self, id: &str) -> Result<bool, TunnelError> {
        let (active, changed_snap) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let active = guard.active.remove(id);
            let Some(exp) = guard.exposures.get_mut(id) else {
                return Ok(false);
            };
            if exp.state == TunnelExposureState::Closed && active.is_none() {
                return Ok(false);
            }
            exp.state = TunnelExposureState::Closed;
            exp.url = None;
            exp.error = None;
            exp.detail = None;
            exp.updated_at = now_iso();
            (active, exp.clone())
        };

        if let Some(active) = active {
            active.monitor.abort();
            active.session.close().await;
        }
        self.broadcast_exposure(changed_snap);
        Ok(true)
    }

    /// Gracefully shuts down all active tunnel exposures and terminates their child processes.
    pub async fn shutdown(&self) {
        let active_list: Vec<(String, ActiveExposure, TunnelExposure)> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let drained: Vec<(String, ActiveExposure)> = guard.active.drain().collect();
            let mut items = Vec::with_capacity(drained.len());
            for (id, active) in drained {
                if let Some(exp) = guard.exposures.get_mut(&id) {
                    exp.state = TunnelExposureState::Closed;
                    exp.url = None;
                    exp.error = None;
                    exp.detail = None;
                    exp.updated_at = now_iso();
                    items.push((id, active, exp.clone()));
                } else {
                    active.monitor.abort();
                    items.push((
                        id.clone(),
                        active,
                        TunnelExposure {
                            id,
                            provider_id: String::new(),
                            target: TunnelExposureTarget {
                                host: String::new(),
                                port: 0,
                                label: None,
                                slug: None,
                            },
                            state: TunnelExposureState::Closed,
                            url: None,
                            stability: None,
                            detail: None,
                            error: None,
                            created_at: now_iso(),
                            updated_at: now_iso(),
                        },
                    ));
                }
            }
            items
        };

        for (_, active, snap) in active_list {
            active.monitor.abort();
            active.session.close().await;
            if !snap.provider_id.is_empty() {
                self.broadcast_exposure(snap);
            }
        }
    }

    fn record_error(&self, id: &str, message: String) {
        self.update_if_not_closed(id, |exp| {
            exp.state = TunnelExposureState::Error;
            exp.url = None;
            exp.error = Some(message);
        });
    }

    fn update_exposure<F>(&self, id: &str, mutate: F) -> Option<TunnelExposure>
    where
        F: FnOnce(&mut TunnelExposure),
    {
        let next = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let exp = guard.exposures.get_mut(id)?;
            let before = dedup_key(exp);
            mutate(exp);
            if dedup_key(exp) == before {
                return Some(exp.clone());
            }
            exp.updated_at = now_iso();
            exp.clone()
        };
        self.broadcast_exposure(next.clone());
        Some(next)
    }

    fn update_if_not_closed<F>(&self, id: &str, mutate: F)
    where
        F: FnOnce(&mut TunnelExposure),
    {
        let next = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(exp) = guard.exposures.get_mut(id) else {
                return;
            };
            if exp.state == TunnelExposureState::Closed {
                return;
            }
            let before = dedup_key(exp);
            mutate(exp);
            if dedup_key(exp) == before {
                return;
            }
            exp.updated_at = now_iso();
            exp.clone()
        };
        self.broadcast_exposure(next);
    }

    fn broadcast_exposure(&self, exposure: TunnelExposure) {
        let _ = self.events_tx.send(exposure);
    }
}

fn dedup_key(
    exp: &TunnelExposure,
) -> (
    TunnelExposureState,
    Option<String>,
    Option<TunnelStability>,
    Option<String>,
    Option<String>,
) {
    (
        exp.state,
        exp.url.clone(),
        exp.stability,
        exp.detail.clone(),
        exp.error.clone(),
    )
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Formats `http://<host>:<port>`, bracketing bare IPv6 addresses.
pub fn format_http_target_url(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
        format!("http://[{trimmed}]:{port}")
    } else {
        format!("http://{trimmed}:{port}")
    }
}

/// Formats the public HTTPS URL for a Tailscale Funnel exposure.
pub fn format_tailscale_public_url(dns_name: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{dns_name}")
    } else {
        format!("https://{dns_name}:{port}")
    }
}

/// Zero-panic extractor for `https://<subdomain>.trycloudflare.com`, case-insensitive,
/// strictly excluding `api.trycloudflare.com` error echoes.
pub fn extract_trycloudflare_url(line: &str) -> Option<String> {
    const SCHEME: &str = "https://";
    const SUFFIX: &str = ".trycloudflare.com";

    let lower = line.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(rel_idx) = lower[search_from..].find(SCHEME) {
        let start = search_from + rel_idx;
        let host_start = start + SCHEME.len();
        let rest = &lower[host_start..];
        let label_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        if label_len > 0 && rest[label_len..].starts_with(SUFFIX) {
            let subdomain = &rest[..label_len];
            let end = host_start + label_len + SUFFIX.len();
            // Ensure suffix terminates at a host boundary (not `.trycloudflare.com.evil`).
            let next_char = lower[end..].bytes().next();
            let boundary_ok = match next_char {
                None => true,
                Some(b) => !(b.is_ascii_alphanumeric() || b == b'-' || b == b'.'),
            };
            if boundary_ok && subdomain != "api" {
                return Some(line[start..end].to_owned());
            }
        }
        search_from = host_start;
    }
    None
}

/// Parsed subset of `tailscale status --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleStatusInfo {
    /// Device MagicDNS name with trailing `.` stripped.
    pub dns_name: String,
}

/// Validates `tailscale status --json` output: `BackendState == "Running"`, non-empty DNSName,
/// and Funnel capability present in `Self.Capabilities` or `Self.CapMap`.
pub fn parse_tailscale_status(raw: &str) -> Result<TailscaleStatusInfo, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid tailscale status JSON: {err}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "tailscale status JSON must be an object".to_owned())?;
    let backend_state = obj
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if backend_state != "Running" {
        return Err(format!(
            "Tailscale backend is not running (state: {backend_state})"
        ));
    }
    let self_obj = obj
        .get("Self")
        .and_then(Value::as_object)
        .ok_or_else(|| "tailscale status missing Self object".to_owned())?;
    let dns_name = self_obj
        .get("DNSName")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_end_matches('.'))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "tailscale status missing Self.DNSName".to_owned())?
        .to_owned();

    let has_cap_list = self_obj
        .get("Capabilities")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|s| s.to_ascii_lowercase().contains("funnel"))
        });

    let has_cap_map = self_obj
        .get("CapMap")
        .and_then(Value::as_object)
        .is_some_and(|map| {
            map.iter()
                .any(|(k, v)| k.to_ascii_lowercase().contains("funnel") && is_json_truthy(v))
        });

    if !has_cap_list && !has_cap_map {
        return Err("Tailscale Funnel capability is not enabled for this node".to_owned());
    }

    Ok(TailscaleStatusInfo { dns_name })
}

/// Parses occupied public ports from `tailscale funnel status --json`.
///
/// Inspects `TCP` keys, `Web` keys, and truthy `AllowFunnel` keys matching `^\d+$` or `:(\d+)$`.
/// Fails closed if `raw` is not valid JSON object.
pub fn parse_occupied_tailscale_ports(raw: &str) -> Result<BTreeSet<u16>, String> {
    let val: Value = serde_json::from_str(raw).map_err(|err| format!("malformed JSON: {err}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "expected JSON object".to_owned())?;

    let mut occupied = BTreeSet::new();
    for section in ["TCP", "Web"] {
        if let Some(map) = obj.get(section).and_then(Value::as_object) {
            for key in map.keys() {
                if let Some(port) = extract_port_from_key(key) {
                    occupied.insert(port);
                }
            }
        }
    }
    if let Some(map) = obj.get("AllowFunnel").and_then(Value::as_object) {
        for (key, value) in map {
            if is_json_truthy(value)
                && let Some(port) = extract_port_from_key(key)
            {
                occupied.insert(port);
            }
        }
    }
    Ok(occupied)
}

/// Picks the first port in `pool` that is neither externally occupied nor locally reserved.
pub fn select_free_tailscale_port(
    pool: &[u16],
    occupied: &BTreeSet<u16>,
    reserved: &BTreeSet<u16>,
) -> Option<u16> {
    pool.iter()
        .copied()
        .find(|p| !occupied.contains(p) && !reserved.contains(p))
}

fn is_json_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn extract_port_from_key(key: &str) -> Option<u16> {
    let candidate = if let Some((_, suffix)) = key.rsplit_once(':') {
        suffix
    } else {
        key
    };
    if candidate.is_empty() || !candidate.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    candidate.parse::<u16>().ok().filter(|p| *p > 0)
}

struct ProbeOutput {
    stdout: String,
    stderr: String,
}

async fn run_probe(
    ledger: &ManagedProcessLedger,
    binary: &str,
    args: &[String],
    extra_env: &[(String, String)],
    timeout: Duration,
) -> Result<ProbeOutput, String> {
    let mut std_cmd = ledger.build_command(binary, args);
    for (k, v) in extra_env {
        std_cmd.env(k, v);
    }
    let mut cmd = TokioCommand::from(std_cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to execute {binary}: {err}"))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let wait_fut = async move {
        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut s) = stdout_pipe.take() {
                let _ = s.read_to_end(&mut buf).await;
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut s) = stderr_pipe.take() {
                let _ = s.read_to_end(&mut buf).await;
            }
            buf
        });
        let status = child.wait().await;
        let stdout = stdout_task.await.unwrap_or_default();
        let stderr = stderr_task.await.unwrap_or_default();
        (status, stdout, stderr)
    };

    let (status_res, stdout, stderr) = tokio::time::timeout(timeout, wait_fut)
        .await
        .map_err(|_| format!("{binary} probe timed out after {}ms", timeout.as_millis()))?;
    let status = status_res.map_err(|err| format!("wait failed for {binary}: {err}"))?;
    let stdout_str = String::from_utf8_lossy(&stdout).into_owned();
    let stderr_str = String::from_utf8_lossy(&stderr).into_owned();
    if !status.success() {
        let detail = stderr_str
            .lines()
            .chain(stdout_str.lines())
            .find(|l| !l.trim().is_empty())
            .unwrap_or("non-zero exit status");
        return Err(format!("{binary} exited with {status}: {}", detail.trim()));
    }
    Ok(ProbeOutput {
        stdout: stdout_str,
        stderr: stderr_str,
    })
}

async fn query_tailscale_status(
    ledger: &ManagedProcessLedger,
    binary: &str,
    extra_env: &[(String, String)],
    timeout: Duration,
) -> Result<TailscaleStatusInfo, String> {
    let out = run_probe(
        ledger,
        binary,
        &["status".to_owned(), "--json".to_owned()],
        extra_env,
        timeout,
    )
    .await?;
    parse_tailscale_status(&out.stdout)
}

fn spawn_managed_child(
    ledger: &ManagedProcessLedger,
    binary: &str,
    args: &[String],
    extra_env: &[(String, String)],
) -> Result<Child, TunnelError> {
    let mut std_cmd = ledger.build_command(binary, args);
    for (k, v) in extra_env {
        std_cmd.env(k, v);
    }
    let mut cmd = TokioCommand::from(std_cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    cmd.spawn()
        .map_err(|err| TunnelError::SpawnFailed(format!("{binary}: {err}")))
}

struct TunnelChildSpec {
    ledger: Arc<ManagedProcessLedger>,
    provider_id: &'static str,
    binary: String,
    args: Vec<String>,
    events: mpsc::UnboundedSender<TunnelUpdate>,
    force_kill_delay: Duration,
    on_exit: Option<Box<dyn FnOnce() + Send>>,
}

fn supervise_tunnel_child<F>(
    mut child: Child,
    spec: TunnelChildSpec,
    mut on_line: F,
) -> TunnelSession
where
    F: FnMut(&str, &mut bool) -> Option<TunnelUpdate> + Send + 'static,
{
    let TunnelChildSpec {
        ledger,
        provider_id,
        binary,
        args,
        events,
        force_kill_delay,
        on_exit,
    } = spec;
    let close_token = CancellationToken::new();
    let done = Arc::new(Notify::new());
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // Register in ManagedProcessLedger off the async executor thread so Windows CIM command-line
    // inspection never blocks stdout/stderr reading or tokio worker threads.
    let reg_task = child.id().map(|pid| {
        let reg_ledger = Arc::clone(&ledger);
        tokio::task::spawn_blocking(move || {
            reg_ledger
                .register_helper(provider_id, "tunnel", pid, &binary, &args)
                .ok()
                .map(|r| r.id)
        })
    });

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<(bool, String)>();

    if let Some(s) = stdout {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send((false, line)).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(s) = stderr {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(s).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send((true, line)).is_err() {
                    break;
                }
            }
        });
    }
    drop(line_tx);

    let task_close = close_token.clone();
    let task_done = Arc::clone(&done);
    let task_finished = Arc::clone(&finished);
    tokio::spawn(async move {
        let mut announced_ready = false;
        let mut recent_stderr: Vec<String> = Vec::new();
        let mut lines_open = true;

        loop {
            tokio::select! {
                biased;
                _ = task_close.cancelled() => {
                    terminate_child(&mut child, force_kill_delay).await;
                    break;
                }
                maybe_line = line_rx.recv(), if lines_open => {
                    match maybe_line {
                        Some((is_stderr, line)) => {
                            if is_stderr {
                                if recent_stderr.len() >= MAX_RECENT_STDERR_LINES {
                                    recent_stderr.remove(0);
                                }
                                recent_stderr.push(line.clone());
                            }
                            if let Some(update) = on_line(&line, &mut announced_ready) {
                                let _ = events.send(update);
                            }
                        }
                        None => {
                            lines_open = false;
                        }
                    }
                }
                status_res = child.wait() => {
                    // Drain any already-emitted stdout/stderr lines (bounded) so fast crashes
                    // still report their ready URL or last stderr diagnostic cleanly.
                    if lines_open {
                        let drain_deadline = tokio::time::Instant::now() + Duration::from_millis(100);
                        while let Ok(Some((is_stderr, line))) =
                            tokio::time::timeout_at(drain_deadline, line_rx.recv()).await
                        {
                            if is_stderr {
                                if recent_stderr.len() >= MAX_RECENT_STDERR_LINES {
                                    recent_stderr.remove(0);
                                }
                                recent_stderr.push(line.clone());
                            }
                            if let Some(update) = on_line(&line, &mut announced_ready) {
                                let _ = events.send(update);
                            }
                        }
                    }
                    let message = match status_res {
                        Ok(status) => {
                            let tail = recent_stderr
                                .iter()
                                .rev()
                                .find(|l| !l.trim().is_empty())
                                .map(|l| format!(": {}", l.trim()))
                                .unwrap_or_default();
                            format!("Tunnel process exited unexpectedly ({status}){tail}")
                        }
                        Err(err) => format!("Tunnel process wait failed: {err}"),
                    };
                    let _ = events.send(TunnelUpdate::Exited { message });
                    break;
                }
            }
        }

        if let Some(reg) = reg_task
            && let Ok(Some(id)) = reg.await
        {
            let _ = ledger.remove(&id);
        }
        if let Some(cb) = on_exit {
            cb();
        }
        task_finished.store(true, std::sync::atomic::Ordering::Release);
        task_done.notify_waiters();
    });

    TunnelSession::from_parts(close_token, done, finished)
}

async fn terminate_child(child: &mut Child, force_kill_delay: Duration) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            // SAFETY: Sends SIGTERM to our own managed child PID.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
            if tokio::time::timeout(force_kill_delay, child.wait())
                .await
                .is_ok()
            {
                return;
            }
        }
        let _ = child.kill().await;
    }

    #[cfg(windows)]
    {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(force_kill_delay, child.wait()).await;
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = force_kill_delay;
        let _ = child.kill().await;
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn extract_trycloudflare_excludes_api_echo() {
        assert_eq!(
            extract_trycloudflare_url("ERR failed calling https://api.trycloudflare.com/tunnel"),
            None
        );
        assert_eq!(
            extract_trycloudflare_url("https://API.trycloudflare.com/x"),
            None
        );
        assert_eq!(
            extract_trycloudflare_url(
                "https://api.trycloudflare.com then https://my-app-42.trycloudflare.com/"
            )
            .as_deref(),
            Some("https://my-app-42.trycloudflare.com")
        );
        assert_eq!(
            extract_trycloudflare_url("|  https://Foo-Bar-99.TRYCLOUDFLARE.COM  |").as_deref(),
            Some("https://Foo-Bar-99.TRYCLOUDFLARE.COM")
        );
    }

    #[test]
    fn parse_tailscale_status_and_ports() {
        let ok_status = r#"{"BackendState":"Running","Self":{"DNSName":"box.ts.net.","CapMap":{"https://tailscale.com/cap/funnel":[{}]}}}"#;
        let parsed = parse_tailscale_status(ok_status).unwrap();
        assert_eq!(parsed.dns_name, "box.ts.net");

        let ports = parse_occupied_tailscale_ports(
            r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"box.ts.net:8443":{}},"AllowFunnel":{"box.ts.net:10000":false}}"#,
        )
        .unwrap();
        assert_eq!(ports, BTreeSet::from([443, 8443]));
        assert_eq!(
            select_free_tailscale_port(&[443, 8443, 10000], &ports, &BTreeSet::new()),
            Some(10000)
        );
        assert!(parse_occupied_tailscale_ports("{not json").is_err());
    }

    #[test]
    fn format_urls_bracket_ipv6_and_omit_443() {
        assert_eq!(format_http_target_url("::1", 8080), "http://[::1]:8080");
        assert_eq!(
            format_http_target_url("127.0.0.1", 8080),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            format_tailscale_public_url("box.ts.net", 443),
            "https://box.ts.net"
        );
        assert_eq!(
            format_tailscale_public_url("box.ts.net", 8443),
            "https://box.ts.net:8443"
        );
    }

    #[test]
    fn record_error_does_not_overwrite_closed_state() {
        let temp = tempfile::TempDir::new().unwrap();
        let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));
        let mgr = TunnelManager::new(ledger);
        {
            let mut guard = mgr.state.lock().unwrap();
            guard.exposures.insert(
                "exp-closed".to_owned(),
                TunnelExposure {
                    id: "exp-closed".to_owned(),
                    provider_id: CLOUDFLARED_PROVIDER_ID.to_owned(),
                    target: TunnelExposureTarget {
                        host: "127.0.0.1".to_owned(),
                        port: 8080,
                        label: None,
                        slug: None,
                    },
                    state: TunnelExposureState::Closed,
                    url: None,
                    stability: None,
                    detail: None,
                    error: None,
                    created_at: now_iso(),
                    updated_at: now_iso(),
                },
            );
        }
        mgr.record_error("exp-closed", "late timeout".to_owned());
        let snap = mgr.get_exposure("exp-closed").unwrap();
        assert_eq!(snap.state, TunnelExposureState::Closed);
        assert!(snap.error.is_none());
    }
}
