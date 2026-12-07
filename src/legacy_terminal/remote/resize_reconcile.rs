//! Local speculative resize reflow and PTY size reconciliation (#553).
//!
//! On routes advertising `FEATURE_RESIZE_ECHO`, `PaneConnection::resize`
//! reflows the client grid locally before waiting for the daemon's
//! `DaemonMsg::Size` echo. This state machine is shared between the UI thread
//! (`PaneConnection`) and the reader thread (`FrameReader`) under a strict lock
//! order (`term` -> `reconciler` -> `presentation`) so that:
//! - high-latency remote drags display locally reflowed content immediately;
//! - pre-confirmation `DaemonMsg::Output` still parses at the confirmed PTY
//!   geometry and then restores the local speculative geometry;
//! - superseded intermediate `DaemonMsg::Size` echoes during a continuous drag
//!   never snap the viewport backwards;
//! - once the final confirmed `DaemonMsg::Size` arrives, wrapped lines, prompt
//!   handback, cursor position, and rows/cols match the confirmed PTY state.

use std::collections::VecDeque;

use crate::legacy_terminal::size::{MIN_COLUMNS, MIN_SCREEN_LINES, TermSize};

/// Bound on tracked in-flight resize requests during a sustained drag over a
/// stalled link. Older superseded entries drop from the front if exceeded.
const MAX_IN_FLIGHT_RESIZES: usize = 64;

fn clamp_size(size: TermSize) -> TermSize {
    TermSize::new(size.cols.max(MIN_COLUMNS), size.rows.max(MIN_SCREEN_LINES))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpeculativeReflow {
    /// Target geometry currently applied (or intended) on the local grid.
    size: TermSize,
    /// True while `FrameReader` has temporarily reverted `term` to `confirmed`
    /// to parse pre-confirmation `DaemonMsg::Output` or replay frames.
    reverted_for_output: bool,
    /// When the first local reflow away from `confirmed` occurred at a shell
    /// prompt (non-ConPTY, non-alt-screen), how many rows below the wrapped
    /// line's start the cursor sat at `confirmed`. Preserved so prompt handback
    /// on `DaemonMsg::Size` matches what the shell's `SIGWINCH` redraw expects.
    prompt_rows_up: Option<usize>,
    /// `term.grid.history_size()` at the moment we left `confirmed`, so a
    /// ConPTY revert knows how many rows were pushed into history by shrinking.
    history_at_confirmed: usize,
}

/// What `FrameReader` should do when a `DaemonMsg::Size` frame arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SizeAction {
    /// Replay segment geometry: always apply directly at stream position.
    Replay(TermSize),
    /// An intermediate echo superseded by a newer in-flight resize. Update
    /// `confirmed`, and only touch `term` if it is currently reverted for
    /// pre-confirmation output parsing.
    Superseded {
        new_size: TermSize,
        grid_is_reverted: bool,
    },
    /// The latest in-flight resize is now confirmed by the daemon.
    Confirm {
        old_confirmed: TermSize,
        new_size: TermSize,
        was_reverted: bool,
        prompt_rows_up: Option<usize>,
    },
    /// An unsolicited/external `DaemonMsg::Size` (no in-flight resize pending).
    ApplyAuthoritative(TermSize),
}

pub(crate) struct ResizeReconciler {
    confirmed: TermSize,
    in_flight: VecDeque<TermSize>,
    speculative: Option<SpeculativeReflow>,
}

impl ResizeReconciler {
    pub(crate) fn new(initial: TermSize) -> Self {
        Self {
            confirmed: clamp_size(initial),
            in_flight: VecDeque::new(),
            speculative: None,
        }
    }

    pub(crate) fn reset(&mut self, size: TermSize) {
        self.confirmed = clamp_size(size);
        self.in_flight.clear();
        self.speculative = None;
    }

    pub(crate) fn confirmed_size(&self) -> TermSize {
        self.confirmed
    }

    pub(crate) fn is_pending(&self) -> bool {
        !self.in_flight.is_empty() || self.speculative.is_some()
    }

    pub(crate) fn has_speculative(&self) -> bool {
        self.speculative.is_some()
    }

    pub(crate) fn needs_confirmation(&self, desired: TermSize) -> bool {
        let desired = clamp_size(desired);
        self.confirmed != desired || !self.in_flight.is_empty()
    }

