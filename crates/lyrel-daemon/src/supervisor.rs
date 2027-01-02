//! Supervisor/Worker dual-process lifecycle over private local IPC.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use serde_json::json;
use thiserror::Error;
use uuid::Uuid;

use crate::access::{AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook};
#[cfg(unix)]
use crate::atomic_fs::PRIVATE_FILE_MODE;
use crate::atomic_fs::{
    ensure_private_dir, ensure_private_file, read_file_with_retry, write_file_atomic,
};
use crate::authorization::ALL_DAEMON_PERMISSIONS;
use crate::context::ServerTimingConfig;
use crate::context::SharedDaemonState;
use crate::database::{DaemonDatabase, DatabaseError};
use crate::http::{DaemonHttpServer, HttpServerConfig};
use crate::ipc::{
    ControlRequest, ControlResponse, IpcError, IpcListener, IpcStream, SupervisorToWorker,
    WorkerToSupervisor, connect_ipc,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::owned_subscriptions::SessionDelivery;
use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use crate::paths::{daemon_log_path, db_path, server_id_path};
use crate::pid_lock::{
    PID_LOCK_HEARTBEAT_INTERVAL_MS, PidLockError, acquire_pid_lock, release_pid_lock,
    start_pid_lock_heartbeat, update_pid_lock,
};
use crate::proxy::resolve_proxy_from_current_env;
use crate::receipts::spawn_receipt_pruner;
use tokio_util::sync::CancellationToken;

/// Configuration for running the daemon supervisor process.
#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    /// Isolated `$LYREL_HOME` directory.
    pub home: PathBuf,
    /// TCP listen address (e.g. `127.0.0.1:6789` or `127.0.0.1:0` in tests).
    pub listen_addr: String,
    /// Marks `lyrel.pid` as desktop-managed (permits `ReplaceDesktopManaged`).
    pub desktop_managed: bool,
    /// `lyrel.pid` mtime heartbeat interval (defaults to `30s`).
    pub heartbeat_interval: Duration,
    /// Timeout waiting for worker graceful exit before force kill.
    pub stop_timeout: Duration,
    /// Executable invoked with `daemon --worker` (`shell: false`).
    pub worker_executable: PathBuf,
    /// Optional static web directory served as SPA fallback (`--web-dir`).
    pub static_dir: Option<PathBuf>,
}

impl SupervisorConfig {
    /// Creates a config using the current executable as the worker binary.
    pub fn new(home: PathBuf, listen_addr: String, desktop_managed: bool) -> std::io::Result<Self> {
        Ok(Self {
            home,
            listen_addr,
            desktop_managed,
            heartbeat_interval: Duration::from_millis(PID_LOCK_HEARTBEAT_INTERVAL_MS),
            stop_timeout: Duration::from_secs(10),
            worker_executable: std::env::current_exe()?,
            static_dir: None,
        })
    }

    /// Configures an optional static web directory served by the worker HTTP server.
    pub fn with_static_dir(mut self, static_dir: Option<PathBuf>) -> Self {
        self.static_dir = static_dir;
        self
    }
}

/// Configuration for running the daemon worker subprocess.
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// Isolated `$LYREL_HOME` directory.
    pub home: PathBuf,
    /// TCP listen address (e.g. `127.0.0.1:6789` or `127.0.0.1:0`).
    pub listen_addr: String,
    /// Private IPC endpoint served by the parent supervisor.
    pub supervisor_ipc: String,
    /// Persisted daemon server ID passed from supervisor (or loaded from disk).
    pub server_id: Option<String>,
    /// Whether this worker belongs to a desktop-managed supervisor.
    pub desktop_managed: bool,
    /// Optional static web directory served as SPA fallback (`--web-dir`).
    pub static_dir: Option<PathBuf>,
}

