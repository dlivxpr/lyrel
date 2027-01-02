//! Detached worker server (`--serve --record-id <id>`): private IPC bind, `<pid>.json`
//! ownership, constant-time `hello` handshake (`HELLO_TIMEOUT = 5s`), frozen control envelope,
//! real PTY multiplexing (`0x02`), headless VT (`rio-vt`), leading+trailing `5ms`
//! output coalescer, `64 KiB` chunked replay (`0x06`–`0x08` / fallback `0x05`), multi-tier `4 MiB`
//! backpressure isolation, draining rejection, and orphan self-exit watchdog.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::backpressure::{
    BACKPRESSURE_LIMIT_BYTES, BoundedByteQueue, LiveTailPushOutcome, QueuePushResult,
    ReplayLiveTail, SlowClientDecision, SlowClientTracker,
};
use crate::coalescer::{COALESCE_WINDOW, TerminalOutputCoalescer};
use crate::framing::{
    CommandZonePhase, ControlMessage, FRAME_HEADER_BYTES, FrameKind, MAX_PRE_AUTH_HELLO_BYTES,
    PTY_BINARY_HEADER_BYTES, PtyBinaryFrame, ReplayBinaryFrame, decode_control, decode_pty_binary,
    read_frame, read_frame_bounded, verify_secret_constant_time, write_control, write_pty_binary,
    write_replay_binary,
};
use crate::ipc::{IpcError, IpcListener, IpcStream, connect_ipc};
use crate::pty_manager::{
    PtyManager, SpawnTerminalParams, TerminalCommandZoneEvent, TerminalCwdEvent, TerminalExitEvent,
    TerminalFaultEvent, TerminalProgramStatusEvent, TerminalTitleEvent,
};
use crate::records::{
    OrphanState, RecordError, WorkerRecord, WorkerRuntimeInfo, active_record_path, current_boot_id,
    evaluate_orphan_exit, generate_secret, now_iso8601, read_active_record, remove_active_record,
    validate_record_id, write_active_record,
};
use crate::replay::{CAP_TERMINAL_CHUNKED_REPLAY, build_replay_frames};
use crate::vt::ReplayOptions;
use crate::{
    ERR_TERMINAL_WORKER_DRAINING, FIRST_CONNECT_TIMEOUT, HELLO_TIMEOUT, ORPHAN_SWEEP_INTERVAL,
    TERMINAL_WORKER_PROTOCOL_VERSION,
};

static SIGNAL_SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Configuration for running the detached terminal worker server loop.
#[derive(Debug, Clone)]
pub struct ServeConfig {
    /// Isolated `$LYREL_HOME` directory.
    pub home: PathBuf,
    /// Unique record ID matching the command-line `--record-id <id>` marker.
    pub record_id: String,
    /// Optional launcher ready pipe endpoint to send `ready <socketPath>\n`.
    pub ready_pipe: Option<String>,
    /// Reported worker IPC protocol version (default `1`).
    pub protocol_version: u32,
    /// Lyrel version string recorded in `<pid>.json`.
    pub lyrel_version: String,
    /// When `true`, worker operates in `previous` draining mode (rejects `createTerminal`,
    /// exits when last terminal exits).
    pub draining: bool,
    /// Whether this process is executing from a self-copied directory.
    pub copied: bool,
    /// Self-copy directory path when `copied == true`.
    pub copy_dir: Option<PathBuf>,
    /// On Windows, whether `CREATE_BREAKAWAY_FROM_JOB` succeeded when spawned.
    pub breakaway_applied: Option<bool>,
    /// Handshake timeout for `hello` (`5s` default).
    pub hello_timeout: Duration,
    /// First-connect timeout before orphan exit (`30s` default).
    pub first_connect_timeout: Duration,
    /// Periodic sweep interval for orphan checks (`10s` default).
    pub orphan_sweep_interval: Duration,
    /// Output coalescing window (`5ms` default).
    pub coalesce_window: Duration,
}

impl ServeConfig {
    /// Creates a standard serve configuration for `(home, record_id)`.
    pub fn new(home: PathBuf, record_id: String) -> Self {
        Self {
            home,
            record_id,
            ready_pipe: None,
            protocol_version: TERMINAL_WORKER_PROTOCOL_VERSION,
            lyrel_version: env!("CARGO_PKG_VERSION").to_owned(),
            draining: false,
            copied: false,
            copy_dir: None,
            breakaway_applied: None,
            hello_timeout: HELLO_TIMEOUT,
            first_connect_timeout: FIRST_CONNECT_TIMEOUT,
            orphan_sweep_interval: ORPHAN_SWEEP_INTERVAL,
            coalesce_window: COALESCE_WINDOW,
        }
    }
}

