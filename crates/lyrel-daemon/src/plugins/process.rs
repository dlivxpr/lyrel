//! Controlled plugin subprocess spawning, async stdio framing, and lifecycle supervision.
//!
//! Spawns exclusively with `shell: false` via [`ManagedProcessLedger::build_command`], registers
//! every subprocess immediately in [`ManagedProcessLedger`], reuses
//! `lyrel_plugin_sdk::frame` wire constants and framing layout, performs the 3-step
//! `HostHello -> PluginHello -> HostReady` handshake, and guarantees raw binary frames are never
//! stringified into logs.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use lyrel_plugin_sdk::extensions::{PluginNotificationInput, PluginRegistration};
use lyrel_plugin_sdk::frame::{
    IPC_KIND_BINARY, IPC_KIND_CONTROL_JSON, IpcFrame, IpcFrameError, MAX_IPC_FRAME_BYTES,
};
use lyrel_plugin_sdk::protocol::{
    HostInfo, IpcControlMessage, PLUGIN_IPC_PROTOCOL_VERSION, PluginSettingsState,
};
use lyrel_protocol::binary::plugin::{PluginFrame, decode_plugin_frame, encode_plugin_frame};
use lyrel_protocol::plugin_manifest::{
    PluginManifest, PluginManifestErrorCode, validate_relative_plugin_path,
};
use lyrel_protocol::session::plugins::PluginLogLevel;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use crate::access::plugin_service_account;
use crate::atomic_fs::ensure_private_dir;
use crate::managed_processes::{
    FORCE_SHUTDOWN_TIMEOUT, GRACEFUL_SHUTDOWN_TIMEOUT, ManagedProcessLedger,
};
use crate::paths::plugins_dir;
use crate::pid_lock::is_pid_running;
use crate::plugins::logs::PluginLogStore;

/// Timeout enforced on the initial `HostHello -> PluginHello -> HostReady` handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Capacity of the bounded outbound IPC frame channel per plugin subprocess.
const OUTBOUND_CHANNEL_CAPACITY: usize = 256;

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Exit reason reported when a plugin subprocess terminates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginExitStatus {
    /// OS exit code when available.
    pub code: Option<i32>,
    /// `true` when termination was initiated intentionally by the host.
    pub intentional: bool,
    /// Human-readable diagnostic summary.
    pub detail: String,
}

/// Callback invoked for non-`Log`, non-`ShutdownAck` JSON control frames from a plugin.
pub type ControlCallback = Arc<dyn Fn(&str, u64, IpcControlMessage) + Send + Sync>;

/// Callback invoked for raw `0x20`–`0x22` binary frames from a plugin (never logged).
pub type BinaryCallback = Arc<dyn Fn(&str, u64, PluginFrame) + Send + Sync>;

/// Callback invoked once when a plugin subprocess terminates.
pub type ExitCallback = Arc<dyn Fn(String, u64, PluginExitStatus) + Send + Sync>;

/// Inbound frame callbacks supplied by [`super::PluginRuntimeService`] so Wave 3 tickets
/// (RPC, binary frames, hooks, notifications) can plug in cleanly without rewriting `process.rs`.
pub struct ProcessCallbacks {
    /// Called for each validated JSON control message that is not `Log` or `ShutdownAck`.
    pub on_control: ControlCallback,
    /// Called for each raw `0x20`–`0x22` binary frame (never stringified into logs).
    pub on_binary: BinaryCallback,
    /// Called once when the subprocess exits or its stdout IPC stream terminates.
    pub on_exit: ExitCallback,
}

