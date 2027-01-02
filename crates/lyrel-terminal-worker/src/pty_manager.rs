//! Cross-platform real PTY session management backed by `portable-pty` (ConPTY on Windows, PTY on POSIX)
//! with per-terminal isolated headless VT tracking (`VtEngine`).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;
use uuid::Uuid;

use crate::framing::{
    CommandZonePhase, ProgramStatusEvent, ProgramStatusReport, ProgramStatusState, PtyBinaryFrame,
    TerminalInfo,
};
use crate::input_mode::VtProtocolEvent;
use crate::palette::TerminalPaletteSpec;
use crate::records::now_iso8601;
use crate::vt::{
    ReplayOptions, RioVtEngine, VtCommandOutput, VtConfig, VtEngine, VtHistoryMemory,
    VtReplaySnapshot,
};

/// Callback invoked whenever a terminal emits raw PTY output bytes.
pub type OutputCallback = Arc<dyn Fn(PtyBinaryFrame) + Send + Sync>;

/// Callback invoked whenever a terminal's underlying process exits.
pub type ExitCallback = Arc<dyn Fn(TerminalExitEvent) + Send + Sync>;

/// Callback invoked when an OSC title sequence changes a terminal's display title.
pub type TitleChangeCallback = Arc<dyn Fn(TerminalTitleEvent) + Send + Sync>;

/// Callback invoked when an OSC 7 or OSC 9;9 sequence updates or clears a terminal's working directory.
pub type CwdChangeCallback = Arc<dyn Fn(TerminalCwdEvent) + Send + Sync>;

/// Callback invoked when an OSC 133 **Command zone** lifecycle transition occurs.
pub type CommandEventCallback = Arc<dyn Fn(TerminalCommandZoneEvent) + Send + Sync>;

/// Callback invoked when an OSC 7501 **Program status** report or lifecycle event occurs.
pub type ProgramStatusCallback = Arc<dyn Fn(TerminalProgramStatusEvent) + Send + Sync>;

/// Callback invoked when `catch_unwind` isolates a VT panic and resets a single terminal.
pub type FaultResetCallback = Arc<dyn Fn(TerminalFaultEvent) + Send + Sync>;

/// Factory constructing a per-terminal [`VtEngine`] instance.
pub type VtEngineFactory = Arc<dyn Fn(u16, u16) -> Box<dyn VtEngine + Send> + Send + Sync>;

/// Event payload emitted when a PTY child process terminates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalExitEvent {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Numeric binary frame slot.
    pub terminal_slot: u32,
    /// Exit code reported by the OS when available.
    pub exit_code: Option<i32>,
    /// Signal name reported by the OS when available.
    pub signal: Option<String>,
    /// Revision at exit boundary.
    pub revision: u64,
}

/// Event payload emitted when an OSC title sequence updates a terminal title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalTitleEvent {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Numeric binary frame slot.
    pub terminal_slot: u32,
    /// Updated display title.
    pub title: String,
    /// Revision associated with the title change boundary.
    pub revision: u64,
}

/// Event payload emitted when an OSC 7 or OSC 9;9 sequence updates or clears a terminal's working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCwdEvent {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Numeric binary frame slot.
    pub terminal_slot: u32,
    /// Updated working directory, or `None` when cleared.
    pub cwd: Option<String>,
    /// Revision associated with the working directory change boundary.
    pub revision: u64,
}

/// Event payload emitted when an OSC 133 **Command zone** lifecycle transition occurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCommandZoneEvent {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Numeric binary frame slot.
    pub terminal_slot: u32,
    /// Command zone lifecycle phase (`prompt`, `input`, `running`, or `finished`).
    pub phase: CommandZonePhase,
    /// Optional exit code reported on OSC 133 `D`.
    pub exit_code: Option<i32>,
    /// Optional command execution duration in milliseconds computed by `rio-vt`.
    pub duration_ms: Option<u64>,
    /// Revision associated with the command zone transition boundary.
    pub revision: u64,
}

/// Event payload emitted when an OSC 7501 **Program status** report or lifecycle event occurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalProgramStatusEvent {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Numeric binary frame slot.
    pub terminal_slot: u32,
    /// Structured program status event (`Report`, `PromptStart`, or `Reset`).
    pub event: ProgramStatusEvent,
    /// Revision associated with the program status boundary.
    pub revision: u64,
}

/// Event payload emitted when `catch_unwind` resets a single terminal after a VT panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFaultEvent {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Numeric binary frame slot.
    pub terminal_slot: u32,
    /// Phase where panic occurred (`"parse"` or `"serialize"`).
    pub phase: &'static str,
    /// Revision associated with the reset.
    pub revision: u64,
}

/// Parameters for spawning a new PTY terminal.
#[derive(Debug, Clone)]
pub struct SpawnTerminalParams {
    /// Optional caller-supplied terminal identifier (UUID generated if `None`).
    pub terminal_id: Option<String>,
    /// Optional command executable (defaults to platform shell).
    pub command: Option<String>,
    /// Command arguments (`shell: false`).
    pub args: Vec<String>,
    /// Optional working directory.
    pub cwd: Option<String>,
    /// Extra environment variables.
    pub env: BTreeMap<String, String>,
    /// Terminal column count (clamped to `>= 1`).
    pub cols: u16,
    /// Terminal row count (clamped to `>= 1`).
    pub rows: u16,
    /// Optional initial title.
    pub title: Option<String>,
}

