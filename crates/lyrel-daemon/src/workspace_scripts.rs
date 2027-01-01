//! Workspace scripts and long-running services runtime (`lyrel.json`, fallback `paseo.json`),
//! `worktree.servicePorts` allocation (`range` and `portScript`), `shell: false` execution via
//! [`ManagedProcessLedger`], bounded ring-buffer live output, `ScriptHealthMonitor`, and
//! automatic public tunnel lifecycle linkage via [`TunnelManager`].

use std::collections::{BTreeMap, HashMap};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use lyrel_protocol::session::tunnels::{
    TunnelExposure, TunnelExposureState, TunnelExposureTarget, WorkspaceScriptTunnel,
};
use lyrel_protocol::session::workspaces::{
    ScriptHealthState, ScriptKind, ScriptLifecycleState, ScriptOutputUpdatePayload,
    ScriptStatusEntry, ScriptStatusUpdatePayload,
};
use serde_json::Value;
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::process::Command as TokioCommand;
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::managed_processes::ManagedProcessLedger;
use crate::plugins::hooks::PluginHookDispatcher;
use crate::project_config::{
    read_project_config, resolve_active_config_file, resolve_command_program, split_command_argv,
};
use crate::tunnels::{TunnelError, TunnelManager};
use crate::workspaces::{WorkspaceRecord, WorkspaceRegistry};
use lyrel_plugin_sdk::hooks::PluginHookName;

/// Production default health poll interval (`3_000ms`).
pub const DEFAULT_HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(3_000);
/// Production default per-probe TCP connect timeout (`500ms`).
pub const DEFAULT_HEALTH_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// Production default startup grace period before failures count toward `unhealthy` (`5_000ms`).
pub const DEFAULT_HEALTH_STARTUP_GRACE: Duration = Duration::from_millis(5_000);
/// Production default consecutive probe failure threshold before marking `unhealthy` (`2`).
pub const DEFAULT_HEALTH_FAILURE_THRESHOLD: u32 = 2;

/// Default bounded output ring-buffer cap per script/service (`128 KiB`).
pub const DEFAULT_OUTPUT_RING_BYTES: usize = 128 * 1024;
/// Default execution timeout for `worktree.servicePorts.portScript` (`5s`).
pub const DEFAULT_PORT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);
/// Broadcast channel capacity for `script_status_update` events.
const SCRIPT_EVENT_CHANNEL_CAPACITY: usize = 256;
/// Maximum bytes read from `portScript` stdout (`4 KiB`).
const MAX_PORT_SCRIPT_OUTPUT_BYTES: usize = 4096;

/// Injectable configuration for `ScriptHealthMonitor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthMonitorConfig {
    /// Interval between probe sweeps across running services with `port > 0`.
    pub poll_interval: Duration,
    /// Timeout for each `127.0.0.1:<port>` TCP connect probe.
    pub probe_timeout: Duration,
    /// Grace period after launch during which failed probes remain `pending`.
    pub startup_grace: Duration,
    /// Consecutive post-grace probe failures required to transition to `unhealthy`.
    pub failure_threshold: u32,
}

impl Default for HealthMonitorConfig {
    fn default() -> Self {
        Self {
            poll_interval: DEFAULT_HEALTH_POLL_INTERVAL,
            probe_timeout: DEFAULT_HEALTH_PROBE_TIMEOUT,
            startup_grace: DEFAULT_HEALTH_STARTUP_GRACE,
            failure_threshold: DEFAULT_HEALTH_FAILURE_THRESHOLD,
        }
    }
}

/// Bounded ring-buffer output snapshot for a workspace script or service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOutputSnapshot {
    /// Latest UTF-8 text retained in the ring buffer.
    pub text: String,
    /// `true` if older bytes were evicted due to the ring buffer cap.
    pub truncated: bool,
    /// Configured ring buffer ceiling in bytes.
    pub max_bytes: usize,
}

/// Structured error returned by [`WorkspaceScriptManager`] operations.
#[derive(Debug, Error)]
pub enum ScriptError {
    /// Target workspace does not exist.
    #[error("workspace not found: {0}")]
    WorkspaceNotFound(String),
    /// Requested script or service is not defined in project config.
    #[error("script '{0}' not found in project configuration")]
    ScriptNotFound(String),
    /// Project config or script entry is invalid.
    #[error("{0}")]
    InvalidConfig(String),
    /// Script or service is already running.
    #[error("script '{0}' is already running")]
    AlreadyRunning(String),
    /// Script or service is not currently running.
    #[error("script '{0}' is not running")]
    NotRunning(String),
    /// Requested operation requires a `type: "service"` entry.
    #[error("script '{0}' is not a long-running service")]
    NotAService(String),
    /// Running service has no allocated port to expose.
    #[error("service '{0}' has no allocated TCP port")]
    NoPortAllocated(String),
    /// Failed to allocate a service port from explicit port, `portScript`, or `range`.
    #[error("{0}")]
    PortAllocationFailed(String),
    /// Failed to spawn the script/service child process.
    #[error("failed to spawn script process: {0}")]
    SpawnFailed(String),
    /// Underlying tunnel provider error.
    #[error(transparent)]
    Tunnel(#[from] TunnelError),
    /// Blocked or failed `command.run.before` lifecycle hook / `launchWrap` validation.
    #[error("{code}: {message}")]
    Hook {
        /// Stable machine-readable error code.
        code: String,
        /// Human-readable diagnostic message.
        message: String,
    },
    /// Scripts are blocked because the repository/worktree is marked `worktree.untrusted = true`.
    #[error("workspace scripts are blocked for untrusted worktree: {0}")]
    UntrustedWorktree(String),
}

impl ScriptError {
    /// Stable snake_case error code surfaced in RPC errors.
    pub fn code(&self) -> &str {
        match self {
            Self::WorkspaceNotFound(_) => "workspace_not_found",
            Self::ScriptNotFound(_) => "script_not_found",
            Self::InvalidConfig(_) => "invalid_script_config",
            Self::AlreadyRunning(_) => "script_already_running",
            Self::NotRunning(_) => "script_not_running",
            Self::NotAService(_) => "script_not_a_service",
            Self::NoPortAllocated(_) => "script_no_port",
            Self::PortAllocationFailed(_) => "port_allocation_failed",
            Self::SpawnFailed(_) => "script_spawn_failed",
            Self::Tunnel(err) => err.code(),
            Self::Hook { code, .. } => code.as_str(),
            Self::UntrustedWorktree(_) => "untrusted_worktree",
        }
    }
}

/// Composite runtime key `(workspace_id, script_name)`.
type ScriptKey = (String, String);

/// Bounded FIFO byte ring buffer keeping the newest output bytes within `max_bytes`.
struct BoundedOutputRing {
    bytes: Vec<u8>,
    max_bytes: usize,
    truncated: bool,
}

impl BoundedOutputRing {
    fn new(max_bytes: usize) -> Self {
        Self {
            bytes: Vec::new(),
            max_bytes: max_bytes.max(64),
            truncated: false,
        }
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.truncated = false;
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.max_bytes {
            let tail = &chunk[chunk.len() - self.max_bytes..];
            self.bytes.clear();
            self.bytes.extend_from_slice(tail);
            self.trim_leading_utf8_continuation();
            self.truncated = true;
            return;
        }
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > self.max_bytes {
            let excess = self.bytes.len() - self.max_bytes;
            self.bytes.drain(..excess);
            self.trim_leading_utf8_continuation();
            self.truncated = true;
        }
    }

