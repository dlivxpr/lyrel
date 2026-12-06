use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use lyrel_transport::{Endpoint, HolderEndpoints, PRIVATE, Wire};
use lyrel_wire::holder::{
    Bootstrap, CHECKPOINT_BYTES, CHECKPOINT_VERSION, Checkpoint, Event, Evidence,
    HistoryPreparation, LOGICAL_CHECKPOINT_VERSION, LogicalCheckpoint, Position, RecoveryMaterial,
    Request, Response, Writer,
};
use lyrel_wire::terminal::{
    HOLDER_VERSION, HistoryRange, Launch, Precision, Process, RecoveryIssue, RecoveryReason, Size,
    Terminal,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod cold_swap;
use crate::cold::{ColdSwap, ColdWriter};
use crate::{grid::Grid, resume::Resume};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) terminal: Terminal,
    pub(crate) endpoint: Endpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) holder_v2: Option<Endpoint>,
    pub(crate) initial_size: Size,
    pub(crate) pid: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) disk_history: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hibernated_from: Option<Terminal>,
}

impl Entry {
    pub(crate) fn connect_holder(&self) -> std::io::Result<Wire> {
        match &self.holder_v2 {
            Some(endpoint) => endpoint.connect(lyrel_wire::holder::VERSION_V2, PRIVATE),
            None => self.endpoint.connect(HOLDER_VERSION, PRIVATE),
        }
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

pub(crate) struct Local {
    pub(crate) entry: Entry,
    pub(crate) writer: Writer,
    pub(crate) grid: Grid,
    pub(crate) precision: Precision,
    pub(crate) process: Process,
    pub(crate) controller: Option<Uuid>,
    pub(crate) position: Position,
    pub(crate) rev: u64,
    pub(crate) resume: Option<Resume>,
    pub(crate) retained_output: Option<HistoryRange>,
    pub(crate) holder_memory_lost: bool,
    pub(crate) recovery_issue: Option<RecoveryIssue>,
    pub(crate) hibernated: bool,
    pub(crate) journal: crate::push::Journal,
    pub(crate) tsp: lyrel_tsp::TspEngine,
    pub(crate) surface_journal: VecDeque<(u64, lyrel_tsp::SurfaceUpdate)>,
    pub(crate) surface_seq: u64,
    splitter: crate::splitter::StreamSplitter,
    tsp_enabled: bool,
    archive: Option<(usize, Vec<Event>)>,
    logical: bool,
    cut: lyrel_vt::SafeCut,
    safe_checkpoint: Option<LogicalCheckpoint>,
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
    closed: bool,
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
    ) -> Result<Self> {
        let terminal = Terminal {
            id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        };
        let initial_size = launch.size;
        let mut command = Command::new(holder);
        detach(&mut command)?;
        let mut process = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting Holder. Check the lyrel-holder installation, available process slots, and host job child-process policy")?;
        let boot = Bootstrap {
            terminal,
            owner,
            launch,
            retained_bytes,
            state_dir: dir.to_owned(),
            disk_history,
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
                    serde_json::from_str::<Result<HolderEndpoints, String>>(&line)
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
            .and_then(|result| Ok(result?.map_err(anyhow::Error::msg)?));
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
            if let Ok(mut wire) = endpoint.legacy.connect(HOLDER_VERSION, PRIVATE) {
                let _ = wire.send(&Request::Close {
                    writer: Writer { owner, epoch: 1 },
                });
            }
            return Err(error).context("Holder reaper thread quota exhausted; close a terminal or raise the host thread limit");
        }
        let mut local = Self::new(
            Entry {
                terminal,
                endpoint: endpoint.legacy,
                holder_v2: endpoint.holder_v2,
                initial_size,
                pid: 0,
                disk_history,
                hibernated_from: None,
            },
            dir,
            owner,
            tsp_budget,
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
    ) -> Self {
        let size = entry.initial_size;
        let pid = entry.pid;
        let disk = entry.disk_history.then(|| {
            (
                dir.join(format!("terminal-checkpoint-{}-v1.json", entry.terminal.id)),
                Instant::now(),
            )
        });
        let logical = entry.holder_v2.is_some()
            && match std::env::var("LYREL_NEXT_LOGICAL_HANDOVER").as_deref() {
                Ok("0") => false,
                Ok(_) => true,
                Err(_) => cfg!(feature = "logical-handover"),
            };
        let tsp_enabled = std::env::var("LYREL_TSP_DISABLED").as_deref() != Ok("1");
        let mut limits = lyrel_tsp::Limits::default();
        if let Ok(val) = std::env::var("LYREL_TSP_SETTLED_BYTES")
            && let Ok(parsed) = val.parse::<usize>()
        {
            limits.settled_bytes = parsed;
        }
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
            position: Position::INITIAL,
            rev: 1,
            resume: None,
            retained_output: None,
            holder_memory_lost: true,
            recovery_issue: None,
            hibernated: false,
            journal: crate::push::Journal::new(),
            tsp: lyrel_tsp::TspEngine::with_limits(framing, limits, tsp_budget),
            surface_journal: VecDeque::new(),
            surface_seq: 0,
            splitter: crate::splitter::StreamSplitter::default(),
            tsp_enabled,
            archive: Some((0, Vec::new())),
            logical,
            cut: lyrel_vt::SafeCut::default(),
            safe_checkpoint: None,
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
        self.resume = Some(Resume::new(resume_token, rex_token));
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
        if self.logical
            && let Some(safe) = self.cut.advance(bytes)
        {
            if safe == bytes.len() {
                if self.splitter.is_ground() && !self.tsp.has_open_chunk() {
                    self.safe_checkpoint = None;
                }
            } else if safe != 0 || self.safe_checkpoint.is_none() {
                self.pending
                    .extend(self.grid.feed(start, &bytes[..safe], reply));
                if self.splitter.is_ground() && !self.tsp.has_open_chunk() {
                    self.safe_checkpoint = self.checkpoint_at(Position {
                        next_needed: start + safe as u64,
                        last_resize: self.position.last_resize,
                    });
                }
                self.pending
                    .extend(self.grid.feed(start + safe as u64, &bytes[safe..], reply));
                return;
            }
        }
        self.pending.extend(self.grid.feed(start, bytes, reply));
    }

    fn feed_output(&mut self, start: u64, bytes: &[u8], reply: bool) {
        if !self.tsp_enabled {
            self.feed_vt_chunk(start, bytes, reply);
            return;
        }
        let segments = self.splitter.feed(start, bytes);
        for segment in segments {
            match segment {
                crate::splitter::Segment::VtBytes {
                    start: seg_start,
                    bytes: seg_bytes,
                } => {
                    self.feed_vt_chunk(seg_start, &seg_bytes, reply);
                }
                crate::splitter::Segment::TspApc { end, content } => {
                    let anchor = self.grid.cursor_anchor();
                    let cols = u32::from(self.grid.size.cols);
                    let outcome = self.tsp.handle_apc(&content, anchor, cols, Instant::now());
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
                        while self.surface_journal.len() > 256 {
                            self.surface_journal.pop_front();
                        }
                    }
                }
            }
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
        let recovery = if self.entry.holder_v2.is_some() {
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
        if let Some((checkpoint, grid)) = logical.and_then(|checkpoint| {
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
                    {
                        if let Process::Running { pid }
                        | Process::Exited { pid, .. }
                        | Process::HolderLost { last_pid: pid } = self.process
                        {
                            resume.feed(&bytes[skip..], pid);
                        }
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
        if self.logical && self.entry.holder_v2.is_some() {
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
                    version: if cfg!(feature = "next-format-v2") {
                        2
                    } else {
                        1
                    },
                    terminal: self.entry.terminal,
                    through: self.position,
                    events,
                    initial_size: cfg!(feature = "next-format-v2")
                        .then_some(self.entry.initial_size),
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
            && std::env::var_os("LYREL_NEXT_DEFER_QUERY_REPLY").is_some()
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
                && let Some(marker) = std::env::var_os("LYREL_NEXT_DEFER_QUERY_REPLY")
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

    pub(crate) fn set_controller(&mut self, controller: Option<Uuid>) {
        if self.controller != controller {
            self.controller = controller;
            self.rev += 1;
            self.journal
                .push(lyrel_wire::push::Change::Controller(controller));
        }
    }

    fn set_process(&mut self, process: Process) {
        if self.process != process {
            self.process = process;
            self.rev += 1;
            self.journal
                .push(lyrel_wire::push::Change::Process(self.process.clone()));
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
