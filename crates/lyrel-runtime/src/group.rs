use std::collections::HashSet;
use std::sync::atomic::Ordering::{Acquire, Release};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use base64::Engine as _;
use lyrel_transport::{DRAINING_ENDPOINT, DrainingEndpoint};
use lyrel_wire::holder::{
    Decision, Event, Evidence, HistoryPreparation, MEMORY_HANDOVER_CHUNK_BYTES, Position, Request,
    Response, TRANSFER_FILE, Writer,
};
use lyrel_wire::terminal::{
    ClientResponse, HistoryRange, Process, RecoveryIssue, RecoveryReason, STATE_VERSION, Terminal,
};
use uuid::Uuid;

use crate::{
    Runtime,
    grid::Grid,
    local::{Entry, Local},
    store,
};

const PREPARE_TIMEOUT: Duration = Duration::from_millis(650);
const QUIET_WINDOW: Duration = Duration::from_millis(100);
const HISTORY_ALLOWANCE: usize = 256 * 1024;
const GROUP_ALLOWANCE: usize = 128 * 1024 * 1024;

struct Replay {
    grid: Grid,
    at: Position,
    pin: HistoryPreparation,
    cost: usize,
}

impl Replay {
    fn apply(&mut self, event: Event) -> Result<()> {
        if !event.advance(&mut self.at) {
            bail!("out-of-order event in prepared terminal replay");
        }
        self.cost += event.checkpoint_cost();
        match event {
            Event::Output { start, bytes } => {
                self.grid.feed(start, &bytes, false, None);
            }
            Event::Resize { size, .. } => self.grid.resize(size),
        }
        if self.at == self.pin.from {
            self.grid.pin_history(self.pin.allowance);
        }
        Ok(())
    }
}

struct Participant {
    terminal: Terminal,
    entry: Entry,
    writer: Writer,
    local: Arc<Mutex<Local>>,
    observation: Option<(Position, Instant)>,
    logical: bool,
    verified: Position,
    exception: Option<RecoveryIssue>,
    replay: Option<Replay>,
    cold_pages: Vec<usize>,
    frozen: bool,
}

impl Drop for Participant {
    fn drop(&mut self) {
        if self.frozen {
            self.local.lock().unwrap().preparing_history = false;
        }
    }
}

impl Participant {
    fn rpc(&self, request: &Request) -> Result<Response> {
        let mut wire = self.entry.connect_holder()?;
        wire.send(request)?;
        Ok(wire.recv()?)
    }