    fn trim_leading_utf8_continuation(&mut self) {
        let mut drop_count = 0;
        while drop_count < self.bytes.len() && (self.bytes[drop_count] & 0xC0) == 0x80 {
            drop_count += 1;
        }
        if drop_count > 0 {
            self.bytes.drain(..drop_count);
        }
    }

    fn snapshot(&self) -> ScriptOutputSnapshot {
        ScriptOutputSnapshot {
            text: String::from_utf8_lossy(&self.bytes).into_owned(),
            truncated: self.truncated,
            max_bytes: self.max_bytes,
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedScriptDef {
    name: String,
    kind: ScriptKind,
    command: String,
    explicit_port: Option<u16>,
}

#[derive(Debug, Clone)]
struct LoadedWorkspaceScripts {
    repo_root: PathBuf,
    cwd: PathBuf,
    defs: BTreeMap<String, ParsedScriptDef>,
    range: Option<(u16, u16)>,
    port_script: Option<String>,
    warnings: Vec<String>,
}

struct RuntimeScriptEntry {
    entry: ScriptStatusEntry,
    output: Arc<Mutex<BoundedOutputRing>>,
    generation: u64,
    stop_token: Option<CancellationToken>,
    done_notify: Option<Arc<Notify>>,
    finished: Option<Arc<AtomicBool>>,
    ledger_id: Option<String>,
    exposure_id: Option<String>,
    health_started_at: Option<Instant>,
    consecutive_failures: u32,
}

#[derive(Default)]
struct ManagerState {
    entries: HashMap<ScriptKey, RuntimeScriptEntry>,
    reserved_ports: BTreeMap<u16, ScriptKey>,
    warnings: HashMap<String, Vec<String>>,
    last_emitted: HashMap<String, Vec<DedupScriptEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DedupScriptEntry {
    name: String,
    kind: Option<ScriptKind>,
    status: ScriptLifecycleState,
    command: Option<String>,
    port: Option<u16>,
    pid: Option<u32>,
    health: Option<ScriptHealthState>,
    health_detail: Option<String>,
    exit_code: Option<i32>,
    error: Option<String>,
    started_at: Option<String>,
    tunnel: Option<WorkspaceScriptTunnel>,
}

impl From<&ScriptStatusEntry> for DedupScriptEntry {
    fn from(e: &ScriptStatusEntry) -> Self {
        Self {
            name: e.name.clone(),
            kind: e.kind,
            status: e.status,
            command: e.command.clone(),
            port: e.port,
            pid: e.pid,
            health: e.health,
            health_detail: e.health_detail.clone(),
            exit_code: e.exit_code,
            error: e.error.clone(),
            started_at: e.started_at.clone(),
            tunnel: e.tunnel.clone(),
        }
    }
}

/// Manages **Workspace scripts**, long-running **Services**, port allocation,
/// `ScriptHealthMonitor` probing, bounded output buffers, and service public tunnels.
pub struct WorkspaceScriptManager {
    workspaces: Arc<WorkspaceRegistry>,
    ledger: Arc<ManagedProcessLedger>,
    tunnels: Arc<TunnelManager>,
    health_config: HealthMonitorConfig,
    output_max_bytes: usize,
    next_generation: AtomicU64,
    port_lock: AsyncMutex<()>,
    state: Mutex<ManagerState>,
    events_tx: broadcast::Sender<ScriptStatusUpdatePayload>,
    output_events_tx: broadcast::Sender<ScriptOutputUpdatePayload>,
    shutdown: CancellationToken,
    monitors_started: AtomicBool,
    plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
}

impl WorkspaceScriptManager {
    /// Creates a new [`WorkspaceScriptManager`] with injectable `HealthMonitorConfig`.
    pub fn new(
        workspaces: Arc<WorkspaceRegistry>,
        ledger: Arc<ManagedProcessLedger>,
        tunnels: Arc<TunnelManager>,
        health_config: HealthMonitorConfig,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(SCRIPT_EVENT_CHANNEL_CAPACITY);
        let (output_events_tx, _) = broadcast::channel(SCRIPT_EVENT_CHANNEL_CAPACITY);
        Self {
            workspaces,
            ledger,
            tunnels,
            health_config,
            output_max_bytes: DEFAULT_OUTPUT_RING_BYTES,
            next_generation: AtomicU64::new(1),
            port_lock: AsyncMutex::new(()),
            state: Mutex::new(ManagerState::default()),
            events_tx,
            output_events_tx,
            shutdown: CancellationToken::new(),
            monitors_started: AtomicBool::new(false),
            plugin_hooks: std::sync::RwLock::new(None),
        }
    }

    /// Attaches the plugin lifecycle hook dispatcher for `command.run.before`.
    pub fn set_plugin_hooks(&self, hooks: Arc<PluginHookDispatcher>) {
        *self.plugin_hooks.write().unwrap_or_else(|e| e.into_inner()) = Some(hooks);
    }

    fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
        self.plugin_hooks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the configured [`HealthMonitorConfig`].
    pub fn health_config(&self) -> HealthMonitorConfig {
        self.health_config
    }

    /// Subscribes to deduplicated `script_status_update` broadcasts.
    pub fn subscribe_events(&self) -> broadcast::Receiver<ScriptStatusUpdatePayload> {
        self.events_tx.subscribe()
    }

    /// Subscribes to live streaming `script_output_update` broadcasts.
    pub fn subscribe_output_events(&self) -> broadcast::Receiver<ScriptOutputUpdatePayload> {
        self.output_events_tx.subscribe()
    }

    /// Starts background `ScriptHealthMonitor` and tunnel-event sync tasks once.
    pub fn ensure_monitors_started(self: &Arc<Self>) {
        if self
            .monitors_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            self.monitors_started.store(false, Ordering::Release);
            return;
        }

        // Health monitor loop: probes running services with port > 0 on 127.0.0.1:<port>.
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            let poll = mgr
                .health_config
                .poll_interval
                .max(Duration::from_millis(10));
            let mut ticker = tokio::time::interval(poll);
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = mgr.shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        mgr.run_health_probe_sweep().await;
                    }
                }
            }
        });