/// Handle to one live plugin subprocess instance.
pub struct PluginProcessHandle {
    /// Plugin identifier.
    pub plugin_id: String,
    /// Unique monotonic instance ID distinguishing old vs. swapped instances during `reload`.
    pub instance_id: u64,
    /// Spawned OS process ID.
    pub pid: u32,
    /// Associated [`ManagedProcessLedger`] record ID.
    pub ledger_record_id: String,
    /// Exclusive reserved service account (`plugin:<id>`).
    pub service_account: String,
    /// Cryptographically random token bound exclusively to this running instance.
    pub service_token: String,
    /// Plugin version reported in `PluginHello`.
    pub version: String,
    /// Extension point registration declared in `PluginHello`.
    pub registration: PluginRegistration,
    outbound_tx: mpsc::Sender<IpcFrame>,
    stopping: Arc<AtomicBool>,
    shutdown_ack_tx: Mutex<Option<oneshot::Sender<()>>>,
    shutdown_ack_rx: Mutex<Option<oneshot::Receiver<()>>>,
    kill_tx: Mutex<Option<oneshot::Sender<()>>>,
    exit_rx: watch::Receiver<Option<PluginExitStatus>>,
}

impl PluginProcessHandle {
    /// Enqueues an [`IpcFrame`] onto the subprocess stdin writer task.
    pub async fn send_frame(&self, frame: IpcFrame) -> Result<(), String> {
        self.outbound_tx
            .send(frame)
            .await
            .map_err(|_| format!("plugin '{}' IPC channel closed", self.plugin_id))
    }

    /// Sends a JSON control message to the subprocess.
    pub async fn send_control(&self, msg: IpcControlMessage) -> Result<(), String> {
        self.send_frame(IpcFrame::Control(msg)).await
    }

    /// Sends a raw binary frame (`0x22 Input`) to the subprocess without copying payload JSON.
    pub async fn send_binary(&self, frame: PluginFrame) -> Result<(), String> {
        self.send_frame(IpcFrame::Binary(frame)).await
    }

    /// Returns whether this process instance is still running.
    pub fn is_alive(&self) -> bool {
        self.exit_rx.borrow().is_none()
    }