/// Errors raised while starting or serving a terminal worker.
#[derive(Debug, Error)]
pub enum ServeError {
    /// Record ID or record persistence error.
    #[error("worker record error: {0}")]
    Record(#[from] RecordError),
    /// Private IPC error.
    #[error("worker IPC error: {0}")]
    Ipc(#[from] IpcError),
    /// IO error.
    #[error("worker IO error: {0}")]
    Io(#[from] std::io::Error),
}

enum OutboundFrame {
    Control(ControlMessage),
    Pty(PtyBinaryFrame),
    Replay(ReplayBinaryFrame),
    Close,
}

impl OutboundFrame {
    fn estimated_wire_bytes(&self) -> usize {
        match self {
            Self::Control(msg) => {
                FRAME_HEADER_BYTES + serde_json::to_vec(msg).map_or(64, |v| v.len())
            }
            Self::Pty(frame) => FRAME_HEADER_BYTES + PTY_BINARY_HEADER_BYTES + frame.data.len(),
            Self::Replay(frame) => FRAME_HEADER_BYTES + PTY_BINARY_HEADER_BYTES + frame.data.len(),
            Self::Close => 0,
        }
    }

    fn pty_slot(&self) -> Option<u32> {
        match self {
            Self::Pty(frame) => Some(frame.terminal_slot),
            _ => None,
        }
    }
}

struct ControllerHandle {
    conn_id: u64,
    queue: Mutex<BoundedByteQueue<OutboundFrame>>,
    cv: Condvar,
    disconnected: AtomicBool,
    chunked_replay: AtomicBool,
    catch_up_on_slow: AtomicBool,
    live_tails: Mutex<BTreeMap<u32, ReplayLiveTail>>,
    slow_trackers: Mutex<BTreeMap<u32, SlowClientTracker>>,
    stream: IpcStream,
}

impl ControllerHandle {
    fn new(conn_id: u64, stream: IpcStream) -> Self {
        Self {
            conn_id,
            queue: Mutex::new(BoundedByteQueue::new(BACKPRESSURE_LIMIT_BYTES)),
            cv: Condvar::new(),
            disconnected: AtomicBool::new(false),
            chunked_replay: AtomicBool::new(false),
            catch_up_on_slow: AtomicBool::new(false),
            live_tails: Mutex::new(BTreeMap::new()),
            slow_trackers: Mutex::new(BTreeMap::new()),
            stream,
        }
    }

    fn force_disconnect(&self) {
        if !self.disconnected.swap(true, Ordering::AcqRel) {
            {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                q.close_drop();
            }
            self.cv.notify_all();
            self.stream.shutdown();
        }
    }

    fn close_graceful(&self) {
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let _ = q.push(OutboundFrame::Close, 0);
            q.close_graceful();
        }
        self.cv.notify_all();
    }

    /// Attempts to enqueue a non-PTY frame under Tier 1 (`4 MiB` cap).
    fn enqueue_frame(&self, frame: OutboundFrame) -> bool {
        if self.disconnected.load(Ordering::Acquire) {
            return false;
        }
        let wire_bytes = frame.estimated_wire_bytes();
        let res = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.push(frame, wire_bytes)
        };
        match res {
            QueuePushResult::Enqueued => {
                self.cv.notify_one();
                true
            }
            QueuePushResult::OverflowDisconnect => {
                self.force_disconnect();
                false
            }
        }
    }

    /// Enqueues a live PTY output frame honoring Tier 2 (`4 MiB` live-tail during replay),
    /// Tier 3 (`> 256 KiB` output AND `> 4 MiB` queued catch-up replay), and Tier 1 (`4 MiB` drop).
    ///
    /// Returns `Some(history_lines)` if caller must immediately trigger a catch-up replay.
    fn enqueue_pty_or_tail(&self, frame: PtyBinaryFrame) -> Result<Option<usize>, ()> {
        if self.disconnected.load(Ordering::Acquire) {
            return Err(());
        }

        // Tier 2: Check active replay live-tail buffer first (deduplicates `rev <= replayRev`).
        {
            let mut tails = self.live_tails.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tail) = tails.get_mut(&frame.terminal_slot) {
                match tail.push(frame) {
                    LiveTailPushOutcome::Deduplicated | LiveTailPushOutcome::Buffered => {
                        return Ok(None);
                    }
                    LiveTailPushOutcome::OverflowDropViewer => {
                        drop(tails);
                        self.force_disconnect();
                        return Err(());
                    }
                }
            }
        }

        let wire_bytes = FRAME_HEADER_BYTES + PTY_BINARY_HEADER_BYTES + frame.data.len();

        // Tier 3: Slow-client catch-up check when opted in (`> 256 KiB` output AND `> 4 MiB` queued).
        if self.catch_up_on_slow.load(Ordering::Acquire) {
            let decision = {
                let mut trackers = self.slow_trackers.lock().unwrap_or_else(|e| e.into_inner());
                let tracker = trackers.entry(frame.terminal_slot).or_default();
                tracker.record_output(wire_bytes)
            };
            if let SlowClientDecision::TriggerCatchUp { history_lines } = decision {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                let freed = q.retain_items(|item| item.pty_slot() != Some(frame.terminal_slot));
                drop(q);
                let mut trackers = self.slow_trackers.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tracker) = trackers.get_mut(&frame.terminal_slot) {
                    tracker.drain_output(freed);
                    tracker.reset_for_catchup();
                }
                return Ok(Some(history_lines));
            }
        }

        // Tier 1: Hard `4 MiB` controller socket backlog cap.
        let res = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.push(OutboundFrame::Pty(frame), wire_bytes)
        };
        match res {
            QueuePushResult::Enqueued => {
                self.cv.notify_one();
                Ok(None)
            }
            QueuePushResult::OverflowDisconnect => {
                self.force_disconnect();
                Err(())
            }
        }
    }

    /// Maximum wait for queue drain while streaming large (`> 4 MiB`) replay snapshots.
    const REPLAY_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

    /// Enqueues a replay frame, waiting up to `timeout` for the writer thread to drain backlog
    /// so large (`> 4 MiB` up to `16 MiB`) snapshots complete without tripping Tier 1 disconnect.
    fn enqueue_replay_frame_blocking(&self, frame: OutboundFrame, timeout: Duration) -> bool {
        let wire_bytes = frame.estimated_wire_bytes();
        if wire_bytes > BACKPRESSURE_LIMIT_BYTES {
            self.force_disconnect();
            return false;
        }
        let deadline = Instant::now() + timeout;
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if q.is_closed() || self.disconnected.load(Ordering::Acquire) {
                return false;
            }
            if q.queued_bytes().saturating_add(wire_bytes) <= BACKPRESSURE_LIMIT_BYTES {
                return match q.push(frame, wire_bytes) {
                    QueuePushResult::Enqueued => {
                        self.cv.notify_all();
                        true
                    }
                    QueuePushResult::OverflowDisconnect => {
                        drop(q);
                        self.force_disconnect();
                        false
                    }
                };
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                drop(q);
                self.force_disconnect();
                return false;
            };
            let (guard, wait_res) = self
                .cv
                .wait_timeout(q, remaining)
                .unwrap_or_else(|e| e.into_inner());
            q = guard;
            if wait_res.timed_out()
                && q.queued_bytes().saturating_add(wire_bytes) > BACKPRESSURE_LIMIT_BYTES
            {
                drop(q);
                self.force_disconnect();
                return false;
            }
        }
    }

    fn pop_next(&self) -> Option<(OutboundFrame, usize)> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(item) = q.pop() {
                self.cv.notify_all();
                return Some(item);
            }
            if q.is_closed() || self.disconnected.load(Ordering::Acquire) {
                return None;
            }
            q = self.cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn on_item_written(&self, item: &OutboundFrame, wire_bytes: usize) {
        if self.catch_up_on_slow.load(Ordering::Acquire)
            && let Some(slot) = item.pty_slot()
        {
            let mut trackers = self.slow_trackers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tracker) = trackers.get_mut(&slot) {
                tracker.drain_output(wire_bytes);
            }
        }
    }
}

