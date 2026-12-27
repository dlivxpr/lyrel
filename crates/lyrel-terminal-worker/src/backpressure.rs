//! Multi-tier backpressure isolation for `lyrel-terminal-worker`:
//! 1. **Worker socket backlog `> 4 MiB`**: drop ONLY the stalled controller (PTY keeps running).
//! 2. **Viewer replay live-tail cap `4 MiB`**: drop ONLY the overflowing viewer (sibling terminals
//!    and viewers remain unaffected); discard `revision <= replayRevision` to avoid duplicates.
//! 3. **Slow client catch-up (`> 256 KiB` output AND `> 4 MiB` queued)**: discard stale live output
//!    and switch to a catch-up replay (`500` trailing history lines + current screen).

use std::collections::VecDeque;

use crate::framing::PtyBinaryFrame;
use crate::vt::DEFAULT_CATCHUP_HISTORY_LINES;

/// Hard backlog cap for controller socket queues and viewer replay live-tail buffers (`4 MiB`).
pub const BACKPRESSURE_LIMIT_BYTES: usize = 4 * 1024 * 1024;

/// Output backlog threshold that, combined with `> 4 MiB` total queued, triggers catch-up replay (`256 KiB`).
pub const SLOW_CLIENT_OUTPUT_THRESHOLD_BYTES: usize = 256 * 1024;

/// Outcome of pushing a live PTY output frame into a viewer's replay live-tail buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveTailPushOutcome {
    /// Frame was already covered by the snapshot (`revision <= replayRevision`) and discarded.
    Deduplicated,
    /// Frame was buffered for emission immediately after `ReplayEnd` / `Restore`.
    Buffered,
    /// Live-tail buffer exceeded `4 MiB`; caller must disconnect ONLY this viewer.
    OverflowDropViewer,
}

/// Per-viewer live-tail buffer active while a replay snapshot is being emitted.
#[derive(Debug)]
pub struct ReplayLiveTail {
    replay_revision: u64,
    cap_bytes: usize,
    buffered_bytes: usize,
    frames: VecDeque<PtyBinaryFrame>,
}

impl ReplayLiveTail {
    /// Creates a new live-tail buffer capturing only frames strictly newer than `replay_revision`.
    pub fn new(replay_revision: u64, cap_bytes: usize) -> Self {
        Self {
            replay_revision,
            cap_bytes,
            buffered_bytes: 0,
            frames: VecDeque::new(),
        }
    }

    /// Creates a live-tail buffer using the canonical `4 MiB` cap.
    pub fn default_cap(replay_revision: u64) -> Self {
        Self::new(replay_revision, BACKPRESSURE_LIMIT_BYTES)
    }

    /// Revision boundary already captured in the replay snapshot.
    pub fn replay_revision(&self) -> u64 {
        self.replay_revision
    }

    /// Current buffered byte total.
    pub fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    /// Current buffered frame count.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Returns `true` if no live-tail frames are buffered.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Attempts to buffer one live PTY output frame arriving while replay is in flight.
    pub fn push(&mut self, frame: PtyBinaryFrame) -> LiveTailPushOutcome {
        if frame.revision <= self.replay_revision {
            return LiveTailPushOutcome::Deduplicated;
        }
        let next_bytes = self.buffered_bytes.saturating_add(frame.data.len());
        if next_bytes > self.cap_bytes {
            return LiveTailPushOutcome::OverflowDropViewer;
        }
        self.buffered_bytes = next_bytes;
        self.frames.push_back(frame);
        LiveTailPushOutcome::Buffered
    }

    /// Drains all buffered live-tail frames in FIFO order once replay emission completes.
    pub fn drain_all(&mut self) -> Vec<PtyBinaryFrame> {
        self.buffered_bytes = 0;
        self.frames.drain(..).collect()
    }
}

/// Decision returned by [`SlowClientTracker::record_output`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowClientDecision {
    /// Continue normal live streaming.
    Normal,
    /// Client crossed `> 256 KiB` output AND `> 4 MiB` queued; switch to catch-up replay with
    /// `history_lines` (`500` by default) + current screen.
    TriggerCatchUp {
        /// Number of trailing scrollback lines to include in the catch-up replay.
        history_lines: usize,
    },
}

/// Detects slow client viewers whose pending output exceeds `256 KiB` AND total queued backlog
/// exceeds `4 MiB`, instructing the caller to drop stale frames and emit a `500`-line catch-up
/// replay instead.
#[derive(Debug, Clone)]
pub struct SlowClientTracker {
    output_threshold_bytes: usize,
    queue_threshold_bytes: usize,
    catchup_history_lines: usize,
    pending_output_bytes: usize,
    total_queued_bytes: usize,
}

impl Default for SlowClientTracker {
    fn default() -> Self {
        Self::new(
            SLOW_CLIENT_OUTPUT_THRESHOLD_BYTES,
            BACKPRESSURE_LIMIT_BYTES,
            DEFAULT_CATCHUP_HISTORY_LINES,
        )
    }
}

