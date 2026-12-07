//! Reflow-safe prompt mark index built from OSC 133 shell integration marks.
//!
//! Each prompt mark is stored as an absolute GUI-mirror row
//! (`lines_evicted + history_size + line`), which is invariant under ordinary
//! scrolling and row-only resizes. Across column reflows, marks are anchored by
//! logical (hard) line ordinal and intra-line character offset before the grid
//! resizes and projected onto the reflowed grid's logical lines afterward.

use std::sync::Mutex;

use rio_vt::crosswords::grid::Dimensions as _;
use rio_vt::crosswords::pos::{Column, Line};
use rio_vt::crosswords::square::{CellFlags, Wide};
use rio_vt::crosswords::{Crosswords, Mode};
use rio_vt::event::EventListener;

use crate::legacy_terminal::prompt_reflow::ReflowDelta;
use crate::legacy_terminal::reading::live_start;
use crate::legacy_terminal::size::TermSize;

/// Logical-line anchor for a single prompt mark captured immediately before a
/// grid resize/reflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MarkAnchor {
    /// Zero-based logical (hard) line index from the grid's oldest retained
    /// physical row (`lines_evicted`).
    logical_idx: usize,
    /// Character offset from the start of the logical line to the first cell of
    /// the physical row the mark stood on (0 for prompts that start on column 0
    /// of a hard line, which is the common case).
    char_offset: usize,
}

/// Pre-resize logical-line snapshot captured before [`crate::legacy_terminal::prompt_reflow::resize`]
/// or [`crate::legacy_terminal::prompt_reflow::revert_conpty`] mutates the grid.
#[derive(Debug)]
pub struct ResizeMarkSnapshot {
    anchors: Vec<MarkAnchor>,
    cursor_logical_idx: usize,
    cursor_rows_up: usize,
}

/// Ordered, reflow-safe index of OSC 133 prompt start rows in absolute
/// GUI-mirror coordinates (`lines_evicted + history_size + line`).
#[derive(Debug, Default, Clone)]
pub struct PromptMarkIndex {
    /// Strictly ascending absolute rows of known prompts.
    marks: Vec<i64>,
    /// Set when `OSC 133;A` arrives while the cursor is off column 0 (dangling
    /// output without a trailing newline, e.g. zsh `PROMPT_SP`). If `OSC 133;B`
    /// lands on a later row after `PromptBreak` turns the padding wrap into a
    /// hard break, the mark advances to `a_row + 1`.
    pending_dangling_a: Option<i64>,
    /// Whether an `OSC 133;A` has been recorded for the current prompt cycle,
    /// so `OSC 133;B` does not add a duplicate mark.
    saw_prompt_open: bool,
}

impl PromptMarkIndex {
    /// Clears all recorded prompt marks (e.g. on RIS / reconnect reset).
    pub fn clear(&mut self) {
        self.marks.clear();
        self.pending_dangling_a = None;
        self.saw_prompt_open = false;
    }

    /// Drops marks that were evicted from scrollback or lie past the active
    /// screen end.
    pub fn prune(&mut self, oldest: i64, end: i64) {
        self.marks.retain(|&row| row >= oldest && row < end);
        if let Some(a_row) = self.pending_dangling_a
            && (a_row < oldest || a_row >= end)
        {
            self.pending_dangling_a = None;
        }
    }

    /// Handles `CSI 3 J` (`ClearMode::Saved`): scrollback rows `< old_live` are
    /// discarded, while any marks on the active screen (`>= old_live`) are
    /// rebased onto `new_live`.
    pub fn clear_scrollback(&mut self, old_live: i64, new_live: i64) {
        let shift = new_live - old_live;
        self.marks.retain_mut(|row| {
            if *row < old_live {
                false
            } else {
                *row += shift;
                true
            }
        });
        self.pending_dangling_a = self
            .pending_dangling_a
            .filter(|&row| row >= old_live)
            .map(|row| row + shift);
    }

    /// Drops marks on the active screen (`>= live`) when the active screen is
    /// cleared on an exited pane.
    pub fn clear_active_screen(&mut self, live: i64) {
        self.marks.retain(|&row| row < live);
        if self.pending_dangling_a.is_some_and(|row| row >= live) {
            self.pending_dangling_a = None;
        }
    }