        // Tunnel exposure sync loop: mirrors live TunnelManager updates into ScriptStatusEntry.
        let mgr = Arc::clone(self);
        let mut rx = mgr.tunnels.subscribe_exposures();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = mgr.shutdown.cancelled() => break,
                    evt = rx.recv() => match evt {
                        Ok(exposure) => mgr.sync_tunnel_exposure(&exposure),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        });
    }

    /// Returns the most recent configuration parse warnings for `workspace_id`.
    pub fn list_warnings(&self, workspace_id: &str) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .warnings
            .get(workspace_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Returns the current bounded output ring-buffer snapshot for `(workspace_id, script_name)`.
    pub fn output_snapshot(&self, workspace_id: &str, script_name: &str) -> ScriptOutputSnapshot {
        let key = (workspace_id.to_owned(), script_name.to_owned());
        let ring = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(&key)
            .map(|r| Arc::clone(&r.output));
        match ring {
            Some(r) => r.lock().unwrap_or_else(|e| e.into_inner()).snapshot(),
            None => ScriptOutputSnapshot {
                text: String::new(),
                truncated: false,
                max_bytes: self.output_max_bytes,
            },
        }
    }

    /// Convenience getter returning the latest captured stdout/stderr text.
    pub fn output_text(&self, workspace_id: &str, script_name: &str) -> String {
        self.output_snapshot(workspace_id, script_name).text
    }

    /// Lists all configured scripts and services merged with live runtime status.
    pub fn list_scripts(&self, workspace_id: &str) -> Result<Vec<ScriptStatusEntry>, ScriptError> {
        let workspace = self
            .workspaces
            .get(workspace_id)
            .map_err(|_| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?
            .ok_or_else(|| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?;
        let loaded = load_workspace_scripts(&workspace);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .warnings
            .insert(workspace_id.to_owned(), loaded.warnings);
        Ok(build_workspace_snapshot(
            &loaded.defs,
            &guard.entries,
            workspace_id,
        ))
    }

    /// Starts a workspace script or long-running service (`shell: false`, ledger-tracked).
    pub async fn start_script(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
    ) -> Result<ScriptStatusEntry, ScriptError> {
        self.ensure_monitors_started();

        let workspace = self
            .workspaces
            .get(workspace_id)
            .map_err(|_| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?
            .ok_or_else(|| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?;
        let loaded = load_workspace_scripts(&workspace);
        if crate::git_cli::is_worktree_untrusted(&loaded.cwd)
            || crate::git_cli::is_worktree_untrusted(&loaded.repo_root)
        {
            return Err(ScriptError::UntrustedWorktree(workspace_id.to_owned()));
        }
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .warnings
                .insert(workspace_id.to_owned(), loaded.warnings.clone());
        }
        let def = loaded
            .defs
            .get(script_name)
            .cloned()
            .ok_or_else(|| ScriptError::ScriptNotFound(script_name.to_owned()))?;

        let key = (workspace_id.to_owned(), script_name.to_owned());
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.entries.get(&key)
                && matches!(
                    existing.entry.status,
                    ScriptLifecycleState::Starting
                        | ScriptLifecycleState::Running
                        | ScriptLifecycleState::Stopping
                )
            {
                return Err(ScriptError::AlreadyRunning(script_name.to_owned()));
            }
        }

        // Allocate service port under in-process async mutex lock (prevents concurrent collisions).
        let allocated_port = if def.kind == ScriptKind::Service {
            self.allocate_and_reserve_port(&key, &def, &loaded, workspace_id)
                .await?
        } else {
            def.explicit_port
        };

        let argv = split_command_argv(&def.command);
        let Some((program, args)) = argv.split_first() else {
            self.release_port_if_owned(&key);
            return Err(ScriptError::InvalidConfig(format!(
                "script '{script_name}' has an empty command"
            )));
        };

        let (final_program, final_args, hook_env) = if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::CommandRunBefore,
                    serde_json::json!({
                        "workspaceId": workspace_id,
                        "scriptName": script_name,
                        "command": program,
                        "args": args,
                        "cwd": loaded.cwd,
                    }),
                    None,
                )
                .await
                .map_err(|err| {
                    self.release_port_if_owned(&key);
                    ScriptError::Hook {
                        code: err.code,
                        message: err.message,
                    }
                })?;
            if let Some(wrap) = outcome.wrap {
                let mut wrapped_args = wrap.args;
                wrapped_args.push(resolve_command_program(program, &loaded.cwd));
                wrapped_args.extend(args.iter().cloned());
                (wrap.program, wrapped_args, outcome.open_patch.env)
            } else {
                (program.clone(), args.to_vec(), outcome.open_patch.env)
            }
        } else {
            (
                program.clone(),
                args.to_vec(),
                std::collections::BTreeMap::new(),
            )
        };

        let resolved_program = resolve_command_program(&final_program, &loaded.cwd);
        let branch_name = crate::git_cli::current_branch(&loaded.cwd)
            .or_else(|| workspace.branch.clone());
        let peer_envs = self.collect_peer_service_envs(
            workspace_id,
            &loaded.defs,
            script_name,
            allocated_port,
        );

        let mut std_cmd = self.ledger.build_command(&resolved_program, &final_args);
        std_cmd
            .current_dir(&loaded.cwd)
            .env("LYREL_WORKSPACE_ID", workspace_id)
            .env("LYREL_WORKTREE_PATH", &loaded.cwd)
            .env("LYREL_SCRIPT_NAME", script_name)
            .env("PASEO_WORKSPACE_ID", workspace_id)
            .env("PASEO_WORKTREE_PATH", &loaded.cwd)
            .env("PASEO_SCRIPT_NAME", script_name)
            .envs(peer_envs)
            .envs(hook_env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(ref branch) = branch_name {
            std_cmd
                .env("LYREL_BRANCH_NAME", branch)
                .env("PASEO_BRANCH_NAME", branch);
        }
        if let Some(port) = allocated_port {
            let local_url = format!("http://localhost:{port}");
            std_cmd
                .env("HOST", "127.0.0.1")
                .env("PORT", port.to_string())
                .env("LYREL_SERVICE_PORT", port.to_string())
                .env("LYREL_SERVICE_URL", &local_url)
                .env("PASEO_PORT", port.to_string())
                .env("PASEO_URL", &local_url);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std_cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut cmd = TokioCommand::from(std_cmd);
        cmd.kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                self.release_port_if_owned(&key);
                return Err(ScriptError::SpawnFailed(err.to_string()));
            }
        };

        let pid = child.id();
        let kind_label = match def.kind {
            ScriptKind::Service => "service",
            ScriptKind::Script => "script",
        };
        let ledger_id = pid.and_then(|p| {
            self.ledger
                .register_helper(
                    "workspace-script",
                    kind_label,
                    p,
                    &resolved_program,
                    &final_args,
                )
                .ok()
                .map(|r| r.id)
        });

        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let stop_token = CancellationToken::new();
        let done_notify = Arc::new(Notify::new());
        let finished = Arc::new(AtomicBool::new(false));
        let now = now_iso();
        let initial_health =
            if def.kind == ScriptKind::Service && allocated_port.is_some_and(|p| p > 0) {
                Some(ScriptHealthState::Pending)
            } else {
                None
            };

        let entry = ScriptStatusEntry {
            name: def.name.clone(),
            kind: Some(def.kind),
            status: ScriptLifecycleState::Running,
            command: Some(def.command.clone()),
            port: allocated_port,
            pid,
            health: initial_health,
            health_detail: None,
            exit_code: None,
            error: None,
            started_at: Some(now.clone()),
            updated_at: Some(now),
            tunnel: None,
        };

        let output_ring = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let ring = guard
                .entries
                .get(&key)
                .map(|r| Arc::clone(&r.output))
                .unwrap_or_else(|| {
                    Arc::new(Mutex::new(BoundedOutputRing::new(self.output_max_bytes)))
                });
            ring.lock().unwrap_or_else(|e| e.into_inner()).clear();
            guard.entries.insert(
                key.clone(),
                RuntimeScriptEntry {
                    entry: entry.clone(),
                    output: Arc::clone(&ring),
                    generation,
                    stop_token: Some(stop_token.clone()),
                    done_notify: Some(Arc::clone(&done_notify)),
                    finished: Some(Arc::clone(&finished)),
                    ledger_id: ledger_id.clone(),
                    exposure_id: None,
                    health_started_at: initial_health.map(|_| Instant::now()),
                    consecutive_failures: 0,
                },
            );
            ring
        };

        self.emit_workspace_update(workspace_id, &loaded.defs);

        let stdout_task = child.stdout.take().map(|mut reader| {
            let ring = Arc::clone(&output_ring);
            let output_tx = self.output_events_tx.clone();
            let out_ws_id = workspace_id.to_owned();
            let out_script_name = script_name.to_owned();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let slice = &buf[..n];
                    let snap = {
                        let mut guard = ring.lock().unwrap_or_else(|e| e.into_inner());
                        guard.push(slice);
                        guard.snapshot()
                    };
                    let chunk = String::from_utf8_lossy(slice).into_owned();
                    if !chunk.is_empty() {
                        let _ = output_tx.send(ScriptOutputUpdatePayload {
                            workspace_id: out_ws_id.clone(),
                            script_name: out_script_name.clone(),
                            chunk,
                            text: snap.text,
                            truncated: snap.truncated,
                        });
                    }
                }
            })
        });
        let stderr_task = child.stderr.take().map(|mut reader| {
            let ring = Arc::clone(&output_ring);
            let output_tx = self.output_events_tx.clone();
            let out_ws_id = workspace_id.to_owned();
            let out_script_name = script_name.to_owned();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let slice = &buf[..n];
                    let snap = {
                        let mut guard = ring.lock().unwrap_or_else(|e| e.into_inner());
                        guard.push(slice);
                        guard.snapshot()
                    };
                    let chunk = String::from_utf8_lossy(slice).into_owned();
                    if !chunk.is_empty() {
                        let _ = output_tx.send(ScriptOutputUpdatePayload {
                            workspace_id: out_ws_id.clone(),
                            script_name: out_script_name.clone(),
                            chunk,
                            text: snap.text,
                            truncated: snap.truncated,
                        });
                    }
                }
            })
        });

        let mgr = Arc::clone(self);
        let ws_id = workspace_id.to_owned();
        let defs_snapshot = loaded.defs.clone();
        tokio::spawn(async move {
            let mut stopped_by_request = false;
            let exit_status = tokio::select! {
                status = child.wait() => status.ok(),
                _ = stop_token.cancelled() => {
                    stopped_by_request = true;
                    terminate_child_gracefully(&mut child).await;
                    if let Some(ref lid) = ledger_id {
                        mgr.ledger.terminate_helper_job(lid);
                    }
                    None
                }
            };

            // Drain pipe readers briefly so final output is captured in the ring buffer.
            if let Some(t) = stdout_task {
                let _ = tokio::time::timeout(Duration::from_millis(250), t).await;
            }
            if let Some(t) = stderr_task {
                let _ = tokio::time::timeout(Duration::from_millis(250), t).await;
            }

            if let Some(ref lid) = ledger_id {
                let _ = mgr.ledger.remove(lid);
            }

            let exposure_to_close = {
                let mut guard = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
                let exp_id = if let Some(rt) = guard.entries.get_mut(&key)
                    && rt.generation == generation
                {
                    rt.stop_token = None;
                    rt.ledger_id = None;
                    rt.entry.pid = None;
                    rt.entry.health = None;
                    rt.entry.health_detail = None;
                    rt.health_started_at = None;
                    rt.consecutive_failures = 0;
                    if stopped_by_request {
                        rt.entry.status = ScriptLifecycleState::Stopped;
                        rt.entry.exit_code = None;
                        rt.entry.error = None;
                        rt.entry.tunnel = None;
                    } else {
                        let code = exit_status.and_then(|s| s.code());
                        rt.entry.exit_code = code;
                        if exit_status.is_some_and(|s| s.success()) {
                            rt.entry.status = ScriptLifecycleState::Exited;
                            rt.entry.error = None;
                        } else {
                            rt.entry.status = ScriptLifecycleState::Failed;
                            rt.entry.error = Some(match code {
                                Some(c) => format!("process exited with code {c}"),
                                None => "process terminated unexpectedly".to_owned(),
                            });
                        }
                    }
                    rt.entry.updated_at = Some(now_iso());
                    rt.exposure_id.take()
                } else {
                    None
                };

                if guard.reserved_ports.iter().any(|(_, owner)| owner == &key) {
                    guard.reserved_ports.retain(|_, owner| owner != &key);
                }
                exp_id
            };

            if let Some(exp_id) = exposure_to_close {
                let _ = mgr.tunnels.close_exposure(&exp_id).await;
                let mut guard = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rt) = guard.entries.get_mut(&key)
                    && rt.generation == generation
                {
                    rt.entry.tunnel = None;
                    rt.entry.updated_at = Some(now_iso());
                }
            }

            mgr.emit_workspace_update(&ws_id, &defs_snapshot);

            finished.store(true, Ordering::Release);
            done_notify.notify_waiters();
        });

        Ok(entry)
    }

    /// Stops a running workspace script or service and automatically closes any attached tunnel.
    pub async fn stop_script(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
    ) -> Result<ScriptStatusEntry, ScriptError> {
        let workspace = self
            .workspaces
            .get(workspace_id)
            .map_err(|_| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?
            .ok_or_else(|| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?;
        let loaded = load_workspace_scripts(&workspace);
        let key = (workspace_id.to_owned(), script_name.to_owned());

        let (stop_token, done_notify, finished, exposure_id) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rt) = guard.entries.get_mut(&key) else {
                return Err(ScriptError::NotRunning(script_name.to_owned()));
            };
            let Some(tok) = rt.stop_token.clone() else {
                return Err(ScriptError::NotRunning(script_name.to_owned()));
            };
            rt.entry.status = ScriptLifecycleState::Stopping;
            rt.entry.updated_at = Some(now_iso());
            (
                tok,
                rt.done_notify.clone(),
                rt.finished.clone(),
                rt.exposure_id.clone(),
            )
        };

        self.emit_workspace_update(workspace_id, &loaded.defs);

        // Close tunnel eagerly if still open (idempotent with exit task cleanup).
        if let Some(exp_id) = exposure_id {
            let _ = self.tunnels.close_exposure(&exp_id).await;
        }

        stop_token.cancel();
        if let (Some(notify), Some(done)) = (done_notify, finished) {
            while !done.load(Ordering::Acquire) {
                notify.notified().await;
            }
        }

        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .get(&key)
            .map(|r| r.entry.clone())
            .ok_or_else(|| ScriptError::NotRunning(script_name.to_owned()))
    }

    /// Stops every active script or service tracked for `workspace_id`, even if its
    /// declaration has already been removed from `lyrel.json` / `paseo.json`.
    pub async fn stop_all_for_workspace(self: &Arc<Self>, workspace_id: &str) {
        let active_names: Vec<String> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .iter()
                .filter_map(|((ws_id, name), rt)| {
                    if ws_id == workspace_id && rt.stop_token.is_some() {
                        Some(name.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };

        for name in active_names {
            if let Err(ScriptError::WorkspaceNotFound(_)) = self.stop_script(workspace_id, &name).await
            {
                let key = (workspace_id.to_owned(), name);
                let fallback = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.entries.get_mut(&key).and_then(|rt| {
                        let tok = rt.stop_token.clone()?;
                        rt.entry.status = ScriptLifecycleState::Stopping;
                        rt.entry.updated_at = Some(now_iso());
                        Some((
                            tok,
                            rt.done_notify.clone(),
                            rt.finished.clone(),
                            rt.exposure_id.clone(),
                        ))
                    })
                };
                if let Some((tok, done_notify, finished, exposure_id)) = fallback {
                    if let Some(exp_id) = exposure_id {
                        let _ = self.tunnels.close_exposure(&exp_id).await;
                    }
                    tok.cancel();
                    if let (Some(notify), Some(done)) = (done_notify, finished) {
                        while !done.load(Ordering::Acquire) {
                            notify.notified().await;
                        }
                    }
                }
            }
        }
    }

    /// Opens a public tunnel targeting `127.0.0.1:<port>` for a running **Service**.
    pub async fn open_service_tunnel(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
        provider_id: &str,
    ) -> Result<WorkspaceScriptTunnel, ScriptError> {
        self.ensure_monitors_started();

        let workspace = self
            .workspaces
            .get(workspace_id)
            .map_err(|_| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?
            .ok_or_else(|| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?;
        let loaded = load_workspace_scripts(&workspace);
        let def = loaded
            .defs
            .get(script_name)
            .cloned()
            .ok_or_else(|| ScriptError::ScriptNotFound(script_name.to_owned()))?;
        if def.kind != ScriptKind::Service {
            return Err(ScriptError::NotAService(script_name.to_owned()));
        }

        let key = (workspace_id.to_owned(), script_name.to_owned());
        let (port, existing_exp, generation) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rt) = guard.entries.get(&key) else {
                return Err(ScriptError::NotRunning(script_name.to_owned()));
            };
            if rt.entry.status != ScriptLifecycleState::Running {
                return Err(ScriptError::NotRunning(script_name.to_owned()));
            }
            let Some(p) = rt.entry.port.filter(|&p| p > 0) else {
                return Err(ScriptError::NoPortAllocated(script_name.to_owned()));
            };
            (p, rt.exposure_id.clone(), rt.generation)
        };

        if let Some(old_id) = existing_exp {
            let _ = self.tunnels.close_exposure(&old_id).await;
        }

        let exposure_id = format!("ws-script-{}", Uuid::new_v4().simple());
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = guard.entries.get_mut(&key)
                && rt.generation == generation
                && rt.entry.status == ScriptLifecycleState::Running
            {
                rt.exposure_id = Some(exposure_id.clone());
            } else {
                return Err(ScriptError::NotRunning(script_name.to_owned()));
            }
        }

        let target = TunnelExposureTarget {
            host: "127.0.0.1".to_owned(),
            port,
            label: Some(format!("{workspace_id}:{script_name}")),
            slug: None,
        };
        let exposure = match self
            .tunnels
            .open_exposure(Some(exposure_id.clone()), provider_id, target)
            .await
        {
            Ok(exp) => exp,
            Err(err) => {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rt) = guard.entries.get_mut(&key)
                    && rt.generation == generation
                    && rt.exposure_id.as_deref() == Some(exposure_id.as_str())
                {
                    rt.exposure_id = None;
                }
                return Err(ScriptError::Tunnel(err));
            }
        };

        // Guard against the service stopping/exiting while the tunnel was opening.
        let still_running = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = guard.entries.get_mut(&key)
                && rt.generation == generation
                && rt.entry.status == ScriptLifecycleState::Running
            {
                rt.exposure_id = Some(exposure.id.clone());
                rt.entry.tunnel = Some(to_script_tunnel(&exposure));
                rt.entry.updated_at = Some(now_iso());
                true
            } else {
                false
            }
        };
        if !still_running {
            let _ = self.tunnels.close_exposure(&exposure.id).await;
            return Err(ScriptError::NotRunning(script_name.to_owned()));
        }

        self.emit_workspace_update(workspace_id, &loaded.defs);
        Ok(to_script_tunnel(&exposure))
    }

    /// Closes the public tunnel attached to a workspace service, if any.
    pub async fn close_service_tunnel(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
    ) -> Result<Option<WorkspaceScriptTunnel>, ScriptError> {
        let workspace = self
            .workspaces
            .get(workspace_id)
            .map_err(|_| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?
            .ok_or_else(|| ScriptError::WorkspaceNotFound(workspace_id.to_owned()))?;
        let loaded = load_workspace_scripts(&workspace);
        let key = (workspace_id.to_owned(), script_name.to_owned());

        let exposure_id = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .get_mut(&key)
                .and_then(|rt| rt.exposure_id.take())
        };

        let Some(exp_id) = exposure_id else {
            return Ok(None);
        };
        let _ = self.tunnels.close_exposure(&exp_id).await;

        let updated = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.entries.get_mut(&key).map(|rt| {
                rt.entry.tunnel = None;
                rt.entry.updated_at = Some(now_iso());
                rt.entry.tunnel.clone()
            })
        };

        self.emit_workspace_update(workspace_id, &loaded.defs);
        Ok(updated.flatten())
    }

    /// Gracefully stops all running scripts/services and closes their tunnels.
    pub async fn shutdown(&self) {
        struct ActiveShutdown {
            stop_token: CancellationToken,
            done_notify: Option<Arc<Notify>>,
            finished: Option<Arc<AtomicBool>>,
            exposure_id: Option<String>,
        }

        self.shutdown.cancel();
        let active: Vec<ActiveShutdown> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .values_mut()
                .filter_map(|rt| {
                    let stop_token = rt.stop_token.clone()?;
                    Some(ActiveShutdown {
                        stop_token,
                        done_notify: rt.done_notify.clone(),
                        finished: rt.finished.clone(),
                        exposure_id: rt.exposure_id.take(),
                    })
                })
                .collect()
        };

        for item in &active {
            if let Some(id) = &item.exposure_id {
                let _ = self.tunnels.close_exposure(id).await;
            }
        }
        for item in active {
            item.stop_token.cancel();
            if let (Some(n), Some(d)) = (item.done_notify, item.finished) {
                while !d.load(Ordering::Acquire) {
                    n.notified().await;
                }
            }
        }
    }

    async fn allocate_and_reserve_port(
        &self,
        key: &ScriptKey,
        def: &ParsedScriptDef,
        loaded: &LoadedWorkspaceScripts,
        workspace_id: &str,
    ) -> Result<Option<u16>, ScriptError> {
        let _guard = self.port_lock.lock().await;

        // 1. Explicit per-service port.
        if let Some(port) = def.explicit_port {
            if self.try_reserve_port(key, port) {
                return Ok(Some(port));
            }
            return Err(ScriptError::PortAllocationFailed(format!(
                "explicit port {port} for service '{}' is unavailable",
                def.name
            )));
        }

        // 2. worktree.servicePorts.portScript (shell: false).
        if let Some(ref script_cmd) = loaded.port_script {
            match run_port_script(
                &self.ledger,
                script_cmd,
                &loaded.cwd,
                &loaded.repo_root,
                workspace_id,
                &def.name,
            )
            .await
            {
                Ok(port) => {
                    if self.try_reserve_port(key, port) {
                        return Ok(Some(port));
                    }
                    let msg = format!(
                        "worktree.servicePorts.portScript returned unavailable port {port} for '{}'",
                        def.name
                    );
                    self.push_warning(workspace_id, msg.clone());
                    if loaded.range.is_none() {
                        return Err(ScriptError::PortAllocationFailed(msg));
                    }
                }
                Err(reason) => {
                    self.push_warning(
                        workspace_id,
                        format!("worktree.servicePorts.portScript failed: {reason}"),
                    );
                    if loaded.range.is_none() {
                        return Err(ScriptError::PortAllocationFailed(reason));
                    }
                }
            }
        }

        // 3. worktree.servicePorts.range (inclusive 1..=65535 with TCP bind check).
        // Prefer ports not explicitly claimed by sibling services in the same workspace.
        if let Some((start, end)) = loaded.range {
            let claimed_by_siblings: Vec<u16> = loaded
                .defs
                .values()
                .filter(|other| other.name != def.name && other.kind == ScriptKind::Service)
                .filter_map(|other| other.explicit_port)
                .collect();
            for port in start..=end {
                if !claimed_by_siblings.contains(&port) && self.try_reserve_port(key, port) {
                    return Ok(Some(port));
                }
            }
            for port in start..=end {
                if claimed_by_siblings.contains(&port) && self.try_reserve_port(key, port) {
                    return Ok(Some(port));
                }
            }
            return Err(ScriptError::PortAllocationFailed(format!(
                "no free port available in range {start}-{end} for service '{}'",
                def.name
            )));
        }

        // 4. Default dynamic free port allocation (matches Paseo `findFreePort()`).
        for _ in 0..8 {
            if let Ok(listener) = TcpListener::bind(("127.0.0.1", 0))
                && let Ok(addr) = listener.local_addr()
            {
                let port = addr.port();
                drop(listener);
                if self.try_reserve_port(key, port) {
                    return Ok(Some(port));
                }
            }
        }

        Err(ScriptError::PortAllocationFailed(format!(
            "failed to allocate ephemeral port for service '{}'",
            def.name
        )))
    }

    fn collect_peer_service_envs(
        &self,
        workspace_id: &str,
        defs: &BTreeMap<String, ParsedScriptDef>,
        current_script_name: &str,
        current_port: Option<u16>,
    ) -> BTreeMap<String, String> {
        let mut envs = BTreeMap::new();
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (name, def) in defs {
            if def.kind != ScriptKind::Service {
                continue;
            }
            let port = if name == current_script_name {
                current_port
            } else {
                guard
                    .entries
                    .get(&(workspace_id.to_owned(), name.clone()))
                    .and_then(|rt| rt.entry.port)
                    .or(def.explicit_port)
            };
            if let Some(p) = port.filter(|&p| p > 0) {
                let norm = normalize_service_env_name(name);
                if !norm.is_empty() {
                    let url = format!("http://localhost:{p}");
                    envs.insert(format!("PASEO_SERVICE_{norm}_PORT"), p.to_string());
                    envs.insert(format!("PASEO_SERVICE_{norm}_URL"), url.clone());
                    envs.insert(format!("LYREL_SERVICE_{norm}_PORT"), p.to_string());
                    envs.insert(format!("LYREL_SERVICE_{norm}_URL"), url);
                }
            }
        }
        envs
    }

    fn try_reserve_port(&self, key: &ScriptKey, port: u16) -> bool {
        if port == 0 {
            return false;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(owner) = guard.reserved_ports.get(&port)
            && owner != key
        {
            return false;
        }
        if TcpListener::bind(("127.0.0.1", port)).is_err() {
            return false;
        }
        guard.reserved_ports.insert(port, key.clone());
        true
    }

    fn release_port_if_owned(&self, key: &ScriptKey) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reserved_ports
            .retain(|_, owner| owner != key);
    }

    fn push_warning(&self, workspace_id: &str, warning: String) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let list = guard.warnings.entry(workspace_id.to_owned()).or_default();
        if !list.contains(&warning) {
            list.push(warning);
        }
    }

    async fn run_health_probe_sweep(&self) {
        let targets: Vec<(ScriptKey, u64, u16, Instant)> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .iter()
                .filter_map(|(key, rt)| {
                    if rt.entry.kind != Some(ScriptKind::Service)
                        || rt.entry.status != ScriptLifecycleState::Running
                    {
                        return None;
                    }
                    let port = rt.entry.port.filter(|&p| p > 0)?;
                    let started_at = rt.health_started_at?;
                    Some((key.clone(), rt.generation, port, started_at))
                })
                .collect()
        };

        let mut changed_workspaces = Vec::new();
        for (key, generation, port, started_at) in targets {
            let probe_res = tokio::time::timeout(
                self.health_config.probe_timeout,
                TcpStream::connect(("127.0.0.1", port)),
            )
            .await;
            let (ok, err_detail) = match probe_res {
                Ok(Ok(_stream)) => (true, None),
                Ok(Err(err)) => (
                    false,
                    Some(format!("TCP 127.0.0.1:{port} probe failed: {err}")),
                ),
                Err(_) => (
                    false,
                    Some(format!(
                        "TCP 127.0.0.1:{port} probe timed out after {}ms",
                        self.health_config.probe_timeout.as_millis()
                    )),
                ),
            };
            let in_grace = started_at.elapsed() < self.health_config.startup_grace;

            let changed = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(rt) = guard.entries.get_mut(&key) else {
                    continue;
                };
                if rt.generation != generation
                    || rt.entry.status != ScriptLifecycleState::Running
                    || rt.entry.kind != Some(ScriptKind::Service)
                {
                    continue;
                }
                let prev_health = rt.entry.health;
                let prev_detail = rt.entry.health_detail.clone();
                if ok {
                    rt.consecutive_failures = 0;
                    rt.entry.health = Some(ScriptHealthState::Healthy);
                    rt.entry.health_detail = None;
                } else if !in_grace {
                    rt.consecutive_failures = rt.consecutive_failures.saturating_add(1);
                    if rt.consecutive_failures >= self.health_config.failure_threshold.max(1) {
                        rt.entry.health = Some(ScriptHealthState::Unhealthy);
                        rt.entry.health_detail = err_detail;
                    }
                }
                if rt.entry.health != prev_health || rt.entry.health_detail != prev_detail {
                    rt.entry.updated_at = Some(now_iso());
                    true
                } else {
                    false
                }
            };

            if changed && !changed_workspaces.contains(&key.0) {
                changed_workspaces.push(key.0);
            }
        }

        for ws_id in changed_workspaces {
            if let Ok(Some(ws)) = self.workspaces.get(&ws_id) {
                let loaded = load_workspace_scripts(&ws);
                self.emit_workspace_update(&ws_id, &loaded.defs);
            }
        }
    }

    fn sync_tunnel_exposure(&self, exposure: &TunnelExposure) {
        let matched_ws = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut ws_id = None;
            for ((w, _), rt) in guard.entries.iter_mut() {
                if rt.exposure_id.as_deref() == Some(exposure.id.as_str()) {
                    if exposure.state == TunnelExposureState::Closed {
                        rt.entry.tunnel = None;
                        rt.exposure_id = None;
                    } else {
                        rt.entry.tunnel = Some(to_script_tunnel(exposure));
                    }
                    rt.entry.updated_at = Some(now_iso());
                    ws_id = Some(w.clone());
                    break;
                }
            }
            ws_id
        };

        if let Some(ws_id) = matched_ws
            && let Ok(Some(ws)) = self.workspaces.get(&ws_id)
        {
            let loaded = load_workspace_scripts(&ws);
            self.emit_workspace_update(&ws_id, &loaded.defs);
        }
    }

    fn emit_workspace_update(&self, workspace_id: &str, defs: &BTreeMap<String, ParsedScriptDef>) {
        let payload = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let scripts = build_workspace_snapshot(defs, &guard.entries, workspace_id);
            let dedup: Vec<DedupScriptEntry> = scripts.iter().map(DedupScriptEntry::from).collect();
            if guard.last_emitted.get(workspace_id) == Some(&dedup) {
                return;
            }
            guard.last_emitted.insert(workspace_id.to_owned(), dedup);
            ScriptStatusUpdatePayload {
                workspace_id: workspace_id.to_owned(),
                scripts,
            }
        };
        let _ = self.events_tx.send(payload);
    }
}