struct WorkerState {
    cfg: ServeConfig,
    pid: u32,
    secret: String,
    socket_path: String,
    boot_id: Option<String>,
    created_at: String,
    start_instant: Instant,
    shutdown_requested: AtomicBool,
    ever_connected: AtomicBool,
    had_terminals: AtomicBool,
    active_controllers: Mutex<usize>,
    next_conn_id: AtomicU64,
    controllers: Mutex<BTreeMap<u64, Arc<ControllerHandle>>>,
    subscriptions: Mutex<BTreeMap<u32, BTreeSet<u64>>>,
    slot_locks: Mutex<BTreeMap<u32, Arc<Mutex<()>>>>,
    coalescer: Mutex<TerminalOutputCoalescer>,
    coalescer_cv: Condvar,
    coalescer_mu: Mutex<()>,
    record_lock: Mutex<()>,
    sweep_cv: Condvar,
    sweep_mu: Mutex<()>,
    active_writers: Mutex<usize>,
    writers_cv: Condvar,
    pty: Mutex<Option<Arc<PtyManager>>>,
    listener: Arc<IpcListener>,
}

impl WorkerState {
    fn notify_sweep(&self) {
        let _guard = self.sweep_mu.lock().unwrap_or_else(|e| e.into_inner());
        self.sweep_cv.notify_all();
    }

    fn notify_coalescer(&self) {
        let _guard = self.coalescer_mu.lock().unwrap_or_else(|e| e.into_inner());
        self.coalescer_cv.notify_all();
    }

    fn slot_order_lock(&self, slot: u32) -> Arc<Mutex<()>> {
        let mut locks = self.slot_locks.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            locks
                .entry(slot)
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    fn request_shutdown(&self) {
        if !self.shutdown_requested.swap(true, Ordering::AcqRel) {
            self.listener.close();
            self.notify_coalescer();
            self.notify_sweep();
        }
    }

    fn live_terminals(&self) -> usize {
        self.pty
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|p| p.live_count())
            .unwrap_or(0)
    }

