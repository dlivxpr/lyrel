//! Shared `tokio` + `axum` HTTP/WS listener enforcing the locked middleware order:
//! ① DNS-rebinding `Host` check
//! ② External `/mcp` and `COMPAT` `/mcp/agents` (ANY `Origin` -> `403`; else JSON `404`, never SPA)
//! ③ Internal `/_internal/mcp/agents` and `/api/terminal-activity` placeholder boundaries
//! ④ `/ws` WebSocket upgrade (Origin check + keepalive lease + HWM + FIFO `FrameTransport`)
//! ⑤ `/healthz`, Bearer auth / CORS, and static resource fallback (excluding reserved prefixes).

pub mod file_transfer_routes;
pub mod mcp_routes;
pub mod oauth_routes;
pub mod security_middleware;
pub mod static_spa_fallback;
pub mod ws_upgrade_routes;

use std::collections::HashSet;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::header::HOST;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::bootstrap::{startup_required_plugins_and_gate, wire_and_start_background_loops};
use crate::context::{ServerTimingConfig, SharedDaemonState};
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_server::{EXTERNAL_MCP_PATH, LEGACY_EXTERNAL_MCP_PATH, McpServerService};
use crate::network_tunnel::NETWORK_TUNNEL_WS_PATH;
use crate::plugins::PluginRuntimeService;
use crate::speech::SpeechService;
use crate::tunnels::TunnelManager;
use crate::workspace_scripts::WorkspaceScriptManager;

use file_transfer_routes::{
    file_download_handler, file_download_path_handler, file_upload_handler,
};
use mcp_routes::{
    external_mcp_handler, external_mcp_subpath_handler, internal_agent_mcp_handler,
    internal_boundary_handler, terminal_activity_handler, terminal_activity_method_guard,
};
use oauth_routes::oauth_http_handler;
use security_middleware::host_guard_middleware;
use static_spa_fallback::authenticated_static_or_spa_fallback_handler;
use ws_upgrade_routes::{network_tunnel_ws_upgrade_handler, ws_upgrade_handler};

pub use security_middleware::{is_hostname_allowed, is_origin_allowed_with_scheme};

/// Configuration for [`DaemonHttpServer`].
#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    /// Persisted daemon server ID reported by `/healthz` and `server_info`.
    pub server_id: String,
    /// Current worker OS PID reported by `/healthz`.
    pub worker_pid: u32,
    /// Extra allowed `Host` patterns in addition to loopback & IP literals (`.suffix` or exact).
    pub allowed_hosts: HashSet<String>,
    /// Extra allowed browser `Origin` headers for `/ws` and CORS.
    pub allowed_origins: HashSet<String>,
    /// Optional HTTP Bearer token enforced in step ⑤ (excluding `/healthz` and `/api/files/download`).
    pub bearer_token: Option<String>,
    /// Optional internal bearer token guarding step ③ (`/_internal/mcp/agents`, `/api/terminal-activity`).
    pub internal_token: Option<String>,
    /// WebSocket timing, lease, backpressure, and codec offload settings.
    pub ws_timing: ServerTimingConfig,
    /// Optional static web UI root served as SPA fallback in step ⑤.
    pub static_dir: Option<PathBuf>,
}

#[derive(Clone)]
pub(crate) struct AppContext {
    pub(crate) state: Arc<SharedDaemonState>,
    pub(crate) config: Arc<HttpServerConfig>,
    pub(crate) shutdown: CancellationToken,
}

/// Running shared HTTP/WS listener backed by `tokio` + `axum`.
pub struct DaemonHttpServer {
    local_addr: SocketAddr,
    shutdown: CancellationToken,
    daemon_shutdown: CancellationToken,
    mcp_server: Arc<McpServerService>,
    workspace_scripts: Arc<WorkspaceScriptManager>,
    tunnels: Arc<TunnelManager>,
    speech: Arc<SpeechService>,
    plugins: Arc<PluginRuntimeService>,
    managed_processes: Arc<ManagedProcessLedger>,
    listener_manager: Arc<crate::tailscale_listeners::DaemonListenerManager>,
    task: JoinHandle<()>,
}

impl DaemonHttpServer {
    /// Binds and spawns the shared HTTP/WS server on `addr`.
    pub async fn bind(
        addr: SocketAddr,
        state: Arc<SharedDaemonState>,
        config: HttpServerConfig,
    ) -> io::Result<Self> {
        startup_required_plugins_and_gate(&state).await?;
        let listener = TcpListener::bind(addr).await?;
        Self::from_listener(listener, state, config)
    }

