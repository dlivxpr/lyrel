use std::collections::HashSet;
use std::sync::atomic::Ordering::{Acquire, Release};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use lyrel_transport::{DRAINING_ENDPOINT, DrainingEndpoint};
use lyrel_wire::holder::{Decision, Evidence, Position, Request, Response, TRANSFER_FILE, Writer};
use lyrel_wire::terminal::{
    ClientResponse, HistoryRange, Process, RecoveryIssue, RecoveryReason, STATE_VERSION, Terminal,
};
use uuid::Uuid;

use crate::{
    Runtime,
    local::{Entry, Local},
    store,
};

const PREPARE_TIMEOUT: Duration = Duration::from_millis(650);
const QUIET_WINDOW: Duration = Duration::from_millis(100);

struct Participant {
    terminal: Terminal,
    entry: Entry,
    writer: Writer,
    local: Arc<Mutex<Local>>,
    observation: Option<(Position, Instant)>,
    logical: bool,
    verified: Position,
    exception: Option<RecoveryIssue>,
}

impl Participant {
    fn rpc(&self, request: &Request) -> Result<Response> {
        let mut wire = self.entry.connect_holder()?;
        wire.send(request)?;
        Ok(wire.recv()?)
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
        for (id, handle) in handles {
            self.check_preparation()?;
            let local = handle.lock().unwrap();
            if matches!(
                local.process,
                Process::Exited { .. } | Process::HolderLost { .. }
            ) {
                continue;
            }
            let participant = Participant {
                terminal: id,
                entry: local.entry.clone(),
                writer: local.writer,
                local: handle.clone(),
                observation: None,
                logical: local.logical_enabled(),
                verified: local.position,
                exception: accept.iter().find(|issue| issue.terminal == id).cloned(),
            };
            let known_issue = local.recovery_issue.clone();
            let exact = participant.exception.is_none();
            let logical = (exact && participant.logical)
                .then(|| local.logical_checkpoint())
                .flatten();
            let checkpoint = (exact && !participant.logical)
                .then(|| local.checkpoint())
                .flatten();
            let at = logical
                .as_ref()
                .map(|checkpoint| checkpoint.through)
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
                if participant.logical && logical.is_none() {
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
                    let reason = if participant.logical {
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
            preparation.participants.push(participant);
            let participant = preparation.participants.last().unwrap();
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

        let deadline = Instant::now() + PREPARE_TIMEOUT;
        loop {
            self.check_preparation()?;
            let mut waiting = false;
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
                    let (head, quiet_since) =
                        participant.observation.get_or_insert((evidence.head, now));
                    if *head != evidence.head {
                        (*head, *quiet_since) = (evidence.head, now);
                    }
                    if let Ok(local) = participant.local.try_lock() {
                        if let Some(mut issue) = local.recovery_issue.clone() {
                            issue.retained = Some(range(&evidence));
                            issue.can_continue = true;
                            blockers.push(issue);
                            continue;
                        }
                        participant.verified = local.position;
                    }
                    let caught_up = participant.verified.covers(evidence.head);
                    let reason = if saturated {
                        Some(RecoveryReason::PinnedQuota)
                    } else if !caught_up
                        || (!participant.logical && now.duration_since(*quiet_since) < QUIET_WINDOW)
                    {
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