    fn all_terminals(&self) -> Vec<crate::framing::TerminalInfo> {
        self.pty
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|p| p.list())
            .unwrap_or_default()
    }

    fn sync_active_record(&self) {
        let _guard = self.record_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.shutdown_requested.load(Ordering::Acquire) {
            return;
        }
        let rec = self.build_record();
        if let Err(err) = write_active_record(&self.cfg.home, &rec) {
            eprintln!("[terminal-worker] failed to update active record: {err}");
        }
    }

    fn build_record(&self) -> WorkerRecord {
        let exe_path = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        WorkerRecord {
            record_id: self.cfg.record_id.clone(),
            pid: self.pid,
            boot_id: self.boot_id.clone(),
            created_at: self.created_at.clone(),
            protocol_version: self.cfg.protocol_version,
            lyrel_version: self.cfg.lyrel_version.clone(),
            socket_path: self.socket_path.clone(),
            secret: self.secret.clone(),
            runtime: WorkerRuntimeInfo {
                copied: self.cfg.copied,
                executable_path: exe_path,
                copy_dir: self
                    .cfg
                    .copy_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                breakaway_applied: self.cfg.breakaway_applied,
            },
            terminals: self.all_terminals(),
        }
    }

    fn handle_pty_output(self: &Arc<Self>, frame: PtyBinaryFrame) {
        let slot = frame.terminal_slot;
        let order_lock = self.slot_order_lock(slot);
        let _order_guard = order_lock.lock().unwrap_or_else(|e| e.into_inner());
        let immediate = {
            let mut coal = self.coalescer.lock().unwrap_or_else(|e| e.into_inner());
            coal.push(frame, Instant::now())
        };
        if let Some(emitted) = immediate {
            self.dispatch_pty_locked(emitted);
        } else {
            self.notify_coalescer();
        }
    }

    fn flush_slot_before_boundary(self: &Arc<Self>, slot: u32) {
        let order_lock = self.slot_order_lock(slot);
        let _order_guard = order_lock.lock().unwrap_or_else(|e| e.into_inner());
        let flushed = {
            let mut coal = self.coalescer.lock().unwrap_or_else(|e| e.into_inner());
            coal.flush_terminal(slot, Instant::now())
        };
        if let Some(emitted) = flushed {
            self.dispatch_pty_locked(emitted);
        }
    }

    fn dispatch_pty_locked(self: &Arc<Self>, frame: PtyBinaryFrame) {
        let targets: Vec<Arc<ControllerHandle>> = {
            let subs = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(conn_ids) = subs.get(&frame.terminal_slot) else {
                return;
            };
            let ctrls = self.controllers.lock().unwrap_or_else(|e| e.into_inner());
            conn_ids
                .iter()
                .filter_map(|id| ctrls.get(id).cloned())
                .collect()
        };

        let mut overflowed = Vec::new();
        let mut catch_up_requests = Vec::new();

        for ctrl in targets {
            match ctrl.enqueue_pty_or_tail(frame.clone()) {
                Ok(None) => {}
                Ok(Some(history_lines)) => {
                    catch_up_requests.push((ctrl, frame.terminal_slot, history_lines));
                }
                Err(()) => overflowed.push(ctrl.conn_id),
            }
        }

        for conn_id in overflowed {
            self.unregister_conn(conn_id);
        }

        if !catch_up_requests.is_empty()
            && let Some(pty) = self.pty.lock().unwrap_or_else(|e| e.into_inner()).clone()
        {
            for (ctrl, slot, history_lines) in catch_up_requests {
                if let Some(terminal_id) = pty.terminal_id_for_slot(slot) {
                    let state_bg = Arc::clone(self);
                    let pty_bg = Arc::clone(&pty);
                    let _ = thread::Builder::new()
                        .name("tw-catchup-replay".to_owned())
                        .spawn(move || {
                            state_bg.emit_replay_for_controller(
                                &pty_bg,
                                &ctrl,
                                &terminal_id,
                                None,
                                ReplayOptions {
                                    max_history_lines: Some(history_lines),
                                    plain: false,
                                },
                                true,
                            );
                        });
                }
            }
        }
    }

    fn emit_replay_for_controller(
        self: &Arc<Self>,
        pty: &Arc<PtyManager>,
        ctrl: &Arc<ControllerHandle>,
        terminal_id: &str,
        chunked_override: Option<bool>,
        options: ReplayOptions,
        catch_up: bool,
    ) {
        let Some(info) = pty.get(terminal_id) else {
            let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                code: "terminal_not_found".to_owned(),
                message: format!("terminal not found: {terminal_id}"),
            }));
            return;
        };
        let slot = info.terminal_slot;
        let order_lock = self.slot_order_lock(slot);

        // Critical ordering section (per-terminal ONLY, never blocks siblings):
        // 1. Synchronously flush pending coalesced output (`rev <= replayRevision`).
        // 2. Capture one-shot VT snapshot.
        // 3. Install per-viewer `ReplayLiveTail` for `rev > replayRevision`.
        let (replay_revision, snapshot) = {
            let _order_guard = order_lock.lock().unwrap_or_else(|e| e.into_inner());
            let flushed = {
                let mut coal = self.coalescer.lock().unwrap_or_else(|e| e.into_inner());
                coal.flush_terminal(slot, Instant::now())
            };
            if let Some(emitted) = flushed {
                self.dispatch_pty_locked(emitted);
            }
            let Ok((_, replay_rev, snap)) = pty.snapshot_replay(terminal_id, options) else {
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                    code: "terminal_not_found".to_owned(),
                    message: format!("terminal not found: {terminal_id}"),
                }));
                return;
            };
            {
                let mut tails = ctrl.live_tails.lock().unwrap_or_else(|e| e.into_inner());
                tails.insert(slot, ReplayLiveTail::default_cap(replay_rev));
            }
            (replay_rev, snap)
        };

        // Emit `snapshotReady` boundary marker followed by chunked (`0x06`–`0x08`) or legacy (`0x05`) replay.
        let chunked =
            chunked_override.unwrap_or_else(|| ctrl.chunked_replay.load(Ordering::Acquire));
        let ok = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::SnapshotReady {
            terminal_id: terminal_id.to_owned(),
            terminal_slot: slot,
            replay_revision,
            rows: snapshot.rows,
            cols: snapshot.cols,
            retained_history_lines: snapshot.retained_history_lines,
            catch_up,
        }));
        if !ok {
            self.unregister_conn(ctrl.conn_id);
            return;
        }

        let replay_frames = build_replay_frames(slot, replay_revision, &snapshot, chunked);
        for rf in replay_frames {
            if !ctrl.enqueue_replay_frame_blocking(
                OutboundFrame::Replay(rf),
                ControllerHandle::REPLAY_DRAIN_TIMEOUT,
            ) {
                self.unregister_conn(ctrl.conn_id);
                return;
            }
        }

        // Drain live-tail frames strictly newer than `replay_revision` in FIFO order.
        let drained = {
            let mut tails = ctrl.live_tails.lock().unwrap_or_else(|e| e.into_inner());
            tails
                .remove(&slot)
                .map(|mut t| t.drain_all())
                .unwrap_or_default()
        };
        for tail_frame in drained {
            if !ctrl.enqueue_frame(OutboundFrame::Pty(tail_frame)) {
                self.unregister_conn(ctrl.conn_id);
                return;
            }
        }
    }

    fn broadcast_control(&self, msg: ControlMessage) {
        let targets: Vec<Arc<ControllerHandle>> = {
            let ctrls = self.controllers.lock().unwrap_or_else(|e| e.into_inner());
            ctrls.values().cloned().collect()
        };
        let mut overflowed = Vec::new();
        for ctrl in targets {
            if !ctrl.enqueue_frame(OutboundFrame::Control(msg.clone())) {
                overflowed.push(ctrl.conn_id);
            }
        }
        for conn_id in overflowed {
            self.unregister_conn(conn_id);
        }
    }

    fn subscribe(&self, conn_id: u64, slot: u32) {
        let mut subs = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
        subs.entry(slot).or_default().insert(conn_id);
    }

    fn unsubscribe(&self, conn_id: u64, slot: u32) {
        let mut subs = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(set) = subs.get_mut(&slot) {
            set.remove(&conn_id);
            if set.is_empty() {
                subs.remove(&slot);
            }
        }
    }

    fn unregister_conn(&self, conn_id: u64) {
        let removed = {
            let mut ctrls = self.controllers.lock().unwrap_or_else(|e| e.into_inner());
            ctrls.remove(&conn_id)
        };
        if removed.is_none() {
            return;
        }
        {
            let mut subs = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner());
            subs.retain(|_, set| {
                set.remove(&conn_id);
                !set.is_empty()
            });
        }
        {
            let mut count = self
                .active_controllers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *count = count.saturating_sub(1);
        }
        self.notify_sweep();
    }
}