    /// Requests graceful `Shutdown -> ShutdownAck` termination, escalating to kill after timeout,
    /// and removes the corresponding [`ManagedProcessLedger`] record.
    pub async fn shutdown_graceful(
        &self,
        ledger: &ManagedProcessLedger,
        reason: &str,
        timeout: Duration,
    ) {
        self.stopping.store(true, Ordering::Release);
        let _ = self
            .send_control(IpcControlMessage::Shutdown {
                reason: Some(reason.to_owned()),
            })
            .await;

        let ack_rx = self.shutdown_ack_rx.lock().await.take();
        if let Some(rx) = ack_rx {
            let _ = tokio::time::timeout(timeout.min(GRACEFUL_SHUTDOWN_TIMEOUT), rx).await;
        }

        let mut exit_rx = self.exit_rx.clone();
        if exit_rx.borrow().is_none() {
            let exited_gracefully = tokio::time::timeout(Duration::from_millis(500), async {
                while exit_rx.borrow_and_update().is_none() {
                    if exit_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await
            .is_ok();

            if !exited_gracefully {
                if let Some(kill_tx) = self.kill_tx.lock().await.take() {
                    let _ = kill_tx.send(());
                }
                let _ = tokio::time::timeout(FORCE_SHUTDOWN_TIMEOUT, async {
                    while exit_rx.borrow_and_update().is_none() {
                        if exit_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await;
            }
        }

        let _ = ledger.remove(&self.ledger_record_id);
    }

    /// Convenience helper for forwarding a notification payload type check from IPC tests.
    pub fn parse_notification(
        &self,
        input: PluginNotificationInput,
    ) -> Result<PluginNotificationInput, String> {
        input.validate(&self.plugin_id).map_err(|e| e.to_string())?;
        Ok(input)
    }
}

/// Errors produced while spawning or handshaking a plugin subprocess.
#[derive(Debug, Clone)]
pub struct SpawnError {
    /// Stable error category (`invalid_path`, `spawn_failed`, `handshake_failed`).
    pub kind: SpawnErrorKind,
    /// Human-readable error message.
    pub message: String,
}

/// Machine-readable category for [`SpawnError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnErrorKind {
    /// Server entry escaped `install_dir`, was missing, or failed path validation.
    InvalidPath,
    /// OS process spawn or ledger registration failed.
    SpawnFailed,
    /// Handshake timed out, failed validation, or closed unexpectedly.
    HandshakeFailed,
}

impl SpawnError {
    fn invalid_path(message: impl Into<String>) -> Self {
        Self {
            kind: SpawnErrorKind::InvalidPath,
            message: message.into(),
        }
    }

    fn spawn_failed(message: impl Into<String>) -> Self {
        Self {
            kind: SpawnErrorKind::SpawnFailed,
            message: message.into(),
        }
    }

    fn handshake_failed(message: impl Into<String>) -> Self {
        Self {
            kind: SpawnErrorKind::HandshakeFailed,
            message: message.into(),
        }
    }
}

/// Resolves and confines `entry` strictly inside `install_dir`.
///
/// On Windows, when `field == "server"` and `entry` omits `.exe`, falls back to
/// `<entry>.exe` inside `install_dir` if the exact path is not present.
pub fn resolve_contained_plugin_path(
    install_dir: &Path,
    entry: &str,
    field: &str,
) -> Result<PathBuf, SpawnError> {
    let canonical_root = std::fs::canonicalize(install_dir).map_err(|e| {
        SpawnError::invalid_path(format!(
            "cannot canonicalize plugin root '{}': {e}",
            install_dir.display()
        ))
    })?;

    let resolve_one = |rel: &str| -> Result<PathBuf, SpawnError> {
        validate_relative_plugin_path(rel, PluginManifestErrorCode::InvalidServerEntry, field)
            .map_err(|e| SpawnError::invalid_path(e.message))?;
        let candidate = install_dir.join(rel);
        let canonical_entry = std::fs::canonicalize(&candidate).map_err(|e| {
            SpawnError::invalid_path(format!(
                "plugin {field} '{}' not found at '{}': {e}",
                rel,
                candidate.display()
            ))
        })?;
        if !canonical_entry.starts_with(&canonical_root) {
            return Err(SpawnError::invalid_path(format!(
                "plugin {field} '{rel}' escapes install directory"
            )));
        }
        Ok(canonical_entry)
    };

    match resolve_one(entry) {
        Ok(path) => Ok(path),
        Err(first_err) => {
            #[cfg(windows)]
            if field == "server" && !entry.to_ascii_lowercase().ends_with(".exe") {
                let exe_entry = format!("{entry}.exe");
                if let Ok(path) = resolve_one(&exe_entry) {
                    return Ok(path);
                }
            }
            Err(first_err)
        }
    }
}

/// Generates a fresh 256-bit hex service token bound exclusively to one running plugin instance.
pub fn generate_service_token() -> Result<String, SpawnError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| SpawnError::spawn_failed(format!("entropy generation failed: {e}")))?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Parameters for [`spawn_plugin_process`].
pub struct SpawnPluginRequest<'a> {
    /// Daemon `$LYREL_HOME` directory.
    pub lyrel_home: &'a Path,
    /// Plugin install directory containing `lyrel-plugin.json`.
    pub install_dir: &'a Path,
    /// Validated manifest.
    pub manifest: &'a PluginManifest,
    /// Host metadata exposed as `ctx.host`.
    pub host_info: &'a HostInfo,
    /// Persistent data directory (`<LYREL_HOME>/plugin-data/<pluginId>`).
    pub data_dir: &'a Path,
    /// Initial validated or invalid plugin settings snapshot.
    pub settings: PluginSettingsState,
    /// Shared managed process ledger.
    pub ledger: Arc<ManagedProcessLedger>,
    /// Shared bounded redacted log store.
    pub logs: Arc<PluginLogStore>,
    /// Runtime event callbacks.
    pub callbacks: ProcessCallbacks,
}

/// Root directory holding instance-scoped Windows shadow executables (`$LYREL_HOME/plugins/.run`).
pub(crate) fn plugin_run_root(lyrel_home: &Path) -> PathBuf {
    plugins_dir(lyrel_home).join(".run")
}

/// Best-effort cleanup of an instance shadow directory (and empty parent plugin dir).
pub(crate) fn cleanup_shadow_dir_best_effort(shadow_dir: &Path) {
    if !shadow_dir.exists() {
        return;
    }
    let _ = std::fs::remove_dir_all(shadow_dir);
    if let Some(plugin_run_dir) = shadow_dir.parent() {
        // Only removes if empty.
        let _ = std::fs::remove_dir(plugin_run_dir);
    }
}

/// Removes `$LYREL_HOME/plugins/.run/<plugin_id>` (best-effort) when a plugin is removed.
pub(crate) fn remove_plugin_run_dir(lyrel_home: &Path, plugin_id: &str) {
    if plugin_id.is_empty()
        || plugin_id == "."
        || plugin_id == ".."
        || plugin_id.contains(['/', '\\'])
    {
        return;
    }
    let run_root = plugin_run_root(lyrel_home);
    let plugin_run_dir = run_root.join(plugin_id);
    if plugin_run_dir.exists() {
        let _ = std::fs::remove_dir_all(&plugin_run_dir);
    }
    if run_root.exists() {
        let _ = std::fs::remove_dir(&run_root);
    }
}

/// Prunes stale `$LYREL_HOME/plugins/.run/<plugin_id>/<instance_id>` shadow directories
/// that are not held by any currently running plugin process recorded in `ledger`.
pub(crate) fn prune_stale_plugin_run_dirs(lyrel_home: &Path, ledger: &ManagedProcessLedger) {
    let run_root = plugin_run_root(lyrel_home);
    if !run_root.is_dir() {
        return;
    }
    let active_commands: Vec<PathBuf> = ledger
        .list()
        .into_iter()
        .filter(|rec| rec.owner.provider == "plugin" && is_pid_running(rec.pid))
        .map(|rec| {
            let p = PathBuf::from(&rec.command);
            std::fs::canonicalize(&p).unwrap_or(p)
        })
        .collect();

    let Ok(plugin_entries) = std::fs::read_dir(&run_root) else {
        return;
    };
    for plugin_entry in plugin_entries.flatten() {
        let plugin_path = plugin_entry.path();
        if !plugin_path.is_dir() {
            continue;
        }
        if let Ok(inst_entries) = std::fs::read_dir(&plugin_path) {
            for inst_entry in inst_entries.flatten() {
                let inst_path = inst_entry.path();
                if !inst_path.is_dir() {
                    continue;
                }
                let canon_inst = std::fs::canonicalize(&inst_path).unwrap_or_else(|_| inst_path.clone());
                let in_use = active_commands
                    .iter()
                    .any(|cmd| cmd.starts_with(&canon_inst) || cmd.starts_with(&inst_path));
                if !in_use {
                    let _ = std::fs::remove_dir_all(&inst_path);
                }
            }
        }
        let _ = std::fs::remove_dir(&plugin_path);
    }
    let _ = std::fs::remove_dir(&run_root);
}

#[cfg(windows)]
fn prepare_shadow_executable(
    lyrel_home: &Path,
    plugin_id: &str,
    instance_id: u64,
    exe_path: &Path,
) -> Result<(PathBuf, Option<PathBuf>), SpawnError> {
    let is_exe = exe_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("exe"))
        .unwrap_or(false);
    if !is_exe {
        return Ok((exe_path.to_path_buf(), None));
    }

    let exe_name = exe_path.file_name().ok_or_else(|| {
        SpawnError::spawn_failed(format!(
            "plugin '{plugin_id}' executable path '{}' has no file name",
            exe_path.display()
        ))
    })?;
    let shadow_dir = plugin_run_root(lyrel_home)
        .join(plugin_id)
        .join(instance_id.to_string());
    if shadow_dir.exists() {
        let _ = std::fs::remove_dir_all(&shadow_dir);
    }
    ensure_private_dir(&shadow_dir).map_err(|e| {
        SpawnError::spawn_failed(format!(
            "cannot create plugin shadow dir '{}': {e}",
            shadow_dir.display()
        ))
    })?;

    let shadow_exe = shadow_dir.join(exe_name);
    if let Err(err) = std::fs::copy(exe_path, &shadow_exe) {
        cleanup_shadow_dir_best_effort(&shadow_dir);
        return Err(SpawnError::spawn_failed(format!(
            "failed to copy plugin '{plugin_id}' executable to shadow dir: {err}"
        )));
    }

    if let Some(parent_dir) = exe_path.parent()
        && let Ok(entries) = std::fs::read_dir(parent_dir)
    {
        for entry in entries.flatten() {
            let sibling_path = entry.path();
            if !sibling_path.is_file() {
                continue;
            }
            let is_dll = sibling_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("dll"))
                .unwrap_or(false);
            if !is_dll {
                continue;
            }
            if let Some(dll_name) = sibling_path.file_name()
                && let Err(err) = std::fs::copy(&sibling_path, shadow_dir.join(dll_name))
            {
                cleanup_shadow_dir_best_effort(&shadow_dir);
                return Err(SpawnError::spawn_failed(format!(
                    "failed to copy sibling DLL '{}' for plugin '{plugin_id}': {err}",
                    sibling_path.display()
                )));
            }
        }
    }

    Ok((shadow_exe, Some(shadow_dir)))
}

#[cfg(not(windows))]
fn prepare_shadow_executable(
    _lyrel_home: &Path,
    _plugin_id: &str,
    _instance_id: u64,
    exe_path: &Path,
) -> Result<(PathBuf, Option<PathBuf>), SpawnError> {
    Ok((exe_path.to_path_buf(), None))
}

/// Spawns one plugin subprocess with `shell: false`, registers it in [`ManagedProcessLedger`],
/// completes the `HostHello -> PluginHello -> HostReady` handshake, and starts async supervision.
pub async fn spawn_plugin_process(
    req: SpawnPluginRequest<'_>,
) -> Result<Arc<PluginProcessHandle>, SpawnError> {
    let plugin_id = req.manifest.id.clone();
    let exe_path = resolve_contained_plugin_path(req.install_dir, &req.manifest.server, "server")?;
    ensure_private_dir(req.data_dir).map_err(|e| {
        SpawnError::spawn_failed(format!(
            "cannot create plugin data dir '{}': {e}",
            req.data_dir.display()
        ))
    })?;

    let service_token = generate_service_token()?;
    let service_account = plugin_service_account(&plugin_id);
    let instance_id = NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);