fn build_workspace_snapshot(
    defs: &BTreeMap<String, ParsedScriptDef>,
    entries: &HashMap<ScriptKey, RuntimeScriptEntry>,
    workspace_id: &str,
) -> Vec<ScriptStatusEntry> {
    let mut out = Vec::with_capacity(defs.len());
    for (name, def) in defs {
        let key = (workspace_id.to_owned(), name.clone());
        if let Some(rt) = entries.get(&key) {
            let mut e = rt.entry.clone();
            e.kind = Some(def.kind);
            if e.command.is_none() {
                e.command = Some(def.command.clone());
            }
            out.push(e);
        } else {
            out.push(ScriptStatusEntry {
                name: def.name.clone(),
                kind: Some(def.kind),
                status: ScriptLifecycleState::Stopped,
                command: Some(def.command.clone()),
                port: def.explicit_port,
                pid: None,
                health: None,
                health_detail: None,
                exit_code: None,
                error: None,
                started_at: None,
                updated_at: None,
                tunnel: None,
            });
        }
    }
    out
}

fn load_workspace_scripts(workspace: &WorkspaceRecord) -> LoadedWorkspaceScripts {
    let cwd = PathBuf::from(&workspace.cwd);
    let repo_root = workspace
        .repo_root
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| cwd.clone());

    let config_root = if resolve_active_config_file(&cwd).is_some() {
        &cwd
    } else if resolve_active_config_file(&repo_root).is_some() {
        &repo_root
    } else {
        &cwd
    };

    let loaded = match read_project_config(config_root) {
        Ok(l) => l,
        Err(err) => {
            return LoadedWorkspaceScripts {
                repo_root,
                cwd,
                defs: BTreeMap::new(),
                range: None,
                port_script: None,
                warnings: vec![format!("failed to read project config: {err:?}")],
            };
        }
    };

    let mut warnings = loaded.warnings;
    let mut defs = BTreeMap::new();

    if let Some(ref norm) = loaded.normalized {
        for (name, raw) in &norm.scripts {
            let kind = match raw.kind.as_ref().and_then(Value::as_str) {
                Some(s) if s.trim().eq_ignore_ascii_case("service") => ScriptKind::Service,
                _ => ScriptKind::Script,
            };
            let command = match raw.command.as_ref().and_then(Value::as_str) {
                Some(s) if !s.trim().is_empty() => s.trim().to_owned(),
                _ => {
                    warnings.push(format!("scripts.{name}.command: expected non-empty string"));
                    continue;
                }
            };
            let explicit_port = match &raw.port {
                None | Some(Value::Null) => None,
                Some(Value::Number(n)) => match n.as_u64() {
                    Some(p) if (1..=65_535).contains(&p) => Some(p as u16),
                    _ => {
                        warnings.push(format!(
                            "scripts.{name}.port: expected integer TCP port in 1..=65535"
                        ));
                        None
                    }
                },
                Some(_) => {
                    warnings.push(format!(
                        "scripts.{name}.port: expected integer TCP port in 1..=65535"
                    ));
                    None
                }
            };
            defs.insert(
                name.clone(),
                ParsedScriptDef {
                    name: name.clone(),
                    kind,
                    command,
                    explicit_port,
                },
            );
        }
    }

    let (range, port_script) = extract_service_ports(
        loaded.normalized.as_ref().and_then(|n| n.worktree.as_ref()),
        loaded.config.as_ref(),
        &mut warnings,
    );

    LoadedWorkspaceScripts {
        repo_root,
        cwd,
        defs,
        range,
        port_script,
        warnings,
    }
}

