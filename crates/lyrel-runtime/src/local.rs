use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use lyrel_transport::{Endpoint, PRIVATE, Wire};
use lyrel_wire::holder::{
    Bootstrap, CHECKPOINT_BYTES, CHECKPOINT_VERSION, Checkpoint, Event, Evidence,
    HistoryPreparation, LOGICAL_CHECKPOINT_VERSION, LogicalCheckpoint,
    MEMORY_HANDOVER_BUDGET_BYTES, MEMORY_HANDOVER_CHUNK_BYTES, MEMORY_STATE_VERSION, Position,
    RecoveryMaterial, Request, Response, Writer,
};
use lyrel_wire::terminal::{
    HistoryRange, Launch, Precision, Process, RecoveryIssue, RecoveryReason, Size, Terminal,
    TerminalModes, TerminalNotification, TerminalProgress,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod cold_swap;
use crate::cold::{ColdSwap, ColdWriter};
use crate::{grid::Grid, resume::Resume};

/// Retained `surface_journal` entries per terminal. Push connections detect
/// wrap-around gaps (`front > surface_cursor + 1`) and resynchronize clients
/// from authoritative snapshots instead of streaming evicted deltas (#650).
pub(crate) const SURFACE_JOURNAL_CAP: usize = 256;

fn resolve_tsp_enabled() -> bool {
    match std::env::var("LYREL_TSP_DISABLED").as_deref() {
        Ok("1") => false,
        Ok("0") => true,
        _ => lyrel_foundation::core::config::Config::load().tsp_enabled,
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) terminal: Terminal,
    pub(crate) endpoint: Endpoint,
    #[serde(default, alias = "holder_v2", skip_serializing_if = "Option::is_none")]
    pub(crate) holder_endpoint: Option<Endpoint>,
    pub(crate) initial_size: Size,
    pub(crate) pid: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) disk_history: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hibernated_from: Option<Terminal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cwd: Option<String>,
}

impl Entry {
    pub(crate) fn connect_holder(&self) -> std::io::Result<Wire> {
        let endpoint = self.holder_endpoint.as_ref().unwrap_or(&self.endpoint);
        endpoint.connect(lyrel_wire::holder::VERSION, PRIVATE)
    }
}

/// Disk format revision 2 binds the replay prefix to the initial geometry.
/// Holder RPCs continue to use their existing checkpoint representation.
#[derive(Deserialize, Serialize)]
struct DiskCheckpoint<Events> {
    version: u16,
    terminal: Terminal,
    through: Position,
    events: Events,
    #[serde(skip_serializing_if = "Option::is_none")]
    initial_size: Option<Size>,
}

