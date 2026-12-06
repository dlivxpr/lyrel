mod journal;
mod native;

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use lyrel_transport::{Endpoint, HolderEndpoints, PRIVATE};
use lyrel_wire::holder::{
    Bootstrap, Checkpoint, Evidence, LogicalCheckpoint, MEMORY_HANDOVER_BUDGET_BYTES,
    MEMORY_HANDOVER_CHUNK_BYTES, MEMORY_STATE_VERSION, MemoryStateMeta, Position, RecoveryMaterial,
    Request, Response, VERSION_V2, Writer,
};
use lyrel_wire::terminal::{HOLDER_VERSION, Process, Size, Terminal, WriteOutcome};
use native::Native;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use journal::Journal;

struct Output {
    journal: Journal,
    process: Process,
    drained: bool,
    cancelled: bool,
    saturated: bool,
    rendered: Position,
}

struct MemoryStaging {
    target: Uuid,
    through: Position,
    total_bytes: usize,
    sha256: String,
    data: Vec<u8>,
}

struct MemoryState {
    meta: MemoryStateMeta,
    data: Vec<u8>,
}

struct Transfer {
    source: Uuid,
    target: Uuid,
    expires: Instant,
    checkpoint: Option<Checkpoint>,
    logical: Option<LogicalCheckpoint>,
    memory_state: Option<MemoryState>,
}

impl Transfer {
    fn matches(&self, source: Uuid, target: Uuid) -> bool {
        self.source == source && self.target == target
    }
}

impl Output {
    fn evidence(&self, terminal: Terminal, initial_size: Size) -> Evidence {
        Evidence {
            terminal,
            holder_pid: std::process::id(),
            process: self.process.clone(),
            initial_size,
            current_size: self.journal.size,
            first_kept: self.journal.first,
            first_size: Some(self.journal.first_size),
            head: self.journal.head,
            rendered: Some(self.rendered),
            pinned: self.journal.pinned.is_some(),
        }
    }
}

struct Holder {
    terminal: Terminal,
    initial_size: Size,
    disk_history: bool,
    memory_budget: usize,
    resume_token: String,
    rex_token: String,
    state_dir: std::path::PathBuf,
    output: Arc<(Mutex<Output>, Condvar)>,
    writer: Writer,
    transfer: Option<Transfer>,
    memory_staging: Option<MemoryStaging>,
    memory_state: Option<MemoryState>,
    baseline: Option<Checkpoint>,
    recovery: RecoveryMaterial,
    cold_generation: u64,
    cold_writer: Option<Writer>,
    last_claim: Option<(Uuid, Uuid)>,
    receipts: BTreeMap<u64, WriteOutcome>,
    sealed: u64,
    closing: Option<Instant>,
    native: Option<Native>,
}

impl Holder {
    fn error(code: &str, message: impl Into<String>) -> Response {
        Response::Error {
            code: code.into(),
            message: message.into(),
        }
    }

    fn reap(&mut self) {
        let Some(native) = &mut self.native else {
            return;
        };
        let Ok(Some(exit)) = native.child.try_wait() else {
            return;
        };
        let mut out = self.output.0.lock().unwrap();
        let Process::Running { pid } = out.process else {
            return;
        };
        out.process = Process::Exited {
            pid,
            code: exit.exit_code(),
        };
        // Closing the console can block on ConPTY output. The reader remains
        // active until EOF while the supervisor keeps servicing IPC.
        drop(out);
        let native = self.native.take();
        let _ = thread::Builder::new()
            .name("conpty-close".into())
            .spawn(move || drop(native));
    }

    fn unpin(&mut self) {
        self.transfer = None;
        self.memory_staging = None;
        let mut out = self.output.0.lock().unwrap();
        out.journal.pinned = None;
        out.saturated = false;
        self.output.1.notify_all();
    }

    fn tick(&mut self) -> bool {
        if self.transfer.as_ref().is_some_and(|transfer| {
            Instant::now() >= transfer.expires && !self.decided(transfer.source, transfer.target)
        }) {
            self.unpin();
        }
        self.reap();
        let out = self.output.0.lock().unwrap();
        self.closing
            .is_some_and(|deadline| out.drained || Instant::now() >= deadline)
    }