/// Errors raised by PTY operations.
#[derive(Debug, Error)]
pub enum PtyError {
    /// Requested terminal was not found.
    #[error("terminal not found: {0}")]
    NotFound(String),
    /// Requested terminal slot was not found.
    #[error("terminal slot not found: {0}")]
    SlotNotFound(u32),
    /// Requested terminal has already exited.
    #[error("terminal has already exited: {0}")]
    AlreadyExited(String),
    /// Underlying PTY creation/IO failure.
    #[error("PTY error: {0}")]
    Backend(String),
    /// Underlying IO failure.
    #[error("PTY IO error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Default)]
struct ProgramStatusStore {
    records: BTreeMap<Option<String>, (u64, ProgramStatusReport)>,
    seq: u64,
}

impl ProgramStatusStore {
    fn is_path_or_descendant(candidate: &Option<String>, target: &str) -> bool {
        let Some(path) = candidate.as_deref() else {
            return false;
        };
        path == target
            || path
                .strip_prefix(target)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    fn apply(&mut self, event: &ProgramStatusEvent) {
        match event {
            ProgramStatusEvent::Report { status } => {
                let key = status
                    .id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if status.state == ProgramStatusState::Clear {
                    match key.as_deref() {
                        Some(target) => {
                            self.records
                                .retain(|k, _| !Self::is_path_or_descendant(k, target));
                        }
                        None => self.records.clear(),
                    }
                } else {
                    self.seq = self.seq.saturating_add(1);
                    let mut normalized = status.clone();
                    normalized.id = key.clone();
                    self.records.insert(key, (self.seq, normalized));
                }
            }
            ProgramStatusEvent::PromptStart => {
                self.records.retain(|_, (_, rec)| {
                    matches!(
                        rec.state,
                        ProgramStatusState::Done | ProgramStatusState::Error
                    )
                });
            }
            ProgramStatusEvent::Reset => {
                self.records.clear();
            }
        }
    }

    fn clear(&mut self) {
        self.records.clear();
    }

    fn snapshot(&self) -> Vec<ProgramStatusReport> {
        let mut items: Vec<(u64, &ProgramStatusReport)> = self
            .records
            .values()
            .map(|(seq, rec)| (*seq, rec))
            .collect();
        items.sort_by_key(|(seq, _)| *seq);
        items.into_iter().map(|(_, rec)| rec.clone()).collect()
    }
}

struct ManagedTerminal {
    terminal_id: String,
    terminal_slot: u32,
    title: Mutex<String>,
    pid: Option<u32>,
    dims: Mutex<(u16, u16)>,
    cwd: Mutex<Option<String>>,
    created_at: String,
    alive: AtomicBool,
    kill_initiated: AtomicBool,
    kill_in_flight: (Mutex<bool>, Condvar),
    exit_code: Mutex<Option<i32>>,
    last_exit_code: Mutex<Option<i32>>,
    program_statuses: Mutex<ProgramStatusStore>,
    latest_revision: AtomicU64,
    last_output_at: Mutex<Instant>,
    vt: Mutex<Box<dyn VtEngine + Send>>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    reader_done: (Mutex<bool>, Condvar),
}

impl ManagedTerminal {
    fn info(&self) -> TerminalInfo {
        let (cols, rows) = *self.dims.lock().unwrap_or_else(|e| e.into_inner());
        let title = self.title.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let cwd = self.cwd.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let exit_code = *self.exit_code.lock().unwrap_or_else(|e| e.into_inner());
        let last_exit_code = *self
            .last_exit_code
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let program_statuses = self
            .program_statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
        TerminalInfo {
            terminal_id: self.terminal_id.clone(),
            terminal_slot: self.terminal_slot,
            title,
            pid: self.pid,
            rows,
            cols,
            cwd,
            created_at: self.created_at.clone(),
            alive: self.alive.load(Ordering::Acquire),
            exit_code,
            latest_revision: self.latest_revision.load(Ordering::Acquire),
            program_statuses,
            last_exit_code,
        }
    }

    fn release_pty_handles(&self) {
        *self.writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.master.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn mark_reader_done(&self) {
        let (lock, cv) = &self.reader_done;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cv.notify_all();
    }

    fn wait_reader_done(&self, timeout: Duration) {
        let (lock, cv) = &self.reader_done;
        let deadline = Instant::now() + timeout;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let Some(remain) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (guard, res) = cv
                .wait_timeout(done, remain)
                .unwrap_or_else(|e| e.into_inner());
            done = guard;
            if res.timed_out() {
                break;
            }
        }
    }

    fn begin_kill(&self) -> KillInFlightGuard<'_> {
        let (lock, cv) = &self.kill_in_flight;
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        *active = true;
        cv.notify_all();
        KillInFlightGuard {
            kill_in_flight: &self.kill_in_flight,
        }
    }

    fn wait_kill_finished(&self) {
        let (lock, cv) = &self.kill_in_flight;
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *active {
            active = cv.wait(active).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct KillInFlightGuard<'a> {
    kill_in_flight: &'a (Mutex<bool>, Condvar),
}

impl Drop for KillInFlightGuard<'_> {
    fn drop(&mut self) {
        let (lock, cv) = self.kill_in_flight;
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        *active = false;
        cv.notify_all();
    }
}

/// Manages active and recently exited PTY terminals inside one worker process.
pub struct PtyManager {
    next_slot: AtomicU32,
    by_id: Mutex<BTreeMap<String, Arc<ManagedTerminal>>>,
    id_by_slot: Mutex<BTreeMap<u32, String>>,
    on_output: OutputCallback,
    on_exit: ExitCallback,
    on_title_change: Option<TitleChangeCallback>,
    on_cwd_change: Option<CwdChangeCallback>,
    on_command_event: Option<CommandEventCallback>,
    on_program_status: Option<ProgramStatusCallback>,
    on_fault_reset: Option<FaultResetCallback>,
    vt_factory: VtEngineFactory,
}

impl PtyManager {
    /// Creates a new [`PtyManager`] wired to output and exit callbacks using the default
    /// `rio-vt` headless VT backend.
    pub fn new(on_output: OutputCallback, on_exit: ExitCallback) -> Self {
        Self {
            next_slot: AtomicU32::new(1),
            by_id: Mutex::new(BTreeMap::new()),
            id_by_slot: Mutex::new(BTreeMap::new()),
            on_output,
            on_exit,
            on_title_change: None,
            on_cwd_change: None,
            on_command_event: None,
            on_program_status: None,
            on_fault_reset: None,
            vt_factory: default_vt_factory(),
        }
    }

