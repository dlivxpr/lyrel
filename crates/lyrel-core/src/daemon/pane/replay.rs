//! 负责有界回放字节、几何分段与截断处的终端模式，不编排 pane 会话状态。

use std::collections::VecDeque;

use crate::core::term_modes::TerminalModes;
use crate::daemon::protocol::{
    CatchUpPayload, DaemonMsg, HistoryPage, HistorySegment, ViewportCheckpoint, WinSize,
};

pub(super) const RING_CAP: usize = 8 * 1024 * 1024;
pub(super) const MIN_RING_CAP: usize = 64 * 1024;
pub(super) const MAX_RING_CAP: usize = 32 * 1024 * 1024;
pub(super) const DEFAULT_VIEWPORT_CHECKPOINT_BYTES: usize = 32 * 1024;
pub(super) const MAX_HISTORY_PAGE_BYTES: usize = 256 * 1024;
const MAX_RING_SEGMENTS: usize = 64;

fn configured_ring_cap() -> usize {
    std::env::var("LYREL_HISTORY_CAP_BYTES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|v| v.clamp(MIN_RING_CAP, MAX_RING_CAP))
        .unwrap_or(RING_CAP)
}

pub(super) struct ReplayRing {
    segments: VecDeque<RingSegment>,
    len: usize,
    /// Bounded, extensible byte capacity for retained live history.
    cap: usize,
    /// Stream sequence number (cumulative byte offset) of the oldest byte
    /// currently retained in `segments`. Advances monotonically on eviction.
    oldest_seq: u64,
    /// Bytes ever appended, never reset — the mark the scrollback writer uses to
    /// tell a ring that has moved from one that has not. Comparing lengths would
    /// not do it: a ring at its cap stays exactly `cap` long no matter how
    /// much output flows through it, which is precisely the busy pane whose
    /// snapshot is most stale.
    appended: u64,
    /// Where the front of the ring stands in the escape grammar: every
    /// evicted byte is folded through it, so it is the state a parser that had
    /// read the whole stream would be in at the first byte still held.
    head: HeadCut,
    /// The terminal state at the same point: every evicted byte is folded
    /// through this too, so it holds what a client replaying the ring has to
    /// be put in before the first byte still held. See
    /// [`TerminalModes::replay_prelude`].
    head_modes: TerminalModes,
    /// Whether the ring's in-memory bytes have been reclaimed after persisting
    /// the scrollback snapshot to disk. Rehydrated transparently on wake.
    reclaimed: bool,
}

struct RingSegment {
    size: WinSize,
    bytes: VecDeque<u8>,
}

impl RingSegment {
    fn empty(size: WinSize) -> Self {
        Self {
            size,
            bytes: VecDeque::new(),
        }
    }

    fn to_vec(&self) -> Vec<u8> {
        let (a, b) = self.bytes.as_slices();
        let mut out = Vec::with_capacity(self.bytes.len());
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        out
    }
}

/// Just enough of the VT escape grammar to tell whether a byte stands inside a
/// sequence — the state transitions `vte` makes, minus everything it
/// dispatches. A string (OSC, DCS, SOS, PM, APC) ends at an `ESC`, which also
/// opens whatever follows it (a `\` makes that ST); an OSC also ends at BEL;
/// CAN and SUB abort anything.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum HeadCut {
    #[default]
    Ground,
    Esc,
    EscIntermediate,
    Csi,
    Str {
        osc: bool,
    },
}

impl HeadCut {
    fn step(&mut self, b: u8) {
        *self = match (*self, b) {
            (_, 0x18 | 0x1a) => Self::Ground,
            (_, 0x1b) => Self::Esc,
            (Self::Ground, _) => Self::Ground,
            (Self::Esc, b'[') => Self::Csi,
            (Self::Esc, b']') => Self::Str { osc: true },
            (Self::Esc, b'P' | b'X' | b'^' | b'_') => Self::Str { osc: false },
            (Self::Esc | Self::EscIntermediate, 0x20..=0x2f) => Self::EscIntermediate,
            // C0 controls execute without ending the sequence, as in `vte`.
            (state @ (Self::Esc | Self::EscIntermediate | Self::Csi), 0x00..=0x1f | 0x7f) => state,
            (Self::Esc | Self::EscIntermediate, _) => Self::Ground,
            (Self::Csi, 0x40..=0x7e) => Self::Ground,
            (Self::Csi, _) => Self::Csi,
            (Self::Str { osc: true }, 0x07) => Self::Ground,
            (state @ Self::Str { .. }, _) => state,
        };
    }

    fn fold(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.step(b);
        }
    }

    /// Whether a replay could start at `next`: outside every sequence, and not
    /// on a UTF-8 continuation byte, which never begins a character.
    fn at_boundary(self, next: u8) -> bool {
        self == Self::Ground && !(0x80..=0xbf).contains(&next)
    }
}

// Both integrated shells and passive cmd prompts use explicit stream boundaries;
// output text and translated restore banners are never guessed from their words.
/// Prompt decoration alone is not a previous screen worth restoring. Keep
/// startup output, input echoes, command output and asynchronous output after
/// B; only text between the shell's A/B marks is known to be a prompt.
pub(crate) fn has_restorable_output(segments: &[crate::daemon::scrollback::Segment]) -> bool {
    let mut marks = crate::core::osc::OscTokenizer::new(&[b"133", b"777"]);
    let mut grammar = HeadCut::default();
    let mut in_prompt = false;
    for segment in segments {
        let mut offset = 0;
        let mut meaningful = false;
        let mut scan = |bytes: &[u8], in_prompt: bool| {
            for &byte in bytes {
                meaningful |= !in_prompt
                    && grammar == HeadCut::Ground
                    && byte >= 0x20
                    && byte != 0x7f
                    && !byte.is_ascii_whitespace();
                grammar.step(byte);
            }
        };
        marks.feed_at(&segment.bytes, |end, payload| {
            scan(&segment.bytes[offset..end], in_prompt);
            offset = end;
            match payload {
                b"777;lyrel-prompt;A" => in_prompt = true,
                b"777;lyrel-prompt;B" => in_prompt = false,
                _ => match payload.strip_prefix(b"133;").and_then(|p| p.first()) {
                    Some(b'A') => in_prompt = true,
                    Some(b'B' | b'C' | b'D') => in_prompt = false,
                    _ => {}
                },
            }
        });
        scan(&segment.bytes[offset..], in_prompt);
        if meaningful {
            return true;
        }
    }
    false
}