#[cfg(unix)]
fn install_signal_handlers() {
    extern "C" fn handle_sigterm(_: libc::c_int) {
        SIGNAL_SHUTDOWN.store(true, Ordering::Release);
    }
    // SAFETY: Signal handler only executes an async-signal-safe atomic store.
    unsafe {
        libc::signal(libc::SIGTERM, handle_sigterm as *const () as usize);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

/// Runs the terminal worker server loop until shutdown or orphan self-exit.
pub fn run_worker_server(cfg: ServeConfig) -> Result<(), ServeError> {
    if let Err(err) = validate_record_id(&cfg.record_id) {
        if let Some(ref ready) = cfg.ready_pipe {
            notify_ready_pipe(ready, &format!("error {err}"));
        }
        return Err(ServeError::Record(err));
    }

    SIGNAL_SHUTDOWN.store(false, Ordering::Release);
    install_signal_handlers();

    let pid = std::process::id();
    let secret = generate_secret()?;
    let listener = match IpcListener::bind_for_worker(&cfg.home, pid, &cfg.record_id) {
        Ok(l) => Arc::new(l),
        Err(err) => {
            if let Some(ref ready) = cfg.ready_pipe {
                notify_ready_pipe(ready, &format!("error {err}"));
            }
            return Err(ServeError::Ipc(err));
        }
    };
    let socket_path = listener.endpoint().to_owned();
    let coalesce_window = cfg.coalesce_window;

    let state = Arc::new(WorkerState {
        cfg: cfg.clone(),
        pid,
        secret,
        socket_path: socket_path.clone(),
        boot_id: current_boot_id(),
        created_at: now_iso8601(),
        start_instant: Instant::now(),
        shutdown_requested: AtomicBool::new(false),
        ever_connected: AtomicBool::new(false),
        had_terminals: AtomicBool::new(false),
        active_controllers: Mutex::new(0),
        next_conn_id: AtomicU64::new(1),
        controllers: Mutex::new(BTreeMap::new()),
        subscriptions: Mutex::new(BTreeMap::new()),
        slot_locks: Mutex::new(BTreeMap::new()),
        coalescer: Mutex::new(TerminalOutputCoalescer::new(coalesce_window)),
        coalescer_cv: Condvar::new(),
        coalescer_mu: Mutex::new(()),
        record_lock: Mutex::new(()),
        sweep_cv: Condvar::new(),
        sweep_mu: Mutex::new(()),
        active_writers: Mutex::new(0),
        writers_cv: Condvar::new(),
        pty: Mutex::new(None),
        listener: Arc::clone(&listener),
    });

    let state_for_out = Arc::clone(&state);
    let state_for_exit = Arc::clone(&state);
    let state_for_title = Arc::clone(&state);
    let state_for_cwd = Arc::clone(&state);
    let state_for_cmd = Arc::clone(&state);
    let state_for_ps = Arc::clone(&state);
    let state_for_fault = Arc::clone(&state);
    let pty = Arc::new(
        PtyManager::new(
            Arc::new(move |frame| state_for_out.handle_pty_output(frame)),
            Arc::new(move |ev: TerminalExitEvent| {
                // Mandatory flush BEFORE `exit`.
                state_for_exit.flush_slot_before_boundary(ev.terminal_slot);
                state_for_exit.broadcast_control(ControlMessage::TerminalExit {
                    terminal_id: ev.terminal_id,
                    terminal_slot: ev.terminal_slot,
                    exit_code: ev.exit_code,
                    signal: ev.signal,
                    revision: ev.revision,
                });
                state_for_exit.sync_active_record();
                state_for_exit.notify_sweep();
            }),
        )
        .with_title_callback(Arc::new(move |ev: TerminalTitleEvent| {
            // Mandatory flush BEFORE `titleChange`.
            state_for_title.flush_slot_before_boundary(ev.terminal_slot);
            state_for_title.sync_active_record();
            state_for_title.broadcast_control(ControlMessage::TerminalTitleChanged {
                terminal_id: ev.terminal_id,
                terminal_slot: ev.terminal_slot,
                title: ev.title,
                revision: ev.revision,
            });
        }))
        .with_cwd_callback(Arc::new(move |ev: TerminalCwdEvent| {
            // Mandatory flush BEFORE `cwdChange`.
            state_for_cwd.flush_slot_before_boundary(ev.terminal_slot);
            state_for_cwd.sync_active_record();
            state_for_cwd.broadcast_control(ControlMessage::TerminalCwdChanged {
                terminal_id: ev.terminal_id,
                terminal_slot: ev.terminal_slot,
                cwd: ev.cwd,
                revision: ev.revision,
            });
        }))
        .with_command_event_callback(Arc::new(move |ev: TerminalCommandZoneEvent| {
            // Mandatory flush BEFORE `terminalCommandEvent` so output precedes command state transitions.
            state_for_cmd.flush_slot_before_boundary(ev.terminal_slot);
            if ev.phase == CommandZonePhase::Finished {
                state_for_cmd.sync_active_record();
            }
            state_for_cmd.broadcast_control(ControlMessage::TerminalCommandEvent {
                terminal_id: ev.terminal_id,
                terminal_slot: ev.terminal_slot,
                phase: ev.phase,
                exit_code: ev.exit_code,
                duration_ms: ev.duration_ms,
                revision: ev.revision,
            });
        }))
        .with_program_status_callback(Arc::new(move |ev: TerminalProgramStatusEvent| {
            // Mandatory flush BEFORE `terminalProgramStatus` so coalesced output strictly precedes status updates.
            state_for_ps.flush_slot_before_boundary(ev.terminal_slot);
            state_for_ps.sync_active_record();
            state_for_ps.broadcast_control(ControlMessage::TerminalProgramStatus {
                terminal_id: ev.terminal_id,
                terminal_slot: ev.terminal_slot,
                event: ev.event,
                revision: ev.revision,
            });
        }))
        .with_fault_callback(Arc::new(move |ev: TerminalFaultEvent| {
            state_for_fault.sync_active_record();
            state_for_fault.broadcast_control(ControlMessage::TerminalFaultReset {
                terminal_id: ev.terminal_id,
                terminal_slot: ev.terminal_slot,
                phase: ev.phase.to_owned(),
                revision: ev.revision,
            });
        })),
    );
    *state.pty.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&pty));

    // Write active `<pid>.json` BEFORE notifying launcher ready so controller can authenticate immediately.
    if let Err(err) = write_active_record(&cfg.home, &state.build_record()) {
        if let Some(ref ready) = cfg.ready_pipe {
            notify_ready_pipe(ready, &format!("error {err}"));
        }
        return Err(ServeError::Record(err));
    }

    if let Some(ref ready) = cfg.ready_pipe {
        notify_ready_pipe(ready, &format!("ready {socket_path}"));
    }

    // Dedicated trailing coalescer timer thread waking strictly on `next_deadline()`.
    let coal_state = Arc::clone(&state);
    let coalescer_thread = thread::Builder::new()
        .name("tw-coalescer".to_owned())
        .spawn(move || {
            loop {
                if coal_state.shutdown_requested.load(Ordering::Acquire) {
                    break;
                }
                let now = Instant::now();
                let due = {
                    let mut coal = coal_state
                        .coalescer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    coal.flush_due(now)
                };
                for frame in due {
                    let order_lock = coal_state.slot_order_lock(frame.terminal_slot);
                    let _g = order_lock.lock().unwrap_or_else(|e| e.into_inner());
                    coal_state.dispatch_pty_locked(frame);
                }

                let next_deadline = {
                    let coal = coal_state
                        .coalescer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    coal.next_deadline()
                };
                let guard = coal_state
                    .coalescer_mu
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if coal_state.shutdown_requested.load(Ordering::Acquire) {
                    break;
                }
                match next_deadline {
                    Some(deadline) => {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        if !wait.is_zero() {
                            let _ = coal_state.coalescer_cv.wait_timeout(guard, wait);
                        }
                    }
                    None => {
                        let (guard, wait_res) = coal_state
                            .coalescer_cv
                            .wait_timeout(guard, Duration::from_secs(1))
                            .unwrap_or_else(|e| e.into_inner());
                        drop(guard);
                        if wait_res.timed_out()
                            && !coal_state.shutdown_requested.load(Ordering::Acquire)
                            && let Some(pty) = coal_state
                                .pty
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone()
                        {
                            pty.compress_idle_terminals(
                                Duration::from_secs(1),
                                crate::vt::DEFAULT_COMPRESS_MAX_BLOCKS,
                            );
                        }
                    }
                }
            }
        })?;

    // Background orphan watchdog sweeping every `orphan_sweep_interval` (default `10s`).
    let watchdog_state = Arc::clone(&state);
    let watchdog = thread::Builder::new()
        .name("tw-orphan-watchdog".to_owned())
        .spawn(move || {
            let sweep_interval = watchdog_state
                .cfg
                .orphan_sweep_interval
                .max(Duration::from_millis(20));
            loop {
                if SIGNAL_SHUTDOWN.load(Ordering::Acquire) {
                    watchdog_state.request_shutdown();
                    break;
                }
                let record_exists = record_file_exists_checked(&active_record_path(
                    &watchdog_state.cfg.home,
                    watchdog_state.pid,
                ));
                let active_controllers = *watchdog_state
                    .active_controllers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let orphan = OrphanState {
                    shutdown_requested: watchdog_state.shutdown_requested.load(Ordering::Acquire),
                    record_file_exists: record_exists,
                    draining: watchdog_state.cfg.draining,
                    ever_connected: watchdog_state.ever_connected.load(Ordering::Acquire),
                    active_controllers,
                    live_terminals: watchdog_state.live_terminals(),
                    had_terminals: watchdog_state.had_terminals.load(Ordering::Acquire),
                    elapsed_since_start: watchdog_state.start_instant.elapsed(),
                    first_connect_timeout: watchdog_state.cfg.first_connect_timeout,
                };
                if evaluate_orphan_exit(&orphan).is_some() {
                    watchdog_state.request_shutdown();
                    break;
                }
                let guard = watchdog_state
                    .sweep_mu
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let _ = watchdog_state.sweep_cv.wait_timeout(guard, sweep_interval);
            }
        })?;

    // Main IPC accept loop.
    loop {
        if state.shutdown_requested.load(Ordering::Acquire) || listener.is_closed() {
            break;
        }
        match listener.accept() {
            Ok(stream) => {
                if state.shutdown_requested.load(Ordering::Acquire) || listener.is_closed() {
                    break;
                }
                let conn_state = Arc::clone(&state);
                let _ = thread::Builder::new()
                    .name("tw-ipc-conn".to_owned())
                    .spawn(move || handle_connection(conn_state, stream));
            }
            Err(_) if state.shutdown_requested.load(Ordering::Acquire) || listener.is_closed() => {
                break;
            }
            Err(err) => {
                eprintln!("[terminal-worker] accept error: {err}");
                thread::sleep(Duration::from_millis(25));
            }
        }
    }

    state.request_shutdown();
    let _ = coalescer_thread.join();
    let _ = watchdog.join();

    // Terminate remaining live PTYs cleanly when exiting.
    pty.kill_all();

    // Gracefully close connected controllers and briefly wait for final acks (e.g. `ShutdownAck`).
    let targets: Vec<Arc<ControllerHandle>> = {
        let ctrls = state.controllers.lock().unwrap_or_else(|e| e.into_inner());
        ctrls.values().cloned().collect()
    };
    for ctrl in targets {
        ctrl.close_graceful();
    }
    {
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut count = state
            .active_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while *count > 0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (guard, timeout) = state
                .writers_cv
                .wait_timeout(count, remaining)
                .unwrap_or_else(|e| e.into_inner());
            count = guard;
            if timeout.timed_out() {
                break;
            }
        }
    }

    // Remove ONLY our own `<pid>.json` if it still belongs to our `record_id`.
    // Never touch `closing-<recordId>.json` and never delete our own self-copy dir.
    let _guard = state.record_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(Some(existing)) = read_active_record(&cfg.home, pid)
        && existing.record_id == cfg.record_id
    {
        let _ = remove_active_record(&cfg.home, pid);
    }

    Ok(())
}