fn extract_service_ports(
    worktree_norm: Option<&lyrel_protocol::project_config::WorktreeConfigNormalized>,
    wire: Option<&lyrel_protocol::project_config::ProjectConfigWire>,
    warnings: &mut Vec<String>,
) -> (Option<(u16, u16)>, Option<String>) {
    if let Some(sp) = worktree_norm.and_then(|w| w.service_ports.as_ref()) {
        let range = sp.range.as_deref().and_then(|r| parse_port_range(r).ok());
        return (range, sp.port_script.clone());
    }

    // Fallback independent parsing when one field in raw `worktree.servicePorts` was corrupt
    // so a sibling valid field (`range` or `portScript`) continues to function.
    let Some(raw_sp) = wire
        .and_then(|w| w.worktree.as_ref())
        .and_then(|wf| wf.as_object())
        .and_then(|obj| obj.service_ports.as_ref())
        .and_then(Value::as_object)
    else {
        return (None, None);
    };

    let range = match raw_sp.get("range") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match parse_port_range(s) {
            Ok(r) => Some(r),
            Err(reason) => {
                warnings.push(format!("worktree.servicePorts.range: {reason}"));
                None
            }
        },
        Some(_) => {
            warnings.push("worktree.servicePorts.range: expected string".to_owned());
            None
        }
    };
    let port_script = match raw_sp.get("portScript") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Some(_) => {
            warnings.push("worktree.servicePorts.portScript: expected non-empty string".to_owned());
            None
        }
    };
    (range, port_script)
}