impl ReplayRing {
    /// 自创建以来实际追加的字节标记，不计入恢复时提供的种子。
    pub(super) fn appended_mark(&self) -> u64 {
        self.appended
    }

    /// 仅序列化已逐出字节留下的模式，供进程接管沿用原有格式。
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(super) fn head_restore_bytes(&self) -> Option<Vec<u8>> {
        self.head_modes.restore_bytes()
    }

    /// 只补齐保留字节无法自行恢复的终端模式。
    pub(super) fn replay_prelude(&self, modes: &TerminalModes) -> Option<Vec<u8>> {
        modes.replay_prelude(&self.head_modes, &self.modes())
    }

    pub(super) fn new(size: WinSize) -> Self {
        Self::with_capacity(size, configured_ring_cap())
    }

    pub(super) fn with_capacity(size: WinSize, cap: usize) -> Self {
        Self {
            segments: VecDeque::from([RingSegment::empty(size)]),
            len: 0,
            cap: cap.clamp(1, MAX_RING_CAP),
            oldest_seq: 0,
            appended: 0,
            head: HeadCut::default(),
            head_modes: TerminalModes::new(),
            reclaimed: false,
        }
    }

    pub(super) fn is_reclaimed(&self) -> bool {
        self.reclaimed
    }

    pub(super) fn resident_bytes(&self) -> usize {
        self.len
    }

    /// Release all in-memory output bytes after their scrollback snapshot has
    /// been safely persisted to disk. Sequence numbers, appended mark, tail
    /// geometry, and head modes stay continuous.
    pub(super) fn reclaim_to_disk(&mut self) -> usize {
        let freed = self.len;
        let tail_size = self
            .segments
            .back()
            .map(|seg| seg.size)
            .expect("ring always has a tail");
        let end_seq = self.current_seq();
        for seg in self.segments.drain(..) {
            let (a, b) = seg.bytes.as_slices();
            self.head.fold(a);
            self.head.fold(b);
            self.head_modes.feed(a);
            self.head_modes.feed(b);
        }
        self.segments = VecDeque::from([RingSegment::empty(tail_size)]);
        self.segments.shrink_to_fit();
        self.len = 0;
        self.oldest_seq = end_seq;
        self.reclaimed = true;
        freed
    }

    /// Rehydrate a reclaimed ring from its persisted disk snapshot without
    /// perturbing `current_seq()` or `appended_mark()`.
    pub(super) fn restore_from_disk(
        &mut self,
        mut segments: Vec<crate::daemon::scrollback::Segment>,
    ) {
        if !self.reclaimed {
            return;
        }
        self.reclaimed = false;
        let tail_size = self
            .segments
            .back()
            .map(|seg| seg.size)
            .expect("ring always has a tail");
        let end_seq = self.current_seq();
        if segments.is_empty() {
            return;
        }
        crate::daemon::scrollback::trim_to(&mut segments, self.cap);
        let mut new_segments = VecDeque::with_capacity(segments.len() + 1);
        let mut total = 0usize;
        for seg in segments {
            if seg.bytes.is_empty() {
                continue;
            }
            total += seg.bytes.len();
            new_segments.push_back(RingSegment {
                size: seg.size,
                bytes: seg.bytes.into(),
            });
        }
        if new_segments.is_empty() {
            return;
        }
        if new_segments.back().is_some_and(|seg| seg.size != tail_size) {
            new_segments.push_back(RingSegment::empty(tail_size));
        }
        self.segments = new_segments;
        self.len = total;
        self.oldest_seq = end_seq.saturating_sub(total as u64);
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.cap
    }

    #[cfg(test)]
    pub(super) fn set_capacity(&mut self, cap: usize) {
        self.cap = cap.clamp(MIN_RING_CAP, MAX_RING_CAP);
        let overflow = self.len.saturating_sub(self.cap);
        if overflow > 0 {
            self.evict(overflow);
        }
    }

    pub(super) fn oldest_seq(&self) -> u64 {
        self.oldest_seq
    }

    pub(super) fn current_seq(&self) -> u64 {
        self.oldest_seq.saturating_add(self.len as u64)
    }

    /// A ring that starts with output some earlier pane produced.
    ///
    /// Used when a pane is restored from disk: the saved segments go in ahead
    /// of anything the new shell writes, so a client attaching sees the screen
    /// it lost and then the new prompt below it. The seeded bytes are counted
    /// into `len` — they are subject to the same cap as live output, and the
    /// cap is far above what a snapshot can hold — but not into `appended`,
    /// which exists to answer "has this pane produced anything since the last
    /// snapshot?" and would otherwise answer yes for a pane that never ran.
    pub(super) fn seeded(segments: Vec<crate::daemon::scrollback::Segment>, size: WinSize) -> Self {
        let mut ring = Self::new(size);
        if segments.is_empty() {
            return ring;
        }
        ring.segments.clear();
        for seg in segments {
            ring.len += seg.bytes.len();
            ring.segments.push_back(RingSegment {
                size: seg.size,
                bytes: seg.bytes.into(),
            });
        }
        // Whatever the shell writes from here was written at *this* pane's
        // size, which is not necessarily the size the snapshot was taken at.
        ring.resize(size);
        ring
    }