    let (launch_exe_path, shadow_dir) = if req.manifest.build.is_some() {
        let shadow_home = req.lyrel_home.to_path_buf();
        let shadow_plugin_id = plugin_id.clone();
        let shadow_src = exe_path.clone();
        tokio::task::spawn_blocking(move || {
            prepare_shadow_executable(&shadow_home, &shadow_plugin_id, instance_id, &shadow_src)
        })
        .await
        .map_err(|e| SpawnError::spawn_failed(format!("shadow copy join failed: {e}")))??
    } else {
        (exe_path.clone(), None)
    };

    let exe_str = launch_exe_path.to_string_lossy().into_owned();

    // Always build commands via ManagedProcessLedger (shell: false, no daemon proxy mutation).
    let std_cmd = req.ledger.build_command(&exe_str, &[]);
    let mut cmd = Command::from(std_cmd);
    cmd.current_dir(req.install_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            if let Some(dir) = shadow_dir.as_deref() {
                cleanup_shadow_dir_best_effort(dir);
            }
            return Err(SpawnError::spawn_failed(format!(
                "failed to spawn plugin '{plugin_id}': {e}"
            )));
        }
    };

    let pid = match child.id() {
        Some(pid) => pid,
        None => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(dir) = shadow_dir.as_deref() {
                cleanup_shadow_dir_best_effort(dir);
            }
            return Err(SpawnError::spawn_failed(format!(
                "spawned plugin '{plugin_id}' has no PID"
            )));
        }
    };

    // Immediately record in ManagedProcessLedger (blocking OS inspection off tokio worker).
    let ledger_for_reg = Arc::clone(&req.ledger);
    let plugin_id_for_reg = plugin_id.clone();
    let exe_for_reg = exe_str.clone();
    let ledger_record = match tokio::task::spawn_blocking(move || {
        ledger_for_reg.register_helper("plugin", &plugin_id_for_reg, pid, &exe_for_reg, &[])
    })
    .await
    {
        Ok(Ok(rec)) => rec,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(dir) = shadow_dir.as_deref() {
                cleanup_shadow_dir_best_effort(dir);
            }
            return Err(SpawnError::spawn_failed(format!(
                "ledger registration failed: {e}"
            )));
        }
        Err(e) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            if let Some(dir) = shadow_dir.as_deref() {
                cleanup_shadow_dir_best_effort(dir);
            }
            return Err(SpawnError::spawn_failed(format!(
                "ledger registration join failed: {e}"
            )));
        }
    };

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| SpawnError::spawn_failed("plugin stdin pipe missing"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| SpawnError::spawn_failed("plugin stdout pipe missing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| SpawnError::spawn_failed("plugin stderr pipe missing"))?;

    // Perform 3-step handshake with strict timeout.
    let host_hello = IpcControlMessage::HostHello {
        protocol_version: PLUGIN_IPC_PROTOCOL_VERSION,
        lyrel_version: req.host_info.lyrel_version.clone(),
        host: req.host_info.clone(),
        data_dir: req.data_dir.to_string_lossy().into_owned(),
        plugin_id: plugin_id.clone(),
        service_account: service_account.clone(),
        settings: req.settings,
    };

    let handshake_res = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        write_ipc_frame_async(&mut stdin, &IpcFrame::Control(host_hello))
            .await
            .map_err(|e| SpawnError::handshake_failed(format!("failed to send HostHello: {e}")))?;

        let reply = read_ipc_frame_async(&mut stdout)
            .await
            .map_err(|e| SpawnError::handshake_failed(format!("failed to read PluginHello: {e}")))?
            .ok_or_else(|| SpawnError::handshake_failed("plugin exited before sending PluginHello"))?;

        let IpcFrame::Control(IpcControlMessage::PluginHello {
            protocol_version,
            plugin_id: hello_plugin_id,
            version,
            registration,
        }) = reply
        else {
            return Err(SpawnError::handshake_failed(
                "plugin did not respond with PluginHello control frame",
            ));
        };

        if protocol_version != PLUGIN_IPC_PROTOCOL_VERSION {
            let reason = format!(
                "unsupported plugin IPC protocol version {protocol_version} (expected {PLUGIN_IPC_PROTOCOL_VERSION})"
            );
            let _ = write_ipc_frame_async(
                &mut stdin,
                &IpcFrame::Control(IpcControlMessage::HostReady {
                    accepted: false,
                    reason: Some(reason.clone()),
                }),
            )
            .await;
            return Err(SpawnError::handshake_failed(reason));
        }

        if hello_plugin_id != plugin_id {
            let reason = format!(
                "plugin identity mismatch: expected '{plugin_id}', got '{hello_plugin_id}'"
            );
            let _ = write_ipc_frame_async(
                &mut stdin,
                &IpcFrame::Control(IpcControlMessage::HostReady {
                    accepted: false,
                    reason: Some(reason.clone()),
                }),
            )
            .await;
            return Err(SpawnError::handshake_failed(reason));
        }

        write_ipc_frame_async(
            &mut stdin,
            &IpcFrame::Control(IpcControlMessage::HostReady {
                accepted: true,
                reason: None,
            }),
        )
        .await
        .map_err(|e| SpawnError::handshake_failed(format!("failed to send HostReady: {e}")))?;

        Ok((version, registration))
    })
    .await;

    let (version, registration) = match handshake_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = req.ledger.remove(&ledger_record.id);
            if let Some(dir) = shadow_dir.as_deref() {
                cleanup_shadow_dir_best_effort(dir);
            }
            return Err(err);
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = req.ledger.remove(&ledger_record.id);
            if let Some(dir) = shadow_dir.as_deref() {
                cleanup_shadow_dir_best_effort(dir);
            }
            return Err(SpawnError::handshake_failed(format!(
                "handshake timed out after {}s for plugin '{plugin_id}'",
                HANDSHAKE_TIMEOUT.as_secs()
            )));
        }
    };

    let (outbound_tx, mut outbound_rx) = mpsc::channel::<IpcFrame>(OUTBOUND_CHANNEL_CAPACITY);
    let stopping = Arc::new(AtomicBool::new(false));
    let (shutdown_ack_tx, shutdown_ack_rx) = oneshot::channel::<()>();
    let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
    let (exit_tx, exit_rx) = watch::channel::<Option<PluginExitStatus>>(None);

    let handle = Arc::new(PluginProcessHandle {
        plugin_id: plugin_id.clone(),
        instance_id,
        pid,
        ledger_record_id: ledger_record.id.clone(),
        service_account,
        service_token,
        version,
        registration,
        outbound_tx,
        stopping: Arc::clone(&stopping),
        shutdown_ack_tx: Mutex::new(Some(shutdown_ack_tx)),
        shutdown_ack_rx: Mutex::new(Some(shutdown_ack_rx)),
        kill_tx: Mutex::new(Some(kill_tx)),
        exit_rx,
    });

    // Writer task owns stdin.
    let writer_logs = Arc::clone(&req.logs);
    let writer_home = req.lyrel_home.to_path_buf();
    let writer_plugin_id = plugin_id.clone();
    tokio::spawn(async move {
        while let Some(frame) = outbound_rx.recv().await {
            if let Err(err) = write_ipc_frame_async(&mut stdin, &frame).await {
                writer_logs.append_entry(
                    &writer_home,
                    &writer_plugin_id,
                    PluginLogLevel::Debug,
                    &format!("IPC write closed: {err}"),
                    None,
                );
                break;
            }
        }
    });

    // Stderr forwarder task (redacted, bounded).
    let stderr_logs = Arc::clone(&req.logs);
    let stderr_home = req.lyrel_home.to_path_buf();
    let stderr_plugin_id = plugin_id.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                stderr_logs.append_entry(
                    &stderr_home,
                    &stderr_plugin_id,
                    PluginLogLevel::Warn,
                    trimmed,
                    Some(json!({ "stream": "stderr" })),
                );
            }
        }
    });

    // Stdout frame reader task.
    let reader_logs = Arc::clone(&req.logs);
    let reader_home = req.lyrel_home.to_path_buf();
    let reader_plugin_id = plugin_id.clone();
    let on_control = Arc::clone(&req.callbacks.on_control);
    let on_binary = Arc::clone(&req.callbacks.on_binary);
    let ack_handle = Arc::clone(&handle);
    tokio::spawn(async move {
        loop {
            match read_ipc_frame_async(&mut stdout).await {
                Ok(Some(IpcFrame::Control(IpcControlMessage::Log {
                    level,
                    message,
                    fields,
                }))) => {
                    reader_logs.append_entry(
                        &reader_home,
                        &reader_plugin_id,
                        level,
                        &message,
                        fields,
                    );
                }
                Ok(Some(IpcFrame::Control(IpcControlMessage::ShutdownAck))) => {
                    if let Some(tx) = ack_handle.shutdown_ack_tx.lock().await.take() {
                        let _ = tx.send(());
                    }
                    break;
                }
                Ok(Some(IpcFrame::Control(msg))) => {
                    on_control(&reader_plugin_id, instance_id, msg);
                }
                Ok(Some(IpcFrame::Binary(bin))) => {
                    // Never log raw binary payloads — forward directly to the binary hook.
                    on_binary(&reader_plugin_id, instance_id, bin);
                }
                Ok(None) => break,
                Err(err) => {
                    reader_logs.append_entry(
                        &reader_home,
                        &reader_plugin_id,
                        PluginLogLevel::Error,
                        &format!("IPC read error: {err}"),
                        None,
                    );
                    break;
                }
            }
        }
    });

    // Process exit monitor + kill escalation task.
    let on_exit = Arc::clone(&req.callbacks.on_exit);
    let ledger_for_exit = Arc::clone(&req.ledger);
    let ledger_id_for_exit = ledger_record.id;
    let exit_plugin_id = plugin_id;
    let exit_shadow_dir = shadow_dir;
    tokio::spawn(async move {
        let status = tokio::select! {
            st = child.wait() => st.ok(),
            _ = &mut kill_rx => {
                let _ = child.kill().await;
                child.wait().await.ok()
            }
        };
        let _ = ledger_for_exit.remove(&ledger_id_for_exit);
        if let Some(dir) = exit_shadow_dir.as_deref() {
            cleanup_shadow_dir_best_effort(dir);
        }
        let code = status.and_then(|s| s.code());
        let intentional = stopping.load(Ordering::Acquire);
        let detail = if intentional {
            format!("plugin '{exit_plugin_id}' stopped gracefully")
        } else if let Some(c) = code {
            format!("plugin '{exit_plugin_id}' exited unexpectedly with code {c}")
        } else {
            format!("plugin '{exit_plugin_id}' terminated unexpectedly")
        };
        let exit_status = PluginExitStatus {
            code,
            intentional,
            detail,
        };
        let _ = exit_tx.send(Some(exit_status.clone()));
        on_exit(exit_plugin_id, instance_id, exit_status);
    });

    Ok(handle)
}