    /// Record an immediate (non-echoing route) resize where no daemon echo is
    /// expected.
    pub(crate) fn mark_immediate(&mut self, target: TermSize) {
        self.confirmed = clamp_size(target);
        self.in_flight.clear();
        self.speculative = None;
    }

    /// Record a speculative local reflow on an echoing route right after
    /// `PaneConnection::resize` reflowed `term` locally and before sending
    /// `ClientMsg::Resize`.
    pub(crate) fn begin_local_reflow(
        &mut self,
        target: TermSize,
        prompt_rows_up: Option<usize>,
        history_at_confirmed: usize,
        reset_in_flight: bool,
    ) {
        let target = clamp_size(target);
        if reset_in_flight {
            self.in_flight.clear();
        }
        if self.in_flight.len() >= MAX_IN_FLIGHT_RESIZES {
            self.in_flight.pop_front();
        }
        self.in_flight.push_back(target);

        let (kept_prompt_rows, kept_history) = match self.speculative {
            Some(prev) => (prev.prompt_rows_up, prev.history_at_confirmed),
            None => (prompt_rows_up, history_at_confirmed),
        };
        self.speculative = Some(SpeculativeReflow {
            size: target,
            reverted_for_output: false,
            prompt_rows_up: kept_prompt_rows,
            history_at_confirmed: kept_history,
        });
    }

    /// Called by `FrameReader` before parsing `out_batch`. If a speculative
    /// reflow is active and has not yet been reverted, marks it reverted and
    /// returns `(confirmed_size, history_at_confirmed)` so the caller can
    /// temporarily restore `confirmed_size` before parsing old-width bytes.
    pub(crate) fn take_revert_for_output(&mut self) -> Option<(TermSize, usize)> {
        let spec = self.speculative.as_mut()?;
        if spec.reverted_for_output {
            return None;
        }
        spec.reverted_for_output = true;
        Some((self.confirmed, spec.history_at_confirmed))
    }

    /// Called by `FrameReader` after draining available frames when `term` was
    /// reverted for pre-confirmation output and confirmation still has not
    /// arrived. Returns the speculative target size to re-apply locally.
    pub(crate) fn pending_restore_size(&self) -> Option<TermSize> {
        let spec = self.speculative?;
        spec.reverted_for_output.then_some(spec.size)
    }

    /// Completes the local speculative restore after pre-confirmation output
    /// finished parsing at `confirmed`, refreshing the baseline from the
    /// updated confirmed grid.
    pub(crate) fn finish_restore_after_output(
        &mut self,
        prompt_rows_up: Option<usize>,
        history_at_confirmed: usize,
    ) {
        if let Some(spec) = self.speculative.as_mut() {
            spec.reverted_for_output = false;
            spec.prompt_rows_up = prompt_rows_up;
            spec.history_at_confirmed = history_at_confirmed;
        }
    }

    /// Advances reconciliation on `DaemonMsg::Size`.
    pub(crate) fn on_daemon_size(&mut self, raw_size: TermSize, replaying: bool) -> SizeAction {
        let new_size = clamp_size(raw_size);

        if let Some(idx) = self.in_flight.iter().position(|&sz| sz == new_size) {
            self.in_flight.drain(..=idx);
            let old_confirmed = std::mem::replace(&mut self.confirmed, new_size);
            if self.in_flight.is_empty() {
                let spec = self.speculative.take();
                return SizeAction::Confirm {
                    old_confirmed,
                    new_size,
                    was_reverted: spec.is_none_or(|s| s.reverted_for_output),
                    prompt_rows_up: spec.and_then(|s| s.prompt_rows_up),
                };
            }
            return SizeAction::Superseded {
                new_size,
                grid_is_reverted: self
                    .speculative
                    .as_ref()
                    .is_some_and(|s| s.reverted_for_output),
            };
        }

        if replaying {
            self.confirmed = new_size;
            if let Some(spec) = self.speculative.as_mut() {
                spec.reverted_for_output = true;
            }
            return SizeAction::Replay(new_size);
        }

        if self.in_flight.is_empty() {
            self.confirmed = new_size;
            self.speculative = None;
            SizeAction::ApplyAuthoritative(new_size)
        } else {
            self.confirmed = new_size;
            SizeAction::Superseded {
                new_size,
                grid_is_reverted: self
                    .speculative
                    .as_ref()
                    .is_some_and(|s| s.reverted_for_output),
            }
        }
    }
}