    fn replay_through(&mut self, through: Position, deadline: Instant) -> Result<()> {
        while let Some(from) = self
            .replay
            .as_ref()
            .map(|replay| replay.at)
            .filter(|at| !at.covers(through))
        {
            if Instant::now() >= deadline {
                break;
            }
            let Response::Read { events, .. } = self.rpc(&Request::Read { from })? else {
                bail!("Holder did not supply the prepared events");
            };
            if events.is_empty() {
                bail!("Holder is missing prepared events");
            }
            let replay = self.replay.as_mut().unwrap();
            for event in events {
                replay.apply(event)?;
                if replay.at.covers(through) || replay.grid.history_pin_usage().is_none() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn status(&self, target: Uuid) -> Result<(Evidence, bool)> {
        let Response::Preparation {
            evidence,
            saturated,
        } = self.rpc(&Request::Preparation {
            writer: self.writer,
            target,
        })?
        else {
            bail!("Holder no longer has the prepared interval");
        };
        Ok((evidence, saturated))
    }

    fn evidence(&self) -> Result<Evidence> {
        let Response::Read { evidence, .. } = self.rpc(&Request::Read {
            from: Position {
                next_needed: u64::MAX,
                last_resize: u64::MAX,
            },
        })?
        else {
            bail!("unexpected Holder evidence response")
        };
        if evidence.terminal != self.terminal {
            bail!("Holder terminal generation changed");
        }
        Ok(evidence)
    }

    fn issue(
        &self,
        reason: RecoveryReason,
        evidence: Option<&Evidence>,
        missing: Option<std::ops::Range<u64>>,
    ) -> RecoveryIssue {
        RecoveryIssue {
            terminal: self.terminal,
            reason,
            missing,
            retained: evidence.map(range),
            can_continue: evidence.is_some_and(|e| matches!(e.process, Process::Running { .. })),
        }
    }
}

fn range(evidence: &Evidence) -> HistoryRange {
    HistoryRange {
        first: evidence.first_kept.next_needed,
        end: evidence.head.next_needed,
    }
}

struct Preparation {
    target: Uuid,
    participants: Vec<Participant>,
    committed: bool,
}

impl Drop for Preparation {
    fn drop(&mut self) {
        if !self.committed {
            // Every attempted prepare is included, including a lost acknowledgement.
            for participant in &self.participants {
                let _ = participant.rpc(&Request::Abort {
                    writer: participant.writer,
                    target: self.target,
                });
            }
        }
    }
}

impl Runtime {
    pub(crate) fn handover(&self, accept: Vec<RecoveryIssue>) -> Result<ClientResponse> {
        let catalog = self.catalog.lock().unwrap();
        let Ok(_preparation) = self.preparing.try_write() else {
            bail!("a Runtime transfer is already being prepared");
        };
        if self.transferred.load(Acquire) || self.stopping.load(Acquire) {
            bail!("Runtime is stopping");
        }
        if self.root.join(TRANSFER_FILE).try_exists()? {
            bail!(
                "The previous terminal transfer could not confirm every Holder; restart this Runtime to retry its recorded claims"
            );
        }
        let (blocking, connections) = self.draining_connections()?;
        if !blocking.is_empty() {
            return Ok(ClientResponse::UpdateBlocked {
                terminals: blocking,
                connections,
            });
        }
        let mut prior = self.disclosed.lock().unwrap();
        let mut unique = HashSet::new();
        if !accept.iter().all(|issue| {
            issue.can_continue && prior.contains(issue) && unique.insert(issue.terminal)
        }) {
            bail!("allow only the disclosed, live terminals and their reported recovery evidence");
        }
        prior.clear();
        drop(prior);

        let (source, mut handles) = {
            self.cancelled.store(false, Release);
            let handles = self
                .terminals
                .lock()
                .unwrap()
                .iter()
                .map(|(id, handle)| (*id, handle.clone()))
                .collect::<Vec<_>>();
            (catalog.owner, handles)
        };
        drop(catalog);
        handles.sort_by_key(|(id, _)| (id.id, id.generation));
        let mut preparation = Preparation {
            target: Uuid::new_v4(),
            participants: Vec::new(),
            committed: false,
        };
        let target = preparation.target;
        let mut blockers = Vec::new();
        let allowance = if cfg!(feature = "cold-test-hooks") {
            std::env::var("LYREL_RUNTIME_HANDOVER_TEST_ALLOWANCE")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(HISTORY_ALLOWANCE)
        } else {
            HISTORY_ALLOWANCE
        };
        for (id, handle) in handles {
            self.check_preparation()?;
            let mut local = handle.lock().unwrap();
            if matches!(
                local.process,
                Process::Exited { .. } | Process::HolderLost { .. }
            ) {
                continue;
            }
            let mut participant = Participant {
                terminal: id,
                entry: local.entry.clone(),
                writer: local.writer,
                local: handle.clone(),
                observation: None,
                logical: local.logical_enabled(),
                verified: local.position,
                exception: accept.iter().find(|issue| issue.terminal == id).cloned(),
                replay: None,
                cold_pages: Vec::new(),
                frozen: false,
            };
            let known_issue = local.recovery_issue.clone();
            let tsp_issue = local.tsp_integrity_issue();
            let exact = participant.exception.is_none();
            let use_memory = exact && local.needs_memory_handover();
            if exact && (participant.logical || use_memory) {
                if local.begin_history_preparation().is_err() {
                    drop(local);
                    let evidence = participant.evidence().ok();
                    blockers.push(participant.issue(
                        RecoveryReason::HolderUnavailable,
                        evidence.as_ref(),
                        None,
                    ));
                    continue;
                }
                participant.frozen = true;
                if let Some(cold) = &local.grid.cold {
                    participant.cold_pages.extend(cold.readable_pages());
                }
            }
            let memory_handover = use_memory.then(|| local.memory_handover_payload());
            let logical = (exact && !use_memory && participant.logical)
                .then(|| local.logical_checkpoint())
                .flatten();
            let checkpoint = (exact && !use_memory && !participant.logical)
                .then(|| local.checkpoint())
                .flatten();
            let at = memory_handover
                .as_ref()
                .and_then(|res| res.as_ref().ok().map(|(through, _, _)| *through))
                .or_else(|| logical.as_ref().map(|(checkpoint, _)| checkpoint.through))
                .or_else(|| checkpoint.as_ref().map(|checkpoint| checkpoint.through))
                .unwrap_or(Position::INITIAL);
            drop(local);
            let evidence = participant.evidence();
            let Ok(evidence) = evidence else {
                blockers.push(participant.issue(RecoveryReason::HolderUnavailable, None, None));
                continue;
            };
            if !matches!(evidence.process, Process::Running { .. }) {
                blockers.push(participant.issue(
                    RecoveryReason::ProcessUnavailable,
                    Some(&evidence),
                    None,
                ));
                continue;
            }
            if participant.exception.is_none() {
                if let Some(mut issue) = known_issue {
                    issue.retained = Some(range(&evidence));
                    issue.can_continue = true;
                    blockers.push(issue);
                    continue;
                }
                if let Some(reason) = tsp_issue {
                    blockers.push(participant.issue(reason, Some(&evidence), None));
                    continue;
                }
                if let Some(Err(reason)) = &memory_handover {
                    blockers.push(participant.issue(*reason, Some(&evidence), None));
                    continue;
                }
                if !use_memory && participant.logical && logical.is_none() {
                    blockers.push(participant.issue(
                        RecoveryReason::CheckpointQuota,
                        Some(&evidence),
                        None,
                    ));
                    continue;
                }
                if !at.covers(evidence.first_kept) {
                    let missing = (at.next_needed < evidence.first_kept.next_needed)
                        .then_some(at.next_needed..evidence.first_kept.next_needed);
                    let reason = if participant.logical || use_memory {
                        RecoveryReason::PinnedQuota
                    } else if checkpoint.is_none() {
                        RecoveryReason::CheckpointQuota
                    } else if missing.is_some() {
                        RecoveryReason::MissingOutput
                    } else {
                        RecoveryReason::MissingResize
                    };
                    blockers.push(participant.issue(reason, Some(&evidence), missing));
                    continue;
                }
            }
            let memory_transfer = memory_handover.and_then(|res| {
                let (through, bytes, mut grid) = res.ok()?;
                let pin = HistoryPreparation {
                    terminal: id,
                    from: participant.verified,
                    through: participant.verified,
                    allowance,
                };
                if through == pin.from {
                    grid.pin_history(allowance);
                }
                participant.replay = Some(Replay {
                    grid,
                    at: through,
                    pin,
                    cost: bytes.len(),
                });
                Some((through, bytes))
            });
            let logical = logical.map(|(checkpoint, mut grid)| {
                let pin = HistoryPreparation {
                    terminal: id,
                    from: participant.verified,
                    through: participant.verified,
                    allowance,
                };
                if checkpoint.through == pin.from {
                    grid.pin_history(allowance);
                }
                participant.replay = Some(Replay {
                    grid,
                    at: checkpoint.through,
                    pin,
                    cost: checkpoint.state.len(),
                });
                checkpoint
            });
            preparation.participants.push(participant);
            let participant = preparation.participants.last().unwrap();
            if let Some((through, bytes)) = memory_transfer {
                let sha256 = lyrel_tsp::blob_sha256_hex(&bytes);
                let begin = participant.rpc(&Request::PrepareMemoryBegin {
                    writer: participant.writer,
                    target,
                    through,
                    total_bytes: bytes.len(),
                    sha256,
                });
                match begin {
                    Ok(Response::Done) => {
                        let mut offset = 0usize;
                        let mut chunk_ok = true;
                        while offset < bytes.len() {
                            let end = (offset + MEMORY_HANDOVER_CHUNK_BYTES).min(bytes.len());
                            let data = base64::engine::general_purpose::STANDARD
                                .encode(&bytes[offset..end]);
                            if !matches!(
                                participant.rpc(&Request::PrepareMemoryChunk {
                                    writer: participant.writer,
                                    target,
                                    offset,
                                    data,
                                }),
                                Ok(Response::Done)
                            ) {
                                chunk_ok = false;
                                break;
                            }
                            offset = end;
                        }
                        if !chunk_ok
                            || !matches!(
                                participant.rpc(&Request::PrepareMemoryCommit {
                                    writer: participant.writer,
                                    target,
                                }),
                                Ok(Response::Prepared)
                            )
                        {
                            blockers.push(participant.issue(
                                RecoveryReason::HolderUnavailable,
                                Some(&evidence),
                                None,
                            ));
                        }
                    }
                    Ok(Response::Error { code, .. }) if code == "MemoryHandoverQuota" => {
                        blockers.push(participant.issue(
                            RecoveryReason::CheckpointQuota,
                            Some(&evidence),
                            None,
                        ));
                    }
                    _ => {
                        blockers.push(participant.issue(
                            RecoveryReason::HolderUnavailable,
                            Some(&evidence),
                            None,
                        ));
                    }
                }
            } else {
                let request = match logical {
                    Some(checkpoint) => Request::PrepareLogical {
                        writer: participant.writer,
                        target,
                        pin_from: checkpoint.through,
                        checkpoint,
                    },
                    None => Request::PrepareTransfer {
                        writer: participant.writer,
                        target,
                        checkpoint,
                        allow_inexact: participant.exception.is_some(),
                    },
                };
                if !matches!(participant.rpc(&request), Ok(Response::Prepared)) {
                    blockers.push(participant.issue(
                        RecoveryReason::HolderUnavailable,
                        Some(&evidence),
                        None,
                    ));
                }
            }
        }
        if !blockers.is_empty() {
            return Ok(self.blocked(blockers));
        }
        if !accept.iter().all(|issue| {
            preparation
                .participants
                .iter()
                .any(|participant| participant.terminal == issue.terminal)
        }) {
            bail!("an authorized terminal no longer has a viable original process");
        }

        #[cfg(feature = "cold-test-hooks")]
        if std::env::var_os("LYREL_RUNTIME_HANDOVER_TEST_WAIT").is_some() {
            let deadline = Instant::now() + Duration::from_secs(8);
            while !self.root.join("group-fixture-continue").exists() {
                self.check_preparation()?;
                if Instant::now() >= deadline {
                    bail!("group fixture did not release its barrier");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let deadline = Instant::now() + PREPARE_TIMEOUT;
        loop {
            self.check_preparation()?;
            let mut waiting = false;
            let mut total_cost = 0usize;
            for participant in &mut preparation.participants {
                let Ok((evidence, saturated)) = participant.status(target) else {
                    blockers.push(participant.issue(RecoveryReason::HolderUnavailable, None, None));
                    continue;
                };
                if !matches!(evidence.process, Process::Running { .. }) {
                    blockers.push(participant.issue(
                        RecoveryReason::ProcessUnavailable,
                        Some(&evidence),
                        None,
                    ));
                } else if participant.exception.is_none() {
                    let now = Instant::now();
                    let quiet = if participant.logical {
                        true
                    } else {
                        let (head, quiet_since) =
                            participant.observation.get_or_insert((evidence.head, now));
                        if *head != evidence.head {
                            (*head, *quiet_since) = (evidence.head, now);
                        }
                        now.duration_since(*quiet_since) >= QUIET_WINDOW
                    };
                    if let Ok(local) = participant.local.try_lock() {
                        if let Some(mut issue) = local.recovery_issue.clone() {
                            issue.retained = Some(range(&evidence));
                            issue.can_continue = true;
                            blockers.push(issue);
                            continue;
                        }
                        participant.verified = local.position;
                    }
                    let mut caught_up = participant.verified.covers(evidence.head);
                    let mut history_saturated = false;
                    if participant.replay.is_some()
                        && !saturated
                        && caught_up
                        && participant.replay_through(evidence.head, deadline).is_err()
                    {
                        blockers.push(participant.issue(
                            RecoveryReason::MissingOutput,
                            Some(&evidence),
                            None,
                        ));
                        continue;
                    }
                    if let Some(replay) = &mut participant.replay {
                        let used = replay.grid.history_pin_usage();
                        total_cost = total_cost
                            .saturating_add(replay.cost)
                            .saturating_add(used.unwrap_or(allowance));
                        history_saturated = used.is_none() || total_cost > GROUP_ALLOWANCE;
                        caught_up &=
                            replay.at.covers(evidence.head) && replay.at.covers(replay.pin.from);
                        if caught_up {
                            history_saturated |= !replay.grid.history_pin_valid();
                            replay.pin.through = replay.at;
                        }
                    }
                    let reason = if saturated || history_saturated {
                        Some(RecoveryReason::PinnedQuota)
                    } else if !caught_up || !quiet {
                        waiting = true;
                        (Instant::now() >= deadline).then_some(RecoveryReason::TimedOut)
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        blockers.push(participant.issue(reason, Some(&evidence), None));
                    }
                }
            }
            if !blockers.is_empty() {
                return Ok(self.blocked(blockers));
            }
            if !waiting {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // The cold index stays fixed while preparation is active. Check the
        // pages that were readable at its start before publishing a decision.
        for participant in &preparation.participants {
            if participant.cold_pages.is_empty() {
                continue;
            }
            let local = participant.local.lock().unwrap();
            let available = local.grid.cold.as_ref().is_some_and(|cold| {
                participant
                    .cold_pages
                    .iter()
                    .all(|&page| cold.page_readable(page))
            });
            drop(local);
            if !available {
                let evidence = participant.evidence().ok();
                blockers.push(participant.issue(
                    RecoveryReason::MissingOutput,
                    evidence.as_ref(),
                    None,
                ));
            }
        }
        if !blockers.is_empty() {
            return Ok(self.blocked(blockers));
        }

        // Keep the current writer until outstanding saves finish. Once the
        // decision commits, this endpoint is only allowed to serve SSH grids.
        let _saves = self.saves.lock().unwrap();
        let _catalog = self.catalog.lock().unwrap();
        self.check_preparation()?;
        let bare = self.active_bare();
        let draining = !bare.is_empty();
        let previous = if draining { self.drain_record()? } else { None };
        if draining {
            let record = DrainingEndpoint {
                endpoint: self.endpoint.clone(),
                connections: self.name_connections(&bare),
                terminals: bare,
            };
            store::write(&self.root, DRAINING_ENDPOINT, &record)?;
        }
        let decision = Decision {
            version: STATE_VERSION,
            source,
            target,
            terminals: preparation
                .participants
                .iter()
                .map(|participant| participant.terminal)
                .collect(),
            exceptions: accept,
            history: preparation
                .participants
                .iter()
                .filter_map(|participant| participant.replay.as_ref().map(|replay| replay.pin))
                .collect(),
        };
        if let Err(error) = store::write(&self.root, TRANSFER_FILE, &decision) {
            if draining {
                if let Some(previous) = previous {
                    store::write(&self.root, DRAINING_ENDPOINT, &previous)?;
                } else {
                    std::fs::remove_file(self.root.join(DRAINING_ENDPOINT))?;
                }
            }
            return Err(error);
        }
        preparation.committed = true;
        for participant in &mut preparation.participants {
            participant.frozen = false;
        }
        self.transferred.store(true, Release);
        Ok(ClientResponse::Transferred { target })
    }

    fn check_preparation(&self) -> Result<()> {
        if self.cancelled.load(Acquire) || self.stopping.load(Acquire) {
            bail!("Runtime transfer cancelled");
        }
        Ok(())
    }

    fn blocked(&self, blockers: Vec<RecoveryIssue>) -> ClientResponse {
        *self.disclosed.lock().unwrap() = blockers.clone();
        ClientResponse::HandoverBlocked { blockers }
    }
}