    /// Records `OSC 133;A` (prompt start) at the cursor's current absolute row.
    pub fn record_prompt_open<T: EventListener>(&mut self, term: &Crosswords<T>) {
        if term.mode().contains(Mode::ALT_SCREEN) {
            return;
        }
        let oldest = term.grid.lines_evicted() as i64;
        let live = live_start(term);
        let end = live + term.screen_lines() as i64;
        self.prune(oldest, end);

        let cursor = term.grid.cursor.pos;
        let abs_row = live + cursor.row.0 as i64;
        let dangling = cursor.col.0 > 0 || term.grid.cursor.should_wrap;

        // If cursor moved up (e.g. `clear` / Ctrl+L erased the active screen),
        // any marks at or below `abs_row` were overwritten by the new prompt.
        self.marks.retain(|&row| row < abs_row);
        self.marks.push(abs_row);
        self.pending_dangling_a = dangling.then_some(abs_row);
        self.saw_prompt_open = true;
    }

    /// Records `OSC 133;B` (prompt ready / input start).
    ///
    /// Adjusts a dangling `PROMPT_SP` mark onto the prompt's first line when
    /// `PromptBreak` broke the padding wrap, or records a fallback mark if
    /// `133;B` arrived without a preceding `133;A`.
    pub fn record_prompt_ready<T: EventListener>(&mut self, term: &Crosswords<T>) {
        if term.mode().contains(Mode::ALT_SCREEN) {
            self.pending_dangling_a = None;
            self.saw_prompt_open = false;
            return;
        }
        let oldest = term.grid.lines_evicted() as i64;
        let live = live_start(term);
        let end = live + term.screen_lines() as i64;
        self.prune(oldest, end);

        let b_row = live + term.grid.cursor.pos.row.0 as i64;
        if let Some(a_row) = self.pending_dangling_a.take() {
            // `PromptBreak::apply` runs just before us and clears WRAPLINE on
            // the padded dangling row. If `b_row > a_row` and `a_row` is now a
            // hard break, the prompt itself starts on `a_row + 1`.
            if b_row > a_row
                && a_row >= oldest
                && a_row + 1 < end
                && !row_wrapped(term, live, a_row)
                && let Some(last) = self.marks.last_mut()
                && *last == a_row
            {
                *last = a_row + 1;
            }
        } else if !self.saw_prompt_open {
            // Fallback when a replay/segment started after `133;A` was trimmed.
            if self.marks.last().is_none_or(|&last| last < b_row) {
                self.marks.push(b_row);
            }
        }
        self.saw_prompt_open = false;
    }

    /// Records `OSC 133;C` (command execution start), ending any open prompt
    /// bracket.
    pub fn record_command_start(&mut self) {
        self.pending_dangling_a = None;
        self.saw_prompt_open = false;
    }

    /// Returns the sorted absolute rows of all surviving prompt marks.
    pub fn marks<T: EventListener>(&mut self, term: &Crosswords<T>) -> &[i64] {
        let oldest = term.grid.lines_evicted() as i64;
        let end = live_start(term) + term.screen_lines() as i64;
        self.prune(oldest, end);
        &self.marks
    }

    /// Computes the target absolute row for `Jump to Previous Prompt`:
    /// the nearest prompt strictly above the current viewport top.
    pub fn previous_prompt<T: EventListener>(&mut self, term: &Crosswords<T>) -> Option<i64> {
        if term.mode().contains(Mode::ALT_SCREEN) {
            return None;
        }
        let oldest = term.grid.lines_evicted() as i64;
        let live = live_start(term);
        let end = live + term.screen_lines() as i64;
        self.prune(oldest, end);

        let viewport_top = live - term.display_offset() as i64;
        let idx = self.marks.partition_point(|&row| row < viewport_top);
        idx.checked_sub(1).map(|i| self.marks[i])
    }