    /// A ring carried across a handoff, with the pane's modes folded back
    /// from it: `head` is the carried [`Self::head_modes`], and the pane's
    /// modes are that plus every byte the ring still holds.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(super) fn adopted(
        segments: Vec<crate::daemon::scrollback::Segment>,
        size: WinSize,
        head: Option<&[u8]>,
    ) -> (Self, TerminalModes) {
        let mut ring = Self::seeded(segments, size);
        if let Some(bytes) = head {
            ring.head_modes.feed(bytes);
        }
        let modes = ring.modes_from(ring.head_modes.clone());
        (ring, modes)
    }

    /// The geometry new output would be recorded at.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(super) fn tail_size(&self) -> WinSize {
        self.segments
            .back()
            .map(|seg| seg.size)
            .expect("ring always has a tail")
    }

    /// Full live history for Unix process handoff, not disk persistence.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(super) fn snapshot(&self) -> Vec<crate::daemon::scrollback::Segment> {
        self.segments
            .iter()
            .filter(|seg| !seg.bytes.is_empty())
            .map(|seg| crate::daemon::scrollback::Segment {
                size: seg.size,
                bytes: seg.to_vec(),
            })
            .collect()
    }

    /// Copy the same byte suffix as `snapshot` followed by `trim_to`, without
    /// allocating the discarded live history. Storage deliberately keeps its
    /// existing raw-byte cut; live replay's escape/UTF-8 boundary is unchanged.
    pub(super) fn persistence_snapshot(&self) -> Vec<crate::daemon::scrollback::Segment> {
        let mut skip = self
            .len
            .saturating_sub(crate::daemon::scrollback::SNAPSHOT_CAP);
        let mut segments = Vec::new();
        for seg in &self.segments {
            if seg.bytes.is_empty() {
                continue;
            }
            if skip >= seg.bytes.len() {
                skip -= seg.bytes.len();
                continue;
            }
            let (a, b) = seg.bytes.as_slices();
            let mut bytes = Vec::with_capacity(seg.bytes.len() - skip);
            bytes.extend_from_slice(&a[skip.min(a.len())..]);
            bytes.extend_from_slice(&b[skip.saturating_sub(a.len())..]);
            segments.push(crate::daemon::scrollback::Segment {
                size: seg.size,
                bytes,
            });
            skip = 0;
        }
        segments
    }

    fn tail(&mut self) -> &mut RingSegment {
        self.segments.back_mut().expect("ring always has a tail")
    }

    /// The size the pane is at now: the newest segment's.
    pub(super) fn size(&self) -> WinSize {
        self.segments.back().expect("ring always has a tail").size
    }

    pub(super) fn resize(&mut self, size: WinSize) {
        let tail = self.tail();
        if tail.size == size {
            return;
        }
        if tail.bytes.is_empty() {
            tail.size = size;
            return;
        }
        if self.segments.len() >= MAX_RING_SEGMENTS {
            let old = self.segments.pop_front().expect("len >= cap");
            let head = self.segments.front_mut().expect("cap >= 2");
            let mut merged = old.bytes;
            merged.extend(head.bytes.drain(..));
            head.bytes = merged;
        }
        self.segments.push_back(RingSegment::empty(size));
    }

    pub(super) fn append(&mut self, bytes: &[u8]) {
        self.appended = self.appended.saturating_add(bytes.len() as u64);
        if bytes.len() >= self.cap {
            let size = self.tail().size;
            let evicted_old = self.len as u64;
            // Everything held goes, and so does the front of `bytes`; both
            // still pass through `head` so it knows where the kept part begins.
            for seg in self.segments.drain(..) {
                let (a, b) = seg.bytes.as_slices();
                self.head.fold(a);
                self.head.fold(b);
                self.head_modes.feed(a);
                self.head_modes.feed(b);
            }
            let kept = bytes.len() - self.cap;
            self.head.fold(&bytes[..kept]);
            self.head_modes.feed(&bytes[..kept]);
            self.oldest_seq = self
                .oldest_seq
                .saturating_add(evicted_old)
                .saturating_add(kept as u64);
            let mut tail = RingSegment::empty(size);
            tail.bytes.extend(&bytes[kept..]);
            self.segments.push_back(tail);
            self.len = self.cap;
            self.evict(0);
            return;
        }
        self.tail().bytes.extend(bytes);
        self.len += bytes.len();
        let overflow = self.len.saturating_sub(self.cap);
        if overflow > 0 {
            self.evict(overflow);
        }
    }

    /// Drop `n` bytes from the front, then keep dropping until the front is a
    /// place a parser can start from (#857).
    ///
    /// The cap alone falls wherever it falls — through an OSC, a CSI, or the
    /// middle of a three-byte CJK character — and a replay starts the client's
    /// emulator in its ground state, so the tail of a sequence was painted as
    /// text (`33;C` out of `ESC ] 133;C BEL`) and half a character as a
    /// replacement glyph. Moving on to the end of the sequence costs nothing
    /// visible: the client would not have painted any of it.
    fn evict(&mut self, mut n: usize) {
        loop {
            let head = &mut self.head;
            let Some(front) = self.segments.front_mut() else {
                return;
            };
            let mut take = 0;
            for &b in front.bytes.iter() {
                if n == 0 && head.at_boundary(b) {
                    break;
                }
                head.step(b);
                n = n.saturating_sub(1);
                take += 1;
            }
            let (a, b) = front.bytes.as_slices();
            let in_a = take.min(a.len());
            self.head_modes.feed(&a[..in_a]);
            self.head_modes.feed(&b[..take - in_a]);
            front.bytes.drain(..take);
            self.len -= take;
            self.oldest_seq = self.oldest_seq.saturating_add(take as u64);
            if !front.bytes.is_empty() || self.segments.len() == 1 {
                return;
            }
            self.segments.pop_front();
        }
    }

    pub(super) fn replay(&self, send: &mut impl FnMut(DaemonMsg)) {
        for seg in &self.segments {
            send(DaemonMsg::Size(seg.size));
            send(DaemonMsg::Snapshot(seg.to_vec()));
        }
    }

    /// Build an interactive viewport checkpoint covering at most `max_bytes`
    /// from the tail of the ring, snapped forward to a VT/UTF-8 boundary so a
    /// fresh parser can render it immediately while older history pages load
    /// newest-first in the background.
    pub(super) fn viewport_checkpoint(
        &self,
        max_bytes: usize,
        modes: &TerminalModes,
    ) -> ViewportCheckpoint {
        let checkpoint_seq = self.current_seq();
        let oldest_seq = self.oldest_seq;
        let size = self.size();
        if self.len == 0 {
            return ViewportCheckpoint {
                checkpoint_seq,
                viewport_start_seq: checkpoint_seq,
                oldest_seq,
                size,
                prelude: self.replay_prelude(modes),
                segments: Vec::new(),
                has_history: false,
            };
        }
        let max_bytes = max_bytes.max(1);
        if self.len <= max_bytes {
            return ViewportCheckpoint {
                checkpoint_seq,
                viewport_start_seq: oldest_seq,
                oldest_seq,
                size,
                prelude: self.replay_prelude(modes),
                segments: self.slice_segments(0, self.len),
                has_history: false,
            };
        }

        let target_skip = self.len - max_bytes;
        let mut grammar = self.head;
        let mut prefix_modes = self.head_modes.clone();
        let mut actual_skip = 0usize;
        let mut found = false;

        'outer: for seg in &self.segments {
            let (a, b) = seg.bytes.as_slices();
            for slice in [a, b] {
                for (i, &byte) in slice.iter().enumerate() {
                    if actual_skip >= target_skip && grammar.at_boundary(byte) {
                        prefix_modes.feed(&slice[..i]);
                        found = true;
                        break 'outer;
                    }
                    grammar.step(byte);
                    actual_skip += 1;
                }
                prefix_modes.feed(slice);
            }
        }
        if !found {
            actual_skip = self.len;
        }
        prefix_modes.take_color_scheme_queries();
        prefix_modes.take_device_attribute_queries();

        let segments = self.slice_segments(actual_skip, self.len);
        let mut tail_modes = TerminalModes::new();
        for seg in &segments {
            tail_modes.feed(&seg.bytes);
        }
        tail_modes.take_color_scheme_queries();
        tail_modes.take_device_attribute_queries();

        let viewport_start_seq = oldest_seq.saturating_add(actual_skip as u64);
        ViewportCheckpoint {
            checkpoint_seq,
            viewport_start_seq,
            oldest_seq,
            size,
            prelude: modes.replay_prelude(&prefix_modes, &tail_modes),
            segments,
            has_history: viewport_start_seq > oldest_seq,
        }
    }

    /// Return one newest-first history page covering `[start_seq, end_seq)`
    /// where `end_seq <= before_seq` and total bytes `<= max_bytes`.
    pub(super) fn history_page(
        &self,
        before_seq: u64,
        max_bytes: usize,
        modes: &TerminalModes,
    ) -> HistoryPage {
        let oldest_seq = self.oldest_seq;
        let current_seq = self.current_seq();
        let end_seq = before_seq.min(current_seq);
        if end_seq <= oldest_seq {
            return HistoryPage {
                start_seq: oldest_seq,
                end_seq: oldest_seq,
                oldest_seq,
                segments: Vec::new(),
                prelude: self.replay_prelude(modes),
                has_more: false,
            };
        }
        let max_bytes = max_bytes.clamp(1, MAX_HISTORY_PAGE_BYTES);
        let end_offset = (end_seq - oldest_seq) as usize;
        let start_offset = end_offset.saturating_sub(max_bytes);
        let start_seq = oldest_seq.saturating_add(start_offset as u64);
        let has_more = start_offset > 0;
        let prelude = if has_more {
            None
        } else {
            self.replay_prelude(modes)
        };
        HistoryPage {
            start_seq,
            end_seq,
            oldest_seq,
            segments: self.slice_segments(start_offset, end_offset),
            prelude,
            has_more,
        }
    }

    /// Build an incremental sequence catch-up covering `[since_seq, current_seq)`
    /// when `since_seq` is still inside the bounded ring (`oldest_seq <= since_seq <= current_seq`).
    /// Returns `None` when the gap has expired (evicted past `oldest_seq`) or
    /// `since_seq` is ahead of `current_seq`, signaling the caller to fall back
    /// to a full [`ViewportCheckpoint`] resync (#569).
    pub(super) fn catch_up(&self, since_seq: u64) -> Option<CatchUpPayload> {
        let current_seq = self.current_seq();
        if since_seq < self.oldest_seq || since_seq > current_seq {
            return None;
        }
        let start_offset = (since_seq - self.oldest_seq) as usize;
        let segments = self.slice_segments(start_offset, self.len);
        Some(CatchUpPayload {
            from_seq: since_seq,
            to_seq: current_seq,
            size: self.size(),
            segments,
        })
    }

    /// Extract geometry-tagged segments covering byte offset range `[start, end)`.
    fn slice_segments(&self, start: usize, end: usize) -> Vec<HistorySegment> {
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut cursor = 0usize;
        for seg in &self.segments {
            let seg_len = seg.bytes.len();
            let seg_end = cursor + seg_len;
            if seg_len == 0 || seg_end <= start {
                cursor = seg_end;
                continue;
            }
            if cursor >= end {
                break;
            }
            let local_start = start.saturating_sub(cursor);
            let local_end = end.min(seg_end) - cursor;
            let (a, b) = seg.bytes.as_slices();
            let mut bytes = Vec::with_capacity(local_end - local_start);
            if local_start < a.len() {
                bytes.extend_from_slice(&a[local_start..local_end.min(a.len())]);
            }
            if local_end > a.len() {
                let b_start = local_start.saturating_sub(a.len());
                let b_end = local_end - a.len();
                bytes.extend_from_slice(&b[b_start..b_end]);
            }
            if !bytes.is_empty() {
                out.push(HistorySegment {
                    size: seg.size,
                    bytes,
                });
            }
            cursor = seg_end;
        }
        out
    }

    /// The modes a replay of this ring switches on by itself — the same fold
    /// the pane keeps, over the bytes that are actually left.
    ///
    /// Folded rather than remembered per mode because the front of the ring
    /// moves: a `?1049h` the cap fell through is evicted whole (see
    /// [`Self::evict`]), and the answer here has to be the one the client's
    /// emulator will reach from what is left.
    pub(super) fn modes(&self) -> TerminalModes {
        self.modes_from(TerminalModes::new())
    }

    /// `start` with every byte the ring holds folded into it.
    fn modes_from(&self, mut modes: TerminalModes) -> TerminalModes {
        for seg in &self.segments {
            // Both halves of the deque, in order: `feed` carries a sequence
            // across calls, so the split is invisible to the fold.
            let (a, b) = seg.bytes.as_slices();
            modes.feed(a);
            modes.feed(b);
        }
        // Refolded output is historical, not a new request to the daemon.
        modes.take_color_scheme_queries();
        modes.take_device_attribute_queries();
        modes
    }

    #[cfg(test)]
    pub(super) fn flatten(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len);
        for seg in &self.segments {
            out.extend(seg.to_vec());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn ws(cols: u16, rows: u16) -> WinSize {
        WinSize {
            cols,
            rows,
            cell_w: 8,
            cell_h: 16,
        }
    }

    #[test]
    fn prompt_only_replay_is_not_a_restorable_screen_across_every_segment_split() {
        let bytes = b"\x1b]0;shell\x07\x1b[?2004h\x1b]133;A\x07\x1b[32muser@host ~/project\r\n> \x1b[0m\x1b]133;B\x1b\\";
        for cut in 0..=bytes.len() {
            let segments = vec![
                crate::daemon::scrollback::Segment {
                    size: ws(80, 24),
                    bytes: bytes[..cut].to_vec(),
                },
                crate::daemon::scrollback::Segment {
                    size: ws(100, 30),
                    bytes: bytes[cut..].to_vec(),
                },
            ];
            assert!(!has_restorable_output(&segments), "split at {cut}");
        }
    }

    #[test]
    fn restore_keeps_real_output_without_requiring_a_submitted_command() {
        for bytes in [
            b"startup warning\r\n\x1b]133;A\x07> \x1b]133;B\x07".as_slice(),
            b"\x1b]133;A\x07> \x1b]133;B\x07unfinished input".as_slice(),
            b"\x1b]133;A\x07> \x1b]133;B\x07\r\nbackground job finished".as_slice(),
            b"\x1b]133;C;echo answer;aid=lyrel\x07answer\r\n\x1b]133;D;0\x07".as_slice(),
            b"\x1b[?1049hfull-screen application".as_slice(),
            b"plain shell without integration".as_slice(),
        ] {
            assert!(has_restorable_output(&[
                crate::daemon::scrollback::Segment {
                    size: ws(80, 24),
                    bytes: bytes.to_vec(),
                }
            ]));
        }
    }

    #[test]
    fn ring_under_cap_keeps_all() {
        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(b"hello ");
        ring.append(b"world");
        assert_eq!(ring.flatten(), b"hello world");
    }

    #[test]
    fn ring_over_cap_drops_oldest() {
        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(&vec![b'a'; RING_CAP]);
        assert_eq!(ring.len, RING_CAP);
        ring.append(&[b'b'; 100]);
        assert_eq!(ring.len, RING_CAP);
        let flat = ring.flatten();
        assert_eq!(&flat[..RING_CAP - 100], &vec![b'a'; RING_CAP - 100][..]);
        assert_eq!(&flat[RING_CAP - 100..], &vec![b'b'; 100][..]);
    }

    /// Issue #857's `33;C`: Pi marks every streamed line with
    /// `ESC ] 133;B BEL ESC ] 133;C BEL`, and a pane that streams long enough
    /// has the cap fall through one of them sooner or later. A replay begins
    /// in the client's ground state, so whatever tail the cut left in front
    /// was painted as text — here `33;C`, next to the line it marked.
    ///
    /// Every cut, at every byte of the line: the head has to land where a
    /// fresh parser can start, which is a sequence's `ESC` or the first byte
    /// of a whole character.
    #[test]
    fn ring_eviction_never_leaves_a_sequence_tail_or_half_a_character_in_front() {
        let line = "\x1b]133;B\x07\x1b]133;C\x07下一步。\r\n".as_bytes();
        // The two marks, then each character (the CJK ones three bytes wide),
        // then the end of the line, where the filler starts.
        let starts = [0, 8, 16, 19, 22, 25, 28, 29, 30];
        assert_eq!(*starts.last().unwrap(), line.len());
        for cut in 0..=line.len() {
            let mut ring = ReplayRing::new(ws(80, 24));
            ring.append(line);
            ring.append(&vec![b'.'; RING_CAP - line.len() + cut]);
            let head = *starts.iter().find(|&&s| s >= cut).unwrap();
            let flat = ring.flatten();
            assert_eq!(
                &flat[..line.len() - head],
                &line[head..],
                "a cut at byte {cut} must move the head on to byte {head}"
            );
            assert_eq!(ring.len, flat.len());
        }
    }

    /// A string sequence the cap falls into is evicted up to its terminator
    /// however far that is — the client would not have shown a byte of it —
    /// and the state carries across appends, so a later eviction still knows
    /// it is inside one.
    #[test]
    fn ring_eviction_carries_an_open_sequence_across_appends() {
        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(b"\x1b]52;c;");
        ring.append(&vec![b'Q'; RING_CAP - 7]);
        // Cuts two bytes into the OSC: the rest of it goes too.
        ring.append(b"\x07ok");
        assert!(ring.flatten().starts_with(b"ok"), "the payload is gone");
        assert_eq!(ring.len, 2);
    }

    #[test]
    fn ring_giant_chunk_starts_at_a_sequence_boundary() {
        let mut ring = ReplayRing::new(ws(80, 24));
        let mut big = b"\x1b]133;C\x07".to_vec();
        big.extend(vec![b'x'; RING_CAP - 4]);
        ring.append(&big);
        let flat = ring.flatten();
        assert!(flat.iter().all(|&b| b == b'x'), "no `C BEL` left in front");
        assert_eq!(ring.len, RING_CAP - 4);
    }

    #[test]
    fn ring_giant_chunk_keeps_tail() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"seed");
        ring.resize(ws(80, 24));
        let mut big = vec![b'x'; RING_CAP];
        big.extend_from_slice(b"TAIL");
        ring.append(&big);
        assert_eq!(ring.len, RING_CAP);
        assert_eq!(ring.segments.len(), 1);
        assert_eq!(&ring.flatten()[RING_CAP - 4..], b"TAIL");
    }

    #[test]
    fn ring_resize_splits_replay_into_geometry_segments() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"wide bytes");
        ring.resize(ws(80, 24));
        ring.append(b"narrow bytes");

        let (tx, rx) = mpsc::channel();
        ring.replay(&mut |m| {
            let _ = tx.send(m);
        });
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(100, 24)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"wide bytes"));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 24)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"narrow bytes"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_seeded_ring_replays_the_old_screen_at_the_size_it_was_written() {
        use crate::daemon::scrollback::Segment;

        let mut ring = ReplayRing::seeded(
            vec![Segment {
                size: ws(100, 24),
                bytes: b"what the dead pane had on it".to_vec(),
            }],
            ws(80, 30),
        );
        ring.append(b"the new shell's prompt");

        let (tx, rx) = mpsc::channel();
        ring.replay(&mut |m| {
            let _ = tx.send(m);
        });
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(100, 24)));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"what the dead pane had on it"),
            "restored output has to be replayed at the width it was produced at, or the client \
             rewraps it to whatever the window happens to be now"
        );
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 30)));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"the new shell's prompt")
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn seeding_does_not_make_an_untouched_pane_look_like_it_produced_output() {
        use crate::daemon::scrollback::Segment;

        let ring = ReplayRing::seeded(
            vec![Segment {
                size: ws(80, 24),
                bytes: b"restored".to_vec(),
            }],
            ws(80, 24),
        );
        assert_eq!(
            ring.appended_mark(),
            0,
            "the mark answers 'has this pane written anything since the last snapshot', and \
             bytes it was handed at birth are not an answer of yes"
        );
    }

    #[test]
    fn a_handoff_keeps_the_modes_the_ring_dropped_off_its_front() {
        use crate::daemon::scrollback::Segment;

        let mut head = TerminalModes::new();
        head.feed(b"\x1b[?1049h\x1b[?2031h\x1b[>1u");
        let (ring, modes) = ReplayRing::adopted(
            vec![Segment {
                size: ws(80, 24),
                bytes: b"long after startup".to_vec(),
            }],
            ws(80, 24),
            head.restore_bytes().as_deref(),
        );

        assert!(modes.is_on(crate::core::term_modes::COLOR_SCHEME_UPDATES));
        let prelude = ring.replay_prelude(&modes).expect("a prelude");
        let has = |needle: &[u8]| prelude.windows(needle.len()).any(|w| w == needle);
        assert!(has(b"\x1b[?2031h"));
        assert!(
            has(b"\x1b[>1u"),
            "the keyboard flags come back from the head fold, so it has to cross the exec too"
        );
    }

    #[test]
    fn an_empty_seed_leaves_an_ordinary_ring() {
        let mut ring = ReplayRing::seeded(Vec::new(), ws(80, 24));
        ring.append(b"output");
        assert_eq!(
            ring.segments.len(),
            1,
            "the ring always has exactly one tail"
        );
        assert_eq!(ring.flatten(), b"output");
    }

    #[test]
    fn ring_idle_resizes_collapse_and_replay_ends_at_current_size() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"bytes");
        ring.resize(ws(100, 24));
        assert_eq!(ring.segments.len(), 1);
        ring.resize(ws(90, 24));
        ring.resize(ws(80, 30));
        assert_eq!(ring.segments.len(), 2);

        let (tx, rx) = mpsc::channel();
        ring.replay(&mut |m| {
            let _ = tx.send(m);
        });
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(100, 24)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"bytes"));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 30)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b.is_empty()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ring_eviction_drops_emptied_segments() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"old");
        ring.resize(ws(80, 24));
        ring.append(&vec![b'n'; RING_CAP - 2]);
        assert_eq!(ring.segments.len(), 2, "two bytes of the old segment left");
        ring.append(b"nn");
        assert_eq!(ring.segments.len(), 1, "the emptied old segment is gone");
        assert_eq!(ring.len, RING_CAP);

        let (tx, rx) = mpsc::channel();
        ring.replay(&mut |m| {
            let _ = tx.send(m);
        });
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 24)));
    }

    #[test]
    fn ring_caps_segment_count_by_merging_oldest() {
        let mut ring = ReplayRing::new(ws(100, 24));
        let rounds = MAX_RING_SEGMENTS + 10;
        for i in 0..rounds {
            ring.append(format!("seg{i:02} ").as_bytes());
            ring.resize(ws(101 + i as u16, 24));
        }
        assert_eq!(ring.segments.len(), MAX_RING_SEGMENTS);

        let flat = String::from_utf8(ring.flatten()).unwrap();
        let expect: String = (0..rounds).map(|i| format!("seg{i:02} ")).collect();
        assert_eq!(flat, expect);

        let head = ring.segments.front().unwrap();
        assert_eq!(head.size, ws(111, 24));
        assert!(
            String::from_utf8(head.to_vec())
                .unwrap()
                .ends_with("seg11 ")
        );
    }

    #[test]
    fn persisted_suffix_replays_exact_bytes_and_geometry_at_each_cut() {
        use crate::daemon::scrollback::{SNAPSHOT_CAP, decode, encode};

        let boundary = "\x1b]133;C\x07下一步\x1b[31mend\x1b[0m".as_bytes();
        for cut in 0..=boundary.len() {
            let mut ring = ReplayRing::new(ws(100, 24));
            // Force the storage cap (not the live replay cap) through every
            // byte of an escape sequence and UTF-8 character.
            ring.append(boundary);
            ring.append(&vec![b'x'; SNAPSHOT_CAP - boundary.len() + cut - 4]);
            ring.resize(ws(71, 30));
            ring.append(b"tail");
            // An empty current-size tail must not become a stored segment.
            ring.resize(ws(90, 40));
            let mark = ring.appended_mark();
            let stored = ring.persistence_snapshot();
            let (saved, title) = decode(&encode(&stored, Some("恢复标题"))).unwrap();
            assert_eq!(title.as_deref(), Some("恢复标题"));
            let restored = ReplayRing::seeded(saved, ws(90, 40));
            let mut messages = Vec::new();
            restored.replay(&mut |msg| messages.push(msg));
            let mut first = boundary[cut..].to_vec();
            first.extend(vec![b'x'; SNAPSHOT_CAP - boundary.len() + cut - 4]);
            assert!(matches!(&messages[0], DaemonMsg::Size(s) if *s == ws(100, 24)));
            assert!(
                matches!(&messages[1], DaemonMsg::Snapshot(b) if *b == first),
                "cut {cut}"
            );
            assert!(matches!(&messages[2], DaemonMsg::Size(s) if *s == ws(71, 30)));
            assert!(matches!(&messages[3], DaemonMsg::Snapshot(b) if b == b"tail"));
            assert!(matches!(&messages[4], DaemonMsg::Size(s) if *s == ws(90, 40)));
            assert!(matches!(&messages[5], DaemonMsg::Snapshot(b) if b.is_empty()));
            assert_eq!(messages.len(), 6);
            assert_eq!(
                ring.appended_mark(),
                mark,
                "saving must not consume live output"
            );
            assert!(
                ring.flatten().starts_with(boundary),
                "the live replay must remain complete"
            );
        }
    }

    #[test]
    fn persisted_wrapped_history_keeps_both_deque_slices_in_order() {
        use crate::daemon::scrollback::{SNAPSHOT_CAP, decode, encode};

        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(&vec![b'a'; RING_CAP]);
        for _ in 0..64 {
            ring.append(&vec![b'c'; SNAPSHOT_CAP / 2]);
        }
        ring.append(&vec![b'd'; SNAPSHOT_CAP / 2]);
        let stored = ring.persistence_snapshot();
        let (saved, _) = decode(&encode(&stored, None)).unwrap();
        let restored = ReplayRing::seeded(saved, ws(80, 24));
        let mut messages = Vec::new();
        restored.replay(&mut |msg| messages.push(msg));
        let mut expected = vec![b'c'; SNAPSHOT_CAP / 2];
        expected.extend(vec![b'd'; SNAPSHOT_CAP / 2]);
        assert!(matches!(&messages[0], DaemonMsg::Size(s) if *s == ws(80, 24)));
        assert!(matches!(&messages[1], DaemonMsg::Snapshot(b) if *b == expected));
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn seq_advances_across_appends_evictions_and_resizes() {
        let mut ring = ReplayRing::with_capacity(ws(80, 24), 64);
        assert_eq!(ring.oldest_seq(), 0);
        assert_eq!(ring.current_seq(), 0);

        ring.append(&[b'a'; 40]);
        assert_eq!(ring.oldest_seq(), 0);
        assert_eq!(ring.current_seq(), 40);

        ring.resize(ws(100, 30));
        ring.append(&[b'b'; 40]);
        assert_eq!(ring.current_seq(), 80);
        assert_eq!(ring.oldest_seq(), 16);
        assert_eq!(ring.flatten().len(), 64);
        assert_eq!(
            ring.oldest_seq() + ring.flatten().len() as u64,
            ring.current_seq()
        );

        // Giant chunk exceeding capacity still preserves exact monotonic seq.
        ring.append(&[b'c'; 200]);
        assert_eq!(ring.current_seq(), 280);
        assert_eq!(ring.oldest_seq(), 216);
        assert_eq!(ring.flatten(), vec![b'c'; 64]);
    }

    #[test]
    fn capacity_is_bounded_and_extensible() {
        let mut ring = ReplayRing::new(ws(80, 24));
        assert_eq!(ring.capacity(), RING_CAP);

        ring.set_capacity(16 * 1024 * 1024);
        assert_eq!(ring.capacity(), 16 * 1024 * 1024);

        ring.set_capacity(usize::MAX);
        assert_eq!(ring.capacity(), MAX_RING_CAP);

        ring.set_capacity(1);
        assert_eq!(ring.capacity(), MIN_RING_CAP);

        ring.append(&vec![b'x'; MIN_RING_CAP + 100]);
        assert_eq!(ring.flatten().len(), MIN_RING_CAP);
    }

    #[test]
    fn viewport_checkpoint_and_newest_first_pages_stitch_to_exact_stream() {
        let mut ring = ReplayRing::new(ws(100, 24));
        let mut modes = TerminalModes::new();

        // Enable bracketed paste and alt-screen before the viewport cut so the
        // checkpoint prelude must carry them, plus CJK and CSI across cuts.
        let mut seg1 = b"\x1b[?2004h\x1b[?1049h".to_vec();
        for i in 0..300 {
            seg1.extend_from_slice(
                format!("line {i:04} 你好世界 \x1b[32mok\x1b[0m\r\n").as_bytes(),
            );
        }
        modes.feed(&seg1);
        ring.append(&seg1);

        ring.resize(ws(80, 30));
        let mut seg2 = Vec::new();
        for i in 300..500 {
            seg2.extend_from_slice(format!("narrow {i:04} 结束\r\n").as_bytes());
        }
        modes.feed(&seg2);
        ring.append(&seg2);

        let cp = ring.viewport_checkpoint(1024, &modes);
        assert!(cp.has_history);
        assert_eq!(cp.checkpoint_seq, ring.current_seq());
        assert_eq!(cp.oldest_seq, ring.oldest_seq());
        assert!(cp.viewport_start_seq > cp.oldest_seq);
        assert!(cp.byte_len() <= 1024 + 64);
        assert_eq!(cp.size, ws(80, 30));
        // Checkpoint prelude restores modes turned on before viewport_start_seq.
        let cp_prelude = cp.prelude.as_deref().unwrap_or(&[]);
        assert!(
            cp_prelude.windows(8).any(|w| w == b"\x1b[?2004h"),
            "checkpoint prelude must restore bracketed paste"
        );
        assert!(
            cp_prelude.windows(8).any(|w| w == b"\x1b[?1049h"),
            "checkpoint prelude must restore alt-screen"
        );
        // Viewport tail must start at a valid UTF-8 / escape boundary.
        let first_byte = cp.segments.first().unwrap().bytes[0];
        assert!(HeadCut::Ground.at_boundary(first_byte));

        // Fetch history pages newest-first until !has_more.
        let mut pages = Vec::new();
        let mut cursor = cp.viewport_start_seq;
        loop {
            let page = ring.history_page(cursor, 2048, &modes);
            assert_eq!(page.end_seq, cursor);
            assert!(page.start_seq < page.end_seq);
            cursor = page.start_seq;
            let has_more = page.has_more;
            pages.push(page);
            if !has_more {
                break;
            }
        }
        assert_eq!(cursor, ring.oldest_seq());
        assert!(pages.len() > 1, "should span multiple pages");

        // Reassemble chronologically: pages (reversed) + checkpoint segments.
        let mut stitched = Vec::new();
        for page in pages.iter().rev() {
            for seg in &page.segments {
                stitched.extend_from_slice(&seg.bytes);
            }
        }
        for seg in &cp.segments {
            stitched.extend_from_slice(&seg.bytes);
        }
        assert_eq!(stitched, ring.flatten());
    }

    #[test]
    fn history_page_handles_eviction_during_paging() {
        let mut ring = ReplayRing::with_capacity(ws(80, 24), 256);
        let modes = TerminalModes::new();
        ring.append(&vec![b'a'; 256]);
        let cp = ring.viewport_checkpoint(64, &modes);
        assert_eq!(cp.viewport_start_seq, 192);

        // Evict past viewport_start_seq while the client hasn't paged yet.
        ring.append(&vec![b'b'; 240]);
        assert!(ring.oldest_seq() >= cp.viewport_start_seq);

        let page = ring.history_page(cp.viewport_start_seq, 64, &modes);
        assert!(!page.has_more);
        assert!(page.segments.is_empty());
        assert_eq!(page.start_seq, ring.oldest_seq());
        assert_eq!(page.end_seq, ring.oldest_seq());
    }

    #[test]
    fn catch_up_returns_exact_missed_bytes_and_none_when_expired() {
        let mut ring = ReplayRing::with_capacity(ws(80, 24), 64);
        ring.append(b"alpha-");
        let after_alpha = ring.current_seq();
        ring.append(b"beta-");
        ring.resize(ws(100, 30));
        ring.append(b"gamma");
        let head = ring.current_seq();

        // Catch-up from `after_alpha` returns exact missed bytes across resize.
        let cu = ring.catch_up(after_alpha).expect("within ring");
        assert_eq!(cu.from_seq, after_alpha);
        assert_eq!(cu.to_seq, head);
        assert_eq!(cu.size, ws(100, 30));
        let flat: Vec<u8> = cu.segments.iter().flat_map(|s| s.bytes.clone()).collect();
        assert_eq!(flat, b"beta-gamma");
        assert_eq!(cu.segments.len(), 2);
        assert_eq!(cu.segments[0].size, ws(80, 24));
        assert_eq!(cu.segments[1].size, ws(100, 30));

        // Catch-up from `head` returns empty segments with no error.
        let empty = ring.catch_up(head).expect("at head");
        assert_eq!(empty.from_seq, head);
        assert_eq!(empty.to_seq, head);
        assert!(empty.segments.is_empty());

        // Future seq is rejected so caller resyncs from a fresh checkpoint.
        assert!(ring.catch_up(head + 1).is_none());

        // Overflow past capacity evicts `after_alpha`, forcing full-checkpoint fallback.
        ring.append(&vec![b'x'; 128]);
        assert!(ring.oldest_seq() > after_alpha);
        assert!(ring.catch_up(after_alpha).is_none());
        let latest = ring.catch_up(ring.oldest_seq()).expect("at oldest_seq");
        assert_eq!(latest.from_seq, ring.oldest_seq());
        assert_eq!(latest.to_seq, ring.current_seq());
    }

    #[test]
    fn reclaim_to_disk_and_restore_preserves_seq_mark_and_continuity() {
        let mut ring = ReplayRing::with_capacity(ws(80, 24), 64 * 1024);
        ring.append(b"\x1b[?2004hhello world\r\nline two\r\n");
        let saved = ring.persistence_snapshot();
        let seq_before = ring.current_seq();
        let mark_before = ring.appended_mark();
        assert!(ring.resident_bytes() > 0);
        assert!(!ring.is_reclaimed());

        let freed = ring.reclaim_to_disk();
        assert_eq!(freed, seq_before as usize);
        assert!(ring.is_reclaimed());
        assert_eq!(ring.resident_bytes(), 0);
        assert_eq!(ring.current_seq(), seq_before);
        assert_eq!(ring.appended_mark(), mark_before);

        ring.restore_from_disk(saved);
        assert!(!ring.is_reclaimed());
        assert_eq!(ring.current_seq(), seq_before);
        assert_eq!(ring.appended_mark(), mark_before);
        assert_eq!(ring.flatten(), b"\x1b[?2004hhello world\r\nline two\r\n");

        // Subsequent output continues seamlessly without gaps or seq jumps.
        ring.append(b"after wake\r\n");
        assert_eq!(
            ring.current_seq(),
            seq_before + b"after wake\r\n".len() as u64
        );
        assert_eq!(
            ring.appended_mark(),
            mark_before + b"after wake\r\n".len() as u64
        );
        assert_eq!(
            ring.flatten(),
            b"\x1b[?2004hhello world\r\nline two\r\nafter wake\r\n"
        );
    }
}