    /// Installs a callback invoked when an OSC escape sequence updates a terminal's title.
    pub fn with_title_callback(mut self, cb: TitleChangeCallback) -> Self {
        self.on_title_change = Some(cb);
        self
    }

    /// Installs a callback invoked when an OSC 7 or OSC 9;9 sequence updates or clears a terminal's working directory.
    pub fn with_cwd_callback(mut self, cb: CwdChangeCallback) -> Self {
        self.on_cwd_change = Some(cb);
        self
    }

    /// Installs a callback invoked when an OSC 133 **Command zone** transition occurs.
    pub fn with_command_event_callback(mut self, cb: CommandEventCallback) -> Self {
        self.on_command_event = Some(cb);
        self
    }

    /// Installs a callback invoked when an OSC 7501 **Program status** report or lifecycle event occurs.
    pub fn with_program_status_callback(mut self, cb: ProgramStatusCallback) -> Self {
        self.on_program_status = Some(cb);
        self
    }

    /// Installs a callback invoked when `catch_unwind` isolates a single-terminal VT panic.
    pub fn with_fault_callback(mut self, cb: FaultResetCallback) -> Self {
        self.on_fault_reset = Some(cb);
        self
    }

    /// Overrides the per-terminal [`VtEngine`] factory.
    pub fn with_vt_factory(mut self, factory: VtEngineFactory) -> Self {
        self.vt_factory = factory;
        self
    }

    /// Spawns a real cross-platform PTY terminal and starts its reader and exit-watcher threads.
    pub fn spawn(&self, params: SpawnTerminalParams) -> Result<TerminalInfo, PtyError> {
        let cols = params.cols.max(1);
        let rows = params.rows.max(1);
        let terminal_id = params
            .terminal_id
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let terminal_slot = self.next_slot.fetch_add(1, Ordering::AcqRel);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Backend(e.to_string()))?;

        let program = params
            .command
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(default_shell);
        let mut cmd = CommandBuilder::new(&program);
        for arg in &params.args {
            cmd.arg(arg);
        }
        let normalized_cwd = params.cwd.as_deref().map(normalize_spawn_cwd);
        if let Some(ref cwd) = normalized_cwd {
            if !Path::new(cwd).is_dir() {
                return Err(PtyError::Backend(format!(
                    "working directory does not exist: {cwd}"
                )));
            }
            cmd.cwd(cwd);
        }
        let mut env = params.env.clone();
        let inherited = OwnedInheritedTerminalEnv::from_current_process();
        normalize_pty_terminal_env(&mut env, inherited.as_ref());
        for (key, value) in &env {
            cmd.env(key, value);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| PtyError::Backend(e.to_string()))?;
        drop(pair.slave);

        let pid = child.process_id();
        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PtyError::Backend(e.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| PtyError::Backend(e.to_string()))?;

        let title = params.title.unwrap_or_else(|| {
            std::path::Path::new(&program)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "terminal".to_owned())
        });

        let writer = Arc::new(Mutex::new(Some(writer)));
        let writer_for_reply_sink = Arc::clone(&writer);

        let mut vt_engine = (self.vt_factory)(cols, rows);
        vt_engine.set_title(Some(title.clone()));
        vt_engine.set_current_directory(normalized_cwd.clone());
        vt_engine.set_reply_sink(Some(Arc::new(move |reply: String| {
            let mut guard = writer_for_reply_sink
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(w) = guard.as_mut() {
                let _ = w.write_all(reply.as_bytes());
                let _ = w.flush();
            }
        })));

        let term = Arc::new(ManagedTerminal {
            terminal_id: terminal_id.clone(),
            terminal_slot,
            title: Mutex::new(title),
            pid,
            dims: Mutex::new((cols, rows)),
            cwd: Mutex::new(normalized_cwd),
            created_at: now_iso8601(),
            alive: AtomicBool::new(true),
            kill_initiated: AtomicBool::new(false),
            kill_in_flight: (Mutex::new(false), Condvar::new()),
            exit_code: Mutex::new(None),
            last_exit_code: Mutex::new(None),
            program_statuses: Mutex::new(ProgramStatusStore::default()),
            latest_revision: AtomicU64::new(0),
            last_output_at: Mutex::new(Instant::now()),
            vt: Mutex::new(vt_engine),
            writer,
            master: Mutex::new(Some(pair.master)),
            killer: Mutex::new(killer),
            reader_done: (Mutex::new(false), Condvar::new()),
        });

        {
            let mut by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
            let mut id_by_slot = self.id_by_slot.lock().unwrap_or_else(|e| e.into_inner());
            by_id.insert(terminal_id.clone(), Arc::clone(&term));
            id_by_slot.insert(terminal_slot, terminal_id.clone());
        }

        // Dedicated reader thread pushing raw PTY output bytes with monotonic revision and feeding VT.
        let term_for_reader = Arc::clone(&term);
        let on_output = Arc::clone(&self.on_output);
        let on_title_change = self.on_title_change.clone();
        let on_cwd_change = self.on_cwd_change.clone();
        let on_command_event = self.on_command_event.clone();
        let on_program_status = self.on_program_status.clone();
        let on_fault_reset = self.on_fault_reset.clone();
        thread::Builder::new()
            .name(format!("tw-pty-rd-{terminal_slot}"))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = &buf[..n];
                            *term_for_reader
                                .last_output_at
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = Instant::now();
                            let revision = term_for_reader
                                .latest_revision
                                .fetch_add(1, Ordering::AcqRel)
                                + 1;