fn handle_connection(state: Arc<WorkerState>, mut reader_stream: IpcStream) {
    // Enforce strict `HELLO_TIMEOUT = 5s` on the first frame.
    if reader_stream
        .set_read_timeout(Some(state.cfg.hello_timeout))
        .is_err()
    {
        return;
    }

    let mut writer_stream = match reader_stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };

    let first = match read_frame_bounded(&mut reader_stream, MAX_PRE_AUTH_HELLO_BYTES) {
        Ok(frame) => frame,
        Err(_) => return,
    };

    if first.kind != FrameKind::Control {
        let _ = write_control(
            &mut writer_stream,
            &ControlMessage::Error {
                code: "unauthorized".to_owned(),
                message: "first frame must be control hello".to_owned(),
            },
        );
        drain_before_disconnect(&mut reader_stream);
        return;
    }

    let hello = match decode_control(&first.payload) {
        Ok(ControlMessage::Hello {
            secret,
            protocol_version,
        }) => (secret, protocol_version),
        _ => {
            let _ = write_control(
                &mut writer_stream,
                &ControlMessage::Error {
                    code: "unauthorized".to_owned(),
                    message: "expected hello control message".to_owned(),
                },
            );
            drain_before_disconnect(&mut reader_stream);
            return;
        }
    };

    if !verify_secret_constant_time(&state.secret, &hello.0) {
        let _ = write_control(
            &mut writer_stream,
            &ControlMessage::Error {
                code: "unauthorized".to_owned(),
                message: "invalid terminal worker secret".to_owned(),
            },
        );
        drain_before_disconnect(&mut reader_stream);
        return;
    }

    let _ = reader_stream.set_read_timeout(None);

    let conn_id = state.next_conn_id.fetch_add(1, Ordering::AcqRel);
    let stream_for_handle = match reader_stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let ctrl = Arc::new(ControllerHandle::new(conn_id, stream_for_handle));
    {
        let mut ctrls = state.controllers.lock().unwrap_or_else(|e| e.into_inner());
        ctrls.insert(conn_id, Arc::clone(&ctrl));
    }
    {
        let mut count = state
            .active_controllers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *count += 1;
    }
    state.ever_connected.store(true, Ordering::Release);

    // Spawn dedicated writer thread draining this controller's bounded `4 MiB` outbound queue.
    {
        let mut writers = state
            .active_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *writers += 1;
    }
    let state_for_writer = Arc::clone(&state);
    let ctrl_for_writer = Arc::clone(&ctrl);
    let writer_handle = thread::Builder::new()
        .name(format!("tw-ipc-wr-{conn_id}"))
        .spawn(move || {
            while let Some((item, wire_bytes)) = ctrl_for_writer.pop_next() {
                let res = match &item {
                    OutboundFrame::Control(msg) => write_control(&mut writer_stream, msg),
                    OutboundFrame::Pty(frame) => write_pty_binary(&mut writer_stream, frame),
                    OutboundFrame::Replay(frame) => write_replay_binary(&mut writer_stream, frame),
                    OutboundFrame::Close => break,
                };
                if res.is_err() {
                    ctrl_for_writer.force_disconnect();
                    break;
                }
                ctrl_for_writer.on_item_written(&item, wire_bytes);
            }
            let mut writers = state_for_writer
                .active_writers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *writers = writers.saturating_sub(1);
            if *writers == 0 {
                state_for_writer.writers_cv.notify_all();
            }
        });
    if writer_handle.is_err() {
        let mut writers = state
            .active_writers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *writers = writers.saturating_sub(1);
        if *writers == 0 {
            state.writers_cv.notify_all();
        }
    }

    if !ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::HelloAck {
        pid: state.pid,
        protocol_version: state.cfg.protocol_version,
    })) {
        state.unregister_conn(conn_id);
        return;
    }

    let pty = state.pty.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(pty) = pty else {
        state.unregister_conn(conn_id);
        return;
    };

    while !ctrl.disconnected.load(Ordering::Acquire) {
        let Ok(frame) = read_frame(&mut reader_stream) else {
            break;
        };
        match frame.kind {
            FrameKind::Control => {
                let Ok(msg) = decode_control(&frame.payload) else {
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                        code: "invalid_frame".to_owned(),
                        message: "failed to decode control JSON envelope".to_owned(),
                    }));
                    continue;
                };
                handle_control_message(&state, &pty, &ctrl, msg);
            }
            FrameKind::PtyBinary => match decode_pty_binary(&frame.payload) {
                Ok(pty_frame) => {
                    if let Err(err) =
                        pty.write_input_by_slot(pty_frame.terminal_slot, &pty_frame.data)
                    {
                        let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                            code: "terminal_input_failed".to_owned(),
                            message: err.to_string(),
                        }));
                    }
                }
                Err(err) => {
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                        code: "invalid_frame".to_owned(),
                        message: err.to_string(),
                    }));
                }
            },
            _ => {
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                    code: "unexpected_frame_kind".to_owned(),
                    message: "unexpected binary replay frame from controller".to_owned(),
                }));
            }
        }
        if state.shutdown_requested.load(Ordering::Acquire) {
            break;
        }
    }

    let was_overflow = ctrl.disconnected.load(Ordering::Acquire);
    state.unregister_conn(conn_id);
    if !was_overflow {
        ctrl.close_graceful();
        if let Ok(handle) = writer_handle {
            let _ = handle.join();
        }
        if state.shutdown_requested.load(Ordering::Acquire) {
            drain_before_disconnect(&mut reader_stream);
        }
    }
}

