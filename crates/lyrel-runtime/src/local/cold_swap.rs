use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use lyrel_wire::holder::{LOGICAL_CHECKPOINT_VERSION, LogicalCheckpoint, Request, Response};
use lyrel_wire::terminal::Precision;

use super::Local;
use crate::cold::{self, ColdHistory, ColdWriter};
use crate::grid::Grid;

impl Local {
    pub(super) fn swap_idle_history(&mut self) {
        if self.preparing_history || self.grid.history_pin_usage() != Some(0) {
            return;
        }
        let now = Instant::now();
        if now < self.next_cold_attempt {
            return;
        }
        self.next_cold_attempt = now + Duration::from_millis(100);
        let count = self.grid.cold_ready(cold::idle_age());
        if !cold::ready_for_swap(count)
            || !self.logical
            || self.disk.is_none()
            || self.entry.holder_endpoint.is_none()
            || !self.cut.ground()
            || !matches!(self.precision, Precision::Exact)
        {
            return;
        }
        if let Err(error) = self.stage_cold(count).and_then(|()| self.commit_cold()) {
            eprintln!(
                "swapping terminal history {}: {error:#}",
                self.entry.terminal.id
            );
            self.next_cold_attempt = now + Duration::from_secs(2);
        }
    }

    pub(crate) fn begin_history_preparation(&mut self) -> Result<()> {
        self.commit_cold()?;
        if self.cold_pending.is_some() {
            bail!("cold history index commit is still being confirmed");
        }
        // A logical cut skips the queries it already parsed. Confirm their
        // Holder receipts before offering that cut to a successor.
        self.flush_replies()?;
        self.report_rendered()?;
        self.preparing_history = true;
        Ok(())
    }

    fn stage_cold(&mut self, count: usize) -> Result<()> {
        let terminal = self.entry.terminal;
        let pages = self.grid.encode_cold_pages(count);
        if pages.is_empty() {
            return Ok(());
        }
        let Some(state) = self.grid.checkpoint_after_swap(pages.len()) else {
            return Ok(());
        };
        let checkpoint = LogicalCheckpoint {
            version: LOGICAL_CHECKPOINT_VERSION,
            terminal,
            through: self.position,
            state: state.into_boxed_str(),
        };
        if !checkpoint.valid_for(terminal) || Grid::from_checkpoint(&checkpoint.state).is_none() {
            return Ok(());
        }
        if self
            .cold_writer
            .as_ref()
            .is_none_or(|writer| !writer.can_write(pages.len()))
        {
            let Response::ColdWriter(generation) = self.rpc(Request::BeginColdWrite {
                writer: self.writer,
                terminal,
            })?
            else {
                bail!("unexpected Holder cold writer response");
            };
            self.cold_writer = Some(ColdWriter::new(generation)?);
        }
        let root = self.disk.as_ref().unwrap().0.parent().unwrap();
        self.cold_pending = Some(cold::stage(
            root,
            self.cold_writer.as_mut().unwrap(),
            self.grid.cold.as_ref(),
            checkpoint,
            pages,
            self.grid.quota_losses(),
        )?);
        cold::fault(root, "after-page-write");
        Ok(())
    }

    pub(super) fn commit_cold(&mut self) -> Result<()> {
        let Some(pending) = self.cold_pending.as_ref() else {
            return Ok(());
        };
        let writer = self.writer;
        let generation = pending.index.generation;
        let request = Request::CommitCold {
            writer,
            terminal: self.entry.terminal,
            expected: generation - 1,
            index: pending.index.clone(),
            checkpoint: pending.checkpoint.clone(),
        };
        let result = if cold::drop_commit_reply() {
            let mut wire = self.entry.connect_holder()?;
            wire.send(&request)?;
            drop(wire);
            Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into())
        } else {
            self.rpc(request)
        };
        if !matches!(result, Ok(Response::ColdCommitted(actual)) if actual == generation) {
            let Response::Recovery(recovery) = self.rpc(Request::ReadRecovery { writer })? else {
                bail!("unexpected Holder recovery material response");
            };
            let pending = self.cold_pending.as_ref().unwrap();
            if !recovery.cold.as_ref().is_some_and(|index| {
                index.generation == generation && index.pages == pending.index.pages
            }) {
                if result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.downcast_ref::<std::io::Error>().is_some())
                {
                    // The write may have reached the Holder. Keep both copies
                    // and retry the same generation before applying more output.
                    return Ok(());
                }
                let pending = self.cold_pending.take().unwrap();
                cold::remove_pages(
                    self.disk.as_ref().unwrap().0.parent().unwrap(),
                    &pending.created,
                );
                self.cold_writer = None;
                result?;
                bail!("unexpected cold commit response");
            }
        }
        let pending = self.cold_pending.take().unwrap();
        let root = self.disk.as_ref().unwrap().0.parent().unwrap();
        cold::fault(root, "after-index-commit");
        self.grid.cold = ColdHistory::new(root.to_owned(), self.entry.terminal, pending.index);
        self.grid.release_cold_prefix(pending.resident_pages);
        cold::fault(root, "after-resident-release");
        cold::remove_pages(root, &pending.evicted);
        // The Holder's post-swap logical cut is the recoverable baseline.
        self.archive = None;
        self.safe_checkpoint = None;
        self.rev += 1;
        Ok(())
    }
}