impl DiskCheckpoint<Vec<Event>> {
    fn into_replay(self, initial_size: Size) -> Option<Checkpoint> {
        match self.version {
            1 if self.initial_size.is_none() => (),
            2 if self.initial_size == Some(initial_size) => (),
            _ => return None,
        }
        Some(Checkpoint {
            version: CHECKPOINT_VERSION,
            terminal: self.terminal,
            through: self.through,
            events: self.events,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct MemoryHandoverPayload {
    version: u16,
    grid_checkpoint: String,
    tsp: lyrel_tsp::TspStateSnapshot,
    #[serde(default)]
    program_status: crate::program_status::ProgramStatusStore,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inbox_payload: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch_approvals_payload: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<TerminalProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_notification: Option<TerminalNotification>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prompt_anchors: Vec<u64>,
}

struct SafeMemoryCut {
    through: Position,
    grid_checkpoint: String,
    tsp: lyrel_tsp::TspStateSnapshot,
    program_status: crate::program_status::ProgramStatusStore,
    progress: Option<TerminalProgress>,
    last_notification: Option<TerminalNotification>,
    prompt_anchors: Vec<u64>,
}

#[derive(Default)]
enum CommandPhase {
    #[default]
    Idle,
    PromptInput {
        buf: Vec<u8>,
        explicit_cmdline: Option<String>,
    },
    Executing {
        cmdline: String,
        start_anchor: u64,
        output: Vec<u8>,
        aborted_interactive: bool,
    },
}

pub(crate) struct Local {
    pub(crate) entry: Entry,
    pub(crate) writer: Writer,
    pub(crate) grid: Grid,
    pub(crate) precision: Precision,
    pub(crate) process: Process,
    pub(crate) controller: Option<Uuid>,
    pub(crate) control_epoch: u64,
    pub(crate) position: Position,
    pub(crate) rev: u64,
    pub(crate) resume: Option<Resume>,
    pub(crate) resume_decision: lyrel_wire::agent::ResumeDecision,
    pub(crate) cold_stored_resume:
        Option<lyrel_foundation::core::program_resume::StoredResumeRecord>,
    pub(crate) last_output_at: Instant,
    state_dir: PathBuf,
    host_id: String,
    agent: Arc<crate::agent::AgentHub>,
    pub(crate) retained_output: Option<HistoryRange>,
    pub(crate) holder_memory_lost: bool,
    pub(crate) recovery_issue: Option<RecoveryIssue>,
    pub(crate) hibernated: bool,
    pub(crate) journal: crate::push::Journal,
    pub(crate) tsp: lyrel_tsp::TspEngine,
    pub(crate) surface_journal: VecDeque<(u64, lyrel_tsp::SurfaceUpdate)>,
    pub(crate) surface_seq: u64,
    pub(crate) program_status: crate::program_status::ProgramStatusStore,
    pub(crate) memory_patches: crate::patch::PatchHistory,
    lens_registry: Arc<RwLock<crate::lens::CommandLensRegistry>>,
    command_phase: CommandPhase,
    lens_seq: u64,
    splitter: crate::splitter::StreamSplitter,
    tsp_enabled: bool,
    archive: Option<(usize, Vec<Event>)>,
    logical: bool,
    cut: lyrel_vt::SafeCut,
    safe_checkpoint: Option<LogicalCheckpoint>,
    safe_memory_cut: Option<SafeMemoryCut>,
    memory_handover_budget: usize,
    disk: Option<(PathBuf, Instant)>,
    pub(crate) preparing_history: bool,
    recovery_history: Option<HistoryPreparation>,
    recovery_history_started: bool,
    cold_writer: Option<ColdWriter>,
    cold_pending: Option<ColdSwap>,
    next_cold_attempt: Instant,
    dirty: bool,
    recovering_to: Option<Position>,
    wire: Option<Wire>,
    pending: Vec<(u64, Vec<u8>)>,
    replay_end: Option<u64>,
    rendered: Position,
    sealed: u64,
    pub(crate) closed: bool,
}

impl Local {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn(
        dir: &Path,
        holder: PathBuf,
        owner: Uuid,
        launch: Launch,
        retained_bytes: usize,
        disk_history: bool,
        tsp_budget: Arc<lyrel_tsp::GlobalBudget>,
        lens_registry: Arc<RwLock<crate::lens::CommandLensRegistry>>,
        host_id: String,
        agent: Arc<crate::agent::AgentHub>,
    ) -> Result<Self> {
        let terminal = Terminal {
            id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        };
        let initial_size = launch.size;
        let initial_cwd = launch.cwd.clone();
        let mut command = Command::new(holder);
        detach(&mut command)?;
        let mut process = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting Holder. Check the lyrel-holder installation, available process slots, and host job child-process policy")?;
        let memory_handover_budget = std::env::var("LYREL_RUNTIME_MEMORY_HANDOVER_BUDGET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(MEMORY_HANDOVER_BUDGET_BYTES);
        let boot = Bootstrap {
            terminal,
            owner,
            launch,
            retained_bytes,
            state_dir: dir.to_owned(),
            disk_history,
            memory_handover_budget: Some(memory_handover_budget),
        };
        if let Err(error) = serde_json::to_writer(process.stdin.take().unwrap(), &boot) {
            let _ = process.kill();
            let _ = process.wait();
            return Err(error.into());
        }
        let stdout = process.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let startup = std::thread::Builder::new()
            .name("holder-bootstrap".into())
            .spawn(move || {
                let mut line = String::new();
                let result = BufReader::new(stdout).read_line(&mut line).and_then(|_| {
                    serde_json::from_str::<Result<Endpoint, String>>(&line)
                        .map_err(std::io::Error::other)
                });
                let _ = tx.send(result);
            });
        let announced = startup
            .context("Holder bootstrap thread quota exhausted")
            .and_then(|_| {
                rx.recv_timeout(Duration::from_secs(5))
                    .context("Holder launch did not complete within five seconds")
            })
            .and_then(|result| result?.map_err(anyhow::Error::msg));
        let endpoint = match announced {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(error);
            }
        };
        if let Err(error) = std::thread::Builder::new()
            .name("holder-reaper".into())
            .spawn(move || {
                let _ = process.wait();
            })
        {
            if let Ok(mut wire) = endpoint.connect(lyrel_wire::holder::VERSION, PRIVATE) {
                let _ = wire.send(&Request::Close {
                    writer: Writer { owner, epoch: 1 },
                });
            }
            return Err(error).context("Holder reaper thread quota exhausted; close a terminal or raise the host thread limit");
        }
        let mut local = Self::new(
            Entry {
                terminal,
                endpoint: endpoint.clone(),
                holder_endpoint: Some(endpoint),
                initial_size,
                pid: 0,
                disk_history,
                hibernated_from: None,
                cwd: initial_cwd,
            },
            dir,
            owner,
            tsp_budget,
            lens_registry,
            host_id,
            agent,
        );
        if let Err(error) = local
            .adopt(Request::Owner { owner })
            .and_then(|()| local.sync())
        {
            let _ = local.close();
            return Err(error);
        }
        local.entry.pid = match local.process {
            Process::Running { pid } | Process::Exited { pid, .. } => pid,
            Process::HolderLost { .. } => bail!("Holder exited during launch"),
            Process::SshConnected | Process::SshDisconnected { .. } => {
                bail!("Holder returned an SSH channel status")
            }
        };
        Ok(local)
    }

    pub(crate) fn new(
        entry: Entry,
        dir: &Path,
        owner: Uuid,
        tsp_budget: Arc<lyrel_tsp::GlobalBudget>,
        lens_registry: Arc<RwLock<crate::lens::CommandLensRegistry>>,
        host_id: String,
        agent: Arc<crate::agent::AgentHub>,
    ) -> Self {
        let size = entry.initial_size;
        let pid = entry.pid;
        let disk = entry.disk_history.then(|| {
            (
                dir.join(format!("terminal-checkpoint-{}-v1.json", entry.terminal.id)),
                Instant::now(),
            )
        });
        let logical = entry.holder_endpoint.is_some()
            && match std::env::var("LYREL_RUNTIME_LOGICAL_HANDOVER").as_deref() {
                Ok("0") => false,
                Ok(_) => true,
                Err(_) => cfg!(feature = "logical-handover"),
            };
        let tsp_enabled = resolve_tsp_enabled();
        let mut limits = lyrel_tsp::Limits::default();
        if let Ok(val) = std::env::var("LYREL_TSP_SETTLED_BYTES")
            && let Ok(parsed) = val.parse::<usize>()
        {
            limits.settled_bytes = parsed;
        }
        let memory_handover_budget = std::env::var("LYREL_RUNTIME_MEMORY_HANDOVER_BUDGET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(MEMORY_HANDOVER_BUDGET_BYTES);
        let framing = lyrel_tsp::ReverseFraming::for_local_platform();
        Self {
            entry,
            writer: Writer { owner, epoch: 1 },
            grid: Grid::new(size),
            precision: Precision::Inexact {
                missing: None,
                reason: "Holder memory unavailable".into(),
            },
            process: Process::HolderLost { last_pid: pid },
            controller: None,
            control_epoch: 0,
            position: Position::INITIAL,
            rev: 1,
            resume: None,
            resume_decision: lyrel_wire::agent::ResumeDecision::None,
            cold_stored_resume: None,
            last_output_at: Instant::now() - Duration::from_secs(60),
            state_dir: dir.to_path_buf(),
            host_id,
            agent,
            retained_output: None,
            holder_memory_lost: true,
            recovery_issue: None,
            hibernated: false,
            journal: crate::push::Journal::new(),
            tsp: lyrel_tsp::TspEngine::with_limits(framing, limits, tsp_budget),
            surface_journal: VecDeque::new(),
            surface_seq: 0,
            program_status: crate::program_status::ProgramStatusStore::default(),
            memory_patches: crate::patch::PatchHistory::default(),
            lens_registry,
            command_phase: CommandPhase::Idle,
            lens_seq: 0,
            splitter: crate::splitter::StreamSplitter::default(),
            tsp_enabled,
            archive: Some((0, Vec::new())),
            logical,
            cut: lyrel_vt::SafeCut::default(),
            safe_checkpoint: None,
            safe_memory_cut: None,
            memory_handover_budget,
            disk,
            cold_writer: None,
            cold_pending: None,
            next_cold_attempt: Instant::now(),
            preparing_history: false,
            recovery_history: None,
            recovery_history_started: false,
            dirty: false,
            recovering_to: None,
            wire: None,
            pending: Vec::new(),
            replay_end: None,
            rendered: Position::INITIAL,
            sealed: 0,
            closed: false,
        }
    }

    pub(crate) fn adopt(&mut self, request: Request) -> Result<()> {
        let Response::Claimed {
            writer,
            resume_token,
            rex_token,
        } = self.rpc(request)?
        else {
            bail!("invalid Holder ownership response")
        };
        self.writer = writer;
        self.holder_memory_lost = false;
        self.precision = Precision::Exact;
        self.resume = Some(Resume::new(
            resume_token,
            rex_token,
            self.state_dir.clone(),
            self.entry.terminal,
            self.host_id.clone(),
            true,
        ));
        Ok(())
    }

    pub(crate) fn rpc(&mut self, request: Request) -> Result<Response> {
        if self.wire.is_none() {
            self.wire = Some(self.entry.connect_holder()?);
        }
        let wire = self.wire.as_mut().unwrap();
        let result = wire.send(&request).and_then(|()| wire.recv::<Response>());
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.wire = None;
                return Err(error.into());
            }
        };
        match response {
            Response::Error { code, message } => bail!("{code}: {message}"),
            response => Ok(response),
        }
    }

    pub(crate) fn checkpoint(&self) -> Option<Checkpoint> {
        let (_, events) = self.archive.as_ref()?;
        Some(Checkpoint {
            version: CHECKPOINT_VERSION,
            terminal: self.entry.terminal,
            through: self.position,
            events: events.clone(),
        })
    }

    pub(crate) fn logical_enabled(&self) -> bool {
        self.logical
    }

    pub(crate) fn tsp_integrity_issue(&self) -> Option<RecoveryReason> {
        match self.tsp.verify_integrity() {
            Ok(()) => None,
            Err(lyrel_tsp::TspIntegrityError::MissingSurface) => {
                Some(RecoveryReason::MissingSurface)
            }
            Err(lyrel_tsp::TspIntegrityError::MissingBlob) => Some(RecoveryReason::MissingBlob),
        }
    }

    /// Returns true when this terminal should transfer state via the chunked
    /// in-memory Holder protocol (bypassing the 3 MiB Base64 `LogicalCheckpoint`
    /// limit with zero disk writes).
    pub(crate) fn needs_memory_handover(&self) -> bool {
        self.entry.holder_endpoint.is_some()
            && (!self.tsp.is_empty()
                || !self.program_status.is_empty()
                || self.grid.has_osc_state()
                || !self.splitter.is_ground()
                || self.tsp.has_open_chunk()
                || self.agent.has_inbox_for_terminal(self.entry.terminal)
                || !self.memory_patches.is_empty())
    }

    pub(crate) fn memory_handover_payload(
        &self,
    ) -> std::result::Result<(Position, Vec<u8>, Grid), RecoveryReason> {
        if let Some(reason) = self.tsp_integrity_issue() {
            return Err(reason);
        }
        let parser_safe = self.splitter.is_ground()
            && !self.tsp.has_open_chunk()
            && self.cut.ground()
            && self.grid.at_cut();
        let (
            through,
            grid_checkpoint,
            tsp,
            program_status,
            progress,
            last_notification,
            prompt_anchors,
        ) = if parser_safe {
            let Some(grid_checkpoint) = self.grid.checkpoint() else {
                return Err(RecoveryReason::CheckpointQuota);
            };
            (
                self.position,
                grid_checkpoint,
                self.tsp.export_state(),
                self.program_status.clone(),
                self.grid.progress(),
                self.grid.last_notification(),
                self.grid.prompt_anchors(),
            )
        } else if let Some(cut) = &self.safe_memory_cut {
            (
                cut.through,
                cut.grid_checkpoint.clone(),
                cut.tsp.clone(),
                cut.program_status.clone(),
                cut.progress,
                cut.last_notification.clone(),
                cut.prompt_anchors.clone(),
            )
        } else {
            return Err(RecoveryReason::CheckpointQuota);
        };
        let Some(mut grid) = Grid::from_checkpoint(&grid_checkpoint) else {
            return Err(RecoveryReason::CheckpointQuota);
        };
        grid.restore_osc_state(progress, last_notification.clone(), prompt_anchors.clone());
        let payload = MemoryHandoverPayload {
            version: MEMORY_STATE_VERSION,
            grid_checkpoint,
            tsp,
            program_status,
            inbox_payload: self.agent.export_inbox_for_terminal(self.entry.terminal),
            patch_approvals_payload: self.memory_patches.export_bytes(),
            progress,
            last_notification,
            prompt_anchors,
        };
        let Ok(bytes) = serde_json::to_vec(&payload) else {
            return Err(RecoveryReason::CheckpointQuota);
        };
        if bytes.len() > self.memory_handover_budget {
            return Err(RecoveryReason::CheckpointQuota);
        }
        Ok((through, bytes, grid))
    }

    fn freeze_memory_cut_at(&mut self, next_needed: u64) {
        if self.safe_memory_cut.is_some() {
            return;
        }
        if let Some(grid_checkpoint) = self.grid.checkpoint() {
            self.safe_memory_cut = Some(SafeMemoryCut {
                through: Position {
                    next_needed,
                    last_resize: self.position.last_resize,
                },
                grid_checkpoint,
                tsp: self.tsp.export_state(),
                program_status: self.program_status.clone(),
                progress: self.grid.progress(),
                last_notification: self.grid.last_notification(),
                prompt_anchors: self.grid.prompt_anchors(),
            });
        }
    }

    pub(crate) fn logical_checkpoint(&self) -> Option<(LogicalCheckpoint, Grid)> {
        let parser_safe = self.splitter.is_ground() && !self.tsp.has_open_chunk();
        let checkpoint = (parser_safe && self.cut.ground())
            .then(|| self.checkpoint_at(self.position))
            .flatten()
            .or_else(|| self.safe_checkpoint.clone())?;
        let grid = Grid::from_checkpoint(&checkpoint.state)?;
        Some((checkpoint, grid))
    }

    fn checkpoint_at(&self, through: Position) -> Option<LogicalCheckpoint> {
        let checkpoint = LogicalCheckpoint {
            version: LOGICAL_CHECKPOINT_VERSION,
            terminal: self.entry.terminal,
            through,
            state: self.grid.checkpoint()?.into_boxed_str(),
        };
        checkpoint
            .valid_for(self.entry.terminal)
            .then_some(checkpoint)
    }

    fn feed_vt_chunk(&mut self, start: u64, bytes: &[u8], reply: bool) {
        let surface_issue = self.tsp_integrity_issue();
        if self.logical
            && let Some(safe) = self.cut.advance(bytes)
        {
            if safe == bytes.len() {
                if self.splitter.is_ground() && !self.tsp.has_open_chunk() {
                    self.safe_checkpoint = None;
                }
            } else if safe != 0 || self.safe_checkpoint.is_none() {
                self.pending
                    .extend(self.grid.feed(start, &bytes[..safe], reply, surface_issue));
                if self.splitter.is_ground() && !self.tsp.has_open_chunk() {
                    self.safe_checkpoint = self.checkpoint_at(Position {
                        next_needed: start + safe as u64,
                        last_resize: self.position.last_resize,
                    });
                }
                self.pending.extend(self.grid.feed(
                    start + safe as u64,
                    &bytes[safe..],
                    reply,
                    surface_issue,
                ));
                return;
            }
        }
        self.pending
            .extend(self.grid.feed(start, bytes, reply, surface_issue));
    }

    fn feed_output(&mut self, start: u64, bytes: &[u8], reply: bool) {
        let segments = self.splitter.feed(start, bytes);
        for segment in segments {
            match segment {
                crate::splitter::Segment::VtBytes {
                    start: seg_start,
                    bytes: seg_bytes,
                } => {
                    // Raw command bytes ALWAYS flow into `lyrel-vt`'s authoritative grid.
                    self.feed_vt_chunk(seg_start, &seg_bytes, reply);
                    let in_alt = self.grid.modes().contains(TerminalModes::ALT_SCREEN)
                        || contains_alt_screen_enter(&seg_bytes);
                    match &mut self.command_phase {
                        CommandPhase::PromptInput { buf, .. } => {
                            let room = 4096usize.saturating_sub(buf.len());
                            if room > 0 {
                                buf.extend_from_slice(&seg_bytes[..seg_bytes.len().min(room)]);
                            }
                        }
                        CommandPhase::Executing {
                            output,
                            aborted_interactive,
                            ..
                        } => {
                            if in_alt {
                                *aborted_interactive = true;
                                output.clear();
                            } else if !*aborted_interactive {
                                let room = crate::lens::MAX_LENS_CAPTURE_BYTES
                                    .saturating_sub(output.len());
                                if room > 0 {
                                    output
                                        .extend_from_slice(&seg_bytes[..seg_bytes.len().min(room)]);
                                }
                            }
                        }
                        CommandPhase::Idle => {}
                    }
                }
                crate::splitter::Segment::Osc133 { event, .. } => match event {
                    crate::splitter::Osc133Event::PromptStart => {
                        self.command_phase = CommandPhase::Idle;
                        if !self.grid.modes().contains(TerminalModes::ALT_SCREEN) {
                            let anchor = self.grid.cursor_row_anchor();
                            self.grid.record_prompt_anchor(anchor);
                        }
                        for update in self.tsp.on_prompt_start() {
                            self.surface_seq += 1;
                            self.surface_journal.push_back((self.surface_seq, update));
                            while self.surface_journal.len() > crate::local::SURFACE_JOURNAL_CAP {
                                self.surface_journal.pop_front();
                            }
                        }
                    }
                    crate::splitter::Osc133Event::CommandStart { cmdline } => {
                        self.command_phase = CommandPhase::PromptInput {
                            buf: Vec::new(),
                            explicit_cmdline: cmdline,
                        };
                    }
                    crate::splitter::Osc133Event::CommandExecuted { cmdline } => {
                        let prev = std::mem::take(&mut self.command_phase);
                        let resolved = cmdline.or_else(|| match prev {
                            CommandPhase::PromptInput {
                                buf,
                                explicit_cmdline,
                            } => explicit_cmdline.or_else(|| {
                                let text = String::from_utf8_lossy(&buf);
                                let clean = crate::lens::strip_ansi(&text);
                                let trimmed = clean.trim();
                                (!trimmed.is_empty()).then(|| trimmed.to_owned())
                            }),
                            _ => None,
                        });
                        let start_anchor = self.grid.cursor_row_anchor();
                        let in_alt = self.grid.modes().contains(TerminalModes::ALT_SCREEN);
                        self.command_phase = CommandPhase::Executing {
                            cmdline: resolved.unwrap_or_default(),
                            start_anchor,
                            output: Vec::new(),
                            aborted_interactive: in_alt,
                        };
                        for ev in self.agent.observe_osc133_running(self.entry.terminal) {
                            self.journal.push(lyrel_wire::push::Change::Lifecycle(ev));
                        }
                    }
                    crate::splitter::Osc133Event::CommandFinished { exit_code } => {
                        let prev = std::mem::take(&mut self.command_phase);
                        if let CommandPhase::Executing {
                            cmdline,
                            start_anchor,
                            output,
                            aborted_interactive,
                        } = prev
                        {
                            let end_anchor = self.grid.cursor_row_anchor().max(start_anchor);
                            self.journal.push(lyrel_wire::push::Change::CommandBoundary(
                                lyrel_wire::push::CommandBoundary {
                                    start_anchor,
                                    end_anchor,
                                    cmdline: cmdline.clone(),
                                    exit_code,
                                },
                            ));
                            for ev in self
                                .agent
                                .observe_osc133_finished(self.entry.terminal, exit_code)
                            {
                                self.journal.push(lyrel_wire::push::Change::Lifecycle(ev));
                            }
                            let in_alt = self.grid.modes().contains(TerminalModes::ALT_SCREEN);
                            if !aborted_interactive && !in_alt && !cmdline.is_empty() {
                                let text = String::from_utf8_lossy(&output);
                                let ctx = crate::lens::CommandContext {
                                    cmdline: &cmdline,
                                    output: &text,
                                    exit_code,
                                    start_anchor,
                                    end_anchor,
                                };
                                self.lens_seq += 1;
                                let surface_id = format!("lens:{}", self.lens_seq);
                                let surface = self
                                    .lens_registry
                                    .read()
                                    .unwrap()
                                    .build_flow_surface(surface_id, &ctx);
                                if let Some(surface) = surface {
                                    let updates = self.tsp.install_lens_surface(surface);
                                    for update in updates {
                                        self.surface_seq += 1;
                                        self.surface_journal.push_back((self.surface_seq, update));
                                        while self.surface_journal.len()
                                            > crate::local::SURFACE_JOURNAL_CAP
                                        {
                                            self.surface_journal.pop_front();
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                crate::splitter::Segment::Osc7501 { end, body, .. } => {
                    match self.program_status.handle_osc7501(&body) {
                        crate::program_status::Osc7501Outcome::Ignored => {}
                        crate::program_status::Osc7501Outcome::QueryReply(bytes) => {
                            if reply {
                                self.pending.push((end, bytes));
                            }
                        }
                        crate::program_status::Osc7501Outcome::Updated(snapshot) => {
                            let lc_events =
                                self.agent.observe_osc7501(self.entry.terminal, &snapshot);
                            self.journal
                                .push(lyrel_wire::push::Change::ProgramStatus(snapshot));
                            for ev in lc_events {
                                self.journal.push(lyrel_wire::push::Change::Lifecycle(ev));
                            }
                        }
                    }
                }
                crate::splitter::Segment::OscProgress { progress, .. } => {
                    self.grid.set_progress(progress);
                }
                crate::splitter::Segment::OscNotification { title, body, .. } => {
                    self.grid.record_notification(title, body);
                }
                crate::splitter::Segment::TspApc {
                    start: apc_start,
                    end,
                    content,
                } => {
                    // Refresh `tsp_enabled` on handshake queries so toggling TSP in Settings
                    // takes effect immediately for newly launched programs in existing panes.
                    if content.starts_with(b"q;") {
                        self.tsp_enabled = resolve_tsp_enabled();
                    }
                    if !self.tsp_enabled {
                        continue;
                    }
                    let was_open_chunk = self.tsp.has_open_chunk();
                    let anchor = self.grid.cursor_anchor();
                    let cols = u32::from(self.grid.size.cols);
                    let outcome = self.tsp.handle_apc(&content, anchor, cols, Instant::now());
                    if !was_open_chunk && self.tsp.has_open_chunk() {
                        // Freeze state at the exact parser-safe cut immediately before
                        // the first chunk APC; `export_state()` excludes open chunks.
                        self.freeze_memory_cut_at(apc_start);
                    }
                    if reply {
                        if let Some(sync_reply) = outcome.sync_reply {
                            self.pending.push((end, sync_reply));
                        }
                        for ev in outcome.events {
                            self.pending.push((end, ev));
                        }
                    }
                    for update in outcome.updates {
                        self.surface_seq += 1;
                        self.surface_journal.push_back((self.surface_seq, update));
                        while self.surface_journal.len() > crate::local::SURFACE_JOURNAL_CAP {
                            self.surface_journal.pop_front();
                        }
                    }
                }
            }
        }
        if !self.splitter.is_ground() {
            if let Some(pending_start) = self.splitter.pending_start() {
                self.freeze_memory_cut_at(pending_start);
            }
        } else if !self.tsp.has_open_chunk() && self.cut.ground() && self.grid.at_cut() {
            self.safe_memory_cut = None;
        }
    }

    pub(crate) fn write_pty_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        for chunk in bytes.chunks(16 * 1024) {
            self.rpc(Request::Input {
                writer: self.writer,
                bytes: chunk.to_vec(),
            })?;
        }
        Ok(())
    }

    pub(crate) fn evidence(&mut self) -> Result<Evidence> {
        let Response::Read { evidence, .. } = self.rpc(Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        })?
        else {
            bail!("unexpected Holder evidence response")
        };
        if evidence.terminal != self.entry.terminal {
            bail!("Holder terminal generation changed");
        }
        Ok(evidence)
    }

    pub(crate) fn recover(
        &mut self,
        visual: bool,
        exception: Option<&RecoveryIssue>,
        history: Option<HistoryPreparation>,
    ) -> Result<()> {
        let evidence = self.evidence()?;
        let memory_payload = if self.entry.holder_endpoint.is_some() {
            let Response::MemoryInfo(meta) = self.rpc(Request::ReadMemoryInfo {
                writer: self.writer,
            })?
            else {
                bail!("unexpected Holder memory info response");
            };
            if let Some(meta) = meta
                && meta.version == MEMORY_STATE_VERSION
                && meta.terminal == self.entry.terminal
                && evidence.head.covers(meta.through)
            {
                let mut raw = Vec::with_capacity(meta.total_bytes);
                let mut offset = 0usize;
                while offset < meta.total_bytes {
                    let Response::MemoryChunk {
                        offset: chunk_offset,
                        data,
                    } = self.rpc(Request::ReadMemoryChunk {
                        writer: self.writer,
                        offset,
                        max_bytes: MEMORY_HANDOVER_CHUNK_BYTES,
                    })?
                    else {
                        bail!("unexpected Holder memory chunk response");
                    };
                    if chunk_offset != offset {
                        bail!("Holder memory chunk offset mismatch");
                    }
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(&data)
                        .context("decoding Holder memory chunk")?;
                    if decoded.is_empty() {
                        bail!("Holder returned empty memory chunk before EOF");
                    }
                    raw.extend_from_slice(&decoded);
                    offset = raw.len();
                }
                let digest = lyrel_tsp::blob_sha256_hex(&raw);
                if digest != meta.sha256 {
                    bail!("Holder memory handover checksum mismatch");
                }
                let payload: MemoryHandoverPayload =
                    serde_json::from_slice(&raw).context("decoding Holder memory payload")?;
                Some((meta.through, payload))
            } else {
                None
            }
        } else {
            None
        };
        let recovery = if self.entry.holder_endpoint.is_some() {
            let Response::Recovery(recovery) = self.rpc(Request::ReadRecovery {
                writer: self.writer,
            })?
            else {
                bail!("unexpected Holder recovery material response");
            };
            recovery
        } else {
            RecoveryMaterial::default()
        };
        let RecoveryMaterial {
            checkpoint: logical,
            cold,
        } = recovery;
        let Response::Checkpoint(memory) = self.rpc(Request::ReadCheckpoint {
            writer: self.writer,
        })?
        else {
            bail!("unexpected Holder checkpoint response")
        };
        let disk = self.disk.as_ref().and_then(|(file, _)| {
            // A missing or unreadable checkpoint is missing evidence, not a lost Holder.
            crate::store::read::<DiskCheckpoint<Vec<Event>>>(
                file.parent()?,
                file.file_name()?.to_str()?,
            )
            .ok()
            .flatten()?
            .into_replay(evidence.initial_size)
        });
        let prefix = [memory, disk]
            .into_iter()
            .flatten()
            .filter(|value| {
                value.valid_for(self.entry.terminal) && evidence.head.covers(value.through)
            })
            .max_by_key(|value| (value.through.next_needed, value.through.last_resize));
        let logical = logical.filter(|checkpoint| {
            checkpoint.valid_for(self.entry.terminal)
                && evidence.head.covers(checkpoint.through)
                && (cold.is_some()
                    || prefix
                        .as_ref()
                        .is_none_or(|value| checkpoint.through.covers(value.through)))
        });
        if let Some((through, payload)) = memory_payload
            && let Some(mut grid) = Grid::from_checkpoint(&payload.grid_checkpoint)
        {
            grid.restore_osc_state(
                payload.progress,
                payload.last_notification,
                payload.prompt_anchors,
            );
            self.position = through;
            self.grid = grid;
            self.program_status = payload.program_status;
            if let Some(inbox_bytes) = &payload.inbox_payload {
                self.agent.restore_inbox_payload(inbox_bytes);
            }
            if let Some(patch_bytes) = &payload.patch_approvals_payload
                && let Some(restored) = crate::patch::PatchHistory::import_bytes(patch_bytes)
            {
                self.memory_patches = restored;
            }
            if let Err(err) = self.tsp.restore_state(payload.tsp) {
                let reason = match err {
                    lyrel_tsp::TspIntegrityError::MissingSurface => RecoveryReason::MissingSurface,
                    lyrel_tsp::TspIntegrityError::MissingBlob => RecoveryReason::MissingBlob,
                };
                self.note_issue(reason, None);
            }
            self.archive = None;
            self.logical = true;
        } else if let Some((checkpoint, grid)) = logical.and_then(|checkpoint| {
            Some((
                checkpoint.through,
                Grid::from_checkpoint(&checkpoint.state)?,
            ))
        }) {
            self.position = checkpoint;
            self.grid = grid;
            self.archive = None;
            self.logical = true;
        } else if let Some(checkpoint) = prefix {
            for event in checkpoint.events {
                self.apply_event(event, false);
            }
        }
        if let Some(index) = cold {
            let history = self.disk.as_ref().and_then(|(file, _)| {
                crate::cold::ColdHistory::new(file.parent()?.to_owned(), self.entry.terminal, index)
            });
            self.grid.cold = history;
        }
        if let Some(issue) = exception {
            self.note_issue(issue.reason, issue.missing.clone());
        }
        self.rendered = evidence.rendered.unwrap_or(Position::INITIAL);
        if exception.is_some() {
            self.replay_end = Some(evidence.head.next_needed);
        } else if visual {
            self.replay_end = Some(evidence.rendered.unwrap_or(evidence.head).next_needed);
        }
        self.recovery_history = history;
        self.advance_recovery_history();
        self.recovering_to = Some(evidence.head);
        let result = self.catch_up();
        self.recovering_to = None;
        self.replay_end = None;
        result?;
        if let Some(reason) = self.tsp_integrity_issue() {
            self.note_issue(reason, None);
        }
        if self.recovery_history.take().is_some() {
            bail!("terminal handover could not restore its promised history");
        }
        self.recovery_history_started = false;
        if matches!(self.precision, Precision::Exact) {
            self.flush_replies()?;
        } else {
            self.pending.clear();
        }
        self.report_rendered()?;
        Ok(())
    }

    pub(crate) fn note_issue(
        &mut self,
        reason: RecoveryReason,
        missing: Option<std::ops::Range<u64>>,
    ) {
        if self.recovery_issue.is_none() {
            self.precision = Precision::Inexact {
                missing: missing.clone(),
                reason: reason.message().into(),
            };
            self.recovery_issue = Some(RecoveryIssue {
                terminal: self.entry.terminal,
                reason,
                missing,
                retained: self.retained_output,
                can_continue: matches!(self.process, Process::Running { .. }),
            });
            self.rev += 1;
        }
    }

    fn advance_recovery_history(&mut self) {
        let Some(history) = self.recovery_history else {
            return;
        };
        if history.from == self.position {
            self.grid.pin_history(history.allowance);
            self.recovery_history_started = true;
        }
        if self.recovery_history_started
            && history.through == self.position
            && self.grid.history_pin_valid()
        {
            self.grid.finish_history_pin();
            self.recovery_history = None;
        }
    }

    fn apply_event(&mut self, event: Event, live: bool) {
        match &event {
            Event::Output { start, bytes } => {
                if live && !bytes.is_empty() {
                    self.last_output_at = Instant::now();
                }
                let skip = if live {
                    self.replay_end.map_or(0, |end| {
                        end.saturating_sub(*start).min(bytes.len() as u64) as usize
                    })
                } else {
                    bytes.len()
                };
                if skip > 0 {
                    self.feed_output(*start, &bytes[..skip], false);
                }
                if skip < bytes.len() {
                    if let Some(resume) = &mut self.resume
                        && self.recovering_to.is_none()
                        && let Process::Running { pid }
                        | Process::Exited { pid, .. }
                        | Process::HolderLost { last_pid: pid } = self.process
                    {
                        resume.feed(&bytes[skip..], pid);
                    }
                    self.feed_output(*start + skip as u64, &bytes[skip..], true);
                }
                if let Some(reason) = self.grid.missing {
                    self.note_issue(reason, None);
                }
                self.position.next_needed += bytes.len() as u64;
                if self
                    .replay_end
                    .is_some_and(|end| self.position.next_needed >= end)
                {
                    self.replay_end = None;
                }
            }
            Event::Resize { serial, size, .. } => {
                self.grid.resize(*size);
                self.position.last_resize = *serial;
                if self.tsp_enabled {
                    for ev in self.tsp.encode_resize_events(u32::from(size.cols)) {
                        self.pending.push((self.position.next_needed, ev));
                    }
                }
            }
        }
        self.advance_recovery_history();
        if let Some((cost, events)) = &mut self.archive {
            *cost += event.checkpoint_cost();
            if *cost <= CHECKPOINT_BYTES {
                events.push(event);
                self.dirty = true;
            } else {
                self.archive = None;
            }
        }
    }

    fn persist_checkpoint(&mut self) {
        let Some((path, last)) = self.disk.as_ref() else {
            return;
        };
        if self.logical && self.entry.holder_endpoint.is_some() {
            return;
        }
        if !self.dirty || last.elapsed() < Duration::from_millis(250) {
            return;
        }
        if let Some((_, events)) = &self.archive
            && let (Some(dir), Some(file)) = (
                path.parent(),
                path.file_name().and_then(|name| name.to_str()),
            )
            && crate::store::write(
                dir,
                file,
                &DiskCheckpoint {
                    version: 2,
                    terminal: self.entry.terminal,
                    through: self.position,
                    events,
                    initial_size: Some(self.entry.initial_size),
                },
            )
            .is_ok()
        {
            self.dirty = false;
        }
        self.disk.as_mut().unwrap().1 = Instant::now();
    }

    fn catch_up(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        // Read once to obtain process status and retained history even if
        // the checkpoint is already at head.
        self.sync()?;
        while self
            .recovering_to
            .is_some_and(|head| !self.position.covers(head))
        {
            if Instant::now() >= deadline {
                bail!("terminal catch-up exceeded its deadline")
            }
            self.sync()?;
        }
        Ok(())
    }

    pub(crate) fn sync(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        if self.cold_pending.is_some() {
            self.commit_cold()?;
            if self.cold_pending.is_some() {
                return Ok(());
            }
        }
        #[cfg(feature = "cold-test-hooks")]
        if self.recovering_to.is_none()
            && !self.pending.is_empty()
            && std::env::var_os("LYREL_RUNTIME_DEFER_QUERY_REPLY").is_some()
        {
            return Ok(());
        }
        if self.recovering_to.is_none() {
            self.flush_replies()?;
        }
        // Bound each pass so an endless producer cannot monopolize the Runtime.
        for _ in 0..8 {
            let Response::Read { evidence, events } = self.rpc(Request::Read {
                from: self.position,
            })?
            else {
                bail!("unexpected Holder evidence response")
            };
            if self.entry.terminal != evidence.terminal {
                bail!("Holder terminal generation changed")
            }
            if evidence.first_kept.next_needed > evidence.head.next_needed
                || evidence.first_kept.last_resize > evidence.head.last_resize
                || self.position.next_needed > evidence.head.next_needed
                || self.position.last_resize > evidence.head.last_resize
            {
                self.degrade("Holder replay evidence is out of order");
                return Ok(());
            }
            let before = self.position;
            self.mark_evidence(&evidence);
            let retained = Some(HistoryRange {
                first: evidence.first_kept.next_needed,
                end: evidence.head.next_needed,
            });
            if self.retained_output != retained {
                self.retained_output = retained;
                self.rev += 1;
            }
            let head = self.recovering_to.unwrap_or(evidence.head);
            for event in events {
                if self.position == head {
                    break;
                }
                let mut next = self.position;
                if !event.advance(&mut next) || !head.covers(next) {
                    let reason = match &event {
                        Event::Output { .. } => RecoveryReason::MissingOutput,
                        Event::Resize { .. } => RecoveryReason::MissingResize,
                    };
                    let missing = match &event {
                        Event::Output { start, .. } if *start > self.position.next_needed => {
                            Some(self.position.next_needed..*start)
                        }
                        _ => None,
                    };
                    self.note_issue(reason, missing);
                    self.archive = None;
                    self.reset_grid(evidence.current_size);
                    self.pending.clear();
                    self.position = evidence.head;
                    break;
                }
                self.apply_event(event, true);
            }
            if self.position != before {
                self.rev += 1;
            }
            #[cfg(feature = "cold-test-hooks")]
            if self.recovering_to.is_none()
                && !self.pending.is_empty()
                && let Some(marker) = std::env::var_os("LYREL_RUNTIME_DEFER_QUERY_REPLY")
            {
                std::fs::write(marker, [])?;
                return Ok(());
            }
            if self.recovering_to.is_none() {
                self.flush_replies()?;
            }
            if evidence.first_kept.next_needed > self.sealed {
                self.rpc(Request::Seal {
                    writer: self.writer,
                    through: self.position.next_needed,
                })?;
                self.sealed = evidence.first_kept.next_needed;
            }
            if self.position.covers(head) || self.position == before {
                if self.position != head && self.position == before {
                    let missing = (self.position.next_needed < head.next_needed)
                        .then_some(self.position.next_needed..head.next_needed);
                    self.note_issue(
                        if missing.is_some() {
                            RecoveryReason::MissingOutput
                        } else {
                            RecoveryReason::MissingResize
                        },
                        missing,
                    );
                    self.archive = None;
                    self.position = head;
                }
                break;
            }
        }
        if self.recovering_to.is_none() {
            self.report_rendered()?;
            self.swap_idle_history();
        }
        self.persist_checkpoint();
        Ok(())
    }

    fn report_rendered(&mut self) -> Result<()> {
        if self.position != self.rendered && self.position.covers(self.rendered) {
            self.rpc(Request::MarkRendered {
                writer: self.writer,
                through: self.position,
            })?;
            self.rendered = self.position;
        }
        Ok(())
    }

    fn degrade(&mut self, reason: &str) {
        let next = Precision::Inexact {
            missing: None,
            reason: reason.into(),
        };
        if self.precision != next {
            self.precision = next;
            self.rev += 1;
        }
    }

    pub(crate) fn geometry_rev(&self) -> u64 {
        self.position.last_resize.saturating_add(self.control_epoch)
    }

    pub(crate) fn take_control(&mut self, id: Uuid) {
        if self.controller != Some(id) {
            self.set_controller(Some(id));
        } else {
            self.control_epoch = self.control_epoch.saturating_add(1);
            self.rev += 1;
        }
    }

    pub(crate) fn set_controller(&mut self, controller: Option<Uuid>) {
        if self.controller != controller {
            self.controller = controller;
            self.control_epoch = self.control_epoch.saturating_add(1);
            self.rev += 1;
            self.journal
                .push(lyrel_wire::push::Change::Controller(controller));
            for ev in self.tsp.set_controller(controller) {
                let _ = self.write_pty_bytes(&ev);
            }
        }
    }

    fn set_process(&mut self, process: Process) {
        if self.process != process {
            self.process = process;
            self.rev += 1;
            self.journal
                .push(lyrel_wire::push::Change::Process(self.process.clone()));
            if let Some(ev) =
                self.agent
                    .observe_process(self.entry.terminal, &self.process, self.hibernated)
            {
                self.journal.push(lyrel_wire::push::Change::Lifecycle(ev));
            }
        }
    }

    fn mark_evidence(&mut self, e: &Evidence) {
        self.set_process(e.process.clone());
        if self.position.next_needed < e.first_kept.next_needed
            || self.position.last_resize < e.first_kept.last_resize
        {
            let missing = (self.position.next_needed < e.first_kept.next_needed)
                .then_some(self.position.next_needed..e.first_kept.next_needed);
            self.note_issue(
                if missing.is_some() {
                    RecoveryReason::MissingOutput
                } else {
                    RecoveryReason::MissingResize
                },
                missing,
            );
            self.archive = None;
            if self
                .recovering_to
                .is_some_and(|head| !head.covers(e.first_kept))
            {
                self.recovering_to = Some(e.head);
            }
            self.pending.clear();
            self.reset_grid(e.first_size.unwrap_or(e.current_size));
            self.position = e.first_kept;
            self.replay_end = Some(e.head.next_needed);
            self.rev += 1;
        }
    }

    fn reset_grid(&mut self, size: Size) {
        let cold = self.grid.cold.take();
        self.grid = Grid::new(size);
        self.grid.cold = cold;
        self.cut = lyrel_vt::SafeCut::default();
        self.safe_checkpoint = None;
    }

    fn flush_replies(&mut self) -> Result<()> {
        let pending = std::mem::take(&mut self.pending);
        let mut remaining = pending.into_iter();
        while let Some((end, bytes)) = remaining.next() {
            if let Err(error) = self.rpc(Request::Reply {
                writer: self.writer,
                generation: self.entry.terminal.generation,
                end,
                bytes: bytes.clone(),
            }) {
                self.pending.push((end, bytes));
                self.pending.extend(remaining);
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn lost(&mut self) {
        self.holder_memory_lost = true;
        self.retained_output = None;
        self.note_issue(RecoveryReason::HolderUnavailable, None);
        if matches!(self.process, Process::Exited { .. }) {
            return;
        }
        if !matches!(self.process, Process::HolderLost { .. }) {
            self.set_process(Process::HolderLost {
                last_pid: self.entry.pid,
            });
        }
    }

    pub(crate) fn mark_hibernated(&mut self) {
        self.closed = true;
        self.hibernated = true;
        self.holder_memory_lost = false;
        self.retained_output = None;
        self.set_controller(None);
        self.set_process(Process::Exited {
            pid: self.entry.pid,
            code: 0,
        });
        let ev = self.agent.observe_hibernated(self.entry.terminal);
        self.journal.push(lyrel_wire::push::Change::Lifecycle(ev));
        self.rev += 1;
    }

    pub(crate) fn finish_hibernation(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(3);
        // The Holder can exit between authentication, Close, and its reply.
        // A lost Close acknowledgement leaves this idempotent step pending.
        let mut close_pending = true;
        loop {
            let result = (|| {
                if close_pending {
                    self.adopt(Request::Owner {
                        owner: self.writer.owner,
                    })?;
                    self.close()?;
                    close_pending = false;
                }
                self.evidence()
            })();
            match result {
                Ok(evidence) if matches!(evidence.process, Process::Exited { .. }) => break,
                Ok(_) => {}
                Err(error) if holder_refused(&error) => break,
                Err(error) if connection_closed(&error) => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                bail!("original foreground did not stop during hibernation");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.mark_hibernated();
        Ok(())
    }

    pub(crate) fn close(&mut self) -> Result<()> {
        self.rpc(Request::Close {
            writer: self.writer,
        })?;
        self.closed = true;
        Ok(())
    }
}

fn contains_alt_screen_enter(bytes: &[u8]) -> bool {
    bytes
        .windows(8)
        .any(|w| w == b"\x1b[?1049h" || w == b"\x1b[?1047h")
        || bytes.windows(6).any(|w| w == b"\x1b[?47h")
}

fn holder_refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused)
}

fn connection_closed(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind;
    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            ErrorKind::UnexpectedEof
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
        )
    })
}

#[cfg(unix)]
fn detach(command: &mut Command) -> Result<()> {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and touches only the forked child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() >= 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    Ok(())
}

#[cfg(windows)]
fn detach(command: &mut Command) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetCurrentProcess,
    };
    let mut in_job = 0;
    // SAFETY: a current-process pseudo handle and writable local BOOL.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    if in_job != 0 {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: null selects the calling process's immediate job. The
        // output buffer matches the selected information class and size.
        if unsafe {
            QueryInformationJobObject(
                std::ptr::null_mut(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error())
                .context("reading the Windows host job policy");
        }
        // Explicit breakaway is rejected by a restrictive job. Ordinary child
        // creation inherits that job and remains independent of this Runtime
        // until the host itself closes the job. Silent breakaway needs no flag.
        if limits.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_BREAKAWAY_OK != 0 {
            flags |= CREATE_BREAKAWAY_FROM_JOB;
        }
    }
    command.creation_flags(flags);
    Ok(())
}