fn handle_control_message(
    state: &Arc<WorkerState>,
    pty: &Arc<PtyManager>,
    ctrl: &Arc<ControllerHandle>,
    msg: ControlMessage,
) {
    match msg {
        ControlMessage::SetCapabilities {
            capabilities,
            catch_up_on_slow,
        } => {
            let chunked = capabilities
                .iter()
                .any(|c| c == CAP_TERMINAL_CHUNKED_REPLAY);
            ctrl.chunked_replay.store(chunked, Ordering::Release);
            ctrl.catch_up_on_slow
                .store(catch_up_on_slow, Ordering::Release);
            let _ =
                ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::SetCapabilitiesAck {
                    chunked_replay: chunked,
                    catch_up_on_slow,
                }));
        }
        ControlMessage::RequestReplay {
            terminal_id,
            chunked,
            max_history_lines,
            plain,
        } => {
            state.emit_replay_for_controller(
                pty,
                ctrl,
                &terminal_id,
                chunked,
                ReplayOptions {
                    max_history_lines,
                    plain,
                },
                false,
            );
        }
        ControlMessage::ListTerminals => {
            let _ = ctrl.enqueue_frame(OutboundFrame::Control(
                ControlMessage::ListTerminalsResult {
                    terminals: pty.list(),
                },
            ));
        }
        ControlMessage::Shutdown { .. } => {
            let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::ShutdownAck));
            ctrl.close_graceful();
            state.request_shutdown();
        }
        ControlMessage::SetTitle { terminal_id, title } => {
            match pty.set_title(&terminal_id, title.clone()) {
                Ok((slot, revision)) => {
                    // Mandatory flush BEFORE `titleChange`.
                    state.flush_slot_before_boundary(slot);
                    state.sync_active_record();
                    let _ =
                        ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::SetTitleAck {
                            terminal_id: terminal_id.clone(),
                            title: title.clone(),
                        }));
                    state.broadcast_control(ControlMessage::TerminalTitleChanged {
                        terminal_id,
                        terminal_slot: slot,
                        title,
                        revision,
                    });
                }
                Err(err) => {
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                        code: "terminal_not_found".to_owned(),
                        message: err.to_string(),
                    }));
                }
            }
        }
        ControlMessage::CreateTerminal {
            terminal_id,
            command,
            args,
            cwd,
            env,
            cols,
            rows,
            title,
        } => {
            if state.cfg.draining {
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                    code: ERR_TERMINAL_WORKER_DRAINING.to_owned(),
                    message: "worker is draining as previous protocol version; new terminal creation is rejected".to_owned(),
                }));
                return;
            }
            match pty.spawn(SpawnTerminalParams {
                terminal_id,
                command,
                args,
                cwd,
                env,
                cols,
                rows,
                title,
            }) {
                Ok(terminal) => {
                    state.had_terminals.store(true, Ordering::Release);
                    state.subscribe(ctrl.conn_id, terminal.terminal_slot);
                    state.sync_active_record();
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(
                        ControlMessage::CreateTerminalResult { terminal },
                    ));
                }
                Err(err) => {
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                        code: "terminal_create_failed".to_owned(),
                        message: err.to_string(),
                    }));
                }
            }
        }
        ControlMessage::AttachTerminal { terminal_id } => match pty.get(&terminal_id) {
            Some(terminal) => {
                state.subscribe(ctrl.conn_id, terminal.terminal_slot);
                let latest_revision = terminal.latest_revision;
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(
                    ControlMessage::AttachTerminalResult {
                        terminal,
                        latest_revision,
                    },
                ));
            }
            None => {
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                    code: "terminal_not_found".to_owned(),
                    message: format!("terminal not found: {terminal_id}"),
                }));
            }
        },
        ControlMessage::DetachTerminal { terminal_id } => {
            if let Some(terminal) = pty.get(&terminal_id) {
                state.unsubscribe(ctrl.conn_id, terminal.terminal_slot);
            }
        }
        ControlMessage::Resize {
            terminal_id,
            cols,
            rows,
        } => {
            if let Err(err) = pty.resize(&terminal_id, cols, rows) {
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                    code: "terminal_resize_failed".to_owned(),
                    message: err.to_string(),
                }));
            } else {
                state.sync_active_record();
            }
        }
        ControlMessage::SetPalette {
            terminal_id,
            palette,
        } => {
            // Fire-and-forget palette sync (never emits unsolicited Error frames that could
            // race with unrelated in-flight RPC waiters).
            let _ = pty.set_palette(&terminal_id, &palette);
        }
        ControlMessage::GetCommandOutput { terminal_id } => {
            match pty.last_command_output(&terminal_id) {
                Ok(cmd_out) => {
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(
                        ControlMessage::GetCommandOutputResult {
                            terminal_id,
                            output: cmd_out.output,
                            exit_code: cmd_out.exit_code,
                            running: cmd_out.running,
                            truncated: cmd_out.truncated,
                        },
                    ));
                }
                Err(err) => {
                    let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                        code: "terminal_not_found".to_owned(),
                        message: err.to_string(),
                    }));
                }
            }
        }
        ControlMessage::KillTerminal { terminal_id } => match pty.kill(&terminal_id) {
            Ok(()) => {
                let _ =
                    ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::KillTerminalAck {
                        terminal_id,
                    }));
            }
            Err(err) => {
                let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                    code: "terminal_kill_failed".to_owned(),
                    message: err.to_string(),
                }));
            }
        },
        _ => {
            let _ = ctrl.enqueue_frame(OutboundFrame::Control(ControlMessage::Error {
                code: "unexpected_message".to_owned(),
                message: "unexpected control message from controller".to_owned(),
            }));
        }
    }
}

