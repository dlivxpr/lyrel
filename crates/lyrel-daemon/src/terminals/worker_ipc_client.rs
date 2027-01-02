//! IPC client connection managing detached `lyrel-terminal-worker` framing,
//! RPC waiter matching, binary replay streams, and reconnect state.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use lyrel_terminal_worker::TERMINAL_WORKER_PROTOCOL_VERSION;
use lyrel_terminal_worker::framing::{
    ControlMessage, FrameKind, PtyBinaryFrame, decode_control, decode_pty_binary,
    decode_replay_binary, read_frame, write_control, write_pty_binary,
};
use lyrel_terminal_worker::ipc::{IpcStream, connect_ipc};
use lyrel_terminal_worker::records::WorkerRecord;
use lyrel_terminal_worker::versioning::VersionClass;
use tokio::sync::{broadcast, mpsc, oneshot};

use super::session_service::{
    ReplayStreamItem, TerminalDaemonEvent, TerminalService, TerminalServiceError,
};

pub(super) const WORKER_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const WORKER_RPC_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct PendingWaiters {
    pub(super) list: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) create: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) attach: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) kill: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) set_title: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) set_caps: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) command_output:
        VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
    pub(super) shutdown: VecDeque<oneshot::Sender<Result<ControlMessage, TerminalServiceError>>>,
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
            command_output: VecDeque::new(),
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
        for tx in self.command_output.drain(..) {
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

pub(super) struct WorkerConnection {
    pub(super) record_id: String,
    pub(super) pid: u32,
    pub(super) class: VersionClass,
    writer: Mutex<IpcStream>,
    reader_handle: IpcStream,
    waiters: Mutex<PendingWaiters>,
    pub(super) slot_to_id: Mutex<BTreeMap<u32, String>>,
    closed: AtomicBool,
}

impl WorkerConnection {
    pub(super) fn connect(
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
            pid: record.pid,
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
            ControlMessage::TerminalCwdChanged {
                terminal_id,
                terminal_slot: _,
                cwd,
                revision,
            } => {
                if let Some(svc) = service_weak.upgrade() {
                    svc.update_cwd(&terminal_id, cwd, revision);
                }
            }
            ControlMessage::TerminalCommandEvent {
                terminal_id,
                terminal_slot: _,
                phase,
                exit_code,
                duration_ms: _,
                revision,
            } => {
                if let Some(svc) = service_weak.upgrade() {
                    svc.handle_command_event(&terminal_id, phase, exit_code, revision);
                }
            }
            ControlMessage::TerminalProgramStatus {
                terminal_id,
                terminal_slot: _,
                event,
                revision,
            } => {
                if let Some(svc) = service_weak.upgrade() {
                    svc.handle_program_status(&terminal_id, event, revision);
                }
            }
            ControlMessage::GetCommandOutputResult {
                terminal_id,
                output,
                exit_code,
                running,
                truncated,
            } => {
                if let Some(tx) = self
                    .waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .command_output
                    .pop_front()
                {
                    let _ = tx.send(Ok(ControlMessage::GetCommandOutputResult {
                        terminal_id,
                        output,
                        exit_code,
                        running,
                        truncated,
                    }));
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
                } else if let Some(tx) = w.command_output.pop_front() {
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

    pub(super) fn send_control(&self, msg: &ControlMessage) -> Result<(), TerminalServiceError> {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_control(&mut *writer, msg).map_err(|err| TerminalServiceError::Worker {
            code: "worker_write_failed".to_owned(),
            message: err.to_string(),
        })
    }

    pub(super) fn send_pty_input(
        &self,
        slot: u32,
        data: &[u8],
    ) -> Result<(), TerminalServiceError> {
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

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(super) fn disconnect(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .fail_all("controller disconnected");
            self.reader_handle.shutdown();
        }
    }

    pub(super) async fn rpc(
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

    pub(super) fn request_replay_stream(
        &self,
        terminal_id: &str,
        terminal_slot: u32,
        chunked: bool,
        max_history_lines: Option<usize>,
        plain: bool,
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
            plain,
        }) {
            let mut w = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(q) = w.pending_replays.get_mut(&terminal_slot) {
                q.pop_back();
            }
            return Err(err);
        }
        Ok(rx)
    }

    pub(super) fn shutdown_worker_sync(&self, reason: &str) {
        let _ = self.send_control(&ControlMessage::Shutdown {
            reason: Some(reason.to_owned()),
        });
        thread::sleep(Duration::from_millis(50));
        self.disconnect();
    }
}
