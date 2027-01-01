//! `TerminalService`: manages detached `lyrel-terminal-worker` adoption/launch, protocol version
//! classification (`current`/`previous`/`obsolete`/`newer`), hard 2-worker cap, `keepTerminals`
//! restart takeover, terminal profiles, activity tracking, opt-in hook env injection,
//! `Resize (0x03)` ownership arbitration, and multiplexed replay/output event routing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use lyrel_protocol::binary::terminal::TerminalResizeIntent;
use lyrel_terminal_worker::TERMINAL_WORKER_PROTOCOL_VERSION;
use lyrel_terminal_worker::framing::{
    ControlMessage, FrameKind, PtyBinaryFrame, ReplayBinaryFrame, TerminalInfo, decode_control,
    decode_pty_binary, decode_replay_binary, read_frame, write_control, write_pty_binary,
};
use lyrel_terminal_worker::ipc::{IpcStream, connect_ipc};
use lyrel_terminal_worker::launcher::{LaunchConfig, launch_detached_worker};
use lyrel_terminal_worker::records::{
    SystemProcessInspector, WorkerRecord, read_active_record, reap_stale_records,
};
use lyrel_terminal_worker::replay::CAP_TERMINAL_CHUNKED_REPLAY;
use lyrel_terminal_worker::self_copy::reap_stale_self_copies;
use lyrel_terminal_worker::versioning::{
    VersionClass, WorkerSlotState, check_worker_cap, classify_protocol_version,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::atomic_fs::{read_file_with_retry, write_json_atomic};
use crate::plugins::hooks::PluginHookDispatcher;
use crate::terminal_activity::{
    ActivityError, ActivityTransition, TerminalActivitySnapshot, TerminalActivityTracker,
};
use crate::terminal_hooks::build_terminal_hook_env;
use crate::terminal_profiles::{
    TerminalDaemonConfig, TerminalProfile, TerminalProfileError, TerminalProfileStore,
};
use lyrel_plugin_sdk::hooks::PluginHookName;
use serde_json::json;

const WORKER_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const WORKER_RPC_TIMEOUT: Duration = Duration::from_secs(15);

/// Errors returned by [`TerminalService`].
#[derive(Debug, Error)]
pub enum TerminalServiceError {
    /// Profile lookup or validation error.
    #[error(transparent)]
    Profile(#[from] TerminalProfileError),
    /// Activity error.
    #[error(transparent)]
    Activity(#[from] ActivityError),
    /// Requested terminal was not found.
    #[error("terminal not found: {0}")]
    NotFound(String),
    /// Worker reported an incompatible newer or invalid protocol version.
    #[error("terminal worker incompatible: {0}")]
    IncompatibleWorker(String),
    /// Per-`$LYREL_HOME` hard cap of 2 workers was reached.
    #[error("terminal worker cap reached: {0}")]
    CapReached(String),
    /// Attempted to create a terminal on a draining (`previous`) worker.
    #[error("terminal worker is draining and cannot create new terminals")]
    Draining,
    /// Underlying worker launch, IPC, or remote error.
    #[error("terminal worker error [{code}]: {message}")]
    Worker {
        /// Stable machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
    /// Timed out waiting for a worker response.
    #[error("terminal worker request timed out")]
    Timeout,
}

impl TerminalServiceError {
    /// Returns the stable machine-readable error code surfaced over Session RPC.
    pub fn code(&self) -> &str {
        match self {
            Self::Profile(err) => err.code(),
            Self::Activity(ActivityError::UnknownTerminal(_)) => "terminal_not_found",
            Self::Activity(ActivityError::InvalidEvent(_)) => "invalid_activity_event",
            Self::NotFound(_) => "terminal_not_found",
            Self::IncompatibleWorker(_) => lyrel_terminal_worker::ERR_TERMINAL_WORKER_INCOMPATIBLE,
            Self::CapReached(_) => lyrel_terminal_worker::ERR_TERMINAL_WORKER_CAP_REACHED,
            Self::Draining => lyrel_terminal_worker::ERR_TERMINAL_WORKER_DRAINING,
            Self::Worker { code, .. } => code.as_str(),
            Self::Timeout => "terminal_worker_timeout",
        }
    }
}

/// Public daemon descriptor for a managed terminal (returned in RPC lists/events).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonTerminalInfo {
    /// Stable domain terminal identifier.
    pub terminal_id: String,
    /// Owning worker record ID.
    pub worker_record_id: String,
    /// Worker binary frame slot.
    pub worker_slot: u32,
    /// Display title.
    pub title: String,
    /// Child OS PID when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Current rows.
    pub rows: u16,
    /// Current columns.
    pub cols: u16,
    /// Working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Associated workspace ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Associated agent ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Terminal profile ID used to launch this terminal, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// ISO-8601 UTC creation timestamp.
    pub created_at: String,
    /// Whether the PTY process is currently alive.
    pub alive: bool,
    /// Exit code once terminated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Latest output revision reported by the worker.
    pub latest_revision: u64,
    /// Current tracked activity state (`idle` / `working`).
    pub activity_state: String,
    /// Whether attention is currently required.
    pub requires_attention: bool,
    /// Specific attention reason (`finished` / `needs_input`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<String>,
    /// WebSocket source ID currently owning terminal size, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_owner: Option<u64>,
}

/// Parameters for creating a managed terminal via [`TerminalService::create_terminal`].
#[derive(Debug, Clone)]
pub struct CreateDaemonTerminalParams {
    /// Working directory path.
    pub cwd: String,
    /// Optional workspace identifier.
    pub workspace_id: Option<String>,
    /// Optional display name/title.
    pub name: Option<String>,
    /// Optional owning agent ID.
    pub agent_id: Option<String>,
    /// Optional startup command (`profile:<id>` selects a profile).
    pub command: Option<String>,
    /// Optional startup arguments.
    pub args: Option<Vec<String>>,
    /// Optional explicit terminal profile ID.
    pub profile_id: Option<String>,
    /// Initial rows (`>= 1`).
    pub rows: u16,
    /// Initial columns (`>= 1`).
    pub cols: u16,
}

/// Outcome of a `Resize (0x03)` ownership arbitration request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeOutcome {
    /// Whether the resize was applied to the underlying PTY.
    pub applied: bool,
    /// Current owning source ID after arbitration.
    pub owner: Option<u64>,
}

/// Events broadcast from [`TerminalService`] to WebSocket session forwarders.
#[derive(Debug, Clone)]
pub enum TerminalDaemonEvent {
    /// A terminal was created, adopted, renamed, resized, exited, killed, or changed activity.
    TerminalsChanged {
        terminal_id: String,
        cwd: Option<String>,
        workspace_id: Option<String>,
        terminal: Box<Option<DaemonTerminalInfo>>,
        removed: bool,
    },
    /// A terminal's PTY process exited.
    StreamExit {
        terminal_id: String,
        exit_code: Option<i32>,
        signal: Option<String>,
        revision: u64,
    },
    /// A terminal requires user attention (`finished` or `needs_input`).
    AttentionRequired {
        terminal_id: String,
        reason: String,
        activity: TerminalActivitySnapshot,
    },
    /// Raw live PTY output frame (`0x02`) tagged with domain `terminal_id`.
    BinaryOutput {
        terminal_id: String,
        frame: PtyBinaryFrame,
    },
}

/// One item streamed over a per-request replay channel from a worker.
#[derive(Debug, Clone)]
pub enum ReplayStreamItem {
    /// `snapshotReady` boundary metadata emitted before replay binary frames.
    SnapshotReady {
        replay_revision: u64,
        rows: u32,
        cols: u32,
        retained_history_lines: u64,
    },
    /// Binary replay frame (`0x05` Restore, `0x06` ReplayBegin, `0x07` ReplayData, `0x08` ReplayEnd).
    Frame(ReplayBinaryFrame),
    /// Worker returned an error while capturing replay.
    Error { code: String, message: String },
}

/// Configuration for [`TerminalService`].
#[derive(Debug, Clone)]
pub struct TerminalServiceConfig {
    /// Isolated `$LYREL_HOME`.
    pub home: PathBuf,
    /// Optional explicit worker executable override.
    pub worker_executable: Option<PathBuf>,
    /// Version string used for `<version>-<hash>` self-copy directory naming.
    pub version: String,
    /// Whether to self-copy the worker executable before launch (`true` by default).
    pub copied: bool,
}

impl TerminalServiceConfig {
    /// Creates a standard config rooted at `home`.
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            worker_executable: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            copied: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedTerminalMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_id: Option<String>,
}

struct ManagedTerminalMeta {
    info: TerminalInfo,
    worker_record_id: String,
    workspace_id: Option<String>,
    agent_id: Option<String>,
    profile_id: Option<String>,
    size_owner: Option<u64>,
    viewers: BTreeSet<u64>,
    exited_confirmed: bool,
}

struct PendingWaiters {
    list: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    create: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    attach: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    kill: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    set_title: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    set_caps: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    shutdown: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pending_replays: BTreeMap<u32, VecDeque<mpsc::UnboundedSender<ReplayStreamItem>>>,
    active_replays: BTreeMap<u32, mpsc::UnboundedSender<ReplayStreamItem>>,
}

impl PendingWaiters {
    fn new() -> Self {
        Self {
            list: VecDeque::new(),
            create: VecDeque::new(),
            attach: VecDeque::new(),
            kill: VecDeque::new(),
            set_title: VecDeque::new(),
            set_caps: VecDeque::new(),
            shutdown: VecDeque::new(),
            pending_replays: BTreeMap::new(),
            active_replays: BTreeMap::new(),
        }
    }

    fn fail_all(&mut self, err: &str) {
        let mk = || {
            Err(TerminalServiceError::Worker {
                code: "worker_disconnected".to_owned(),
                message: err.to_owned(),
            })
        };
        for tx in self.list.drain(..) {
            let _ = tx.send(mk());
        }
        for tx in self.create.drain(..) {
            let _ = tx.send(mk());
        }
        for tx in self.attach.drain(..) {
            let _ = tx.send(mk());
        }
        for tx in self.kill.drain(..) {
            let _ = tx.send(mk());
        }
        for tx in self.set_title.drain(..) {
            let _ = tx.send(mk());
        }
        for tx in self.set_caps.drain(..) {
            let _ = tx.send(mk());
        }
        for tx in self.shutdown.drain(..) {
            let _ = tx.send(mk());
        }
        for (_, q) in std::mem::take(&mut self.pending_replays) {
            for tx in q {
                let _ = tx.send(ReplayStreamItem::Error {
                    code: "worker_disconnected".to_owned(),
                    message: err.to_owned(),
                });
            }
        }
        for (_, tx) in std::mem::take(&mut self.active_replays) {
            let _ = tx.send(ReplayStreamItem::Error {
                code: "worker_disconnected".to_owned(),
                message: err.to_owned(),
            });
        }
    }
}

struct WorkerConnection {
    record_id: String,
    class: VersionClass,
    writer: Mutex<IpcStream>,
    reader_handle: IpcStream,
    waiters: Mutex<PendingWaiters>,
    slot_to_id: Mutex<BTreeMap<u32, String>>,
    closed: AtomicBool,
}

impl WorkerConnection {
    fn connect(
        record: &WorkerRecord,
        class: VersionClass,
        service_events: broadcast::Sender<TerminalDaemonEvent>,
        service_weak: std::sync::Weak<TerminalService>,
    ) -> Result<Arc<Self>, TerminalServiceError> {
        let mut stream =
            connect_ipc(&record.socket_path, WORKER_CONNECT_TIMEOUT).map_err(|err| {
                TerminalServiceError::Worker {
                    code: "worker_connect_failed".to_owned(),
                    message: err.to_string(),
                }
            })?;
        stream
            .set_read_timeout(Some(WORKER_CONNECT_TIMEOUT))
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_connect_failed".to_owned(),
                message: err.to_string(),
            })?;

        write_control(
            &mut stream,
            &ControlMessage::Hello {
                secret: record.secret.clone(),
                protocol_version: TERMINAL_WORKER_PROTOCOL_VERSION,
            },
        )
        .map_err(|err| TerminalServiceError::Worker {
            code: "worker_handshake_failed".to_owned(),
            message: err.to_string(),
        })?;

        let raw_ack = read_frame(&mut stream).map_err(|err| TerminalServiceError::Worker {
            code: "worker_handshake_failed".to_owned(),
            message: err.to_string(),
        })?;
        if raw_ack.kind != FrameKind::Control {
            return Err(TerminalServiceError::Worker {
                code: "worker_handshake_failed".to_owned(),
                message: "expected control helloAck frame".to_owned(),
            });
        }
        let ack = decode_control(&raw_ack.payload).map_err(|err| TerminalServiceError::Worker {
            code: "worker_handshake_failed".to_owned(),
            message: err.to_string(),
        })?;
        let _pid = match ack {
            ControlMessage::HelloAck { pid, .. } => pid,
            ControlMessage::Error { code, message } => {
                return Err(TerminalServiceError::Worker { code, message });
            }
            other => {
                return Err(TerminalServiceError::Worker {
                    code: "worker_handshake_failed".to_owned(),
                    message: format!("unexpected hello response: {other:?}"),
                });
            }
        };

        let _ = stream.set_read_timeout(None);
        let mut reader = stream
            .try_clone()
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_connect_failed".to_owned(),
                message: err.to_string(),
            })?;
        let reader_handle = stream
            .try_clone()
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_connect_failed".to_owned(),
                message: err.to_string(),
            })?;

        let conn = Arc::new(Self {
            record_id: record.record_id.clone(),
            class,
            writer: Mutex::new(stream),
            reader_handle,
            waiters: Mutex::new(PendingWaiters::new()),
            slot_to_id: Mutex::new(BTreeMap::new()),
            closed: AtomicBool::new(false),
        });

        let conn_for_reader = Arc::clone(&conn);
        let _ = thread::Builder::new()
            .name(format!("daemon-tw-rd-{}", record.pid))
            .spawn(move || {
                loop {
                    let frame = match read_frame(&mut reader) {
                        Ok(f) => f,
                        Err(err) => {
                            if !conn_for_reader.closed.swap(true, Ordering::AcqRel) {
                                let mut w = conn_for_reader
                                    .waiters
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                w.fail_all(&err.to_string());
                            }
                            break;
                        }
                    };
                    match frame.kind {
                        FrameKind::Control => {
                            let Ok(msg) = decode_control(&frame.payload) else {
                                continue;
                            };
                            conn_for_reader.handle_inbound_control(
                                msg,
                                &service_events,
                                &service_weak,
                            );
                        }
                        FrameKind::PtyBinary => {
                            let Ok(pty_frame) = decode_pty_binary(&frame.payload) else {
                                continue;
                            };
                            let tid = conn_for_reader
                                .slot_to_id
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&pty_frame.terminal_slot)
                                .cloned();
                            if let Some(terminal_id) = tid {
                                if let Some(svc) = service_weak.upgrade() {
                                    svc.update_revision(&terminal_id, pty_frame.revision);
                                }
                                let _ = service_events.send(TerminalDaemonEvent::BinaryOutput {
                                    terminal_id,
                                    frame: pty_frame,
                                });
                            }
                        }
                        kind if kind.is_replay() => {
                            let Ok(replay_frame) = decode_replay_binary(kind, &frame.payload)
                            else {
                                continue;
                            };
                            let done = matches!(
                                replay_frame.kind,
                                FrameKind::Restore | FrameKind::ReplayEnd
                            );
                            let slot = replay_frame.terminal_slot;
                            let mut w = conn_for_reader
                                .waiters
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let tx_opt = if done {
                                w.active_replays.remove(&slot)
                            } else {
                                w.active_replays.get(&slot).cloned()
                            };
                            if let Some(tx) = tx_opt {
                                let _ = tx.send(ReplayStreamItem::Frame(replay_frame));
                            }
                        }
                        _ => {}
                    }
                }
            });

        Ok(conn)
    }

    fn handle_inbound_control(
        &self,
        msg: ControlMessage,
        events: &broadcast::Sender<TerminalDaemonEvent>,
        service_weak: &std::sync::Weak<TerminalService>,
    ) {
        match msg {
            ControlMessage::ListTerminalsResult { terminals } => {
                for t in &terminals {
                    self.slot_to_id
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(t.terminal_slot, t.terminal_id.clone());
                }
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .list
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::ListTerminalsResult { terminals }));
                }
            }
            ControlMessage::CreateTerminalResult { terminal } => {
                self.slot_to_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(terminal.terminal_slot, terminal.terminal_id.clone());
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .create
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::CreateTerminalResult { terminal }));
                }
            }
            ControlMessage::AttachTerminalResult {
                terminal,
                latest_revision,
            } => {
                self.slot_to_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(terminal.terminal_slot, terminal.terminal_id.clone());
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .attach
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::AttachTerminalResult {
                        terminal,
                        latest_revision,
                    }));
                }
            }
            ControlMessage::KillTerminalAck { terminal_id } => {
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .kill
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::KillTerminalAck { terminal_id }));
                }
            }
            ControlMessage::SetTitleAck { terminal_id, title } => {
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_title
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::SetTitleAck { terminal_id, title }));
                }
            }
            ControlMessage::SetCapabilitiesAck {
                chunked_replay,
                catch_up_on_slow,
            } => {
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_caps
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::SetCapabilitiesAck {
                        chunked_replay,
                        catch_up_on_slow,
                    }));
                }
            }
            ControlMessage::ShutdownAck => {
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .shutdown
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::ShutdownAck));
                }
            }
            ControlMessage::SnapshotReady {
                terminal_id: _,
                terminal_slot,
                replay_revision,
                rows,
                cols,
                retained_history_lines,
                catch_up,
            } => {
                // Ignore unsolicited slow-client catch-up snapshots so they never pop or hijack
                // an unrelated pending `requestReplay` waiter for this slot.
                if catch_up {
                    return;
                }
                let mut w = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tx) = w
                    .pending_replays
                    .get_mut(&terminal_slot)
                    .and_then(VecDeque::pop_front)
                {
                    let _ = tx.send(ReplayStreamItem::SnapshotReady {
                        replay_revision,
                        rows,
                        cols,
                        retained_history_lines,
                    });
                    w.active_replays.insert(terminal_slot, tx);
                }
            }
            ControlMessage::TerminalExit {
                terminal_id,
                terminal_slot: _,
                exit_code,
                signal,
                revision,
            } => {
                if let Some(svc) = service_weak.upgrade() {
                    svc.mark_exited(&terminal_id, exit_code, revision);
                }
                let _ = events.send(TerminalDaemonEvent::StreamExit {
                    terminal_id,
                    exit_code,
                    signal,
                    revision,
                });
            }
            ControlMessage::TerminalTitleChanged {
                terminal_id,
                terminal_slot: _,
                title,
                revision,
            } => {
                if let Some(svc) = service_weak.upgrade() {
                    svc.update_title(&terminal_id, title, revision);
                }
            }
            ControlMessage::Error { code, message } => {
                let mut w = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
                // Deliver worker error to the oldest waiting RPC queue (never silently swallow).
                let err = || {
                    Err(TerminalServiceError::Worker {
                        code: code.clone(),
                        message: message.clone(),
                    })
                };
                if let Some(tx) = w.create.pop_front() {
                    let _ = tx.send(err());
                } else if let Some(tx) = w.attach.pop_front() {
                    let _ = tx.send(err());
                } else if let Some(tx) = w.kill.pop_front() {
                    let _ = tx.send(err());
                } else if let Some(tx) = w.set_title.pop_front() {
                    let _ = tx.send(err());
                } else if let Some(tx) = w.list.pop_front() {
                    let _ = tx.send(err());
                } else if let Some(tx) = w.set_caps.pop_front() {
                    let _ = tx.send(err());
                } else if let Some(tx) = w.shutdown.pop_front() {
                    let _ = tx.send(err());
                }
            }
            _ => {}
        }
    }

    fn send_control(&self, msg: &ControlMessage) -> Result<(), TerminalServiceError> {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_control(&mut *writer, msg).map_err(|err| TerminalServiceError::Worker {
            code: "worker_write_failed".to_owned(),
            message: err.to_string(),
        })
    }

    fn send_pty_input(&self, slot: u32, data: &[u8]) -> Result<(), TerminalServiceError> {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_pty_binary(
            &mut *writer,
            &PtyBinaryFrame {
                terminal_slot: slot,
                revision: 0,
                data: data.to_vec(),
            },
        )
        .map_err(|err| TerminalServiceError::Worker {
            code: "worker_write_failed".to_owned(),
            message: err.to_string(),
        })
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn disconnect(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .fail_all("controller disconnected");
            self.reader_handle.shutdown();
        }
    }

    async fn rpc(
        &self,
        msg: ControlMessage,
        register: impl FnOnce(
            &mut PendingWaiters,
            oneshot::Sender<Result<ControlMessage, TerminalServiceError>>,
        ),
    ) -> Result<ControlMessage, TerminalServiceError> {
        let (tx, rx) = oneshot::channel();
        {
            let mut w = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            register(&mut w, tx);
        }
        self.send_control(&msg)?;
        tokio::time::timeout(WORKER_RPC_TIMEOUT, rx)
            .await
            .map_err(|_| TerminalServiceError::Timeout)?
            .map_err(|_| TerminalServiceError::Worker {
                code: "worker_disconnected".to_owned(),
                message: "worker dropped response channel".to_owned(),
            })?
    }

    fn request_replay_stream(
        &self,
        terminal_id: &str,
        terminal_slot: u32,
        chunked: bool,
        max_history_lines: Option<usize>,
    ) -> Result<mpsc::UnboundedReceiver<ReplayStreamItem>, TerminalServiceError> {
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut w = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_replays
                .entry(terminal_slot)
                .or_default()
                .push_back(tx);
        }
        if let Err(err) = self.send_control(&ControlMessage::RequestReplay {
            terminal_id: terminal_id.to_owned(),
            chunked: Some(chunked),
            max_history_lines,
        }) {
            let mut w = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(q) = w.pending_replays.get_mut(&terminal_slot) {
                q.pop_back();
            }
            return Err(err);
        }
        Ok(rx)
    }

    fn shutdown_worker_sync(&self, reason: &str) {
        let _ = self.send_control(&ControlMessage::Shutdown {
            reason: Some(reason.to_owned()),
        });
        thread::sleep(Duration::from_millis(50));
        self.disconnect();
    }
}