                            // Feed this terminal's isolated VT engine before broadcasting output
                            // so snapshot capture immediately sees all bytes up to `revision`.
                            let outcome = {
                                let mut vt =
                                    term_for_reader.vt.lock().unwrap_or_else(|e| e.into_inner());
                                vt.feed(chunk)
                            };

                            on_output(PtyBinaryFrame {
                                terminal_slot: term_for_reader.terminal_slot,
                                revision,
                                data: chunk.to_vec(),
                            });

                            if outcome.reset_occurred {
                                term_for_reader
                                    .program_statuses
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clear();
                                *term_for_reader
                                    .last_exit_code
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = None;
                                if let Some(ref cb) = on_fault_reset {
                                    cb(TerminalFaultEvent {
                                        terminal_id: term_for_reader.terminal_id.clone(),
                                        terminal_slot: term_for_reader.terminal_slot,
                                        phase: "parse",
                                        revision,
                                    });
                                }
                            }

                            if let Some(title_opt) = outcome.title_changed {
                                let next_title = title_opt.unwrap_or_default();
                                *term_for_reader
                                    .title
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = next_title.clone();
                                if let Some(ref cb) = on_title_change {
                                    cb(TerminalTitleEvent {
                                        terminal_id: term_for_reader.terminal_id.clone(),
                                        terminal_slot: term_for_reader.terminal_slot,
                                        title: next_title,
                                        revision,
                                    });
                                }
                            }

                            if let Some(cwd_opt) = outcome.cwd_changed {
                                *term_for_reader
                                    .cwd
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = cwd_opt.clone();
                                if let Some(ref cb) = on_cwd_change {
                                    cb(TerminalCwdEvent {
                                        terminal_id: term_for_reader.terminal_id.clone(),
                                        terminal_slot: term_for_reader.terminal_slot,
                                        cwd: cwd_opt,
                                        revision,
                                    });
                                }
                            }

                            for proto_ev in outcome.protocol_events {
                                match proto_ev {
                                    VtProtocolEvent::Command(cmd_ev) => {
                                        if cmd_ev.phase == CommandZonePhase::Finished {
                                            *term_for_reader
                                                .last_exit_code
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()) =
                                                cmd_ev.exit_code;
                                        }
                                        if let Some(ref cb) = on_command_event {
                                            cb(TerminalCommandZoneEvent {
                                                terminal_id: term_for_reader.terminal_id.clone(),
                                                terminal_slot: term_for_reader.terminal_slot,
                                                phase: cmd_ev.phase,
                                                exit_code: cmd_ev.exit_code,
                                                duration_ms: cmd_ev.duration_ms,
                                                revision,
                                            });
                                        }
                                    }
                                    VtProtocolEvent::ProgramStatus(ps_ev) => {
                                        term_for_reader
                                            .program_statuses
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .apply(&ps_ev);
                                        if let Some(ref cb) = on_program_status {
                                            cb(TerminalProgramStatusEvent {
                                                terminal_id: term_for_reader.terminal_id.clone(),
                                                terminal_slot: term_for_reader.terminal_slot,
                                                event: ps_ev,
                                                revision,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                term_for_reader.mark_reader_done();
            })
            .map_err(|e| PtyError::Backend(format!("failed to spawn PTY reader thread: {e}")))?;

        // Dedicated waiter thread tracking exact child exit and notifying subscribers.
        let term_for_wait = Arc::clone(&term);
        let on_exit = Arc::clone(&self.on_exit);
        thread::Builder::new()
            .name(format!("tw-pty-wt-{terminal_slot}"))
            .spawn(move || {
                let status = child.wait().ok();
                let exit_code = status.as_ref().map(|s| s.exit_code() as i32);
                let signal = status.as_ref().and_then(|s| s.signal()).map(str::to_owned);
                *term_for_wait
                    .exit_code
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = exit_code;
                term_for_wait.alive.store(false, Ordering::Release);
                // Drop stdin writer immediately, wait briefly for buffered PTY output to drain,
                // then drop ConPTY `MasterPty` (`ClosePseudoConsole`) so `conhost.exe` exits
                // promptly without holding CWD/worktree directory locks.
                *term_for_wait
                    .writer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                term_for_wait.wait_reader_done(Duration::from_millis(150));
                term_for_wait.release_pty_handles();
                // Wait for any in-flight `kill` call to finish releasing handles and returning
                // its ack before emitting `TerminalExit`, so `kill_terminal_response` precedes
                // `terminal_stream_exit` on RPC streams.
                term_for_wait.wait_kill_finished();
                if term_for_wait.kill_initiated.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(35));
                }
                let revision = term_for_wait.latest_revision.fetch_add(1, Ordering::AcqRel) + 1;
                on_exit(TerminalExitEvent {
                    terminal_id: term_for_wait.terminal_id.clone(),
                    terminal_slot: term_for_wait.terminal_slot,
                    exit_code,
                    signal,
                    revision,
                });
            })
            .map_err(|e| PtyError::Backend(format!("failed to spawn PTY waiter thread: {e}")))?;

        Ok(term.info())
    }

    /// Captures a one-shot ANSI replay snapshot and exact `replayRevision` for one terminal.
    pub fn snapshot_replay(
        &self,
        terminal_id: &str,
        options: ReplayOptions,
    ) -> Result<(TerminalInfo, u64, VtReplaySnapshot), PtyError> {
        let term = self.lookup(terminal_id)?;
        let snapshot = {
            let mut vt = term.vt.lock().unwrap_or_else(|e| e.into_inner());
            vt.serialize_replay(options)
        };
        let replay_revision = term.latest_revision.load(Ordering::Acquire);
        if snapshot.reset_occurred
            && let Some(ref cb) = self.on_fault_reset
        {
            cb(TerminalFaultEvent {
                terminal_id: term.terminal_id.clone(),
                terminal_slot: term.terminal_slot,
                phase: "serialize",
                revision: replay_revision,
            });
        }
        Ok((term.info(), replay_revision, snapshot))
    }