fn parse_port_range(raw: &str) -> Result<(u16, u16), &'static str> {
    let trimmed = raw.trim();
    let (start_s, end_s) = trimmed
        .split_once('-')
        .ok_or("expected inclusive TCP port range formatted as 'start-end'")?;
    let start: u32 = start_s.parse().map_err(|_| "invalid start port")?;
    let end: u32 = end_s.parse().map_err(|_| "invalid end port")?;
    if start < 1 || end > 65_535 || start > end {
        return Err("expected TCP ports in 1..=65535 with start <= end");
    }
    Ok((start as u16, end as u16))
}

async fn run_port_script(
    ledger: &ManagedProcessLedger,
    raw_command: &str,
    cwd: &Path,
    repo_root: &Path,
    workspace_id: &str,
    script_name: &str,
) -> Result<u16, String> {
    let argv = split_command_argv(raw_command);
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| "portScript command is empty".to_owned())?;
    let resolved_program = resolve_command_program(program, cwd);
    let branch_name = crate::git_cli::current_branch(cwd);

    let mut std_cmd = ledger.build_command(&resolved_program, args);
    std_cmd
        .current_dir(cwd)
        .env("LYREL_WORKSPACE_ID", workspace_id)
        .env("LYREL_WORKTREE_PATH", cwd)
        .env("LYREL_REPO_ROOT", repo_root)
        .env("LYREL_SCRIPT_NAME", script_name)
        .env("PASEO_WORKSPACE_ID", workspace_id)
        .env("PASEO_WORKTREE_PATH", cwd)
        .env("PASEO_ROOT_PATH", repo_root)
        .env("PASEO_SCRIPTNAME", script_name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ref branch) = branch_name {
        std_cmd
            .env("LYREL_BRANCH_NAME", branch)
            .env("PASEO_BRANCH_NAME", branch);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut cmd = TokioCommand::from(std_cmd);
    cmd.kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn portScript: {err}"))?;

    let mut stdout_pipe = child.stdout.take();
    let stdout_fut = async move {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let mut chunk = [0u8; 512];
            while let Ok(n) = r.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let take = n.min(MAX_PORT_SCRIPT_OUTPUT_BYTES.saturating_sub(buf.len()));
                buf.extend_from_slice(&chunk[..take]);
            }
        }
        buf
    };

    let (status, stdout_bytes) = tokio::time::timeout(DEFAULT_PORT_SCRIPT_TIMEOUT, async {
        let (out, st) = tokio::join!(stdout_fut, child.wait());
        (st, out)
    })
    .await
    .map_err(|_| {
        let _ = child.start_kill();
        format!(
            "portScript timed out after {}ms",
            DEFAULT_PORT_SCRIPT_TIMEOUT.as_millis()
        )
    })?;

    let status = status.map_err(|err| format!("portScript wait failed: {err}"))?;
    if !status.success() {
        return Err(format!("portScript exited with status {status}"));
    }
    let text = String::from_utf8_lossy(&stdout_bytes);
    let trimmed = text.trim();
    let port: u32 = trimmed
        .parse()
        .map_err(|_| format!("portScript output '{trimmed}' is not a valid port integer"))?;
    if !(1..=65_535).contains(&port) {
        return Err(format!("portScript returned out-of-range port {port}"));
    }
    Ok(port as u16)
}