impl SlowClientTracker {
    /// Creates a slow-client catch-up policy with explicit thresholds.
    pub fn new(
        output_threshold_bytes: usize,
        queue_threshold_bytes: usize,
        catchup_history_lines: usize,
    ) -> Self {
        Self {
            output_threshold_bytes,
            queue_threshold_bytes,
            catchup_history_lines,
            pending_output_bytes: 0,
            total_queued_bytes: 0,
        }
    }

    /// Current pending output bytes counted for this client.
    pub fn pending_output_bytes(&self) -> usize {
        self.pending_output_bytes
    }

    /// Current total queued bytes counted for this client.
    pub fn total_queued_bytes(&self) -> usize {
        self.total_queued_bytes
    }

    /// Records non-output queued bytes (e.g. control frames, replay chunks).
    pub fn record_queued(&mut self, bytes: usize) {
        self.total_queued_bytes = self.total_queued_bytes.saturating_add(bytes);
    }

    /// Records drained non-output bytes.
    pub fn drain_queued(&mut self, bytes: usize) {
        self.total_queued_bytes = self.total_queued_bytes.saturating_sub(bytes);
    }

    /// Records drained PTY output bytes.
    pub fn drain_output(&mut self, bytes: usize) {
        self.pending_output_bytes = self.pending_output_bytes.saturating_sub(bytes);
        self.total_queued_bytes = self.total_queued_bytes.saturating_sub(bytes);
    }

    /// Checks whether thresholds are exceeded right now.
    pub fn should_catch_up(&self) -> bool {
        self.pending_output_bytes > self.output_threshold_bytes
            && self.total_queued_bytes > self.queue_threshold_bytes
    }

    /// Records an incoming PTY output frame of `bytes` and returns whether to switch to catch-up replay.
    pub fn record_output(&mut self, bytes: usize) -> SlowClientDecision {
        self.pending_output_bytes = self.pending_output_bytes.saturating_add(bytes);
        self.total_queued_bytes = self.total_queued_bytes.saturating_add(bytes);
        if self.should_catch_up() {
            SlowClientDecision::TriggerCatchUp {
                history_lines: self.catchup_history_lines,
            }
        } else {
            SlowClientDecision::Normal
        }
    }

    /// Resets pending output bytes after stale live output has been cleared for catch-up replay.
    pub fn reset_for_catchup(&mut self) {
        self.total_queued_bytes = self
            .total_queued_bytes
            .saturating_sub(self.pending_output_bytes);
        self.pending_output_bytes = 0;
    }
}

/// Queue push result enforcing Tier 1 controller socket backlog (`> 4 MiB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuePushResult {
    /// Frame was accepted into the bounded outbound queue.
    Enqueued,
    /// Queue already closed or stalled backlog exceeded `4 MiB`; controller must disconnect.
    OverflowDisconnect,
}

/// Bounded outbound queue tracking exact serialized byte backlog for one controller connection.
#[derive(Debug)]
pub struct BoundedByteQueue<T> {
    cap_bytes: usize,
    queued_bytes: usize,
    closed: bool,
    items: VecDeque<(T, usize)>,
}

impl<T> BoundedByteQueue<T> {
    /// Creates a new bounded byte queue with the given hard cap.
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            cap_bytes,
            queued_bytes: 0,
            closed: false,
            items: VecDeque::new(),
        }
    }

    /// Current total bytes awaiting socket flush.
    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    /// Current item count in the queue.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` if no items are queued.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Returns `true` if closed (either gracefully or due to overflow disconnect).
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Attempts to enqueue `item` with estimated wire byte size `byte_len`.
    ///
    /// Strictly rejects and closes the queue when `queued_bytes + byte_len > cap_bytes`.
    pub fn push(&mut self, item: T, byte_len: usize) -> QueuePushResult {
        if self.closed {
            return QueuePushResult::OverflowDisconnect;
        }
        let next = self.queued_bytes.saturating_add(byte_len);
        if next > self.cap_bytes {
            self.closed = true;
            self.items.clear();
            self.queued_bytes = 0;
            return QueuePushResult::OverflowDisconnect;
        }
        self.queued_bytes = next;
        self.items.push_back((item, byte_len));
        QueuePushResult::Enqueued
    }

    /// Pops the oldest queued item and deducts its byte size.
    pub fn pop(&mut self) -> Option<(T, usize)> {
        let (item, byte_len) = self.items.pop_front()?;
        self.queued_bytes = self.queued_bytes.saturating_sub(byte_len);
        Some((item, byte_len))
    }

    /// Removes all queued items matching `predicate` and returns the freed byte count.
    pub fn retain_items<F>(&mut self, mut keep: F) -> usize
    where
        F: FnMut(&T) -> bool,
    {
        let mut freed = 0usize;
        self.items.retain(|(item, byte_len)| {
            if keep(item) {
                true
            } else {
                freed = freed.saturating_add(*byte_len);
                false
            }
        });
        self.queued_bytes = self.queued_bytes.saturating_sub(freed);
        freed
    }

    /// Closes the queue gracefully (preserving already queued frames for final flush).
    pub fn close_graceful(&mut self) {
        self.closed = true;
    }

    /// Immediately closes the queue and drops all buffered frames.
    pub fn close_drop(&mut self) {
        self.closed = true;
        self.items.clear();
        self.queued_bytes = 0;
    }
}