    /// Returns snapshots for all tracked terminals.
    pub fn list(&self) -> Vec<TerminalInfo> {
        let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
        by_id.values().map(|t| t.info()).collect()
    }

    /// Returns snapshot for one terminal by ID.
    pub fn get(&self, terminal_id: &str) -> Option<TerminalInfo> {
        let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
        by_id.get(terminal_id).map(|t| t.info())
    }

    /// Returns the terminal ID mapped to `slot`, if known.
    pub fn terminal_id_for_slot(&self, slot: u32) -> Option<String> {
        let id_by_slot = self.id_by_slot.lock().unwrap_or_else(|e| e.into_inner());
        id_by_slot.get(&slot).cloned()
    }

    /// Returns the number of currently alive PTY terminals.
    pub fn live_count(&self) -> usize {
        let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
        by_id
            .values()
            .filter(|t| t.alive.load(Ordering::Acquire))
            .count()
    }

    /// Writes raw input bytes to a terminal identified by its numeric `0x02` binary slot.
    pub fn write_input_by_slot(&self, terminal_slot: u32, data: &[u8]) -> Result<(), PtyError> {
        let term = {
            let id_by_slot = self.id_by_slot.lock().unwrap_or_else(|e| e.into_inner());
            let id = id_by_slot
                .get(&terminal_slot)
                .ok_or(PtyError::SlotNotFound(terminal_slot))?
                .clone();
            let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
            by_id.get(&id).cloned().ok_or(PtyError::NotFound(id))?
        };
        if !term.alive.load(Ordering::Acquire) {
            return Err(PtyError::AlreadyExited(term.terminal_id.clone()));
        }
        let mut writer_guard = term.writer.lock().unwrap_or_else(|e| e.into_inner());
        let writer = writer_guard
            .as_mut()
            .ok_or_else(|| PtyError::AlreadyExited(term.terminal_id.clone()))?;
        writer.write_all(data)?;
        writer.flush()?;
        Ok(())
    }

    /// Updates a terminal's display title and returns `(terminal_slot, revision)`.
    pub fn set_title(&self, terminal_id: &str, title: String) -> Result<(u32, u64), PtyError> {
        let term = self.lookup(terminal_id)?;
        *term.title.lock().unwrap_or_else(|e| e.into_inner()) = title.clone();
        {
            let mut vt = term.vt.lock().unwrap_or_else(|e| e.into_inner());
            vt.set_title(Some(title));
        }
        let revision = term.latest_revision.fetch_add(1, Ordering::AcqRel) + 1;
        Ok((term.terminal_slot, revision))
    }

    /// Updates a terminal's default color palette used to answer `OSC 10/11/12` queries.
    pub fn set_palette(
        &self,
        terminal_id: &str,
        palette: &TerminalPaletteSpec,
    ) -> Result<(), PtyError> {
        let term = self.lookup(terminal_id)?;
        let mut vt = term.vt.lock().unwrap_or_else(|e| e.into_inner());
        vt.set_default_colors(palette);
        Ok(())
    }

    /// Resizes a live PTY terminal and synchronizes its headless VT dimensions.
    pub fn resize(&self, terminal_id: &str, cols: u16, rows: u16) -> Result<(), PtyError> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let term = self.lookup(terminal_id)?;
        if !term.alive.load(Ordering::Acquire) {
            return Ok(());
        }
        {
            let dims = term.dims.lock().unwrap_or_else(|e| e.into_inner());
            if *dims == (cols, rows) {
                return Ok(());
            }
        }
        {
            let master_guard = term.master.lock().unwrap_or_else(|e| e.into_inner());
            let Some(master) = master_guard.as_ref() else {
                return Ok(());
            };
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| PtyError::Backend(e.to_string()))?;
        }
        *term.dims.lock().unwrap_or_else(|e| e.into_inner()) = (cols, rows);
        {
            let mut vt = term.vt.lock().unwrap_or_else(|e| e.into_inner());
            vt.resize(cols, rows);
        }
        Ok(())
    }

    /// Incrementally compresses cold LZ4 scrollback blocks for terminals that have been quiet
    /// for at least `quiet_for` (or have pending post-decode recompression). Uses non-blocking
    /// `try_lock` so active PTY output or snapshot capture is never stalled.
    pub fn compress_idle_terminals(&self, quiet_for: Duration, max_blocks: usize) -> usize {
        let terms: Vec<Arc<ManagedTerminal>> = {
            let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
            by_id.values().cloned().collect()
        };
        let mut compressed = 0usize;
        for term in terms {
            let idle = term
                .last_output_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .elapsed()
                >= quiet_for;
            if let Ok(mut vt) = term.vt.try_lock()
                && vt.needs_history_compression()
            {
                let more = vt.compress_history(Some(max_blocks));
                // Once stepped compression has no remaining bulk blocks and the terminal is quiet,
                // flush the final viewport-adjacent decoded block left resident by stepped passes.
                if !more && idle && vt.history_memory().decoded_bytes > 0 {
                    let _ = vt.compress_history(None);
                }
                compressed += 1;
            }
        }
        compressed
    }

    /// Returns current LZ4 scrollback memory statistics for one terminal.
    pub fn terminal_history_memory(&self, terminal_id: &str) -> Result<VtHistoryMemory, PtyError> {
        let term = self.lookup(terminal_id)?;
        let vt = term.vt.lock().unwrap_or_else(|e| e.into_inner());
        Ok(vt.history_memory())
    }

    /// Queries the clean output, exit code, running flag, and truncation flag of the most recent
    /// OSC 133 **Command zone** for one terminal.
    pub fn last_command_output(&self, terminal_id: &str) -> Result<VtCommandOutput, PtyError> {
        let term = self.lookup(terminal_id)?;
        let vt = term.vt.lock().unwrap_or_else(|e| e.into_inner());
        Ok(vt.last_command_output())
    }

    /// Terminates a single terminal's underlying process tree and closes ConPTY handles
    /// so no zombie child or pseudo-console handle keeps CWD/worktree directory locks.
    pub fn kill(&self, terminal_id: &str) -> Result<(), PtyError> {
        let term = self.lookup(terminal_id)?;
        terminate_managed_terminal(&term)?;
        Ok(())
    }

    /// Terminates all currently alive terminals during explicit worker shutdown.
    pub fn kill_all(&self) {
        let terms: Vec<Arc<ManagedTerminal>> = {
            let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
            by_id.values().cloned().collect()
        };
        for term in terms {
            let _ = terminate_managed_terminal(&term);
        }
    }

    fn lookup(&self, terminal_id: &str) -> Result<Arc<ManagedTerminal>, PtyError> {
        let by_id = self.by_id.lock().unwrap_or_else(|e| e.into_inner());
        by_id
            .get(terminal_id)
            .cloned()
            .ok_or_else(|| PtyError::NotFound(terminal_id.to_owned()))
    }
}