/// Top-level daemon service coordinating `lyrel-terminal-worker` processes, profiles,
/// activity tracking, and multiplexed terminal events.
pub struct TerminalService {
    config: Mutex<TerminalServiceConfig>,
    profiles: TerminalProfileStore,
    activity: Arc<TerminalActivityTracker>,
    activity_url: Mutex<Option<String>>,
    workers: Mutex<BTreeMap<String, Arc<WorkerConnection>>>,
    terminals: Mutex<BTreeMap<String, ManagedTerminalMeta>>,
    persisted_meta: Mutex<BTreeMap<String, PersistedTerminalMeta>>,
    events_tx: broadcast::Sender<TerminalDaemonEvent>,
    launch_lock: tokio::sync::Mutex<()>,
    incompatible_worker_error: Mutex<Option<String>>,
    plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
    self_weak: Mutex<std::sync::Weak<TerminalService>>,
}

impl TerminalService {
    /// Initializes a new [`TerminalService`] and adopts any live compatible workers in `home`.
    pub fn initialize(config: TerminalServiceConfig) -> Arc<Self> {
        let profiles = TerminalProfileStore::open(&config.home);
        let persisted_meta = load_persisted_terminal_meta(&config.home);
        let (events_tx, _) = broadcast::channel(2048);
        let svc = Arc::new(Self {
            config: Mutex::new(config),
            profiles,
            activity: Arc::new(TerminalActivityTracker::new()),
            activity_url: Mutex::new(None),
            workers: Mutex::new(BTreeMap::new()),
            terminals: Mutex::new(BTreeMap::new()),
            persisted_meta: Mutex::new(persisted_meta),
            events_tx,
            launch_lock: tokio::sync::Mutex::new(()),
            incompatible_worker_error: Mutex::new(None),
            plugin_hooks: std::sync::RwLock::new(None),
            self_weak: Mutex::new(std::sync::Weak::new()),
        });
        *svc.self_weak.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&svc);
        // Best-effort adoption on startup (instant when no records directory exists).
        let _ = svc.adopt_existing_workers();
        svc
    }

    /// Attaches the plugin lifecycle hook dispatcher for `terminal.create.before`.
    pub fn set_plugin_hooks(&self, hooks: Arc<PluginHookDispatcher>) {
        *self.plugin_hooks.write().unwrap_or_else(|e| e.into_inner()) = Some(hooks);
    }

    fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
        self.plugin_hooks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Sets the HTTP endpoint URL used for `LYREL_TERMINAL_ACTIVITY_URL` injection.
    pub fn set_activity_url(&self, url: String) {
        *self.activity_url.lock().unwrap_or_else(|e| e.into_inner()) = Some(url);
    }

    /// Returns the configured activity endpoint URL, if bound.
    pub fn activity_url(&self) -> Option<String> {
        self.activity_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Overrides the worker executable path used when launching a new detached worker.
    pub fn set_worker_executable(&self, path: PathBuf) {
        self.config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker_executable = Some(path);
    }

    /// Subscribes to live terminal daemon events (`TerminalsChanged`, `BinaryOutput`, `StreamExit`, `AttentionRequired`).
    pub fn subscribe_events(&self) -> broadcast::Receiver<TerminalDaemonEvent> {
        self.events_tx.subscribe()
    }

    /// Accesses the shared [`TerminalActivityTracker`].
    pub fn activity(&self) -> &Arc<TerminalActivityTracker> {
        &self.activity
    }

    /// Accesses the persisted [`TerminalProfileStore`].
    pub fn profiles(&self) -> &TerminalProfileStore {
        &self.profiles
    }

    /// Returns the persisted terminal daemon configuration (`enableTerminalAgentHooks`).
    pub fn daemon_config(&self) -> TerminalDaemonConfig {
        self.profiles.config()
    }

    /// Updates `daemon.enableTerminalAgentHooks` (opt-in, defaults to `false`).
    pub fn set_enable_terminal_agent_hooks(
        &self,
        enabled: bool,
    ) -> Result<TerminalDaemonConfig, TerminalServiceError> {
        Ok(self.profiles.set_enable_terminal_agent_hooks(enabled)?)
    }

    /// Lists all effective terminal profiles (built-in bash/zsh/fish/PowerShell + custom).
    pub fn list_profiles(&self) -> Vec<TerminalProfile> {
        self.profiles.list()
    }

    /// Returns one terminal profile by ID.
    pub fn get_profile(&self, id: &str) -> Option<TerminalProfile> {
        self.profiles.get(id)
    }

    /// Validates and persists a custom terminal profile.
    pub fn upsert_profile(
        &self,
        profile: TerminalProfile,
    ) -> Result<TerminalProfile, TerminalServiceError> {
        Ok(self.profiles.upsert(profile)?)
    }

    /// Deletes a custom terminal profile (rejects deleting built-ins).
    pub fn delete_profile(&self, id: &str) -> Result<bool, TerminalServiceError> {
        Ok(self.profiles.delete(id)?)
    }

    /// Scans `$LYREL_HOME/terminal-worker/records/`, reaps stale records without signaling,
    /// classifies protocol versions, adopts `current`/`previous` workers, shuts down `obsolete`
    /// workers, refuses `newer` workers, and removes unreferenced stale self-copy directories.
    pub fn adopt_existing_workers(&self) -> Result<usize, TerminalServiceError> {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let report = reap_stale_records(
            &home,
            TERMINAL_WORKER_PROTOCOL_VERSION,
            &SystemProcessInspector,
        )
        .map_err(|err| TerminalServiceError::Worker {
            code: "worker_reap_failed".to_owned(),
            message: err.to_string(),
        })?;
        let _ = reap_stale_self_copies(&home, &report.referenced_copy_dirs);

        let mut adopted_count = 0usize;
        let weak = self
            .self_weak
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        for entry in report.surviving {
            if !matches!(entry.state, WorkerSlotState::Active(_)) {
                continue;
            }
            let Some(pid) = entry.pid else {
                continue;
            };
            let Ok(Some(record)) = read_active_record(&home, pid) else {
                continue;
            };
            let class = classify_protocol_version(
                Some(record.protocol_version),
                TERMINAL_WORKER_PROTOCOL_VERSION,
            );
            match class {
                VersionClass::Newer => {
                    *self
                        .incompatible_worker_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(format!(
                        "worker protocol version v{} is newer than daemon v{TERMINAL_WORKER_PROTOCOL_VERSION}",
                        record.protocol_version
                    ));
                }
                VersionClass::Obsolete => {
                    if let Ok(conn) = WorkerConnection::connect(
                        &record,
                        class,
                        self.events_tx.clone(),
                        weak.clone(),
                    ) {
                        conn.shutdown_worker_sync("obsolete_protocol_version");
                    }
                }
                VersionClass::Current | VersionClass::Previous => {
                    let already_connected = self
                        .workers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&record.record_id)
                        .is_some_and(|w| !w.is_closed());
                    if already_connected {
                        continue;
                    }
                    let Ok(conn) = WorkerConnection::connect(
                        &record,
                        class,
                        self.events_tx.clone(),
                        weak.clone(),
                    ) else {
                        continue;
                    };
                    let _ = conn.send_control(&ControlMessage::SetCapabilities {
                        capabilities: vec![CAP_TERMINAL_CHUNKED_REPLAY.to_owned()],
                        catch_up_on_slow: true,
                    });
                    // Populate initial terminal inventory from the worker's record snapshot,
                    // restoring workspace/agent/profile associations across `keepTerminals: true` restarts.
                    {
                        let mut slot_map =
                            conn.slot_to_id.lock().unwrap_or_else(|e| e.into_inner());
                        let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                        let saved = self
                            .persisted_meta
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        for t in &record.terminals {
                            slot_map.insert(t.terminal_slot, t.terminal_id.clone());
                            self.activity.register_or_get_token(&t.terminal_id);
                            let meta_restored = saved.get(&t.terminal_id).cloned().unwrap_or_default();
                            terms
                                .entry(t.terminal_id.clone())
                                .and_modify(|existing| {
                                    if !t.alive {
                                        existing.exited_confirmed = true;
                                    }
                                    if existing.workspace_id.is_none() {
                                        existing.workspace_id = meta_restored.workspace_id.clone();
                                    }
                                    if existing.agent_id.is_none() {
                                        existing.agent_id = meta_restored.agent_id.clone();
                                    }
                                    if existing.profile_id.is_none() {
                                        existing.profile_id = meta_restored.profile_id.clone();
                                    }
                                })
                                .or_insert_with(|| ManagedTerminalMeta {
                                    exited_confirmed: !t.alive,
                                    info: t.clone(),
                                    worker_record_id: record.record_id.clone(),
                                    workspace_id: meta_restored.workspace_id,
                                    agent_id: meta_restored.agent_id,
                                    profile_id: meta_restored.profile_id,
                                    size_owner: None,
                                    viewers: BTreeSet::new(),
                                });
                        }
                    }
                    self.workers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(record.record_id.clone(), conn);
                    adopted_count += 1;
                }
            }
        }
        Ok(adopted_count)
    }

    /// Returns a live `Current` worker, adopting an existing one or launching a new detached worker.
    async fn ensure_current_worker(&self) -> Result<Arc<WorkerConnection>, TerminalServiceError> {
        if let Some(existing) = self.find_live_current_worker() {
            return Ok(existing);
        }
        let _guard = self.launch_lock.lock().await;
        if let Some(existing) = self.find_live_current_worker() {
            return Ok(existing);
        }

        let _ = self.adopt_existing_workers();
        if let Some(existing) = self.find_live_current_worker() {
            return Ok(existing);
        }
        if let Some(reason) = self.incompatible_worker_error() {
            return Err(TerminalServiceError::Worker {
                code: "terminal_worker_incompatible".to_owned(),
                message: reason,
            });
        }

        let cfg_snapshot = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let report = reap_stale_records(
            &cfg_snapshot.home,
            TERMINAL_WORKER_PROTOCOL_VERSION,
            &SystemProcessInspector,
        )
        .map_err(|err| TerminalServiceError::Worker {
            code: "worker_reap_failed".to_owned(),
            message: err.to_string(),
        })?;
        check_worker_cap(&report.surviving)
            .map_err(|err| TerminalServiceError::CapReached(err.to_string()))?;

        let exe = resolve_worker_executable(cfg_snapshot.worker_executable.as_deref());
        let mut launch_cfg = LaunchConfig::new(cfg_snapshot.home.clone()).map_err(|err| {
            TerminalServiceError::Worker {
                code: "worker_launch_failed".to_owned(),
                message: err.to_string(),
            }
        })?;
        launch_cfg.source_exe = exe;
        launch_cfg.version = cfg_snapshot.version;
        launch_cfg.copied = cfg_snapshot.copied;

        let launched = tokio::task::spawn_blocking(move || launch_detached_worker(&launch_cfg))
            .await
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_launch_failed".to_owned(),
                message: err.to_string(),
            })?
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_launch_failed".to_owned(),
                message: err.to_string(),
            })?;

        let record = read_active_record(&cfg_snapshot.home, launched.pid)
            .map_err(|err| TerminalServiceError::Worker {
                code: "worker_record_failed".to_owned(),
                message: err.to_string(),
            })?
            .ok_or_else(|| TerminalServiceError::Worker {
                code: "worker_record_missing".to_owned(),
                message: format!("active record missing for worker pid {}", launched.pid),
            })?;

        let weak = self
            .self_weak
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let conn = WorkerConnection::connect(
            &record,
            VersionClass::Current,
            self.events_tx.clone(),
            weak,
        )?;
        let _ = conn
            .rpc(
                ControlMessage::SetCapabilities {
                    capabilities: vec![CAP_TERMINAL_CHUNKED_REPLAY.to_owned()],
                    catch_up_on_slow: true,
                },
                |w, tx| w.set_caps.push_back(tx),
            )
            .await;

        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(record.record_id.clone(), Arc::clone(&conn));
        Ok(conn)
    }

    fn find_live_current_worker(&self) -> Option<Arc<WorkerConnection>> {
        let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers
            .values()
            .find(|w| w.class == VersionClass::Current && !w.is_closed())
            .cloned()
    }

    /// Lists all terminals across connected workers (optionally filtered by `cwd`/`workspace_id`).
    pub async fn list_terminals(
        &self,
        cwd_filter: Option<&str>,
        workspace_filter: Option<&str>,
    ) -> Result<Vec<DaemonTerminalInfo>, TerminalServiceError> {
        let _ = self.adopt_existing_workers();
        let workers: Vec<Arc<WorkerConnection>> = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|w| !w.is_closed())
            .cloned()
            .collect();

        for conn in workers {
            if let Ok(ControlMessage::ListTerminalsResult { terminals }) = conn
                .rpc(ControlMessage::ListTerminals, |w, tx| w.list.push_back(tx))
                .await
            {
                let mut map = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                let saved = self
                    .persisted_meta
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for t in terminals {
                    self.activity.register_or_get_token(&t.terminal_id);
                    let meta_restored = saved.get(&t.terminal_id).cloned().unwrap_or_default();
                    map.entry(t.terminal_id.clone())
                        .and_modify(|m| {
                            if !t.alive {
                                m.exited_confirmed = true;
                            }
                            m.info = t.clone();
                            if m.workspace_id.is_none() {
                                m.workspace_id = meta_restored.workspace_id.clone();
                            }
                            if m.agent_id.is_none() {
                                m.agent_id = meta_restored.agent_id.clone();
                            }
                            if m.profile_id.is_none() {
                                m.profile_id = meta_restored.profile_id.clone();
                            }
                        })
                        .or_insert_with(|| ManagedTerminalMeta {
                            exited_confirmed: !t.alive,
                            info: t,
                            worker_record_id: conn.record_id.clone(),
                            workspace_id: meta_restored.workspace_id,
                            agent_id: meta_restored.agent_id,
                            profile_id: meta_restored.profile_id,
                            size_owner: None,
                            viewers: BTreeSet::new(),
                        });
                }
            }
        }

        let normalized_cwd_filter = cwd_filter.map(normalize_cwd_for_match);
        let out = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|m| {
                normalized_cwd_filter
                    .as_deref()
                    .is_none_or(|c| m.info.cwd.as_deref().is_some_and(|actual| cwd_matches(actual, c)))
            })
            .filter(|m| workspace_filter.is_none_or(|ws| m.workspace_id.as_deref() == Some(ws)))
            .map(|m| self.build_daemon_info(m))
            .collect();
        Ok(out)
    }

    /// Creates a new PTY terminal on a `Current` detached worker, applying profile templates
    /// and opt-in agent hook environment injection (`daemon.enableTerminalAgentHooks`).
    pub async fn create_terminal(
        &self,
        params: CreateDaemonTerminalParams,
    ) -> Result<DaemonTerminalInfo, TerminalServiceError> {
        let normalized_cwd = normalize_verbatim_cwd(&params.cwd);
        let resolved = self.profiles.resolve_launch(
            params.profile_id.as_deref(),
            params.command,
            params.args,
            Some(normalized_cwd),
            params.name,
        )?;
        let terminal_id = format!("term_{}", uuid::Uuid::new_v4().simple());
        let mut env = resolved.env;

        let (command, args) = if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::TerminalCreateBefore,
                    json!({
                        "terminalId": terminal_id,
                        "workspaceId": params.workspace_id,
                        "agentId": params.agent_id,
                        "command": resolved.command,
                        "args": resolved.args,
                        "cwd": resolved.cwd,
                    }),
                    None,
                )
                .await
                .map_err(|err| TerminalServiceError::Worker {
                    code: err.code,
                    message: err.message,
                })?;
            for (k, v) in outcome.open_patch.env {
                env.insert(k, v);
            }
            if let Some(wrap) = outcome.wrap {
                let Some(inner_cmd) = resolved.command else {
                    return Err(TerminalServiceError::Worker {
                        code: crate::plugins::hooks::ERR_LAUNCH_WRAP_UNSUPPORTED.to_owned(),
                        message: "cannot apply launchWrap without an explicit terminal command"
                            .to_owned(),
                    });
                };
                let mut wrapped_args = wrap.args;
                wrapped_args.push(inner_cmd);
                wrapped_args.extend(resolved.args);
                (Some(wrap.program), wrapped_args)
            } else {
                (resolved.command, resolved.args)
            }
        } else {
            (resolved.command, resolved.args)
        };

        let worker = self.ensure_current_worker().await?;
        let token = self.activity.register_or_get_token(&terminal_id);

        if self.daemon_config().enable_terminal_agent_hooks {
            let activity_url = self.activity_url().unwrap_or_default();
            let hook_cli = resolve_hook_cli();
            let hook_env = build_terminal_hook_env(
                &terminal_id,
                &token,
                &activity_url,
                hook_cli.as_deref().unwrap_or(""),
            );
            env.extend(hook_env);
        }

        let inherited_term = std::env::var("TERM").ok();
        let inherited_colorterm = std::env::var("COLORTERM").ok();
        lyrel_terminal_worker::pty_manager::normalize_pty_terminal_env(
            &mut env,
            inherited_term.as_deref(),
            inherited_colorterm.as_deref(),
        );

        let resp = worker
            .rpc(
                ControlMessage::CreateTerminal {
                    terminal_id: Some(terminal_id.clone()),
                    command,
                    args,
                    cwd: resolved.cwd.clone(),
                    env,
                    cols: params.cols.max(1),
                    rows: params.rows.max(1),
                    title: resolved.title,
                },
                |w, tx| w.create.push_back(tx),
            )
            .await?;

        let created = match resp {
            ControlMessage::CreateTerminalResult { terminal } => terminal,
            other => {
                self.activity.remove(&terminal_id);
                return Err(TerminalServiceError::Worker {
                    code: "unexpected_response".to_owned(),
                    message: format!("unexpected createTerminal reply: {other:?}"),
                });
            }
        };

        let meta = ManagedTerminalMeta {
            exited_confirmed: !created.alive,
            info: created,
            worker_record_id: worker.record_id.clone(),
            workspace_id: params.workspace_id.clone(),
            agent_id: params.agent_id.clone(),
            profile_id: resolved.profile_id.clone(),
            size_owner: None,
            viewers: BTreeSet::new(),
        };
        let daemon_info = self.build_daemon_info(&meta);
        self.terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(terminal_id.clone(), meta);
        self.save_persisted_terminal_meta(
            &terminal_id,
            PersistedTerminalMeta {
                workspace_id: params.workspace_id.clone(),
                agent_id: params.agent_id.clone(),
                profile_id: resolved.profile_id,
            },
        );

        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id,
            cwd: daemon_info.cwd.clone(),
            workspace_id: daemon_info.workspace_id.clone(),
            terminal: Box::new(Some(daemon_info.clone())),
            removed: false,
        });
        Ok(daemon_info)
    }

    /// Renames a terminal via the frozen worker `setTitle` command.
    pub async fn rename_terminal(
        &self,
        terminal_id: &str,
        title: String,
    ) -> Result<DaemonTerminalInfo, TerminalServiceError> {
        let worker = self.worker_for_terminal(terminal_id)?;
        let resp = worker
            .rpc(
                ControlMessage::SetTitle {
                    terminal_id: terminal_id.to_owned(),
                    title: title.clone(),
                },
                |w, tx| w.set_title.push_back(tx),
            )
            .await?;
        let applied_title = match resp {
            ControlMessage::SetTitleAck { title, .. } => title,
            other => {
                return Err(TerminalServiceError::Worker {
                    code: "unexpected_response".to_owned(),
                    message: format!("unexpected setTitle reply: {other:?}"),
                });
            }
        };
        let daemon_info = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            meta.info.title = applied_title;
            self.build_daemon_info(meta)
        };
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: daemon_info.cwd.clone(),
            workspace_id: daemon_info.workspace_id.clone(),
            terminal: Box::new(Some(daemon_info.clone())),
            removed: false,
        });
        Ok(daemon_info)
    }

    /// Attaches a WS viewer to a terminal and opens a replay stream (`0x06`–`0x08` or legacy `0x05`).
    pub async fn subscribe_terminal(
        &self,
        terminal_id: &str,
        source_id: u64,
        chunked_replay: bool,
        max_history_lines: Option<usize>,
    ) -> Result<
        (
            DaemonTerminalInfo,
            u64,
            mpsc::UnboundedReceiver<ReplayStreamItem>,
        ),
        TerminalServiceError,
    > {
        let worker = self.worker_for_terminal(terminal_id)?;
        let resp = worker
            .rpc(
                ControlMessage::AttachTerminal {
                    terminal_id: terminal_id.to_owned(),
                },
                |w, tx| w.attach.push_back(tx),
            )
            .await?;
        let (terminal_info, latest_revision) = match resp {
            ControlMessage::AttachTerminalResult {
                terminal,
                latest_revision,
            } => (terminal, latest_revision),
            other => {
                return Err(TerminalServiceError::Worker {
                    code: "unexpected_response".to_owned(),
                    message: format!("unexpected attachTerminal reply: {other:?}"),
                });
            }
        };
        let worker_slot = terminal_info.terminal_slot;
        let daemon_info = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            if !terminal_info.alive {
                meta.exited_confirmed = true;
            }
            meta.info = terminal_info;
            meta.viewers.insert(source_id);
            self.build_daemon_info(meta)
        };
        let replay_rx = worker.request_replay_stream(
            terminal_id,
            worker_slot,
            chunked_replay,
            max_history_lines,
        )?;
        Ok((daemon_info, latest_revision, replay_rx))
    }

    /// Detaches a WS viewer and releases size ownership if held by `source_id`.
    pub fn unsubscribe_terminal(&self, terminal_id: &str, source_id: u64) {
        let should_detach = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.viewers.remove(&source_id);
            if meta.size_owner == Some(source_id) {
                meta.size_owner = None;
            }
            meta.viewers.is_empty()
        };
        if should_detach && let Ok(worker) = self.worker_for_terminal(terminal_id) {
            let _ = worker.send_control(&ControlMessage::DetachTerminal {
                terminal_id: terminal_id.to_owned(),
            });
        }
    }

    /// Cleans up viewer subscriptions and size ownership when a physical WS connection closes.
    pub fn detach_source(&self, source_id: u64) {
        let to_detach: Vec<(String, String)> = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = Vec::new();
            for meta in terms.values_mut() {
                if meta.viewers.remove(&source_id) && meta.viewers.is_empty() {
                    list.push((meta.info.terminal_id.clone(), meta.worker_record_id.clone()));
                }
                if meta.size_owner == Some(source_id) {
                    meta.size_owner = None;
                }
            }
            list
        };
        for (tid, rec_id) in to_detach {
            if let Some(worker) = self
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&rec_id)
                .cloned()
            {
                let _ = worker.send_control(&ControlMessage::DetachTerminal { terminal_id: tid });
            }
        }
    }

    /// Writes raw keyboard/stdin bytes directly into the terminal's worker `0x02` stream.
    pub fn write_input(&self, terminal_id: &str, data: &[u8]) -> Result<(), TerminalServiceError> {
        let (worker, slot) = self.worker_and_slot(terminal_id)?;
        worker.send_pty_input(slot, data)
    }

    /// Applies `last-interacting-client-wins` resize ownership arbitration:
    /// - `Claim`: claims size ownership for `source_id` and resizes PTY.
    /// - `Update`: resizes ONLY when unowned or already owned by `source_id`.
    /// - `None`: claims if currently unowned, otherwise updates only if owner matches.
    pub fn resize_terminal(
        &self,
        terminal_id: &str,
        source_id: u64,
        rows: u16,
        cols: u16,
        intent: Option<TerminalResizeIntent>,
    ) -> Result<ResizeOutcome, TerminalServiceError> {
        let rows = rows.max(1);
        let cols = cols.max(1);
        let (apply, owner, rec_id) = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            let (apply, next_owner) = match intent {
                Some(TerminalResizeIntent::Claim) => (true, Some(source_id)),
                Some(TerminalResizeIntent::Update) => {
                    if meta.size_owner.is_none() || meta.size_owner == Some(source_id) {
                        (true, meta.size_owner)
                    } else {
                        (false, meta.size_owner)
                    }
                }
                None => {
                    if meta.size_owner.is_none() || meta.size_owner == Some(source_id) {
                        (true, Some(source_id))
                    } else {
                        (false, meta.size_owner)
                    }
                }
            };
            meta.size_owner = next_owner;
            if apply {
                meta.info.rows = rows;
                meta.info.cols = cols;
            }
            (apply, next_owner, meta.worker_record_id.clone())
        };

        if apply {
            let worker = self
                .workers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&rec_id)
                .cloned()
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            worker.send_control(&ControlMessage::Resize {
                terminal_id: terminal_id.to_owned(),
                cols,
                rows,
            })?;
        }
        Ok(ResizeOutcome {
            applied: apply,
            owner,
        })
    }

    /// Terminates a terminal via its owning worker and emits `terminals_changed`.
    pub async fn kill_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<DaemonTerminalInfo, TerminalServiceError> {
        let worker = self.worker_for_terminal(terminal_id)?;
        let _ = worker
            .rpc(
                ControlMessage::KillTerminal {
                    terminal_id: terminal_id.to_owned(),
                },
                |w, tx| w.kill.push_back(tx),
            )
            .await?;
        let removed_info = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let meta = terms
                .get_mut(terminal_id)
                .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
            meta.info.alive = false;
            self.build_daemon_info(meta)
        };
        self.activity.remove(terminal_id);
        self.remove_persisted_terminal_meta(terminal_id);
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: removed_info.cwd.clone(),
            workspace_id: removed_info.workspace_id.clone(),
            terminal: Box::new(Some(removed_info.clone())),
            removed: true,
        });
        Ok(removed_info)
    }

    /// Terminates every terminal belonging to `workspace_id` or rooted at/inside `cwd` and waits
    /// until the worker confirms child/PTY teardown so directory locks are released on Windows.
    pub async fn kill_terminals_for_workspace(
        &self,
        workspace_id: &str,
        cwd: Option<&Path>,
    ) -> usize {
        let mut candidates = BTreeSet::new();
        if let Ok(all_terms) = self.list_terminals(None, None).await {
            for t in all_terms {
                let ws_match = t.workspace_id.as_deref() == Some(workspace_id);
                let cwd_match = cwd.is_some_and(|w| {
                    t.cwd
                        .as_deref()
                        .is_some_and(|tc| terminal_cwd_matches_or_is_under(tc, w))
                });
                if ws_match || cwd_match {
                    candidates.insert(t.terminal_id);
                }
            }
        }
        {
            let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let saved = self
                .persisted_meta
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (tid, meta) in terms.iter() {
                let saved_ws = saved.get(tid).and_then(|s| s.workspace_id.as_deref());
                let ws_match = meta.workspace_id.as_deref() == Some(workspace_id)
                    || saved_ws == Some(workspace_id);
                let cwd_match = cwd.is_some_and(|w| {
                    meta.info
                        .cwd
                        .as_deref()
                        .is_some_and(|tc| terminal_cwd_matches_or_is_under(tc, w))
                });
                if ws_match || cwd_match {
                    candidates.insert(tid.clone());
                }
            }
            for (tid, s) in saved.iter() {
                if s.workspace_id.as_deref() == Some(workspace_id) && terms.contains_key(tid) {
                    candidates.insert(tid.clone());
                }
            }
        }

        let mut killed = Vec::new();
        for tid in candidates {
            if self.kill_terminal(&tid).await.is_ok() {
                killed.push(tid);
            }
        }

        if !killed.is_empty() {
            // Wait until worker `TerminalExit` or `ListTerminals` confirms every killed terminal
            // has exited and dropped ConPTY handles (not merely `meta.info.alive == false`).
            let deadline = tokio::time::Instant::now() + Duration::from_millis(1200);
            loop {
                let unresolved: Vec<String> = {
                    let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                    let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
                    killed
                        .iter()
                        .filter(|tid| {
                            let Some(meta) = terms.get(tid.as_str()) else {
                                return false;
                            };
                            if meta.exited_confirmed {
                                return false;
                            }
                            workers
                                .get(&meta.worker_record_id)
                                .is_some_and(|w| !w.is_closed())
                        })
                        .cloned()
                        .collect()
                };
                if unresolved.is_empty() || tokio::time::Instant::now() >= deadline {
                    break;
                }

                let workers_snapshot: Vec<Arc<WorkerConnection>> = self
                    .workers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter(|w| !w.is_closed())
                    .cloned()
                    .collect();
                for conn in workers_snapshot {
                    if let Ok(ControlMessage::ListTerminalsResult { terminals }) = conn
                        .rpc(ControlMessage::ListTerminals, |w, tx| w.list.push_back(tx))
                        .await
                    {
                        let mut by_id = std::collections::HashMap::with_capacity(terminals.len());
                        for t in terminals {
                            by_id.insert(t.terminal_id.clone(), t);
                        }
                        let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                        for tid in &unresolved {
                            if let Some(meta) = terms.get_mut(tid)
                                && meta.worker_record_id == conn.record_id
                            {
                                match by_id.get(tid) {
                                    None => meta.exited_confirmed = true,
                                    Some(info) if !info.alive => {
                                        meta.info = info.clone();
                                        meta.exited_confirmed = true;
                                    }
                                    Some(_) => {}
                                }
                            }
                        }
                    }
                }

                let still_waiting = {
                    let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
                    let workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
                    killed.iter().any(|tid| {
                        terms.get(tid.as_str()).is_some_and(|m| {
                            !m.exited_confirmed
                                && workers
                                    .get(&m.worker_record_id)
                                    .is_some_and(|w| !w.is_closed())
                        })
                    })
                };
                if !still_waiting || tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }

            #[cfg(windows)]
            {
                // Yield briefly after ConPTY `ClosePseudoConsole` / `conhost.exe` release so
                // Windows kernel directory handles finish closing before worktree deletion.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        killed.len()
    }

    /// Captures a terminal's current ANSI screen + scrollback snapshot, optionally stripping ANSI
    /// escapes and slicing `[start..end]` lines.
    pub async fn capture_terminal(
        &self,
        terminal_id: &str,
        start: Option<i64>,
        end: Option<i64>,
        strip_ansi: bool,
    ) -> Result<String, TerminalServiceError> {
        let (worker, slot) = self.worker_and_slot(terminal_id)?;
        let mut rx = worker.request_replay_stream(terminal_id, slot, false, None)?;
        let mut payload = Vec::new();
        while let Some(item) = tokio::time::timeout(WORKER_RPC_TIMEOUT, rx.recv())
            .await
            .map_err(|_| TerminalServiceError::Timeout)?
        {
            match item {
                ReplayStreamItem::SnapshotReady { .. } => {}
                ReplayStreamItem::Frame(frame) => {
                    payload.extend_from_slice(&frame.data);
                    if matches!(frame.kind, FrameKind::Restore | FrameKind::ReplayEnd) {
                        break;
                    }
                }
                ReplayStreamItem::Error { code, message } => {
                    return Err(TerminalServiceError::Worker { code, message });
                }
            }
        }
        let raw_text = String::from_utf8_lossy(&payload).into_owned();
        let cleaned = if strip_ansi {
            strip_ansi_sequences(&raw_text)
        } else {
            raw_text
        };
        Ok(slice_lines(&cleaned, start, end))
    }

    /// Records a validated activity event from `POST /api/terminal-activity` and broadcasts
    /// `terminal_attention_required` / `terminals_changed` events as needed.
    pub fn record_activity_event(
        &self,
        terminal_id: &str,
        event: &str,
    ) -> Result<ActivityTransition, TerminalServiceError> {
        let transition = self.activity.record_event(terminal_id, event)?;
        self.emit_activity_transition(terminal_id, &transition);
        Ok(transition)
    }

    /// Clears attention (`finished` AND `needs_input`) when a user focuses a terminal.
    pub fn focus_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<TerminalActivitySnapshot, TerminalServiceError> {
        let transition = self
            .activity
            .focus_terminal(terminal_id)
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        self.emit_activity_transition(terminal_id, &transition);
        Ok(transition.snapshot)
    }

    /// Marks a terminal as read: clears `finished` ONLY and preserves `needs_input`.
    pub fn mark_terminal_read(
        &self,
        terminal_id: &str,
    ) -> Result<TerminalActivitySnapshot, TerminalServiceError> {
        let transition = self
            .activity
            .mark_as_read(terminal_id)
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        self.emit_activity_transition(terminal_id, &transition);
        Ok(transition.snapshot)
    }

    /// Shuts down daemon-side worker connections.
    ///
    /// When `keep_terminals == true`, only disconnects controller IPC so detached workers
    /// and their PTYs survive daemon restart. When `false`, shuts down all connected workers.
    pub fn shutdown(&self, keep_terminals: bool) {
        let workers: Vec<Arc<WorkerConnection>> = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for conn in workers {
            if keep_terminals {
                conn.disconnect();
            } else {
                conn.shutdown_worker_sync("daemon_stop");
            }
        }
        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Returns the last incompatible worker error message recorded during adoption, if any.
    pub fn incompatible_worker_error(&self) -> Option<String> {
        self.incompatible_worker_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the current descriptor for one terminal, if tracked.
    pub fn get_terminal(&self, terminal_id: &str) -> Option<DaemonTerminalInfo> {
        let terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
        terms.get(terminal_id).map(|m| self.build_daemon_info(m))
    }

    fn emit_activity_transition(&self, terminal_id: &str, transition: &ActivityTransition) {
        if let Some(reason) = transition.newly_required_attention {
            let reason_str = match reason {
                crate::terminal_activity::TerminalAttentionReason::Finished => "finished",
                crate::terminal_activity::TerminalAttentionReason::NeedsInput => "needs_input",
            };
            let _ = self.events_tx.send(TerminalDaemonEvent::AttentionRequired {
                terminal_id: terminal_id.to_owned(),
                reason: reason_str.to_owned(),
                activity: transition.snapshot.clone(),
            });
        }
        if (transition.state_changed || transition.attention_changed)
            && let Some(info) = self.get_terminal(terminal_id)
        {
            let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
                terminal_id: terminal_id.to_owned(),
                cwd: info.cwd.clone(),
                workspace_id: info.workspace_id.clone(),
                terminal: Box::new(Some(info)),
                removed: false,
            });
        }
    }

    fn worker_for_terminal(
        &self,
        terminal_id: &str,
    ) -> Result<Arc<WorkerConnection>, TerminalServiceError> {
        let rec_id = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(terminal_id)
            .map(|m| m.worker_record_id.clone())
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        self.workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&rec_id)
            .cloned()
            .ok_or_else(|| TerminalServiceError::Worker {
                code: "worker_disconnected".to_owned(),
                message: format!("worker {rec_id} is not connected"),
            })
    }

    fn worker_and_slot(
        &self,
        terminal_id: &str,
    ) -> Result<(Arc<WorkerConnection>, u32), TerminalServiceError> {
        let (rec_id, slot) = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(terminal_id)
            .map(|m| (m.worker_record_id.clone(), m.info.terminal_slot))
            .ok_or_else(|| TerminalServiceError::NotFound(terminal_id.to_owned()))?;
        let conn = self
            .workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&rec_id)
            .cloned()
            .ok_or_else(|| TerminalServiceError::Worker {
                code: "worker_disconnected".to_owned(),
                message: format!("worker {rec_id} is not connected"),
            })?;
        Ok((conn, slot))
    }

    fn update_revision(&self, terminal_id: &str, rev: u64) {
        if let Some(meta) = self
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(terminal_id)
        {
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
        }
    }

    fn mark_exited(&self, terminal_id: &str, exit_code: Option<i32>, rev: u64) {
        let info = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.info.alive = false;
            meta.exited_confirmed = true;
            meta.info.exit_code = exit_code;
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
            self.build_daemon_info(meta)
        };
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: info.cwd.clone(),
            workspace_id: info.workspace_id.clone(),
            terminal: Box::new(Some(info)),
            removed: false,
        });
    }

    fn update_title(&self, terminal_id: &str, title: String, rev: u64) {
        let info = {
            let mut terms = self.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let Some(meta) = terms.get_mut(terminal_id) else {
                return;
            };
            meta.info.title = title;
            meta.info.latest_revision = meta.info.latest_revision.max(rev);
            self.build_daemon_info(meta)
        };
        let _ = self.events_tx.send(TerminalDaemonEvent::TerminalsChanged {
            terminal_id: terminal_id.to_owned(),
            cwd: info.cwd.clone(),
            workspace_id: info.workspace_id.clone(),
            terminal: Box::new(Some(info)),
            removed: false,
        });
    }

    fn save_persisted_terminal_meta(&self, terminal_id: &str, meta: PersistedTerminalMeta) {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let mut map = self
            .persisted_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.insert(terminal_id.to_owned(), meta);
        let _ = write_json_atomic(&home.join("terminal-metadata.json"), &*map);
    }

    fn remove_persisted_terminal_meta(&self, terminal_id: &str) {
        let home = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .home
            .clone();
        let mut map = self
            .persisted_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if map.remove(terminal_id).is_some() {
            let _ = write_json_atomic(&home.join("terminal-metadata.json"), &*map);
        }
    }

    fn build_daemon_info(&self, meta: &ManagedTerminalMeta) -> DaemonTerminalInfo {
        let snap = self.activity.snapshot(&meta.info.terminal_id);
        let (activity_state, requires_attention, attention_reason) = match snap {
            Some(s) => (
                match s.state {
                    crate::terminal_activity::TerminalActivityState::Idle => "idle".to_owned(),
                    crate::terminal_activity::TerminalActivityState::Working => {
                        "working".to_owned()
                    }
                },
                s.requires_attention,
                s.attention_reason.map(|r| match r {
                    crate::terminal_activity::TerminalAttentionReason::Finished => {
                        "finished".to_owned()
                    }
                    crate::terminal_activity::TerminalAttentionReason::NeedsInput => {
                        "needs_input".to_owned()
                    }
                }),
            ),
            None => ("idle".to_owned(), false, None),
        };
        DaemonTerminalInfo {
            terminal_id: meta.info.terminal_id.clone(),
            worker_record_id: meta.worker_record_id.clone(),
            worker_slot: meta.info.terminal_slot,
            title: meta.info.title.clone(),
            pid: meta.info.pid,
            rows: meta.info.rows,
            cols: meta.info.cols,
            cwd: meta.info.cwd.clone(),
            workspace_id: meta.workspace_id.clone(),
            agent_id: meta.agent_id.clone(),
            profile_id: meta.profile_id.clone(),
            created_at: meta.info.created_at.clone(),
            alive: meta.info.alive,
            exit_code: meta.info.exit_code,
            latest_revision: meta.info.latest_revision,
            activity_state,
            requires_attention,
            attention_reason,
            size_owner: meta.size_owner,
        }
    }
}