    fn decided(&self, source: Uuid, target: Uuid) -> bool {
        use lyrel_wire::holder::{Decision, TRANSFER_FILE};
        std::fs::read(self.state_dir.join(TRANSFER_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Decision>(&bytes).ok())
            .is_some_and(|decision| {
                decision.version == lyrel_wire::terminal::STATE_VERSION
                    && decision.source == source
                    && decision.target == target
                    && decision.terminals.contains(&self.terminal)
            })
    }

    fn material(&self) -> Response {
        Response::Claimed {
            writer: self.writer,
            resume_token: self.resume_token.clone(),
            rex_token: self.rex_token.clone(),
        }
    }

    fn prepare(
        &mut self,
        target: Uuid,
        checkpoint: Option<Checkpoint>,
        allow_inexact: bool,
        logical: Option<LogicalCheckpoint>,
    ) -> Response {
        let mut out = self.output.0.lock().unwrap();
        if self.transfer.is_some() {
            return Self::error(
                "TransferPending",
                "a transfer already holds the terminal pin",
            );
        }
        if !matches!(out.process, Process::Running { .. }) || self.closing.is_some() {
            return Self::error("Exited", "the original foreground process is unavailable");
        }
        let baseline = logical
            .as_ref()
            .map(|value| value.through)
            .or_else(|| checkpoint.as_ref().map(|value| value.through))
            .unwrap_or(Position::INITIAL);
        if checkpoint
            .as_ref()
            .is_some_and(|value| !value.valid_for(self.terminal))
            || (logical.is_some() && !out.rendered.covers(baseline))
            || (!allow_inexact && !out.journal.contains(baseline))
        {
            return Self::error(
                "IncompleteEvidence",
                "no complete checkpoint and retained event interval",
            );
        }
        out.journal.pinned = (!allow_inexact).then_some(baseline);
        out.saturated = false;
        self.transfer = Some(Transfer {
            source: self.writer.owner,
            target,
            expires: Instant::now() + Duration::from_secs(8),
            checkpoint,
            logical,
            memory_state: None,
        });
        Response::Prepared
    }

    fn prepare_memory(&mut self, target: Uuid, state: MemoryState) -> Response {
        let mut out = self.output.0.lock().unwrap();
        if self.transfer.is_some() {
            return Self::error(
                "TransferPending",
                "a transfer already holds the terminal pin",
            );
        }
        if !matches!(out.process, Process::Running { .. }) || self.closing.is_some() {
            return Self::error("Exited", "the original foreground process is unavailable");
        }
        let baseline = state.meta.through;
        if !out.rendered.covers(baseline) || !out.journal.contains(baseline) {
            return Self::error(
                "IncompleteEvidence",
                "no complete memory checkpoint and retained event interval",
            );
        }
        out.journal.pinned = Some(baseline);
        out.saturated = false;
        self.transfer = Some(Transfer {
            source: self.writer.owner,
            target,
            expires: Instant::now() + Duration::from_secs(8),
            checkpoint: None,
            logical: None,
            memory_state: Some(state),
        });
        Response::Prepared
    }

    fn handle(&mut self, request: Request, version: u16) -> Response {
        match request {
            Request::Owner { owner } if owner == self.writer.owner => self.material(),
            Request::CaughtUp { writer } if writer == self.writer => {
                if let Some(transfer) = self
                    .transfer
                    .as_mut()
                    .filter(|transfer| transfer.target == writer.owner)
                {
                    if let Some(checkpoint) = transfer.checkpoint.take() {
                        self.baseline = Some(checkpoint);
                    }
                    if let Some(checkpoint) = transfer.logical.take() {
                        self.recovery.checkpoint = Some(checkpoint);
                    }
                    if let Some(memory_state) = transfer.memory_state.take() {
                        self.memory_state = Some(memory_state);
                    }
                }
                self.unpin();
                Response::Done
            }
            Request::Seal { writer, through } if writer == self.writer => {
                let out = self.output.0.lock().unwrap();
                if out.journal.pinned.is_none() {
                    self.sealed = self.sealed.max(through.min(out.journal.first.next_needed));
                    self.receipts = self.receipts.split_off(&(self.sealed + 1));
                }
                Response::Done
            }
            Request::MarkRendered { writer, through } if writer == self.writer => {
                let mut out = self.output.0.lock().unwrap();
                if through.covers(out.rendered) && out.journal.head.covers(through) {
                    out.rendered = through;
                }
                Response::Done
            }
            Request::Prepare { writer, target } if writer == self.writer => {
                self.prepare(target, None, false, None)
            }
            Request::PrepareTransfer {
                writer,
                target,
                checkpoint,
                allow_inexact,
            } if writer == self.writer => self.prepare(target, checkpoint, allow_inexact, None),
            Request::PrepareLogical {
                writer,
                target,
                pin_from,
                checkpoint,
            } if version == VERSION_V2 && writer == self.writer => {
                if pin_from != checkpoint.through || !checkpoint.valid_for(self.terminal) {
                    return Self::error(
                        "IncompleteEvidence",
                        "invalid logical checkpoint or pin position",
                    );
                }
                self.prepare(target, None, false, Some(checkpoint))
            }
            Request::PrepareMemoryBegin {
                writer,
                target,
                through,
                total_bytes,
                sha256,
            } if version == VERSION_V2 && writer == self.writer => {
                if self.transfer.is_some() {
                    return Self::error(
                        "TransferPending",
                        "a transfer already holds the terminal pin",
                    );
                }
                if total_bytes == 0 || total_bytes > self.memory_budget {
                    self.memory_staging = None;
                    return Self::error(
                        "MemoryHandoverQuota",
                        format!(
                            "memory handover payload ({total_bytes} bytes) exceeds per-terminal budget ({} bytes)",
                            self.memory_budget
                        ),
                    );
                }
                self.memory_staging = Some(MemoryStaging {
                    target,
                    through,
                    total_bytes,
                    sha256,
                    data: Vec::with_capacity(total_bytes),
                });
                Response::Done
            }
            Request::PrepareMemoryChunk {
                writer,
                target,
                offset,
                data,
            } if version == VERSION_V2 && writer == self.writer => {
                let Some(staging) = self.memory_staging.as_mut().filter(|s| s.target == target)
                else {
                    return Self::error(
                        "InvalidMemoryStaging",
                        "no active memory handover staging",
                    );
                };
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data) else {
                    self.memory_staging = None;
                    return Self::error("InvalidMemoryChunk", "invalid base64 chunk");
                };
                if offset != staging.data.len()
                    || bytes.len() > MEMORY_HANDOVER_CHUNK_BYTES
                    || staging.data.len().saturating_add(bytes.len()) > staging.total_bytes
                {
                    self.memory_staging = None;
                    return Self::error(
                        "InvalidMemoryChunk",
                        "memory handover chunk offset or length mismatch",
                    );
                }
                staging.data.extend_from_slice(&bytes);
                Response::Done
            }
            Request::PrepareMemoryCommit { writer, target }
                if version == VERSION_V2 && writer == self.writer =>
            {
                let Some(staging) = self.memory_staging.take() else {
                    return Self::error(
                        "InvalidMemoryStaging",
                        "no active memory handover staging",
                    );
                };
                if staging.target != target || staging.data.len() != staging.total_bytes {
                    return Self::error(
                        "IncompleteEvidence",
                        "memory handover transfer is incomplete",
                    );
                }
                let digest = sha256_hex(&staging.data);
                if digest != staging.sha256 {
                    return Self::error("CorruptMemoryState", "memory handover checksum mismatch");
                }
                let state = MemoryState {
                    meta: MemoryStateMeta {
                        version: MEMORY_STATE_VERSION,
                        terminal: self.terminal,
                        through: staging.through,
                        total_bytes: staging.total_bytes,
                        sha256: staging.sha256,
                    },
                    data: staging.data,
                };
                self.prepare_memory(target, state)
            }
            Request::ReadMemoryInfo { writer }
                if version == VERSION_V2 && writer == self.writer =>
            {
                let state = self
                    .transfer
                    .as_ref()
                    .filter(|transfer| transfer.target == writer.owner)
                    .and_then(|transfer| transfer.memory_state.as_ref())
                    .or(self.memory_state.as_ref());
                Response::MemoryInfo(state.map(|s| s.meta.clone()))
            }
            Request::ReadMemoryChunk {
                writer,
                offset,
                max_bytes,
            } if version == VERSION_V2 && writer == self.writer => {
                let Some(state) = self
                    .transfer
                    .as_ref()
                    .filter(|transfer| transfer.target == writer.owner)
                    .and_then(|transfer| transfer.memory_state.as_ref())
                    .or(self.memory_state.as_ref())
                else {
                    return Self::error("NoMemoryState", "no in-memory handover state available");
                };
                if offset > state.data.len() {
                    return Self::error("InvalidOffset", "memory chunk offset out of range");
                }
                let limit = max_bytes.min(MEMORY_HANDOVER_CHUNK_BYTES);
                let end = offset.saturating_add(limit).min(state.data.len());
                let encoded =
                    base64::engine::general_purpose::STANDARD.encode(&state.data[offset..end]);
                Response::MemoryChunk {
                    offset,
                    data: encoded,
                }
            }
            Request::ReadRecovery { writer } if version == VERSION_V2 && writer == self.writer => {
                let checkpoint = self
                    .transfer
                    .as_ref()
                    .filter(|transfer| transfer.target == writer.owner)
                    .and_then(|transfer| transfer.logical.as_ref())
                    .or(self.recovery.checkpoint.as_ref());
                Response::Recovery(RecoveryMaterial {
                    checkpoint: checkpoint.cloned(),
                    cold: self.recovery.cold.clone(),
                })
            }
            Request::BeginColdWrite { writer, terminal }
                if version == VERSION_V2
                    && self.disk_history
                    && writer == self.writer
                    && terminal == self.terminal =>
            {
                let Some(generation) = self.cold_generation.checked_add(1) else {
                    return Self::error("ColdQuota", "cold writing key generations exhausted");
                };
                self.cold_generation = generation;
                self.cold_writer = Some(writer);
                Response::ColdWriter(generation)
            }
            Request::CommitCold {
                writer,
                terminal,
                expected,
                index,
                checkpoint,
            } if version == VERSION_V2
                && self.disk_history
                && writer == self.writer
                && terminal == self.terminal =>
            {
                let previous = self.recovery.cold.as_ref();
                let current = previous.map_or(0, |index| index.generation);
                let out = self.output.0.lock().unwrap();
                if self.transfer.is_some()
                    || self.cold_writer != Some(writer)
                    || expected != current
                    || current.checked_add(1) != Some(index.generation)
                    || !index.valid_for(terminal)
                    || !checkpoint.valid_for(terminal)
                    || !out.journal.contains(checkpoint.through)
                    || !out.rendered.covers(checkpoint.through)
                    || self
                        .recovery
                        .checkpoint
                        .as_ref()
                        .is_some_and(|old| !checkpoint.through.covers(old.through))
                    || index.pages.iter().any(|page| {
                        let prior = previous
                            .and_then(|index| index.pages.iter().find(|old| old.id == page.id));
                        match prior {
                            Some(old) => {
                                old != page
                                    || previous.and_then(|index| index.key(page.key_generation))
                                        != index.key(page.key_generation)
                            }
                            None => page.key_generation != self.cold_generation,
                        }
                    })
                    || previous
                        .and_then(|index| index.key(self.cold_generation))
                        .is_some_and(|old| {
                            index
                                .key(self.cold_generation)
                                .is_some_and(|new| old != new)
                        })
                {
                    return Self::error(
                        "ColdConflict",
                        "cold index or recovery cut is stale or invalid",
                    );
                }
                let generation = index.generation;
                self.recovery = RecoveryMaterial {
                    checkpoint: Some(checkpoint),
                    cold: Some(index),
                };
                Response::ColdCommitted(generation)
            }
            Request::Preparation { writer, target }
                if writer == self.writer
                    && self
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.matches(writer.owner, target)) =>
            {
                let out = self.output.0.lock().unwrap();
                Response::Preparation {
                    evidence: out.evidence(self.terminal, self.initial_size),
                    saturated: out.saturated,
                }
            }
            Request::ReadCheckpoint { writer } if writer == self.writer => {
                let checkpoint = self
                    .transfer
                    .as_ref()
                    .filter(|t| t.target == writer.owner)
                    .and_then(|t| t.checkpoint.as_ref())
                    .or(self.baseline.as_ref());
                Response::Checkpoint(checkpoint.cloned())
            }
            Request::Abort { writer, target }
                if writer == self.writer
                    && self
                        .transfer
                        .as_ref()
                        .is_some_and(|t| t.matches(writer.owner, target))
                    && !self.decided(writer.owner, target) =>
            {
                self.unpin();
                Response::Done
            }
            Request::Claim { source, target } => {
                if version != VERSION_V2
                    && (self.recovery.cold.is_some()
                        || self.memory_state.is_some()
                        || self.transfer.as_ref().is_some_and(|transfer| {
                            transfer.logical.is_some() || transfer.memory_state.is_some()
                        }))
                {
                    return Self::error(
                        "UnsupportedRecovery",
                        "this transfer requires a logical-state reader",
                    );
                }
                if self.last_claim != Some((source, target)) {
                    if self.writer.owner != source
                        || !self.decided(source, target)
                        || !self
                            .transfer
                            .as_ref()
                            .is_some_and(|t| t.matches(source, target))
                    {
                        return Self::error(
                            "Unprepared",
                            "Holder has no matching prepared transfer",
                        );
                    }
                    self.writer = Writer {
                        owner: target,
                        epoch: self.writer.epoch + 1,
                    };
                    self.cold_writer = None;
                    self.last_claim = Some((source, target));
                }
                self.material()
            }
            Request::Input { writer, bytes } if writer == self.writer => self.write(&bytes),
            Request::Reply {
                writer,
                generation,
                end,
                bytes,
            } if writer == self.writer => {
                let head = self.output.0.lock().unwrap().journal.head.next_needed;
                if self.terminal.generation != generation || end == 0 || end > head {
                    return Self::error(
                        "InvalidReply",
                        "reply does not identify a query in this terminal generation",
                    );
                }
                if end <= self.sealed {
                    return Response::Written(WriteOutcome::Sealed);
                }
                if let Some(outcome) = self.receipts.get(&end) {
                    return Response::Written(*outcome);
                }
                if self.receipts.len() >= 65_536 {
                    return Self::error(
                        "ReceiptQuota",
                        "terminal reply quota exhausted; close this terminal to reclaim it",
                    );
                }
                let response = self.write(&bytes);
                if let Response::Written(outcome) = response {
                    self.receipts.insert(end, outcome);
                }
                response
            }
            Request::Resize { writer, size } if writer == self.writer => {
                if !size.valid() {
                    return Self::error("InvalidSize", "invalid terminal size");
                }
                let mut out = self.output.0.lock().unwrap();
                let Some(native) = &self.native else {
                    return Self::error("Exited", "foreground command has exited");
                };
                if !out.journal.can_resize() {
                    out.saturated = true;
                    return Self::error("PreparationQuota", "handover buffer is full");
                }
                match native.master.resize(native::pty_size(size)) {
                    Ok(()) => {
                        out.journal.resize(size);
                        Response::Done
                    }
                    Err(error) => Self::error("ResizeFailed", error.to_string()),
                }
            }
            Request::Interrupt { writer } if writer == self.writer => self.write(&[3]),
            Request::Close { writer } if writer == self.writer => {
                self.unpin();
                if let Some(native) = &mut self.native {
                    let _ = native.child.kill();
                }
                self.closing = Some(Instant::now() + Duration::from_secs(2));
                Response::Done
            }
            _ => Self::error(
                "StaleWriter",
                "the Runtime no longer owns this Holder writer epoch",
            ),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Response {
        if bytes.len() > 16 * 1024 {
            return Self::error(
                "InputQuota",
                "split terminal input into chunks of at most 16 KiB",
            );
        }
        let Some(native) = &self.native else {
            return Self::error("Exited", "foreground command has exited");
        };
        match native.writer.write(bytes) {
            Ok(()) => Response::Written(WriteOutcome::Applied),
            Err(_) => Response::Written(WriteOutcome::OutcomeUnknown),
        }
    }
}

fn serve() -> Result<()> {
    let init: Bootstrap =
        serde_json::from_reader(io::stdin().lock()).context("reading Holder bootstrap")?;
    if !init.launch.size.valid() || !(8192..=64 * 1024 * 1024).contains(&init.retained_bytes) {
        bail!("invalid Holder launch limits");
    }
    let initial_size = init.launch.size;
    let resume_token = Uuid::new_v4().simple().to_string() + &Uuid::new_v4().simple().to_string();
    let rex_token = Uuid::new_v4().simple().to_string() + &Uuid::new_v4().simple().to_string();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let endpoint = Endpoint::new(listener.local_addr()?);
    let v2_listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    v2_listener.set_nonblocking(true)?;
    let v2_endpoint = Endpoint::new(v2_listener.local_addr()?);
    let (native, mut reader) = native::start(init.launch, &resume_token, &rex_token)?;
    let pid = native
        .child
        .process_id()
        .context("foreground PID unavailable")?;
    let output = Arc::new((
        Mutex::new(Output {
            journal: Journal::new(initial_size, init.retained_bytes),
            process: Process::Running { pid },
            drained: false,
            cancelled: false,
            saturated: false,
            rendered: Position::INITIAL,
        }),
        Condvar::new(),
    ));
    let drain = Arc::clone(&output);
    thread::Builder::new()
        .name("pty-drain".into())
        .spawn(move || {
            let mut bytes = [0; 8192];
            loop {
                let chunk = bytes.len().min(init.retained_bytes - 64);
                let received = match reader.read(&mut bytes[..chunk]) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if drain.0.lock().unwrap().cancelled {
                            break;
                        }
                        thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    Err(_) => break,
                };
                let mut out = drain.0.lock().unwrap();
                if !out.journal.room(received + 64) {
                    out.saturated = true;
                    while !out.cancelled && !out.journal.room(received + 64) {
                        out = drain.1.wait(out).unwrap();
                    }
                }
                if out.cancelled {
                    break;
                }
                out.journal.output(&bytes[..received]);
            }
            drain.0.lock().unwrap().drained = true;
        })
        .context(
            "Holder thread quota exhausted; close a terminal or raise the host thread limit",
        )?;
    let holder = Arc::new(Mutex::new(Holder {
        terminal: init.terminal,
        initial_size,
        resume_token,
        rex_token,
        output: Arc::clone(&output),
        disk_history: init.disk_history,
        memory_budget: init
            .memory_handover_budget
            .unwrap_or(MEMORY_HANDOVER_BUDGET_BYTES),
        state_dir: init.state_dir,
        writer: Writer {
            owner: init.owner,
            epoch: 1,
        },
        transfer: None,
        memory_staging: None,
        memory_state: None,
        baseline: None,
        recovery: RecoveryMaterial::default(),
        cold_generation: 0,
        cold_writer: None,
        last_claim: None,
        receipts: BTreeMap::new(),
        sealed: 0,
        closing: None,
        native: Some(native),
    }));
    let stdout = io::stdout();
    let advertised = HolderEndpoints {
        legacy: endpoint.clone(),
        holder_v2: Some(v2_endpoint.clone()),
    };
    serde_json::to_writer(stdout.lock(), &Ok::<_, String>(&advertised))?;
    writeln!(stdout.lock())?;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let peers = Arc::new(AtomicUsize::new(0));
    loop {
        if holder.try_lock().is_ok_and(|mut holder| holder.tick()) {
            return Ok(());
        }
        let (connection, endpoint, version) = match v2_listener.accept() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                (listener.accept(), &endpoint, HOLDER_VERSION)
            }
            result => (result, &v2_endpoint, VERSION_V2),
        };
        match connection {
            Ok((stream, _)) if peers.load(Ordering::Relaxed) < 8 => {
                let holder = Arc::clone(&holder);
                let output = Arc::clone(&output);
                let endpoint = endpoint.clone();
                let count = Arc::clone(&peers);
                count.fetch_add(1, Ordering::Relaxed);
                if thread::Builder::new()
                    .name("holder-ipc".into())
                    .spawn(move || {
                        let serve = || -> io::Result<()> {
                            let mut wire = endpoint.accept(stream, version, PRIVATE)?;
                            wire.idle_read()?;
                            loop {
                                let request = wire.recv::<Request>()?;
                                let response = match request {
                                    Request::Read { from } => {
                                        let out = output.0.lock().unwrap();
                                        Response::Read {
                                            evidence: out.evidence(init.terminal, initial_size),
                                            events: out.journal.page(from),
                                        }
                                    }
                                    other => holder.lock().unwrap().handle(other, version),
                                };
                                wire.send(&response)?;
                            }
                        };
                        let _ = serve();
                        count.fetch_sub(1, Ordering::Relaxed);
                    })
                    .is_err()
                {
                    peers.fetch_sub(1, Ordering::Relaxed);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(3))
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn main() {
    if let Err(error) = serve() {
        let _ = serde_json::to_writer(
            io::stdout().lock(),
            &Result::<(), _>::Err(format!("{error:#}")),
        );
        let _ = writeln!(io::stdout().lock());
        std::process::exit(1);
    }
}