fn default_vt_factory() -> VtEngineFactory {
    Arc::new(|cols, rows| Box::new(RioVtEngine::new(VtConfig::new(cols, rows))))
}

/// Strips Windows `\\?\` extended-length verbatim prefixes so `cmd.exe` does not treat
/// drive-letter paths as UNC paths and fall back to `C:\Windows`, and normalizes `/` to `\`.
fn normalize_spawn_cwd(path: &str) -> String {
    let stripped = strip_windows_verbatim_prefix(path);
    #[cfg(windows)]
    {
        stripped.replace('/', r"\")
    }
    #[cfg(not(windows))]
    {
        stripped
    }
}

/// Strips Windows `\\?\` and `\\?\UNC\` extended-length verbatim prefixes (no-op on non-Windows).
pub(crate) fn strip_windows_verbatim_prefix(path: &str) -> String {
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

fn terminate_managed_terminal(term: &ManagedTerminal) -> Result<(), PtyError> {
    let _kill_guard = term.begin_kill();
    if term.alive.load(Ordering::Acquire) && !term.kill_initiated.swap(true, Ordering::AcqRel) {
        if let Some(pid) = term.pid {
            kill_process_tree(pid);
        }
        let mut killer = term.killer.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(err) = killer.kill() {
            // On Windows, `portable-pty`'s ConPTY killer can return OS error 0 after succeeding,
            // or fail if `taskkill /T /F` already reaped the process.
            let ignore = {
                #[cfg(windows)]
                {
                    matches!(err.raw_os_error(), Some(0) | Some(5) | Some(87))
                        || !term.alive.load(Ordering::Acquire)
                }
                #[cfg(not(windows))]
                {
                    !term.alive.load(Ordering::Acquire)
                }
            };
            if !ignore {
                term.release_pty_handles();
                return Err(PtyError::Backend(err.to_string()));
            }
        }
    }
    term.release_pty_handles();
    term.wait_reader_done(Duration::from_millis(800));
    Ok(())
}

#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let _ = Command::new("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

#[cfg(not(windows))]
fn kill_process_tree(pid: u32) {
    // Best-effort group termination for POSIX shells spawned as session leaders.
    unsafe {
        let _ = libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
    }
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMSPEC")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "cmd.exe".to_owned())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".to_owned())
    }
}

/// Inherited host environment values consulted when computing PTY terminal defaults.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InheritedTerminalEnv<'a> {
    /// Inherited `TERM` value from the host process environment.
    pub term: Option<&'a str>,
    /// Inherited `COLORTERM` value from the host process environment.
    pub colorterm: Option<&'a str>,
    /// Inherited `TERM_PROGRAM` value from the host process environment.
    pub term_program: Option<&'a str>,
    /// Inherited `PI_FORCE_IMAGE_PROTOCOL` value from the host process environment.
    pub pi_force_image_protocol: Option<&'a str>,
}

/// Owned snapshot of inherited host terminal environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnedInheritedTerminalEnv {
    /// Inherited `TERM`.
    pub term: Option<String>,
    /// Inherited `COLORTERM`.
    pub colorterm: Option<String>,
    /// Inherited `TERM_PROGRAM`.
    pub term_program: Option<String>,
    /// Inherited `PI_FORCE_IMAGE_PROTOCOL`.
    pub pi_force_image_protocol: Option<String>,
}

impl OwnedInheritedTerminalEnv {
    /// Reads the relevant terminal defaults from the current host process environment.
    pub fn from_current_process() -> Self {
        Self {
            term: std::env::var("TERM").ok(),
            colorterm: std::env::var("COLORTERM").ok(),
            term_program: std::env::var("TERM_PROGRAM").ok(),
            pi_force_image_protocol: std::env::var("PI_FORCE_IMAGE_PROTOCOL").ok(),
        }
    }

    /// Borrows this snapshot as [`InheritedTerminalEnv`].
    pub fn as_ref(&self) -> InheritedTerminalEnv<'_> {
        InheritedTerminalEnv {
            term: self.term.as_deref(),
            colorterm: self.colorterm.as_deref(),
            term_program: self.term_program.as_deref(),
            pi_force_image_protocol: self.pi_force_image_protocol.as_deref(),
        }
    }
}