    /// Computes the target absolute row for `Jump to Next Prompt`:
    /// the nearest prompt strictly below the current viewport top whose
    /// clamped scroll position actually advances the viewport downward.
    pub fn next_prompt<T: EventListener>(&mut self, term: &Crosswords<T>) -> Option<i64> {
        if term.mode().contains(Mode::ALT_SCREEN) {
            return None;
        }
        let oldest = term.grid.lines_evicted() as i64;
        let live = live_start(term);
        let end = live + term.screen_lines() as i64;
        self.prune(oldest, end);

        let current_offset = term.display_offset() as i64;
        let viewport_top = live - current_offset;
        let idx = self.marks.partition_point(|&row| row <= viewport_top);
        let target = *self.marks.get(idx)?;
        // A prompt on the live screen clamps to `display_offset = 0`; if we are
        // already at the bottom, jumping to it cannot move the viewport.
        let desired_offset = (live - target).clamp(0, term.grid.history_size() as i64);
        (desired_offset != current_offset).then_some(target)
    }

    /// Captures logical-line anchors for all surviving marks immediately before
    /// a grid resize/reflow. Returns `None` when there are no marks to relocate
    /// or the grid is on the alternate screen.
    pub fn capture_before_resize<T: EventListener>(
        &mut self,
        term: &Crosswords<T>,
    ) -> Option<ResizeMarkSnapshot> {
        if self.marks.is_empty() || term.mode().contains(Mode::ALT_SCREEN) {
            return None;
        }
        let oldest = term.grid.lines_evicted() as i64;
        let live = live_start(term);
        let end = live + term.screen_lines() as i64;
        self.prune(oldest, end);
        if self.marks.is_empty() {
            return None;
        }

        let cursor_abs = live + term.grid.cursor.pos.row.0 as i64;
        let cursor_rows_up = crate::legacy_terminal::prompt_reflow::wrapped_rows_up(term);

        let mut anchors = Vec::with_capacity(self.marks.len());
        let mut mark_idx = 0usize;
        let mut logical_idx = 0usize;
        let mut current_hard_start = oldest;
        let mut cursor_logical_idx = 0usize;

        for row in oldest..end {
            if row > oldest && !row_wrapped(term, live, row - 1) {
                logical_idx += 1;
                current_hard_start = row;
            }
            if row == cursor_abs {
                cursor_logical_idx = logical_idx;
            }
            while mark_idx < self.marks.len() && self.marks[mark_idx] == row {
                let char_offset = if row == current_hard_start {
                    0
                } else {
                    (current_hard_start..row)
                        .map(|r| row_char_count(term, live, r))
                        .sum()
                };
                anchors.push(MarkAnchor {
                    logical_idx,
                    char_offset,
                });
                mark_idx += 1;
            }
        }

        Some(ResizeMarkSnapshot {
            anchors,
            cursor_logical_idx,
            cursor_rows_up,
        })
    }

    /// Re-projects captured marks onto the resized/reflowed grid.
    pub fn apply_after_resize<T: EventListener>(
        &mut self,
        term: &Crosswords<T>,
        snapshot: Option<ResizeMarkSnapshot>,
        delta: ReflowDelta,
        shell_redraws: bool,
        conpty: bool,
    ) {
        let oldest = term.grid.lines_evicted() as i64;
        let live = live_start(term);
        let end = live + term.screen_lines() as i64;

        let Some(snapshot) = snapshot else {
            self.prune(oldest, end);
            return;
        };

        if !delta.columns_changed || term.mode().contains(Mode::ALT_SCREEN) {
            self.prune(oldest, end);
            return;
        }

        let cursor_abs = live + term.grid.cursor.pos.row.0 as i64;
        let mut logical_starts: Vec<i64> = Vec::new();
        let mut new_cursor_logical_idx = 0usize;

        for row in oldest..end {
            if row == oldest || !row_wrapped(term, live, row - 1) {
                logical_starts.push(row);
            }
            if row == cursor_abs {
                new_cursor_logical_idx = logical_starts.len().saturating_sub(1);
            }
        }

        // When `prompt_reflow::resize` handed the prompt back to the shell, it
        // ran `cursor_rows_up` linefeeds below the prompt's logical line,
        // adding that many blank logical lines between the prompt and cursor.
        let effective_cursor_logical = if shell_redraws && !conpty {
            new_cursor_logical_idx.saturating_sub(snapshot.cursor_rows_up)
        } else {
            new_cursor_logical_idx
        };

        let evicted_logical = if delta.new_lines_evicted > delta.old_lines_evicted {
            snapshot
                .cursor_logical_idx
                .saturating_sub(effective_cursor_logical)
        } else {
            0
        };

        self.marks.clear();
        for anchor in snapshot.anchors {
            let Some(new_idx) = anchor.logical_idx.checked_sub(evicted_logical) else {
                continue;
            };
            let Some(&start_row) = logical_starts.get(new_idx) else {
                continue;
            };
            let abs_row = if anchor.char_offset == 0 {
                start_row
            } else {
                advance_by_chars(term, live, start_row, end, anchor.char_offset)
            };
            if abs_row >= oldest
                && abs_row < end
                && self.marks.last().is_none_or(|&last| last < abs_row)
            {
                self.marks.push(abs_row);
            }
        }
        self.pending_dangling_a = None;
    }
}