    /// Starts the shared HTTP/WS server on an already-bound [`TcpListener`].
    ///
    /// Note: callers that bypass [`Self::bind`] are responsible for invoking
    /// `state.plugins.startup_plugins_and_release_gate(&state.schedules)` beforehand.
    /// If enabled `required: true` plugins are not yet running, this method emits a
    /// diagnostic warning to `daemon.log` and leaves `PluginsReadyGate` gated until
    /// startup completes.
    pub fn from_listener(
        listener: TcpListener,
        state: Arc<SharedDaemonState>,
        config: HttpServerConfig,
    ) -> io::Result<Self> {
        let local_addr = listener.local_addr()?;
        let shutdown = CancellationToken::new();
        wire_and_start_background_loops(&state, local_addr, &shutdown);

        let daemon_shutdown = state.daemon_shutdown.clone();
        let mcp_server = Arc::clone(&state.mcp_server);
        let tunnels = Arc::clone(&state.tunnels);
        let workspace_scripts = Arc::clone(&state.workspace_scripts);
        let speech = Arc::clone(&state.speech);
        let plugins = Arc::clone(&state.plugins);
        let managed_processes = Arc::clone(&state.managed_processes);
        let state_for_listeners = Arc::clone(&state);
        let listener_manager = Arc::clone(&state.listener_manager);
        let ctx = AppContext {
            state,
            config: Arc::new(config),
            shutdown: shutdown.clone(),
        };

        let app = build_router(ctx);
        let extra_app = app.clone();
        tokio::spawn(async move {
            state_for_listeners
                .listener_manager
                .attach_server(local_addr, extra_app)
                .await;
        });
        let serve_shutdown = shutdown.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    serve_shutdown.cancelled().await;
                })
                .await;
        });

        Ok(Self {
            local_addr,
            shutdown,
            daemon_shutdown,
            mcp_server,
            workspace_scripts,
            tunnels,
            speech,
            plugins,
            managed_processes,
            listener_manager,
            task,
        })
    }

    /// Returns the actual bound socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Triggers graceful shutdown and waits for the HTTP server task to finish.
    pub async fn shutdown(self) {
        self.managed_processes.begin_shutdown();
        self.daemon_shutdown.cancel();
        self.shutdown.cancel();
        self.listener_manager.stop_all();
        let ledger = Arc::clone(&self.managed_processes);
        let _ = tokio::task::spawn_blocking(move || ledger.shutdown_helpers()).await;
        self.plugins.shutdown_all().await;
        self.mcp_server.shutdown().await;
        self.workspace_scripts.shutdown().await;
        self.tunnels.shutdown().await;
        self.speech.shutdown().await;
        let _ = self.task.await;
    }
}

fn build_router(ctx: AppContext) -> Router {
    Router::new()
        // ② External /mcp and COMPAT(legacyExternalMcpPath) /mcp/agents (expiry 2027-06-14)
        // mounted after DNS-rebinding Host guard and BEFORE global CORS / SPA / daemon Bearer auth.
        .route(EXTERNAL_MCP_PATH, any(external_mcp_handler))
        .route("/mcp/{*rest}", any(external_mcp_subpath_handler))
        .route(LEGACY_EXTERNAL_MCP_PATH, any(external_mcp_handler))
        .route("/mcp/agents/{*rest}", any(external_mcp_subpath_handler))
        // OAuth 2.1 + PKCE discovery and authorization hook routes (JSON 404 until wired).
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth_http_handler),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth_http_handler),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth_http_handler),
        )
        .route("/oauth/{*rest}", any(oauth_http_handler))
        // ③ Internal agent MCP adapter bound to per-agent token & unified LyrelToolCatalog.
        .route("/_internal/mcp/agents", post(internal_agent_mcp_handler))
        .route(
            "/_internal/mcp/agents/{*rest}",
            any(internal_boundary_handler),
        )
        .route("/api/terminal-activity", post(terminal_activity_handler))
        .route(
            "/api/terminal-activity",
            any(terminal_activity_method_guard),
        )
        // File download bypasses step ⑤ Bearer auth (authenticated by short-lived opaque token).
        .route("/api/files/download", get(file_download_handler))
        .route(
            "/api/files/download/{token}",
            get(file_download_path_handler),
        )
        // Small-file upload goes through step ⑤ Bearer auth when configured.
        .route("/api/files/upload", post(file_upload_handler))
        // ④ /ws WebSocket upgrade and dedicated /ws/tunnel binary tunnel upgrade.
        .route("/ws", get(ws_upgrade_handler))
        .route(
            NETWORK_TUNNEL_WS_PATH,
            get(network_tunnel_ws_upgrade_handler),
        )
        // ⑤ /healthz, Bearer auth / CORS, and static resource fallback.
        .route("/healthz", get(healthz_handler))
        .fallback(any(authenticated_static_or_spa_fallback_handler))
        .with_state(ctx.clone())
        // ① Outermost DNS-rebinding Host validation runs before EVERY route.
        .layer(middleware::from_fn_with_state(ctx, host_guard_middleware))
}

async fn healthz_handler(State(ctx): State<AppContext>) -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "serverId": ctx.config.server_id,
        "pid": ctx.config.worker_pid,
    }))
}

pub(crate) fn resolve_request_origin(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(HOST))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| s.eq_ignore_ascii_case("https"))
        .map(|_| "https")
        .unwrap_or("http");
    Some(format!("{proto}://{host}"))
}

pub(crate) fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": code,
            "message": message,
        })),
    )
        .into_response()
}