/// Ensures PTY child processes never inherit a missing, empty, or `"dumb"` `TERM`,
/// defaulting `TERM` to `"xterm-256color"`, `COLORTERM` to `"truecolor"`,
/// `TERM_PROGRAM` to `"Lyrel"`, and `PI_FORCE_IMAGE_PROTOCOL` to `"kitty"` ONLY when
/// caller, profile, and inherited host environment do not specify non-empty values.
pub fn normalize_pty_terminal_env(
    env: &mut BTreeMap<String, String>,
    inherited: InheritedTerminalEnv<'_>,
) {
    let effective_term = env.get("TERM").map(String::as_str).or(inherited.term);
    let needs_default_term = match effective_term {
        None => true,
        Some(t) => {
            let trimmed = t.trim();
            trimmed.is_empty() || trimmed.eq_ignore_ascii_case("dumb")
        }
    };
    if needs_default_term {
        env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    }

    let effective_colorterm = env
        .get("COLORTERM")
        .map(String::as_str)
        .or(inherited.colorterm);
    let needs_default_colorterm = effective_colorterm.is_none_or(|c| c.trim().is_empty());
    if needs_default_colorterm {
        env.insert("COLORTERM".to_owned(), "truecolor".to_owned());
    }

    let effective_term_program = env
        .get("TERM_PROGRAM")
        .map(String::as_str)
        .or(inherited.term_program);
    if effective_term_program.is_none_or(|v| v.trim().is_empty()) {
        env.insert("TERM_PROGRAM".to_owned(), "Lyrel".to_owned());
    }

    let effective_pi_proto = env
        .get("PI_FORCE_IMAGE_PROTOCOL")
        .map(String::as_str)
        .or(inherited.pi_force_image_protocol);
    if effective_pi_proto.is_none_or(|v| v.trim().is_empty()) {
        env.insert("PI_FORCE_IMAGE_PROTOCOL".to_owned(), "kitty".to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_preserves_cwd_when_passed_canonicalized_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let canonical = std::fs::canonicalize(tmp.path()).unwrap();
        let marker_name = "lyrel_cwd_marker.txt";
        std::fs::write(tmp.path().join(marker_name), "ok").unwrap();

        let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
        let captured_cb = Arc::clone(&captured);
        let on_output: OutputCallback = Arc::new(move |frame| {
            captured_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(&frame.data);
        });
        let on_exit: ExitCallback = Arc::new(|_| {});

        let mgr = PtyManager::new(on_output, on_exit);
        let term = mgr
            .spawn(SpawnTerminalParams {
                terminal_id: Some("term-cwd-test".to_owned()),
                command: None,
                args: Vec::new(),
                cwd: Some(canonical.to_string_lossy().into_owned()),
                env: BTreeMap::new(),
                cols: 120,
                rows: 30,
                title: Some("cwd-test".to_owned()),
            })
            .expect("spawn terminal");

        #[cfg(windows)]
        let probe = format!(
            "if exist {marker_name} (echo CWD_MATCH_OK) else (echo CWD_MATCH_FAIL) & cd\r\n"
        );
        #[cfg(not(windows))]
        let probe =
            format!("test -f {marker_name} && echo CWD_MATCH_OK || echo CWD_MATCH_FAIL; pwd\n");

        mgr.write_input_by_slot(term.terminal_slot, probe.as_bytes())
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut combined = String::new();
        while std::time::Instant::now() < deadline {
            combined = String::from_utf8_lossy(&captured.lock().unwrap_or_else(|e| e.into_inner()))
                .into_owned();
            if combined.contains("CWD_MATCH_OK") || combined.contains("CWD_MATCH_FAIL") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = mgr.kill(&term.terminal_id);

        assert!(
            !combined.contains("UNC"),
            "shell rejected verbatim path as UNC: {combined:?}"
        );
        assert!(
            combined.contains("CWD_MATCH_OK"),
            "expected shell to start in fixture directory, got: {combined:?}"
        );
    }

    #[test]
    fn normalize_pty_terminal_env_replaces_missing_empty_or_dumb_term_and_sets_agent_defaults() {
        let mut missing = BTreeMap::new();
        normalize_pty_terminal_env(&mut missing, InheritedTerminalEnv::default());
        assert_eq!(
            missing.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(
            missing.get("COLORTERM").map(String::as_str),
            Some("truecolor")
        );
        assert_eq!(
            missing.get("TERM_PROGRAM").map(String::as_str),
            Some("Lyrel")
        );
        assert_eq!(
            missing.get("PI_FORCE_IMAGE_PROTOCOL").map(String::as_str),
            Some("kitty")
        );

        let mut inherited_dumb = BTreeMap::new();
        normalize_pty_terminal_env(
            &mut inherited_dumb,
            InheritedTerminalEnv {
                term: Some("dumb"),
                colorterm: None,
                term_program: Some("CustomHostTerm"),
                pi_force_image_protocol: Some("none"),
            },
        );
        assert_eq!(
            inherited_dumb.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(
            inherited_dumb.get("COLORTERM").map(String::as_str),
            Some("truecolor")
        );
        // Non-empty inherited host values must NOT be overwritten.
        assert!(!inherited_dumb.contains_key("TERM_PROGRAM"));
        assert!(!inherited_dumb.contains_key("PI_FORCE_IMAGE_PROTOCOL"));

        let mut explicit_dumb = BTreeMap::from([
            ("TERM".to_owned(), "dumb".to_owned()),
            ("COLORTERM".to_owned(), "24bit".to_owned()),
            ("TERM_PROGRAM".to_owned(), "MyProfileTerm".to_owned()),
            ("PI_FORCE_IMAGE_PROTOCOL".to_owned(), "none".to_owned()),
        ]);
        normalize_pty_terminal_env(
            &mut explicit_dumb,
            InheritedTerminalEnv {
                term: Some("xterm-256color"),
                colorterm: Some("truecolor"),
                term_program: None,
                pi_force_image_protocol: None,
            },
        );
        assert_eq!(
            explicit_dumb.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(
            explicit_dumb.get("COLORTERM").map(String::as_str),
            Some("24bit")
        );
        assert_eq!(
            explicit_dumb.get("TERM_PROGRAM").map(String::as_str),
            Some("MyProfileTerm")
        );
        assert_eq!(
            explicit_dumb
                .get("PI_FORCE_IMAGE_PROTOCOL")
                .map(String::as_str),
            Some("none")
        );

        let mut explicit_empty = BTreeMap::from([
            ("TERM".to_owned(), "  ".to_owned()),
            ("TERM_PROGRAM".to_owned(), "".to_owned()),
            ("PI_FORCE_IMAGE_PROTOCOL".to_owned(), "  ".to_owned()),
        ]);
        normalize_pty_terminal_env(
            &mut explicit_empty,
            InheritedTerminalEnv {
                term: Some("xterm-256color"),
                colorterm: Some("24bit"),
                term_program: Some("  "),
                pi_force_image_protocol: Some(""),
            },
        );
        assert_eq!(
            explicit_empty.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert!(!explicit_empty.contains_key("COLORTERM"));
        assert_eq!(
            explicit_empty.get("TERM_PROGRAM").map(String::as_str),
            Some("Lyrel")
        );
        assert_eq!(
            explicit_empty
                .get("PI_FORCE_IMAGE_PROTOCOL")
                .map(String::as_str),
            Some("kitty")
        );

        let mut custom = BTreeMap::from([("TERM".to_owned(), "screen-256color".to_owned())]);
        normalize_pty_terminal_env(
            &mut custom,
            InheritedTerminalEnv {
                term: Some("dumb"),
                colorterm: Some("24bit"),
                term_program: None,
                pi_force_image_protocol: None,
            },
        );
        assert_eq!(
            custom.get("TERM").map(String::as_str),
            Some("screen-256color")
        );
        assert!(!custom.contains_key("COLORTERM"));
        assert_eq!(
            custom.get("TERM_PROGRAM").map(String::as_str),
            Some("Lyrel")
        );
        assert_eq!(
            custom.get("PI_FORCE_IMAGE_PROTOCOL").map(String::as_str),
            Some("kitty")
        );
    }

    #[test]
    fn spawn_overrides_dumb_term_to_xterm_256color() {
        let tmp = tempfile::TempDir::new().unwrap();
        let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
        let captured_cb = Arc::clone(&captured);
        let on_output: OutputCallback = Arc::new(move |frame| {
            captured_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(&frame.data);
        });
        let on_exit: ExitCallback = Arc::new(|_| {});

        let mgr = PtyManager::new(on_output, on_exit);
        let term = mgr
            .spawn(SpawnTerminalParams {
                terminal_id: Some("term-dumb-env-test".to_owned()),
                command: None,
                args: Vec::new(),
                cwd: Some(tmp.path().to_string_lossy().into_owned()),
                env: BTreeMap::from([("TERM".to_owned(), "dumb".to_owned())]),
                cols: 120,
                rows: 30,
                title: Some("term-env-test".to_owned()),
            })
            .expect("spawn terminal");

        #[cfg(windows)]
        let probe = "echo TERM=%TERM%\r\n";
        #[cfg(not(windows))]
        let probe = "printf 'TERM=%s\\n' \"$TERM\"\n";

        mgr.write_input_by_slot(term.terminal_slot, probe.as_bytes())
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut combined = String::new();
        while std::time::Instant::now() < deadline {
            combined = String::from_utf8_lossy(&captured.lock().unwrap_or_else(|e| e.into_inner()))
                .into_owned();
            if combined.contains("TERM=xterm-256color") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = mgr.kill(&term.terminal_id);

        assert!(
            combined.contains("TERM=xterm-256color"),
            "expected TERM=xterm-256color in PTY output, got: {combined:?}"
        );
    }

    #[test]
    fn resize_and_kill_release_child_tree_and_cwd_lock() {
        let tmp = tempfile::TempDir::new().unwrap();
        let worktree_dir = tmp.path().join("wt-lock-test");
        std::fs::create_dir_all(&worktree_dir).unwrap();

        let exited = Arc::new((Mutex::new(false), Condvar::new()));
        let exited_cb = Arc::clone(&exited);
        let mgr = PtyManager::new(
            Arc::new(|_| {}),
            Arc::new(move |_| {
                let (lock, cv) = &*exited_cb;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }),
        );

        #[cfg(windows)]
        let (cmd, args) = (
            "cmd.exe".to_owned(),
            vec![
                "/C".to_owned(),
                "powershell.exe -NoProfile -Command \"Start-Sleep -Seconds 30\"".to_owned(),
            ],
        );
        #[cfg(not(windows))]
        let (cmd, args) = (
            "/bin/sh".to_owned(),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
        );

        let term = mgr
            .spawn(SpawnTerminalParams {
                terminal_id: Some("term-kill-lock".to_owned()),
                command: Some(cmd),
                args,
                cwd: Some(worktree_dir.to_string_lossy().into_owned()),
                env: BTreeMap::new(),
                cols: 80,
                rows: 24,
                title: Some("lock-test".to_owned()),
            })
            .expect("spawn child tree");

        // Resize twice: changed dimensions + redundant no-op.
        mgr.resize(&term.terminal_id, 100, 32)
            .expect("resize 100x32");
        mgr.resize(&term.terminal_id, 100, 32).expect("noop resize");
        let info = mgr.get(&term.terminal_id).expect("info");
        assert_eq!((info.cols, info.rows), (100, 32));

        // Let grandchild process start holding worktree CWD.
        std::thread::sleep(Duration::from_millis(300));
        mgr.kill(&term.terminal_id).expect("kill tree");

        let (lock, cv) = &*exited;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut done = lock.lock().unwrap();
        while !*done {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (g, _) = cv.wait_timeout(done, rem).unwrap();
            done = g;
        }
        assert!(*done, "terminal waiter did not observe exit after kill");

        // Resizing an already-exited terminal must be a safe no-op.
        mgr.resize(&term.terminal_id, 90, 28)
            .expect("resize after exit must not fail");

        // Removing the worktree CWD directory must succeed promptly (no zombie handles).
        let mut removed = false;
        for _ in 0..20 {
            if std::fs::remove_dir_all(&worktree_dir).is_ok() {
                removed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            removed,
            "expected worktree directory to be unlocked and removable after kill"
        );
    }
}