fn row_wrapped<T: EventListener>(term: &Crosswords<T>, live: i64, abs_row: i64) -> bool {
    let cols = term.columns();
    if cols == 0 {
        return false;
    }
    let line = Line((abs_row - live) as i32);
    term.grid[line][Column(cols - 1)].contains_cell_flag(CellFlags::WRAPLINE)
}

fn row_char_count<T: EventListener>(term: &Crosswords<T>, live: i64, abs_row: i64) -> usize {
    let cols = term.columns();
    let line = Line((abs_row - live) as i32);
    let mut end = cols;
    if !row_wrapped(term, live, abs_row) {
        while end > 0 {
            let cell = &term.grid[line][Column(end - 1)];
            let blank = (cell.c() == '\0' || cell.c() == ' ')
                && cell
                    .extras_id_checked()
                    .and_then(|id| term.grid.extras_table.get(id))
                    .is_none_or(|extra| extra.zerowidth.is_empty());
            if !blank {
                break;
            }
            end -= 1;
        }
    }
    let mut count = 0usize;
    for col in 0..end {
        let cell = &term.grid[line][Column(col)];
        if matches!(cell.wide(), Wide::Spacer | Wide::LeadingSpacer) {
            continue;
        }
        count += 1;
        if let Some(id) = cell.extras_id_checked()
            && let Some(extra) = term.grid.extras_table.get(id)
        {
            count += extra.zerowidth.len();
        }
    }
    count
}

fn advance_by_chars<T: EventListener>(
    term: &Crosswords<T>,
    live: i64,
    start_row: i64,
    end: i64,
    mut remaining: usize,
) -> i64 {
    let mut row = start_row;
    while row + 1 < end && row_wrapped(term, live, row) {
        let count = row_char_count(term, live, row);
        if remaining >= count && count > 0 {
            remaining -= count;
            row += 1;
        } else {
            break;
        }
    }
    row
}

/// Runs [`crate::legacy_terminal::prompt_reflow::resize`] while keeping `marks` anchored across
/// column reflows and scrollback eviction.
pub fn resize_with_marks<T: EventListener>(
    term: &mut Crosswords<T>,
    marks: &Mutex<PromptMarkIndex>,
    size: TermSize,
    shell_redraws: bool,
    conpty: bool,
) -> ReflowDelta {
    let snapshot = marks.lock().unwrap().capture_before_resize(term);
    let delta = crate::legacy_terminal::prompt_reflow::resize(term, size, shell_redraws, conpty);
    marks
        .lock()
        .unwrap()
        .apply_after_resize(term, snapshot, delta, shell_redraws, conpty);
    delta
}

/// Runs [`crate::legacy_terminal::prompt_reflow::revert_conpty`] while keeping `marks` anchored.
pub fn revert_conpty_with_marks<T: EventListener>(
    term: &mut Crosswords<T>,
    marks: &Mutex<PromptMarkIndex>,
    target: TermSize,
    scrolled_into_history: usize,
) -> ReflowDelta {
    let snapshot = marks.lock().unwrap().capture_before_resize(term);
    let delta = crate::legacy_terminal::prompt_reflow::revert_conpty(term, target, scrolled_into_history);
    marks
        .lock()
        .unwrap()
        .apply_after_resize(term, snapshot, delta, false, true);
    delta
}

