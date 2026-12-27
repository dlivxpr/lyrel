//! Leading + trailing `5ms` per-terminal output coalescer.
//!
//! - First chunk for an idle terminal flushes immediately (leading edge).
//! - Subsequent chunks arriving within `window` (`5ms` default) coalesce into at most one trailing
//!   frame carrying the **last chunk's `revision`**.
//! - Callers invoke mandatory [`TerminalOutputCoalescer::flush_terminal`] before `snapshotReady`,
//!   `titleChange`, and `exit` boundaries to prevent duplicate or dropped bytes across
//!   `revision <= replayRevision`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::framing::PtyBinaryFrame;

/// Default coalescing window (`5ms`).
pub const COALESCE_WINDOW: Duration = Duration::from_millis(5);

struct SlotState {
    last_flush: Option<Instant>,
    pending_data: Vec<u8>,
    pending_revision: u64,
    next_flush_at: Option<Instant>,
}

/// Coalesces raw PTY output chunks per terminal slot with leading + trailing `5ms` semantics.
pub struct TerminalOutputCoalescer {
    window: Duration,
    slots: BTreeMap<u32, SlotState>,
}

impl TerminalOutputCoalescer {
    /// Creates a new coalescer with the given window (use [`COALESCE_WINDOW`] for `5ms`).
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            slots: BTreeMap::new(),
        }
    }

    /// Creates a coalescer configured with the canonical `5ms` window.
    pub fn default_window() -> Self {
        Self::new(COALESCE_WINDOW)
    }

    /// Pushes an incoming PTY output chunk at timestamp `now`.
    ///
    /// Returns `Some(frame)` immediately on the leading edge (when idle and past the prior
    /// window), or `None` when buffered for trailing coalescing.
    pub fn push(&mut self, frame: PtyBinaryFrame, now: Instant) -> Option<PtyBinaryFrame> {
        let state = self.slots.entry(frame.terminal_slot).or_insert(SlotState {
            last_flush: None,
            pending_data: Vec::new(),
            pending_revision: 0,
            next_flush_at: None,
        });

        let window_elapsed = state
            .last_flush
            .is_none_or(|prev| now.saturating_duration_since(prev) >= self.window);

        if state.pending_data.is_empty() && window_elapsed {
            state.last_flush = Some(now);
            state.next_flush_at = None;
            return Some(frame);
        }

        state.pending_data.extend_from_slice(&frame.data);
        // Always carry the LAST chunk's revision so replay deduplication (`rev <= replayRev`) is exact.
        state.pending_revision = frame.revision;
        if state.next_flush_at.is_none() {
            let base = state.last_flush.unwrap_or(now);
            state.next_flush_at = Some(base + self.window);
        }
        None
    }

    /// Emits at most one coalesced trailing frame per terminal whose deadline has arrived at `now`.
    pub fn flush_due(&mut self, now: Instant) -> Vec<PtyBinaryFrame> {
        let mut out = Vec::new();
        for (&slot, state) in &mut self.slots {
            if state.pending_data.is_empty() {
                continue;
            }
            let due = state.next_flush_at.is_some_and(|deadline| now >= deadline);
            if due {
                let data = std::mem::take(&mut state.pending_data);
                let revision = state.pending_revision;
                state.last_flush = Some(now);
                state.next_flush_at = None;
                out.push(PtyBinaryFrame {
                    terminal_slot: slot,
                    revision,
                    data,
                });
            }
        }
        out
    }

    /// Forces immediate flush of any buffered bytes for a single terminal slot.
    pub fn flush_terminal(&mut self, terminal_slot: u32, now: Instant) -> Option<PtyBinaryFrame> {
        let state = self.slots.get_mut(&terminal_slot)?;
        if state.pending_data.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut state.pending_data);
        let revision = state.pending_revision;
        state.last_flush = Some(now);
        state.next_flush_at = None;
        Some(PtyBinaryFrame {
            terminal_slot,
            revision,
            data,
        })
    }

    /// Forces immediate flush of all buffered terminals.
    pub fn flush_all(&mut self, now: Instant) -> Vec<PtyBinaryFrame> {
        let mut out = Vec::new();
        for (&slot, state) in &mut self.slots {
            if state.pending_data.is_empty() {
                continue;
            }
            let data = std::mem::take(&mut state.pending_data);
            let revision = state.pending_revision;
            state.last_flush = Some(now);
            state.next_flush_at = None;
            out.push(PtyBinaryFrame {
                terminal_slot: slot,
                revision,
                data,
            });
        }
        out
    }

    /// Removes state for a closed terminal after returning any remaining buffered bytes.
    pub fn remove_terminal(&mut self, terminal_slot: u32, now: Instant) -> Option<PtyBinaryFrame> {
        let flushed = self.flush_terminal(terminal_slot, now);
        self.slots.remove(&terminal_slot);
        flushed
    }

    /// Returns the earliest pending trailing flush deadline across all terminals.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.slots
            .values()
            .filter(|s| !s.pending_data.is_empty())
            .filter_map(|s| s.next_flush_at)
            .min()
    }

    /// Returns `true` if the specified terminal slot currently has unflushed bytes.
    pub fn has_pending(&self, terminal_slot: u32) -> bool {
        self.slots
            .get(&terminal_slot)
            .is_some_and(|s| !s.pending_data.is_empty())
    }
}