fn load_persisted_terminal_meta(home: &Path) -> BTreeMap<String, PersistedTerminalMeta> {
    read_file_with_retry(&home.join("terminal-metadata.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn resolve_worker_executable(explicit: Option<&Path>) -> PathBuf {
    let env_exe = std::env::var_os("LYREL_TERMINAL_WORKER_EXE")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    resolve_worker_executable_with(explicit, env_exe.as_deref(), current_exe.as_deref())
}

fn resolve_worker_executable_with(
    explicit: Option<&Path>,
    env_exe: Option<&Path>,
    current_exe: Option<&Path>,
) -> PathBuf {
    if let Some(p) = explicit
        && p.exists()
    {
        return p.to_path_buf();
    }
    if let Some(p) = env_exe
        && p.exists()
    {
        return p.to_path_buf();
    }
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    if let Some(current) = current_exe {
        let mut search_dirs = Vec::new();
        if let Some(parent) = current.parent() {
            search_dirs.push(parent.to_path_buf());
            if parent.file_name().and_then(|n| n.to_str()) == Some("deps")
                && let Some(grandparent) = parent.parent()
            {
                search_dirs.push(grandparent.to_path_buf());
            }
        }
        for name in [
            format!("lyrel-terminal-worker{exe_suffix}"),
            format!("lyrel-daemon{exe_suffix}"),
            format!("lyrel{exe_suffix}"),
        ] {
            for dir in &search_dirs {
                let candidate = dir.join(&name);
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        return current.to_path_buf();
    }
    PathBuf::from(format!("lyrel-terminal-worker{exe_suffix}"))
}

fn resolve_hook_cli() -> Option<String> {
    if let Ok(current) = std::env::current_exe() {
        let name = current
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.starts_with("lyrel-daemon") || name == "lyrel" || name == "lyrel.exe" {
            return Some(current.to_string_lossy().into_owned());
        }
    }
    None
}

/// Strips ANSI CSI, OSC, and simple 2-byte escape sequences for clean `capture_terminal` output.
pub fn strip_ansi_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                // CSI sequence ends with byte in 0x40..=0x7E.
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC sequence ends with BEL (\x07) or ST (ESC \).
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some('(') | Some(')') | Some('*') | Some('+') => {
                chars.next();
                chars.next();
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn normalize_verbatim_cwd(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

fn normalize_cwd_for_match(path: &str) -> String {
    let stripped = normalize_verbatim_cwd(path);
    #[cfg(windows)]
    {
        let mut slash_norm = stripped.replace('/', r"\");
        while slash_norm.len() > 3 && slash_norm.ends_with('\\') {
            slash_norm.pop();
        }
        slash_norm
    }
    #[cfg(not(windows))]
    {
        let mut norm = stripped;
        while norm.len() > 1 && norm.ends_with('/') {
            norm.pop();
        }
        norm
    }
}

fn cwd_matches(actual: &str, normalized_filter: &str) -> bool {
    let normalized_actual = normalize_cwd_for_match(actual);
    #[cfg(windows)]
    {
        normalized_actual.eq_ignore_ascii_case(normalized_filter)
    }
    #[cfg(not(windows))]
    {
        normalized_actual == normalized_filter
    }
}

fn terminal_cwd_matches_or_is_under(actual: &str, target_cwd: &Path) -> bool {
    let norm_actual = normalize_cwd_for_match(actual);
    let canon_actual = std::fs::canonicalize(actual)
        .ok()
        .map(|p| normalize_cwd_for_match(&p.to_string_lossy()));
    let mut target_forms = vec![normalize_cwd_for_match(&target_cwd.to_string_lossy())];
    if let Ok(canon_target) = std::fs::canonicalize(target_cwd) {
        let cf = normalize_cwd_for_match(&canon_target.to_string_lossy());
        if !target_forms.contains(&cf) {
            target_forms.push(cf);
        }
    }

    let sep = if cfg!(windows) { '\\' } else { '/' };
    let actual_forms: Vec<&str> = std::iter::once(norm_actual.as_str())
        .chain(canon_actual.as_deref())
        .collect();

    for a in actual_forms {
        for t in &target_forms {
            let matches_exact = if cfg!(windows) {
                a.eq_ignore_ascii_case(t)
            } else {
                a == t
            };
            if matches_exact {
                return true;
            }
            let prefix = if t.ends_with(sep) {
                t.clone()
            } else {
                format!("{t}{sep}")
            };
            let matches_child = if cfg!(windows) {
                a.len() > prefix.len()
                    && a.get(..prefix.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
            } else {
                a.starts_with(&prefix)
            };
            if matches_child {
                return true;
            }
        }
    }
    false
}

fn slice_lines(text: &str, start: Option<i64>, end: Option<i64>) -> String {
    if start.is_none() && end.is_none() {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let len = lines.len() as i64;
    let norm = |idx: i64| -> usize {
        if idx < 0 {
            (len + idx).max(0) as usize
        } else {
            idx.min(len) as usize
        }
    };
    let s = start.map(norm).unwrap_or(0);
    let e = end.map(norm).unwrap_or(lines.len());
    if s >= e {
        return String::new();
    }
    lines[s..e].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_worker_executable_falls_back_to_lyrel_current_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
        let lyrel_exe = tmp.path().join(format!("lyrel{exe_suffix}"));
        std::fs::write(&lyrel_exe, b"stub").unwrap();

        let resolved = resolve_worker_executable_with(None, None, Some(&lyrel_exe));
        assert_eq!(resolved, lyrel_exe);

        // When dedicated `lyrel-terminal-worker` sits beside `lyrel`, prefer it.
        let worker_exe = tmp
            .path()
            .join(format!("lyrel-terminal-worker{exe_suffix}"));
        std::fs::write(&worker_exe, b"stub").unwrap();
        let resolved2 = resolve_worker_executable_with(None, None, Some(&lyrel_exe));
        assert_eq!(resolved2, worker_exe);

        // Explicit / env override outrank siblings.
        let env_exe = tmp.path().join(format!("custom-worker{exe_suffix}"));
        std::fs::write(&env_exe, b"stub").unwrap();
        let resolved3 = resolve_worker_executable_with(None, Some(&env_exe), Some(&lyrel_exe));
        assert_eq!(resolved3, env_exe);
    }

    #[test]
    fn persisted_terminal_metadata_restores_workspace_id_across_reinit() {
        let tmp = tempfile::tempdir().unwrap();
        let svc1 = TerminalService::initialize(TerminalServiceConfig::new(tmp.path().to_path_buf()));
        svc1.save_persisted_terminal_meta(
            "term_keep_1",
            PersistedTerminalMeta {
                workspace_id: Some("ws_alpha".to_owned()),
                agent_id: Some("agent_1".to_owned()),
                profile_id: Some("pwsh".to_owned()),
            },
        );
        drop(svc1);

        let svc2 = TerminalService::initialize(TerminalServiceConfig::new(tmp.path().to_path_buf()));
        let loaded = svc2
            .persisted_meta
            .lock()
            .unwrap()
            .get("term_keep_1")
            .cloned()
            .expect("persisted metadata loaded on reinit");
        assert_eq!(loaded.workspace_id.as_deref(), Some("ws_alpha"));
        assert_eq!(loaded.agent_id.as_deref(), Some("agent_1"));
        assert_eq!(loaded.profile_id.as_deref(), Some("pwsh"));

        svc2.remove_persisted_terminal_meta("term_keep_1");
        assert!(!svc2.persisted_meta.lock().unwrap().contains_key("term_keep_1"));
    }

    #[test]
    fn cwd_matches_handles_slashes_and_verbatim_prefixes() {
        let filter = normalize_cwd_for_match(r"\\?\C:/Users/Test/Repo/");
        #[cfg(windows)]
        assert!(cwd_matches(r"c:\users\test\repo", &filter));
        #[cfg(not(windows))]
        assert!(cwd_matches(r"\\?\C:/Users/Test/Repo", &filter));
    }

    #[test]
    fn terminal_cwd_matches_or_is_under_handles_subdirectories_and_non_siblings() {
        let base = Path::new(r"C:\Users\Test\worktrees\wt_1");
        #[cfg(windows)]
        {
            assert!(terminal_cwd_matches_or_is_under(
                r"\\?\c:/users/test/worktrees/wt_1/",
                base
            ));
            assert!(terminal_cwd_matches_or_is_under(
                r"c:\users\test\worktrees\wt_1\src\app",
                base
            ));
            assert!(!terminal_cwd_matches_or_is_under(
                r"C:\Users\Test\worktrees\wt_10",
                base
            ));
        }
        #[cfg(not(windows))]
        {
            let unix_base = Path::new("/tmp/worktrees/wt_1");
            assert!(terminal_cwd_matches_or_is_under(
                "/tmp/worktrees/wt_1/",
                unix_base
            ));
            assert!(terminal_cwd_matches_or_is_under(
                "/tmp/worktrees/wt_1/src/app",
                unix_base
            ));
            assert!(!terminal_cwd_matches_or_is_under(
                "/tmp/worktrees/wt_10",
                unix_base
            ));
        }
    }
}