async fn terminate_child_gracefully(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: sends SIGTERM to our own live child process handle.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        if tokio::time::timeout(Duration::from_millis(500), child.wait())
            .await
            .is_ok()
        {
            return;
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn to_script_tunnel(exposure: &TunnelExposure) -> WorkspaceScriptTunnel {
    WorkspaceScriptTunnel {
        exposure_id: exposure.id.clone(),
        provider_id: exposure.provider_id.clone(),
        state: exposure.state,
        url: exposure.url.clone(),
        stability: exposure.stability,
        detail: exposure.detail.clone(),
        error: exposure.error.clone(),
    }
}

fn normalize_service_env_name(script_name: &str) -> String {
    let mut out = String::with_capacity(script_name.len());
    let mut prev_underscore = true;
    for ch in script_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::DaemonDatabase;
    use crate::git_cli::{GitRunOptions, run_git_checked};
    use tempfile::TempDir;

    #[test]
    fn bounded_output_ring_evicts_oldest_and_preserves_utf8_boundaries() {
        let mut ring = BoundedOutputRing::new(64);
        let multi = "你好世界-".repeat(12);
        ring.push(multi.as_bytes());
        let snap = ring.snapshot();
        assert!(snap.truncated);
        assert!(snap.text.len() <= 64);
        assert!(snap.text.ends_with("你好世界-"));
    }

    #[test]
    fn parse_port_range_validates_bounds_and_order() {
        assert_eq!(parse_port_range("3000-3010"), Ok((3000, 3010)));
        assert_eq!(parse_port_range("1-65535"), Ok((1, 65535)));
        assert!(parse_port_range("0-100").is_err());
        assert!(parse_port_range("3010-3000").is_err());
        assert!(parse_port_range("100-70000").is_err());
        assert!(parse_port_range("abc").is_err());
    }

    #[test]
    fn normalize_service_env_name_matches_paseo_convention() {
        assert_eq!(normalize_service_env_name("api-server"), "API_SERVER");
        assert_eq!(normalize_service_env_name("--web.app--"), "WEB_APP");
        assert_eq!(normalize_service_env_name("worker1"), "WORKER1");
    }

    #[tokio::test]
    async fn untrusted_worktree_blocks_start_script_and_service_without_ports_gets_ephemeral() {
        let tmp = TempDir::new().expect("temp dir");
        let db = Arc::new(DaemonDatabase::open(&tmp.path().join("daemon.sqlite")).unwrap());
        let workspaces = Arc::new(WorkspaceRegistry::new(db));
        let ledger = Arc::new(ManagedProcessLedger::system(tmp.path()));
        let tunnels = Arc::new(TunnelManager::new(Arc::clone(&ledger)));
        let mgr = Arc::new(WorkspaceScriptManager::new(
            Arc::clone(&workspaces),
            ledger,
            tunnels,
            HealthMonitorConfig::default(),
        ));

        // 1. Untrusted git worktree must block start_script cleanly.
        let untrusted_dir = tmp.path().join("untrusted-repo");
        std::fs::create_dir_all(&untrusted_dir).unwrap();
        run_git_checked(
            ["init", "-b", "main"],
            GitRunOptions {
                cwd: Some(&untrusted_dir),
                ..Default::default()
            },
        )
        .unwrap();
        run_git_checked(
            ["config", "worktree.untrusted", "true"],
            GitRunOptions {
                cwd: Some(&untrusted_dir),
                ..Default::default()
            },
        )
        .unwrap();
        std::fs::write(
            untrusted_dir.join("lyrel.json"),
            serde_json::to_vec(&serde_json::json!({
                "scripts": { "check": { "command": "git --version" } }
            }))
            .unwrap(),
        )
        .unwrap();
        let ws_untrusted = workspaces
            .create_directory_workspace(None, &untrusted_dir, None, false, false)
            .unwrap();
        let err = mgr
            .start_script(&ws_untrusted.workspace_id, "check")
            .await
            .expect_err("untrusted worktree must block script");
        assert_eq!(err.code(), "untrusted_worktree");

        // 2. Service without servicePorts / explicit port gets an ephemeral free port automatically.
        let trusted_dir = tmp.path().join("trusted-repo");
        std::fs::create_dir_all(&trusted_dir).unwrap();
        #[cfg(windows)]
        let svc_cmd = {
            let cmd_file = trusted_dir.join("dev.cmd");
            std::fs::write(
                &cmd_file,
                "@echo off\r\necho PASEO_PORT=%PASEO_PORT%\r\necho PASEO_URL=%PASEO_URL%\r\nping -n 3 127.0.0.1 >nul\r\n",
            )
            .unwrap();
            "./dev"
        };
        #[cfg(not(windows))]
        let svc_cmd = "sleep 2";

        std::fs::write(
            trusted_dir.join("lyrel.json"),
            serde_json::to_vec(&serde_json::json!({
                "scripts": {
                    "web": { "type": "service", "command": svc_cmd }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let ws_trusted = workspaces
            .create_directory_workspace(None, &trusted_dir, None, false, false)
            .unwrap();
        let started = mgr
            .start_script(&ws_trusted.workspace_id, "web")
            .await
            .expect("service without servicePorts should allocate ephemeral port");
        assert!(started.port.is_some_and(|p| p > 0), "{started:?}");
        let _ = mgr.stop_script(&ws_trusted.workspace_id, "web").await;
        mgr.shutdown().await;
    }
}