/// Waits briefly for the peer to observe EOF/close after sending a final rejection frame so
/// Windows `DisconnectNamedPipe` does not discard the buffered `unauthorized` response.
fn drain_before_disconnect(reader: &mut IpcStream) {
    use std::io::Read as _;
    let _ = reader.set_read_timeout(Some(Duration::from_millis(100)));
    let mut byte = [0u8; 1];
    let _ = reader.read(&mut byte);
}

fn notify_ready_pipe(endpoint: &str, line: &str) {
    if let Ok(mut stream) = connect_ipc(endpoint, Duration::from_secs(5)) {
        let _ = writeln!(stream, "{line}");
        let _ = stream.flush();
    }
}

/// CLI entrypoint for `--serve --record-id <id>`.
pub fn run_serve_cli(args: &[String]) -> Result<(), String> {
    let record_id = flag_value(args, "--record-id")
        .ok_or_else(|| "--record-id is required for --serve".to_owned())?;
    let home = flag_value(args, "--home")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LYREL_HOME").map(PathBuf::from))
        .ok_or_else(|| "--home or LYREL_HOME is required for --serve".to_owned())?;

    let mut cfg = ServeConfig::new(home, record_id);
    cfg.ready_pipe = flag_value(args, "--ready-pipe");
    if let Some(proto) = flag_value(args, "--protocol-version") {
        cfg.protocol_version = proto
            .parse()
            .map_err(|_| format!("invalid --protocol-version: {proto}"))?;
    }
    if has_flag(args, "--draining") {
        cfg.draining = true;
    }
    if has_flag(args, "--copied") {
        cfg.copied = true;
    }
    if let Some(dir) = flag_value(args, "--copy-dir") {
        cfg.copy_dir = Some(PathBuf::from(dir));
    }
    if let Some(ba) = flag_value(args, "--breakaway-applied") {
        cfg.breakaway_applied = ba.parse().ok();
    }
    if let Some(ms) = flag_value(args, "--first-connect-timeout-ms") {
        let parsed: u64 = ms
            .parse()
            .map_err(|_| format!("invalid --first-connect-timeout-ms: {ms}"))?;
        cfg.first_connect_timeout = Duration::from_millis(parsed);
    }
    if let Some(ms) = flag_value(args, "--orphan-sweep-ms") {
        let parsed: u64 = ms
            .parse()
            .map_err(|_| format!("invalid --orphan-sweep-ms: {ms}"))?;
        cfg.orphan_sweep_interval = Duration::from_millis(parsed);
    }

    run_worker_server(cfg).map_err(|e| e.to_string())
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// Checks whether the worker's own `<pid>.json` record file exists, retrying transient
/// `fs::metadata` errors and returning `false` ONLY for confirmed `ErrorKind::NotFound`.
fn record_file_exists_checked(path: &std::path::Path) -> bool {
    const MAX_ATTEMPTS: usize = 3;
    for attempt in 0..MAX_ATTEMPTS {
        match std::fs::metadata(path) {
            Ok(_) => return true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => {
                if attempt + 1 < MAX_ATTEMPTS {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    // Fail-safe: do not self-terminate on transient/permission metadata errors.
    true
}