/// Runs a raw `term.resize(target)` (e.g. reverting a non-ConPTY speculative
/// resize before pre-confirmation output) while keeping `marks` anchored.
pub fn resize_raw_with_marks<T: EventListener>(
    term: &mut Crosswords<T>,
    marks: &Mutex<PromptMarkIndex>,
    target: TermSize,
) -> ReflowDelta {
    let snapshot = marks.lock().unwrap().capture_before_resize(term);
    let old_size = TermSize::new(term.columns(), term.screen_lines());
    let old_live_start = live_start(term);
    let old_lines_evicted = term.grid.lines_evicted();
    term.resize(target);
    let new_size = TermSize::new(term.columns(), term.screen_lines());
    let delta = ReflowDelta {
        old_size,
        new_size,
        old_live_start,
        new_live_start: live_start(term),
        old_lines_evicted,
        new_lines_evicted: term.grid.lines_evicted(),
        columns_changed: old_size.cols != new_size.cols,
    };
    marks
        .lock()
        .unwrap()
        .apply_after_resize(term, snapshot, delta, false, false);
    delta
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_terminal::prompt_reflow::{PromptBreak, PromptMark};
    use crate::legacy_terminal::size::TermSize;
    use lyrel_core::core::osc::OscTokenizer;
    use rio_vt::ansi::CursorShape;
    use rio_vt::crosswords::grid::Scroll;
    use rio_vt::event::{VoidListener, WindowId};
    use rio_vt::performer::handler::{Handler as _, Processor};

    fn make_term(cols: usize, rows: usize, history: usize) -> Crosswords<VoidListener> {
        Crosswords::new(
            TermSize::new(cols, rows),
            CursorShape::Block,
            VoidListener,
            WindowId::from(0),
            0,
            history,
        )
    }

    fn feed_with_marks(
        term: &mut Crosswords<VoidListener>,
        processor: &mut Processor,
        prompt_break: &mut PromptBreak,
        marks: &mut PromptMarkIndex,
        bytes: &[u8],
    ) {
        let mut tok = OscTokenizer::new(&[b"133"]);
        let mut cuts = Vec::new();
        tok.feed_at(bytes, |off, payload| {
            if let Some(mark) = PromptMark::parse(payload) {
                cuts.push((off, Some(mark)));
            } else if payload.starts_with(b"133;C") {
                cuts.push((off, None));
            }
        });
        let mut at = 0usize;
        for (off, mark) in cuts {
            if at < off {
                processor.advance(term, &bytes[at..off]);
                at = off;
            }
            match mark {
                Some(PromptMark::Opened) => {
                    prompt_break.apply(term, PromptMark::Opened);
                    marks.record_prompt_open(term);
                }
                Some(PromptMark::Ready) => {
                    prompt_break.apply(term, PromptMark::Ready);
                    marks.record_prompt_ready(term);
                }
                None => marks.record_command_start(),
            }
        }
        if at < bytes.len() {
            processor.advance(term, &bytes[at..]);
        }
    }

    fn row_text(term: &Crosswords<VoidListener>, abs_row: i64) -> String {
        let live = live_start(term);
        let line = Line((abs_row - live) as i32);
        let mut s = String::new();
        for col in 0..term.columns() {
            let c = term.grid[line][Column(col)].c();
            s.push(if c == '\0' { ' ' } else { c });
        }
        s.trim_end().to_string()
    }

    fn scroll_to_abs(term: &mut Crosswords<VoidListener>, target: i64) {
        let live = live_start(term);
        let desired = (live - target).clamp(0, term.grid.history_size() as i64) as i32;
        let delta = desired - term.display_offset() as i32;
        term.scroll_display(Scroll::Delta(delta));
    }

    #[test]
    fn previous_and_next_jump_accurately_across_long_output() {
        let mut term = make_term(80, 10, 1000);
        let mut processor = Processor::default();
        let mut pb = PromptBreak::default();
        let mut index = PromptMarkIndex::default();

        let mut stream = Vec::new();
        for p in 1..=5 {
            stream.extend_from_slice(
                format!("\x1b]133;A\x07PROMPT-{p}$ \x1b]133;B\x07cmd-{p}\x1b]133;C\x07\r\n")
                    .as_bytes(),
            );
            for l in 0..12 {
                stream.extend_from_slice(format!("output-{p}-{l}\r\n").as_bytes());
            }
            stream.extend_from_slice(b"\x1b]133;D;0\x07");
        }
        stream.extend_from_slice(b"\x1b]133;A\x07PROMPT-6$ \x1b]133;B\x07");
        feed_with_marks(&mut term, &mut processor, &mut pb, &mut index, &stream);

        assert_eq!(index.marks(&term).len(), 6);
        assert_eq!(term.display_offset(), 0);

        // Jump backwards from live bottom through PROMPT-5 .. PROMPT-1.
        for expected in (1..=5).rev() {
            let target = index
                .previous_prompt(&term)
                .unwrap_or_else(|| panic!("expected previous prompt {expected}"));
            assert!(
                row_text(&term, target).starts_with(&format!("PROMPT-{expected}$")),
                "expected PROMPT-{expected}$, got {:?}",
                row_text(&term, target)
            );
            scroll_to_abs(&mut term, target);
        }
        // At PROMPT-1, no earlier prompt exists.
        assert_eq!(index.previous_prompt(&term), None);

        // Jump forward through PROMPT-2 .. PROMPT-6 (returning to live bottom).
        for expected in 2..=6 {
            let target = index
                .next_prompt(&term)
                .unwrap_or_else(|| panic!("expected next prompt {expected}"));
            assert!(
                row_text(&term, target).starts_with(&format!("PROMPT-{expected}$")),
                "expected PROMPT-{expected}$, got {:?}",
                row_text(&term, target)
            );
            scroll_to_abs(&mut term, target);
        }
        assert_eq!(term.display_offset(), 0);
        // Already at live bottom, next_prompt is a no-op.
        assert_eq!(index.next_prompt(&term), None);
    }

    #[test]
    fn marks_remain_exact_across_narrowing_and_widening_reflow() {
        let mut term = make_term(80, 12, 1000);
        let mut processor = Processor::default();
        let mut pb = PromptBreak::default();
        let mut index = PromptMarkIndex::default();

        let long_line = "X".repeat(75);
        let mut stream = Vec::new();
        for p in 1..=4 {
            stream.extend_from_slice(
                format!("\x1b]133;A\x07P{p}$ \x1b]133;B\x07\x1b]133;C\x07\r\n").as_bytes(),
            );
            for _ in 0..3 {
                stream.extend_from_slice(format!("{long_line}\r\n").as_bytes());
            }
            stream.extend_from_slice(b"\x1b]133;D;0\x07");
        }
        stream.extend_from_slice(b"\x1b]133;A\x07P5$ \x1b]133;B\x07");
        feed_with_marks(&mut term, &mut processor, &mut pb, &mut index, &stream);

        // Narrow 80 -> 30 (each 75-char output line wraps into 3 physical rows).
        let snap = index.capture_before_resize(&term);
        let delta = crate::legacy_terminal::prompt_reflow::resize(&mut term, TermSize::new(30, 12), false, false);
        index.apply_after_resize(&term, snap, delta, false, false);

        let marks_narrow = index.marks(&term).to_vec();
        assert_eq!(marks_narrow.len(), 5);
        for (i, &row) in marks_narrow.iter().enumerate() {
            let expected = format!("P{}$", i + 1);
            assert!(
                row_text(&term, row).starts_with(&expected),
                "after narrow reflow, mark {i} at row {row} was {:?}",
                row_text(&term, row)
            );
        }

        // Widen 30 -> 100 (unwraps all output lines back to 1 physical row).
        let snap = index.capture_before_resize(&term);
        let delta = crate::legacy_terminal::prompt_reflow::resize(&mut term, TermSize::new(100, 12), false, false);
        index.apply_after_resize(&term, snap, delta, false, false);

        let marks_wide = index.marks(&term).to_vec();
        assert_eq!(marks_wide.len(), 5);
        for (i, &row) in marks_wide.iter().enumerate() {
            let expected = format!("P{}$", i + 1);
            assert!(
                row_text(&term, row).starts_with(&expected),
                "after wide reflow, mark {i} at row {row} was {:?}",
                row_text(&term, row)
            );
        }
    }

    #[test]
    fn marks_survive_scrollback_trimming_and_narrowing_eviction() {
        // Small scrollback limit so narrowing forces eviction of oldest lines.
        let mut term = make_term(80, 10, 30);
        let mut processor = Processor::default();
        let mut pb = PromptBreak::default();
        let mut index = PromptMarkIndex::default();

        let long_line = "Y".repeat(70);
        let mut stream = Vec::new();
        for p in 1..=12 {
            stream.extend_from_slice(
                format!("\x1b]133;A\x07TRIM-{p}$ \x1b]133;B\x07\x1b]133;C\x07\r\n").as_bytes(),
            );
            for _ in 0..3 {
                stream.extend_from_slice(format!("{long_line}\r\n").as_bytes());
            }
            stream.extend_from_slice(b"\x1b]133;D;0\x07");
        }
        stream.extend_from_slice(b"\x1b]133;A\x07TRIM-13$ \x1b]133;B\x07");
        feed_with_marks(&mut term, &mut processor, &mut pb, &mut index, &stream);

        // Some oldest prompts are already evicted by scrollback cap.
        let before_marks = index.marks(&term).to_vec();
        assert!(before_marks.len() < 13);
        assert!(!before_marks.is_empty());
        for &row in &before_marks {
            assert!(
                row_text(&term, row).starts_with("TRIM-"),
                "before reflow, row {row} was {:?}",
                row_text(&term, row)
            );
        }

        // Now narrow 80 -> 25, forcing additional eviction during reflow.
        let snap = index.capture_before_resize(&term);
        let delta = crate::legacy_terminal::prompt_reflow::resize(&mut term, TermSize::new(25, 10), false, false);
        assert!(delta.new_lines_evicted > delta.old_lines_evicted);
        index.apply_after_resize(&term, snap, delta, false, false);

        let after_marks = index.marks(&term).to_vec();
        assert!(!after_marks.is_empty());
        for &row in &after_marks {
            assert!(
                row_text(&term, row).starts_with("TRIM-"),
                "after narrowing eviction, row {row} was {:?}",
                row_text(&term, row)
            );
        }
    }

    #[test]
    fn dangling_prompt_sp_advances_mark_to_prompt_row() {
        let mut term = make_term(20, 10, 100);
        let mut processor = Processor::default();
        let mut pb = PromptBreak::default();
        let mut index = PromptMarkIndex::default();

        // Output without newline, then zsh PROMPT_SP pads to wrap before prompt.
        let mut stream = Vec::new();
        stream.extend_from_slice(b"dangling");
        stream.extend_from_slice(b"\x1b]133;A\x07");
        stream.extend_from_slice(b"%");
        stream.extend_from_slice(&vec![b' '; 11]); // wraps 20-col row
        stream.extend_from_slice(b"ZPROMPT$ \x1b]133;B\x07");
        feed_with_marks(&mut term, &mut processor, &mut pb, &mut index, &stream);

        let marks = index.marks(&term).to_vec();
        assert_eq!(marks.len(), 1);
        assert!(
            row_text(&term, marks[0]).starts_with("ZPROMPT$"),
            "expected ZPROMPT$, got {:?}",
            row_text(&term, marks[0])
        );
    }

    #[test]
    fn alt_screen_ignores_marks_and_clear_scrollback_preserves_active() {
        let mut term = make_term(80, 10, 100);
        let mut processor = Processor::default();
        let mut pb = PromptBreak::default();
        let mut index = PromptMarkIndex::default();

        // Prompt in scrollback + prompt on active screen.
        let mut stream = Vec::new();
        stream.extend_from_slice(b"\x1b]133;A\x07OLD$ \x1b]133;B\x07\x1b]133;C\x07\r\n");
        for _ in 0..12 {
            stream.extend_from_slice(b"line\r\n");
        }
        stream.extend_from_slice(b"\x1b]133;A\x07LIVE$ \x1b]133;B\x07");
        // Enter alt screen and emit a stray OSC 133;A, then leave.
        stream.extend_from_slice(b"\x1b[?1049h\x1b]133;A\x07ALT$ \x1b]133;B\x07\x1b[?1049l");
        feed_with_marks(&mut term, &mut processor, &mut pb, &mut index, &stream);

        assert_eq!(index.marks(&term).len(), 2);

        // Simulate CSI 3 J (clear scrollback).
        let old_live = live_start(&term);
        term.clear_screen(rio_vt::ansi::ClearMode::Saved);
        let new_live = live_start(&term);
        index.clear_scrollback(old_live, new_live);

        let remaining = index.marks(&term).to_vec();
        assert_eq!(remaining.len(), 1);
        assert!(row_text(&term, remaining[0]).starts_with("LIVE$"));
    }
}