/// Writes one length-prefixed [`IpcFrame`] asynchronously using the exact layout defined by
/// `lyrel_plugin_sdk::frame`.
pub async fn write_ipc_frame_async<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &IpcFrame,
) -> Result<(), IpcFrameError> {
    let (kind, payload_bytes) = match frame {
        IpcFrame::Control(msg) => (IPC_KIND_CONTROL_JSON, serde_json::to_vec(msg)?),
        IpcFrame::Binary(bin) => (IPC_KIND_BINARY, encode_plugin_frame(bin)?.to_vec()),
    };
    let frame_len = 1usize
        .checked_add(payload_bytes.len())
        .ok_or(IpcFrameError::InvalidLength(usize::MAX))?;
    if frame_len > MAX_IPC_FRAME_BYTES || frame_len > u32::MAX as usize {
        return Err(IpcFrameError::InvalidLength(frame_len));
    }
    writer.write_all(&(frame_len as u32).to_be_bytes()).await?;
    writer.write_all(&[kind]).await?;
    writer.write_all(&payload_bytes).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one length-prefixed [`IpcFrame`] asynchronously using the exact layout defined by
/// `lyrel_plugin_sdk::frame`. Returns `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_ipc_frame_async<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<IpcFrame>, IpcFrameError> {
    let mut len_buf = [0u8; 4];
    if !read_exact_or_eof_async(reader, &mut len_buf).await? {
        return Ok(None);
    }
    let frame_len = u32::from_be_bytes(len_buf) as usize;
    if frame_len == 0 || frame_len > MAX_IPC_FRAME_BYTES {
        return Err(IpcFrameError::InvalidLength(frame_len));
    }
    let mut kind_buf = [0u8; 1];
    reader.read_exact(&mut kind_buf).await?;
    let payload_len = frame_len - 1;
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload).await?;

    match kind_buf[0] {
        IPC_KIND_CONTROL_JSON => {
            let msg: IpcControlMessage = serde_json::from_slice(&payload)?;
            Ok(Some(IpcFrame::Control(msg)))
        }
        IPC_KIND_BINARY => {
            let bin = decode_plugin_frame(Bytes::from(payload))?;
            Ok(Some(IpcFrame::Binary(bin)))
        }
        other => Err(IpcFrameError::UnknownKind(other)),
    }
}

async fn read_exact_or_eof_async<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut [u8],
) -> io::Result<bool> {
    let mut read_total = 0usize;
    while read_total < buf.len() {
        match reader.read(&mut buf[read_total..]).await {
            Ok(0) => {
                if read_total == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated IPC frame length header",
                ));
            }
            Ok(n) => read_total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}