/// Errors returned by supervisor or worker runtime execution.
#[derive(Debug, Error)]
pub enum SupervisorError {
    /// PID lock failure.
    #[error(transparent)]
    PidLock(#[from] PidLockError),
    /// Private IPC error.
    #[error(transparent)]
    Ipc(#[from] IpcError),
    /// Database startup error (including `DatabaseSchemaTooNewError`).
    #[error(transparent)]
    Database(#[from] DatabaseError),
    /// Atomic filesystem error.
    #[error(transparent)]
    Atomic(#[from] crate::atomic_fs::AtomicFsError),
    /// IO error.
    #[error("daemon IO error: {0}")]
    Io(#[from] std::io::Error),
    /// Worker reported fatal startup failure.
    #[error("worker startup failed ({code:?}): {reason}")]
    WorkerFatal {
        /// Optional stable error code.
        code: Option<String>,
        /// Human-readable reason.
        reason: String,
    },
}

struct ActiveWorker {
    child: Child,
    ipc: IpcStream,
    pid: u32,
    listen: String,
    server_id: String,
}

/// Ensures `$LYREL_HOME/server-id` exists and returns its stable ID.
pub fn ensure_server_id(home: &Path) -> Result<String, SupervisorError> {
    let path = server_id_path(home);
    if path.exists() {
        let existing = String::from_utf8_lossy(&read_file_with_retry(&path)?)
            .trim()
            .to_owned();
        if !existing.is_empty() {
            return Ok(existing);
        }
    }
    let id = format!("srv_{}", Uuid::new_v4().simple());
    write_file_atomic(&path, id.as_bytes())?;
    Ok(id)
}

/// Runs the foreground supervisor process until `stop` or `ReplaceDesktopManaged` exits it.
pub fn run_supervisor(config: SupervisorConfig) -> Result<(), SupervisorError> {
    ensure_private_dir(&config.home)?;
    let my_pid = std::process::id();
    let lock = acquire_pid_lock(&config.home, Some(my_pid), config.desktop_managed)?;
    let started_at = lock.started_at.clone();

    let result = run_supervisor_inner(&config, my_pid);
    let _ = release_pid_lock(&config.home, my_pid, Some(&started_at));
    result
}

fn run_supervisor_inner(config: &SupervisorConfig, my_pid: u32) -> Result<(), SupervisorError> {
    let server_id = ensure_server_id(&config.home)?;

    // Launch non-blocking background orphan reaper without delaying daemon readiness.
    let reaper_ledger = Arc::new(ManagedProcessLedger::system(&config.home));
    let _reaper_handle = reaper_ledger.spawn_background_reaper();

    let control_listener = IpcListener::bind(&config.home, "owner")?;
    let control_endpoint = control_listener.endpoint().to_owned();
    let worker_listener = IpcListener::bind(&config.home, "worker")?;
    let worker_ipc_endpoint = worker_listener.endpoint().to_owned();

    let mut worker =
        spawn_and_await_worker(config, &worker_listener, &worker_ipc_endpoint, &server_id)?;
    update_pid_lock(
        &config.home,
        my_pid,
        Some(&worker.listen),
        Some(&worker.server_id),
        Some(&control_endpoint),
    )?;
    let heartbeat = start_pid_lock_heartbeat(&config.home, my_pid, config.heartbeat_interval);

    let mut reload_count = 0u64;
    append_daemon_log(
        &config.home,
        "info",
        "Supervisor ready",
        json!({
            "pid": my_pid,
            "workerPid": worker.pid,
            "listen": worker.listen,
            "serverId": worker.server_id,
            "desktopManaged": config.desktop_managed,
            "ownerEndpoint": control_endpoint,
        }),
    );

    let exit_res = loop {
        let mut conn = match control_listener.accept() {
            Ok(c) => c,
            Err(err) => {
                if control_listener.is_closed() {
                    break Ok(());
                }
                append_daemon_log(
                    &config.home,
                    "warn",
                    "Control IPC accept failed",
                    json!({ "error": err.to_string() }),
                );
                continue;
            }
        };

        let Ok(req) = conn.read_json::<ControlRequest>() else {
            continue;
        };

        match req {
            ControlRequest::Status => {
                let _ = conn.write_json(&ControlResponse::Ok {
                    status: "running".to_owned(),
                    worker_pid: Some(worker.pid),
                    listen: Some(worker.listen.clone()),
                    server_id: Some(worker.server_id.clone()),
                    desktop_managed: config.desktop_managed,
                    keep_terminals: None,
                    reload_count,
                });
            }
            ControlRequest::OwnerAuth => {
                // Local owner-only IPC listener (POSIX 0700/0600 UDS or Windows owner-only DACL
                // Named Pipe) grants `owner` directly without a network challenge.
                let _ = conn.write_json(&ControlResponse::OwnerAuthorized {
                    account_id: "owner".to_owned(),
                    permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
                    server_id: worker.server_id.clone(),
                    listen: worker.listen.clone(),
                });
            }
            ControlRequest::Reload {
                reason,
                keep_terminals,
            } => {
                let stop_reason = reason.unwrap_or_else(|| "control_reload".to_owned());
                stop_worker(
                    &mut worker,
                    &stop_reason,
                    keep_terminals,
                    config.stop_timeout,
                );
                match spawn_and_await_worker(
                    config,
                    &worker_listener,
                    &worker_ipc_endpoint,
                    &server_id,
                ) {
                    Ok(new_worker) => {
                        reload_count += 1;
                        worker = new_worker;
                        let _ = update_pid_lock(
                            &config.home,
                            my_pid,
                            Some(&worker.listen),
                            Some(&worker.server_id),
                            Some(&control_endpoint),
                        );
                        append_daemon_log(
                            &config.home,
                            "info",
                            "Supervisor reloaded worker",
                            json!({
                                "workerPid": worker.pid,
                                "listen": worker.listen,
                                "reloadCount": reload_count,
                                "keepTerminals": keep_terminals,
                                "reason": stop_reason,
                            }),
                        );
                        let _ = conn.write_json(&ControlResponse::Ok {
                            status: "reloaded".to_owned(),
                            worker_pid: Some(worker.pid),
                            listen: Some(worker.listen.clone()),
                            server_id: Some(worker.server_id.clone()),
                            desktop_managed: config.desktop_managed,
                            keep_terminals: Some(keep_terminals),
                            reload_count,
                        });
                    }
                    Err(err) => {
                        let _ = conn.write_json(&ControlResponse::Error {
                            code: "RELOAD_FAILED".to_owned(),
                            message: err.to_string(),
                        });
                        break Err(err);
                    }
                }
            }
            ControlRequest::Stop {
                keep_terminals,
                reason,
            } => {
                let stop_reason = reason.unwrap_or_else(|| "control_stop".to_owned());
                stop_worker(
                    &mut worker,
                    &stop_reason,
                    keep_terminals,
                    config.stop_timeout,
                );
                append_daemon_log(
                    &config.home,
                    "info",
                    "Supervisor stopping",
                    json!({
                        "reason": stop_reason,
                        "keepTerminals": keep_terminals,
                    }),
                );
                let _ = conn.write_json(&ControlResponse::Ok {
                    status: "stopping".to_owned(),
                    worker_pid: Some(worker.pid),
                    listen: Some(worker.listen.clone()),
                    server_id: Some(worker.server_id.clone()),
                    desktop_managed: config.desktop_managed,
                    keep_terminals: Some(keep_terminals),
                    reload_count,
                });
                break Ok(());
            }
            ControlRequest::ReplaceDesktopManaged {
                force: _,
                keep_terminals,
                reason,
            } => {
                if !config.desktop_managed {
                    let _ = conn.write_json(&ControlResponse::Error {
                        code: "NOT_DESKTOP_MANAGED".to_owned(),
                        message: "Refusing to replace an external attach-only daemon".to_owned(),
                    });
                    continue;
                }
                let stop_reason = reason.unwrap_or_else(|| "desktop_managed_replace".to_owned());
                stop_worker(
                    &mut worker,
                    &stop_reason,
                    keep_terminals,
                    config.stop_timeout,
                );
                append_daemon_log(
                    &config.home,
                    "info",
                    "Supervisor yielding for desktopManaged replacement",
                    json!({
                        "reason": stop_reason,
                        "keepTerminals": keep_terminals,
                    }),
                );
                let _ = conn.write_json(&ControlResponse::Ok {
                    status: "replacing".to_owned(),
                    worker_pid: Some(worker.pid),
                    listen: Some(worker.listen.clone()),
                    server_id: Some(worker.server_id.clone()),
                    desktop_managed: config.desktop_managed,
                    keep_terminals: Some(keep_terminals),
                    reload_count,
                });
                break Ok(());
            }
        }
    };

    heartbeat.stop();
    control_listener.close();
    worker_listener.close();
    exit_res
}

fn spawn_and_await_worker(
    config: &SupervisorConfig,
    worker_listener: &IpcListener,
    worker_ipc_endpoint: &str,
    server_id: &str,
) -> Result<ActiveWorker, SupervisorError> {
    // Always spawn with `shell: false` and never inject daemon proxy vars into child env.
    let mut cmd = Command::new(&config.worker_executable);
    cmd.args([
        "daemon",
        "--worker",
        "--home",
        &config.home.to_string_lossy(),
        "--listen",
        &config.listen_addr,
        "--supervisor-ipc",
        worker_ipc_endpoint,
        "--server-id",
        server_id,
    ]);
    if config.desktop_managed {
        cmd.arg("--desktop-managed");
    }
    if let Some(ref web_dir) = config.static_dir {
        cmd.arg("--web-dir").arg(web_dir);
    }
    let stderr_stdio = if crate::agents::is_isolated_test_mode() {
        Stdio::null()
    } else {
        Stdio::inherit()
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_stdio);

    let mut child = cmd.spawn()?;
    let child_pid = child.id();

    let (msg_tx, msg_rx) = mpsc::channel::<Result<(IpcStream, WorkerToSupervisor), IpcError>>();
    let accept_result = await_worker_handshake(
        worker_listener,
        worker_ipc_endpoint,
        &mut child,
        msg_tx,
        msg_rx,
        config.stop_timeout,
    );
    let (ipc, msg) = match accept_result {
        Ok(pair) => pair,
        Err(err) => {
            append_daemon_log(
                &config.home,
                "error",
                "Worker failed before reporting ready",
                json!({ "workerPid": child_pid, "error": err.to_string() }),
            );
            return Err(err);
        }
    };

    match msg {
        WorkerToSupervisor::Ready {
            worker_pid,
            listen,
            server_id,
            owner_endpoint: _,
        } => Ok(ActiveWorker {
            child,
            ipc,
            pid: worker_pid,
            listen,
            server_id,
        }),
        WorkerToSupervisor::Fatal { code, reason } => {
            let _ = child.wait();
            append_daemon_log(
                &config.home,
                "error",
                "Worker reported fatal startup error",
                json!({ "workerPid": child_pid, "code": code, "reason": reason }),
            );
            Err(SupervisorError::WorkerFatal { code, reason })
        }
    }
}

fn await_worker_handshake(
    worker_listener: &IpcListener,
    worker_ipc_endpoint: &str,
    child: &mut Child,
    msg_tx: mpsc::Sender<Result<(IpcStream, WorkerToSupervisor), IpcError>>,
    msg_rx: mpsc::Receiver<Result<(IpcStream, WorkerToSupervisor), IpcError>>,
    timeout: Duration,
) -> Result<(IpcStream, WorkerToSupervisor), SupervisorError> {
    let deadline = Instant::now() + timeout;
    thread::scope(|scope| {
        let accept_handle = scope.spawn(move || {
            let outcome = worker_listener.accept().and_then(|mut ipc| {
                let msg = ipc.read_json::<WorkerToSupervisor>()?;
                Ok((ipc, msg))
            });
            let _ = msg_tx.send(outcome);
        });

        let result = loop {
            match msg_rx.recv_timeout(Duration::from_millis(25)) {
                Ok(Ok(pair)) => break Ok(pair),
                Ok(Err(err)) => {
                    let status = child.wait().ok();
                    let reason = match status {
                        Some(s) => format!("worker exited before handshake ({s}): {err}"),
                        None => format!("worker IPC handshake failed: {err}"),
                    };
                    break Err(SupervisorError::WorkerFatal {
                        code: Some("WORKER_EXITED_BEFORE_READY".to_owned()),
                        reason,
                    });
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = child.wait();
                    break Err(SupervisorError::WorkerFatal {
                        code: Some("WORKER_EXITED_BEFORE_READY".to_owned()),
                        reason: "worker IPC acceptor terminated unexpectedly".to_owned(),
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        // Give a just-sent Ready/Fatal frame a brief chance to arrive.
                        if let Ok(Ok(pair)) = msg_rx.recv_timeout(Duration::from_millis(50)) {
                            break Ok(pair);
                        }
                        // Wake the blocked accept() without closing the listener (reused across reload).
                        let _ = connect_ipc(worker_ipc_endpoint, Duration::from_millis(100));
                        break Err(SupervisorError::WorkerFatal {
                            code: Some("WORKER_EXITED_BEFORE_READY".to_owned()),
                            reason: format!(
                                "worker exited prematurely with status {status} before connecting"
                            ),
                        });
                    }
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = connect_ipc(worker_ipc_endpoint, Duration::from_millis(100));
                        break Err(SupervisorError::WorkerFatal {
                            code: Some("WORKER_START_TIMEOUT".to_owned()),
                            reason: "timed out waiting for worker to report ready".to_owned(),
                        });
                    }
                }
            }
        };

        let _ = accept_handle.join();
        result
    })
}

fn stop_worker(worker: &mut ActiveWorker, reason: &str, keep_terminals: bool, timeout: Duration) {
    let _ = worker
        .ipc
        .write_json(&SupervisorToWorker::GracefulShutdown {
            reason: reason.to_owned(),
            keep_terminals,
        });
    let deadline = Instant::now() + timeout;
    loop {
        match worker.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return;
            }
        }
    }
}

/// Runs the daemon worker subprocess until the supervisor requests graceful shutdown.
pub fn run_worker(config: WorkerConfig) -> Result<(), SupervisorError> {
    ensure_private_dir(&config.home)?;

    // Parse outbound proxy configuration once strictly for daemon-owned HTTP/WS clients.
    // Never mutates process environment or child environments.
    let proxy = resolve_proxy_from_current_env();
    for ignored in &proxy.ignored {
        append_daemon_log(
            &config.home,
            "warn",
            "Ignoring invalid or unsupported proxy env var",
            json!({ "variable": ignored.variable, "reason": ignored.reason }),
        );
    }

    let mut ipc = connect_ipc(&config.supervisor_ipc, Duration::from_secs(5))?;

    // Open SQLite database (performs read-only min_reader_version check before any writes/WAL).
    let database = Arc::new(match DaemonDatabase::open(&db_path(&config.home)) {
        Ok(db) => db,
        Err(err) => {
            let code = match &err {
                DatabaseError::SchemaTooNew { .. } => Some("DATABASE_SCHEMA_TOO_NEW".to_owned()),
                _ => Some("DATABASE_OPEN_FAILED".to_owned()),
            };
            let _ = ipc.write_json(&WorkerToSupervisor::Fatal {
                code,
                reason: err.to_string(),
            });
            return Err(SupervisorError::Database(err));
        }
    });

    let server_id = match config.server_id {
        Some(id) if !id.is_empty() => id,
        _ => ensure_server_id(&config.home)?,
    };

    let keypair = DaemonKeyPair::load_or_generate(&config.home).map_err(|err| {
        let _ = ipc.write_json(&WorkerToSupervisor::Fatal {
            code: Some("DAEMON_KEYPAIR_ERROR".to_owned()),
            reason: err.to_string(),
        });
        SupervisorError::WorkerFatal {
            code: Some("DAEMON_KEYPAIR_ERROR".to_owned()),
            reason: err.to_string(),
        }
    })?;

    let worker_pid = std::process::id();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .thread_name("lyrel-worker-rt")
        .build()?;

    let password_limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&database),
        config.home.clone(),
        server_id.clone(),
        keypair,
        password_limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let shared_state = match SharedDaemonState::initialize(
        Arc::clone(&database),
        access,
        Arc::new(ActiveSessionRegistry::new()),
        Arc::new(SessionDelivery::new()),
        config.home.clone(),
    ) {
        Ok(state) => Arc::new(state),
        Err(err) => {
            let code = err.code().to_owned();
            let reason = err.to_string();
            let _ = ipc.write_json(&WorkerToSupervisor::Fatal {
                code: Some(code.clone()),
                reason: reason.clone(),
            });
            return Err(SupervisorError::WorkerFatal {
                code: Some(code),
                reason,
            });
        }
    };

    shared_state.set_runtime_metadata(
        Some(config.supervisor_ipc.clone()),
        config.desktop_managed,
        worker_pid,
    );

    let pruner_shutdown = CancellationToken::new();
    let (pruner_handle, snapshot_refresh_handle) = {
        let _rt_guard = rt.enter();
        let pruner = spawn_receipt_pruner(
            Arc::clone(&shared_state.creation_receipts),
            Arc::clone(&shared_state.message_receipts),
            pruner_shutdown.clone(),
        );
        let refresh = shared_state
            .agents
            .snapshots()
            .start_background_refresh_loop(shared_state.daemon_shutdown.clone());
        (pruner, refresh)
    };

    let bind_addr: std::net::SocketAddr = config.listen_addr.parse().map_err(|err| {
        let msg = format!("invalid listen address '{}': {err}", config.listen_addr);
        let _ = ipc.write_json(&WorkerToSupervisor::Fatal {
            code: Some("INVALID_LISTEN_ADDR".to_owned()),
            reason: msg.clone(),
        });
        SupervisorError::WorkerFatal {
            code: Some("INVALID_LISTEN_ADDR".to_owned()),
            reason: msg,
        }
    })?;

    let http_config = HttpServerConfig {
        server_id: server_id.clone(),
        worker_pid,
        allowed_hosts: shared_state.daemon_config.allowed_hostnames(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: config.static_dir,
    };

    let http_server = match rt.block_on(DaemonHttpServer::bind(
        bind_addr,
        Arc::clone(&shared_state),
        http_config,
    )) {
        Ok(server) => server,
        Err(err) => {
            let (code, reason) = if let Some(fatal) = shared_state.plugins.fatal_reason() {
                ("REQUIRED_PLUGIN_FAILED".to_owned(), fatal.reason)
            } else {
                ("HTTP_BIND_FAILED".to_owned(), err.to_string())
            };
            append_daemon_log(
                &config.home,
                "error",
                "Worker failed to start",
                json!({ "pid": worker_pid, "code": code, "reason": reason }),
            );
            let _ = ipc.write_json(&WorkerToSupervisor::Fatal {
                code: Some(code.clone()),
                reason: reason.clone(),
            });
            return Err(SupervisorError::WorkerFatal {
                code: Some(code),
                reason,
            });
        }
    };
    let bound_addr = http_server.local_addr().to_string();

    ipc.write_json(&WorkerToSupervisor::Ready {
        worker_pid,
        listen: bound_addr.clone(),
        server_id: server_id.clone(),
        owner_endpoint: config.supervisor_ipc.clone(),
    })?;

    append_daemon_log(
        &config.home,
        "info",
        "Worker ready",
        json!({
            "pid": worker_pid,
            "listen": bound_addr,
            "serverId": server_id,
            "desktopManaged": config.desktop_managed,
            "proxyConfigured": proxy.config.http_proxy.is_some() || proxy.config.https_proxy.is_some(),
        }),
    );

    // Wait for supervisor lifecycle frames OR runtime required-plugin fatal shutdown.
    let fatal_rx = shared_state.plugins.fatal_rx();
    let worker_fatal = await_worker_runtime_exit(
        &config.home,
        worker_pid,
        &mut ipc,
        fatal_rx,
        &shared_state.terminals,
    );

    shared_state.active_sessions.evict_all();
    pruner_shutdown.cancel();
    shared_state.daemon_shutdown.cancel();
    let _ = rt.block_on(pruner_handle);
    let _ = rt.block_on(snapshot_refresh_handle);
    rt.block_on(http_server.shutdown());
    drop(rt);
    let _ = database.close();

    if let Some((code, reason)) = worker_fatal {
        return Err(SupervisorError::WorkerFatal {
            code: Some(code),
            reason,
        });
    }
    Ok(())
}

/// Monitors both supervisor IPC frames and the runtime `fatal_rx` watch channel so a
/// crashing `required: true` plugin immediately emits `WorkerToSupervisor::Fatal`,
/// logs to `daemon.log`, and triggers worker exit instead of hanging on a blocking IPC read.
fn await_worker_runtime_exit(
    home: &Path,
    worker_pid: u32,
    ipc: &mut IpcStream,
    fatal_rx: tokio::sync::watch::Receiver<Option<crate::plugins::PluginFatalShutdown>>,
    terminals: &crate::terminal_service::TerminalService,
) -> Option<(String, String)> {
    const IPC_POLL_INTERVAL: Duration = Duration::from_millis(25);
    loop {
        if let Some(fatal) = fatal_rx.borrow().clone() {
            let code = "REQUIRED_PLUGIN_FAILED".to_owned();
            terminals.shutdown(true);
            append_daemon_log(
                home,
                "error",
                "Worker exiting fatally after required plugin failure",
                json!({
                    "pid": worker_pid,
                    "code": code,
                    "pluginId": fatal.plugin_id,
                    "reason": fatal.reason,
                }),
            );
            let _ = ipc.write_json(&WorkerToSupervisor::Fatal {
                code: Some(code.clone()),
                reason: fatal.reason.clone(),
            });
            return Some((code, fatal.reason));
        }

        match ipc.read_json_timeout::<SupervisorToWorker>(IPC_POLL_INTERVAL) {
            Ok(None) => continue,
            Ok(Some(SupervisorToWorker::Heartbeat)) => {}
            Ok(Some(SupervisorToWorker::GracefulShutdown {
                reason,
                keep_terminals,
            })) => {
                terminals.shutdown(keep_terminals);
                append_daemon_log(
                    home,
                    "info",
                    "Worker graceful shutdown",
                    json!({
                        "pid": worker_pid,
                        "reason": reason,
                        "keepTerminals": keep_terminals,
                    }),
                );
                return None;
            }
            Err(_) => {
                terminals.shutdown(true);
                append_daemon_log(
                    home,
                    "warn",
                    "Supervisor IPC lost; worker exiting cleanly",
                    json!({ "pid": worker_pid }),
                );
                return None;
            }
        }
    }
}

/// Appends a structured JSON line to `$LYREL_HOME/daemon.log` with private permissions (best-effort).
pub fn append_daemon_log(home: &Path, level: &str, msg: &str, fields: serde_json::Value) {
    let log_path = daemon_log_path(home);
    if let Some(parent) = log_path.parent() {
        let _ = ensure_private_dir(parent);
    }
    let existed = log_path.exists();
    let entry = json!({
        "level": level,
        "time": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "pid": std::process::id(),
        "msg": msg,
        "fields": fields,
    });
    if let Ok(mut line) = serde_json::to_string(&entry) {
        line.push('\n');
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(PRIVATE_FILE_MODE);
        }
        if let Ok(mut file) = opts.open(&log_path) {
            if !existed {
                let _ = ensure_private_file(&log_path);
            }
            let _ = file.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::PluginFatalShutdown;
    use crate::terminal_service::{TerminalService, TerminalServiceConfig};

    #[test]
    fn runtime_required_plugin_fatal_emits_ipc_fatal_and_exits_worker() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let listener = IpcListener::bind(tmp.path(), "worker-fatal-test").expect("bind ipc");
        let endpoint = listener.endpoint().to_owned();
        let (fatal_tx, fatal_rx) = tokio::sync::watch::channel::<Option<PluginFatalShutdown>>(None);

        let sup_thread = thread::spawn(move || {
            let mut conn = listener.accept().expect("accept worker ipc");
            conn.read_json::<WorkerToSupervisor>()
                .expect("read fatal frame")
        });

        let mut worker_ipc = connect_ipc(&endpoint, Duration::from_secs(5)).expect("connect ipc");
        let terminals =
            TerminalService::initialize(TerminalServiceConfig::new(tmp.path().to_path_buf()));

        let fire_thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            let _ = fatal_tx.send(Some(PluginFatalShutdown {
                plugin_id: "crit-plugin".to_owned(),
                reason: "required plugin 'crit-plugin' exited unexpectedly".to_owned(),
            }));
        });

        let outcome =
            await_worker_runtime_exit(tmp.path(), 4242, &mut worker_ipc, fatal_rx, &terminals);
        fire_thread.join().expect("fire thread");
        let sent = sup_thread.join().expect("supervisor thread");

        assert_eq!(
            outcome,
            Some((
                "REQUIRED_PLUGIN_FAILED".to_owned(),
                "required plugin 'crit-plugin' exited unexpectedly".to_owned()
            ))
        );
        assert_eq!(
            sent,
            WorkerToSupervisor::Fatal {
                code: Some("REQUIRED_PLUGIN_FAILED".to_owned()),
                reason: "required plugin 'crit-plugin' exited unexpectedly".to_owned(),
            }
        );

        let log_text = std::fs::read_to_string(daemon_log_path(tmp.path())).expect("daemon.log");
        assert!(log_text.contains("REQUIRED_PLUGIN_FAILED"));
        assert!(log_text.contains("crit-plugin"));
    }
}
