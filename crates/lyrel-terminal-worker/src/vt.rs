//! Narrow [`VtEngine`] trait and pure-Rust `alacritty_terminal` backend with dual scrollback caps
//! (`10,000` lines and `16 MiB` byte budget), Windows ConPTY `resizePullScrollback = false`,
//! single-terminal `catch_unwind` panic isolation, and custom ANSI state serialization.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config as TermConfig, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor};

use crate::input_mode::{SinglePassHandler, TerminalInputModeTracker};

/// Default maximum scrollback history lines (`10,000`).
pub const DEFAULT_MAX_HISTORY_LINES: usize = 10_000;

/// Default maximum scrollback history byte budget (`16 MiB`).
pub const DEFAULT_MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;

/// Number of history lines included during slow-client catch-up replay (`500`).
pub const DEFAULT_CATCHUP_HISTORY_LINES: usize = 500;

/// Resolves whether scrollback lines may be pulled into the viewport when growing terminal height.
///
/// Under Windows ConPTY this is ALWAYS forced to `false`.
pub const fn resolve_resize_pull_scrollback(requested: bool, is_windows_conpty: bool) -> bool {
    if is_windows_conpty { false } else { requested }
}

/// Configuration for a headless VT instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtConfig {
    /// Initial terminal column count (clamped to `>= 2` internally by `alacritty_terminal`).
    pub cols: u16,
    /// Initial terminal row count (clamped to `>= 1`).
    pub rows: u16,
    /// Hard maximum scrollback history line count (default `10,000`).
    pub max_history_lines: usize,
    /// Hard maximum scrollback history byte budget (default `16 MiB`).
    pub max_history_bytes: usize,
    /// Requested resize pull-scrollback policy; forced `false` on Windows ConPTY.
    pub resize_pull_scrollback: bool,
}

impl VtConfig {
    /// Builds a default configuration (`10,000` lines, `16 MiB`, ConPTY-safe resize policy).
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
            max_history_lines: DEFAULT_MAX_HISTORY_LINES,
            max_history_bytes: DEFAULT_MAX_HISTORY_BYTES,
            resize_pull_scrollback: resolve_resize_pull_scrollback(false, cfg!(windows)),
        }
    }

    /// Returns the effective `resizePullScrollback` setting for the current host platform.
    pub const fn effective_resize_pull_scrollback(&self) -> bool {
        resolve_resize_pull_scrollback(self.resize_pull_scrollback, cfg!(windows))
    }
}

/// Options controlling ANSI replay serialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayOptions {
    /// Optional cap on how many trailing scrollback lines to serialize (e.g. `Some(500)` for catch-up).
    pub max_history_lines: Option<usize>,
}

/// Outcome returned from feeding a raw PTY output batch into a [`VtEngine`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VtFeedOutcome {
    /// `Some(title_opt)` when an OSC title sequence changed the title during this batch.
    pub title_changed: Option<Option<String>>,
    /// `true` if a VT parse panic was caught and only this terminal instance was reset.
    pub reset_occurred: bool,
}

/// Self-contained ANSI replay snapshot produced by [`VtEngine::serialize_replay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtReplaySnapshot {
    /// Serialized ANSI/VT state stream restoring screen, scrollback, modes, cursor, title, and preamble.
    pub payload: Vec<u8>,
    /// Terminal viewport rows at snapshot time.
    pub rows: u32,
    /// Terminal viewport columns at snapshot time.
    pub cols: u32,
    /// Number of retained scrollback lines preceding the visible viewport included in `payload`.
    pub retained_history_lines: u64,
    /// `true` if serialization panicked and only this terminal instance was reset.
    pub reset_occurred: bool,
}

/// Narrow headless VT engine contract decoupled from `alacritty_terminal`.
pub trait VtEngine: Send {
    /// Feeds raw PTY output bytes through the VT parser and single-pass input mode tracker.
    fn feed(&mut self, bytes: &[u8]) -> VtFeedOutcome;
    /// Resizes the VT viewport, honoring `resizePullScrollback = false` on Windows ConPTY.
    fn resize(&mut self, cols: u16, rows: u16);
    /// Serializes the full ANSI state snapshot (wrapped in `catch_unwind`).
    fn serialize_replay(&mut self, options: ReplayOptions) -> VtReplaySnapshot;
    /// Returns the single-pass input mode tracker.
    fn input_mode_tracker(&self) -> &TerminalInputModeTracker;
    /// Returns `(cols, rows)` of the active viewport.
    fn dimensions(&self) -> (u16, u16);
    /// Returns whether `resizePullScrollback` is effectively enabled on this engine.
    fn resize_pull_scrollback(&self) -> bool;
    /// Returns total retained scrollback lines (excluding the active viewport).
    fn history_lines(&self) -> usize;
    /// Returns total accounted scrollback byte size.
    fn history_bytes(&self) -> usize;
    /// Returns the current display title, if set via OSC or explicit title update.
    fn title(&self) -> Option<&str>;
    /// Explicitly updates the stored title without marking a dirty OSC transition.
    fn set_title(&mut self, title: Option<String>);
    /// Returns visible screen text (for diagnostics/verification).
    fn viewport_text(&self) -> Vec<String>;
    /// Returns retained scrollback text from oldest to newest (for diagnostics/verification).
    fn history_text(&self) -> Vec<String>;
    /// Returns 0-based cursor `(row, col)` inside the visible viewport.
    fn cursor_position(&self) -> (usize, usize);
    /// Returns active `TermMode` bitflags encoded as `u32` (visibility, DECCKM, alt screen, etc.).
    fn mode_bits(&self) -> u32;
    /// Resets only this terminal instance to a clean initial state.
    fn reset(&mut self);
}

#[derive(Clone, Copy)]
struct TermDimensions {
    cols: usize,
    rows: usize,
}

impl Dimensions for TermDimensions {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Default pure-Rust [`VtEngine`] implementation backed by `alacritty_terminal`.
pub struct AlacrittyVtEngine {
    cols: u16,
    rows: u16,
    max_history_lines: usize,
    max_history_bytes: usize,
    resize_pull_scrollback: bool,
    term: Term<VoidListener>,
    processor: Processor,
    tracker: TerminalInputModeTracker,
    /// Scrollback rows preserved intact across height-grow resizes when `resize_pull_scrollback == false`.
    pinned_scrollback: VecDeque<Row<Cell>>,
    cached_history_bytes: usize,
    upper_bound_bytes_since_scan: usize,
    history_bytes_dirty: bool,
    has_hyperlinks: bool,
}

impl AlacrittyVtEngine {
    /// Creates a new `alacritty_terminal`-backed headless VT engine.
    pub fn new(config: VtConfig) -> Self {
        let effective_pull = config.effective_resize_pull_scrollback();
        let cols = config.cols.max(2);
        let rows = config.rows.max(1);
        let term = build_term(cols, rows, config.max_history_lines);
        Self {
            cols,
            rows,
            max_history_lines: config.max_history_lines,
            max_history_bytes: config.max_history_bytes,
            resize_pull_scrollback: effective_pull,
            term,
            processor: Processor::new(),
            tracker: TerminalInputModeTracker::new(rows as usize),
            pinned_scrollback: VecDeque::new(),
            cached_history_bytes: 0,
            upper_bound_bytes_since_scan: 0,
            history_bytes_dirty: false,
            has_hyperlinks: false,
        }
    }

    /// Creates an engine with an explicit `is_windows_conpty` policy flag (used for cross-platform ConPTY tests).
    pub fn with_conpty_policy(mut config: VtConfig, is_windows_conpty: bool) -> Self {
        let effective =
            resolve_resize_pull_scrollback(config.resize_pull_scrollback, is_windows_conpty);
        config.resize_pull_scrollback = effective;
        let mut engine = Self::new(config);
        engine.resize_pull_scrollback = effective;
        engine
    }

    fn rebuild_clean(&mut self) {
        self.term = build_term(self.cols, self.rows, self.max_history_lines);
        self.processor = Processor::new();
        self.tracker.reset(self.rows as usize);
        self.pinned_scrollback.clear();
        self.cached_history_bytes = 0;
        self.upper_bound_bytes_since_scan = 0;
        self.history_bytes_dirty = false;
        self.has_hyperlinks = false;
    }

    fn total_history_lines(&self) -> usize {
        self.pinned_scrollback.len() + self.term.grid().history_size()
    }

    fn enforce_history_line_cap(&mut self) {
        if self.pinned_scrollback.is_empty() {
            return;
        }
        let grid_hist = self.term.grid().history_size();
        let total = self.pinned_scrollback.len() + grid_hist;
        if total > self.max_history_lines {
            let mut drop_count = total - self.max_history_lines;
            let drop_pinned = drop_count.min(self.pinned_scrollback.len());
            for _ in 0..drop_pinned {
                self.pinned_scrollback.pop_front();
            }
            drop_count -= drop_pinned;
            if drop_count > 0 {
                let keep_grid = grid_hist.saturating_sub(drop_count);
                self.term.grid_mut().update_history(keep_grid);
                self.term.grid_mut().update_history(self.max_history_lines);
            }
        }
    }

    fn enforce_history_byte_cap_exact(&mut self) {
        let grid_hist = self.term.grid().history_size();
        let mut used_bytes = 0usize;
        let mut keep_grid = 0usize;
        let mut overflowed = false;

        for offset in 1..=grid_hist {
            let line = Line(-(offset as i32));
            let row_bytes = estimate_row_bytes(&self.term.grid()[line]);
            if used_bytes.saturating_add(row_bytes) > self.max_history_bytes {
                overflowed = true;
                break;
            }
            used_bytes += row_bytes;
            keep_grid += 1;
        }

        let mut keep_pinned = 0usize;
        if !overflowed {
            for row in self.pinned_scrollback.iter().rev() {
                let row_bytes = estimate_row_bytes(row);
                if used_bytes.saturating_add(row_bytes) > self.max_history_bytes {
                    overflowed = true;
                    break;
                }
                used_bytes += row_bytes;
                keep_pinned += 1;
            }
        }

        if overflowed {
            let drop_pinned = self.pinned_scrollback.len().saturating_sub(keep_pinned);
            for _ in 0..drop_pinned {
                self.pinned_scrollback.pop_front();
            }
            if keep_grid < grid_hist {
                self.term.grid_mut().update_history(keep_grid);
                self.term.grid_mut().update_history(self.max_history_lines);
            }
        }

        self.cached_history_bytes = used_bytes;
        self.upper_bound_bytes_since_scan = 0;
        self.history_bytes_dirty = false;
    }

    fn enforce_history_caps_after_feed(&mut self, bytes: &[u8]) {
        self.enforce_history_line_cap();
        if !self.has_hyperlinks && bytes.windows(3).any(|w| w == b"]8;") {
            self.has_hyperlinks = true;
        }
        let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
        let max_rows = newlines
            .saturating_add(bytes.len() / (self.cols.max(1) as usize))
            .saturating_add(1);
        let row_upper = (self.cols as usize).saturating_mul(4).saturating_add(1);
        let delta_upper = max_rows.saturating_mul(row_upper).max(bytes.len());
        self.upper_bound_bytes_since_scan =
            self.upper_bound_bytes_since_scan.saturating_add(delta_upper);
        self.history_bytes_dirty = true;
        if self.has_hyperlinks
            || self
                .cached_history_bytes
                .saturating_add(self.upper_bound_bytes_since_scan)
                > self.max_history_bytes
        {
            self.enforce_history_byte_cap_exact();
        }
    }

    fn compute_exact_history_bytes(&self) -> usize {
        let mut total = 0usize;
        for row in &self.pinned_scrollback {
            total = total.saturating_add(estimate_row_bytes(row));
        }
        let grid = self.term.grid();
        let grid_hist = grid.history_size();
        for offset in 1..=grid_hist {
            let line = Line(-(offset as i32));
            total = total.saturating_add(estimate_row_bytes(&grid[line]));
        }
        total
    }

    fn serialize_inner(&self, options: ReplayOptions) -> VtReplaySnapshot {
        let grid = self.term.grid();
        let mode = *self.term.mode();
        let is_alt = mode.contains(TermMode::ALT_SCREEN);
        let screen_lines = grid.screen_lines();
        let cols = grid.columns();

        let mut out = Vec::with_capacity(4096);

        // Reset SGR and enter the matching screen buffer cleanly (clearing any stale scrollback).
        if is_alt {
            out.extend_from_slice(b"\x1b[?1049h\x1b[0m\x1b[2J\x1b[H");
        } else {
            out.extend_from_slice(b"\x1b[?1049l\x1b[0m\x1b[2J\x1b[3J\x1b[H");
        }

        let mut sgr = SgrState::default();
        let mut active_hyperlink: Option<String> = None;
        let mut retained_history_lines = 0u64;

        if !is_alt {
            let grid_hist = grid.history_size();
            let pinned_len = self.pinned_scrollback.len();
            let total_hist = pinned_len + grid_hist;
            let take_hist = options
                .max_history_lines
                .map_or(total_hist, |cap| cap.min(total_hist));
            let skip_hist = total_hist - take_hist;
            retained_history_lines = take_hist as u64;

            let mut emitted_any = false;
            let mut prev_wrapped = false;

            // Emit pinned scrollback rows first (oldest -> newest).
            for (idx, row) in self.pinned_scrollback.iter().enumerate() {
                if idx < skip_hist {
                    continue;
                }
                if emitted_any && !prev_wrapped {
                    sgr.emit_reset_if_needed(&mut out);
                    close_hyperlink_if_needed(&mut active_hyperlink, &mut out);
                    out.extend_from_slice(b"\r\n");
                }
                prev_wrapped = serialize_row(row, cols, &mut sgr, &mut active_hyperlink, &mut out);
                emitted_any = true;
            }

            // Emit grid scrollback rows (oldest -> newest).
            let grid_skip = skip_hist.saturating_sub(pinned_len);
            for idx in grid_skip..grid_hist {
                let line = Line(-((grid_hist - idx) as i32));
                let row = &grid[line];
                if emitted_any && !prev_wrapped {
                    sgr.emit_reset_if_needed(&mut out);
                    close_hyperlink_if_needed(&mut active_hyperlink, &mut out);
                    out.extend_from_slice(b"\r\n");
                }
                prev_wrapped = serialize_row(row, cols, &mut sgr, &mut active_hyperlink, &mut out);
                emitted_any = true;
            }

            // Separate history from visible viewport with a newline when history was emitted.
            if emitted_any && !prev_wrapped {
                sgr.emit_reset_if_needed(&mut out);
                close_hyperlink_if_needed(&mut active_hyperlink, &mut out);
                out.extend_from_slice(b"\r\n");
            }
        }

        // Compute last viewport row to emit so trailing blank lines below content/cursor
        // do not push visible content into scrollback when replaying into a shorter client VT.
        let cursor_row =
            (grid.cursor.point.line.0.max(0) as usize).min(screen_lines.saturating_sub(1));
        let last_screen_row = if is_alt || screen_lines == 0 {
            screen_lines.saturating_sub(1)
        } else {
            let mut highest_non_default = 0usize;
            for row_idx in 0..screen_lines {
                let row = &grid[Line(row_idx as i32)];
                let limit = row.len().min(cols);
                if (0..limit).any(|col| !is_default_blank_cell(&row[Column(col)])) {
                    highest_non_default = row_idx;
                }
            }
            highest_non_default.max(cursor_row)
        };

        // Emit visible viewport rows up through `last_screen_row`.
        for row_idx in 0..=last_screen_row {
            let row = &grid[Line(row_idx as i32)];
            let wrapped = serialize_row(row, cols, &mut sgr, &mut active_hyperlink, &mut out);
            if row_idx < last_screen_row && !wrapped {
                sgr.emit_reset_if_needed(&mut out);
                close_hyperlink_if_needed(&mut active_hyperlink, &mut out);
                out.extend_from_slice(b"\r\n");
            }
        }

        // Close any open hyperlink and reset SGR attributes.
        close_hyperlink_if_needed(&mut active_hyperlink, &mut out);
        sgr.emit_reset_if_needed(&mut out);

        // Restore scroll region (DECSTBM homes cursor, so always emit before cursor position).
        let mut emitted_scroll_region = false;
        if let Some((top, bottom)) = self.tracker.scroll_region() {
            let clamped_bottom = bottom.min(screen_lines).max(1);
            let clamped_top = top.min(clamped_bottom);
            if !(clamped_top == 1 && clamped_bottom == screen_lines) {
                out.extend_from_slice(format!("\x1b[{clamped_top};{clamped_bottom}r").as_bytes());
                emitted_scroll_region = true;
            }
        }

        // Restore DEC private modes.
        emit_private_mode(&mut out, 25, mode.contains(TermMode::SHOW_CURSOR));
        emit_private_mode(&mut out, 7, mode.contains(TermMode::LINE_WRAP));
        if mode.contains(TermMode::APP_CURSOR) {
            out.extend_from_slice(b"\x1b[?1h");
        }
        if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            out.extend_from_slice(b"\x1b[?1000h");
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            out.extend_from_slice(b"\x1b[?1002h");
        } else if mode.contains(TermMode::MOUSE_MOTION) {
            out.extend_from_slice(b"\x1b[?1003h");
        }
        if mode.contains(TermMode::FOCUS_IN_OUT) {
            out.extend_from_slice(b"\x1b[?1004h");
        }
        if mode.contains(TermMode::UTF8_MOUSE) {
            out.extend_from_slice(b"\x1b[?1005h");
        }
        if mode.contains(TermMode::SGR_MOUSE) {
            out.extend_from_slice(b"\x1b[?1006h");
        }
        if mode.contains(TermMode::ALTERNATE_SCROLL) {
            out.extend_from_slice(b"\x1b[?1007h");
        }
        if mode.contains(TermMode::URGENCY_HINTS) {
            out.extend_from_slice(b"\x1b[?1042h");
        }
        if mode.contains(TermMode::BRACKETED_PASTE) {
            out.extend_from_slice(b"\x1b[?2004h");
        }
        if mode.contains(TermMode::APP_KEYPAD) {
            out.extend_from_slice(b"\x1b=");
        }

        // Restore DECSCUSR cursor style (shape + blinking).
        let cursor_style = self.tracker.cursor_style();
        let decscusr = match (cursor_style.shape, cursor_style.blinking) {
            (CursorShape::Block, true) => 1,
            (CursorShape::Block, false) => 2,
            (CursorShape::Underline, true) => 3,
            (CursorShape::Underline, false) => 4,
            (CursorShape::Beam, true) => 5,
            (CursorShape::Beam, false) => 6,
            (CursorShape::HollowBlock, true) => 1,
            (CursorShape::HollowBlock, false) => 2,
            (CursorShape::Hidden, _) => 2,
        };
        out.extend_from_slice(format!("\x1b[{decscusr} q").as_bytes());
        if cursor_style.blinking {
            out.extend_from_slice(b"\x1b[?12h");
        } else {
            out.extend_from_slice(b"\x1b[?12l");
        }

        // Restore Origin Mode (?6h) and cursor position accurately.
        let cursor = grid.cursor.point;
        let col_1 = (cursor.column.0 + 1).min(cols);
        if mode.contains(TermMode::ORIGIN) {
            out.extend_from_slice(b"\x1b[?6h");
            let origin_top = self
                .tracker
                .scroll_region()
                .map_or(0, |(top, _)| top.saturating_sub(1));
            let rel_row = cursor.line.0.max(0) as usize;
            let row_1 = rel_row.saturating_sub(origin_top) + 1;
            out.extend_from_slice(format!("\x1b[{row_1};{col_1}H").as_bytes());
        } else if !is_alt
            && !emitted_scroll_region
            && retained_history_lines > 0
            && last_screen_row + 1 < screen_lines
        {
            // When history preceded a truncated screen (fewer than `screen_lines` rows emitted),
            // position relative to `last_screen_row` so a taller/shorter client does not jump
            // the cursor back into scrollback lines.
            let rows_up = last_screen_row.saturating_sub(cursor_row);
            if rows_up > 0 {
                out.extend_from_slice(format!("\x1b[{rows_up}A").as_bytes());
            }
            out.extend_from_slice(format!("\x1b[{col_1}G").as_bytes());
        } else {
            let row_1 = (cursor.line.0.max(0) as usize + 1).min(screen_lines);
            out.extend_from_slice(format!("\x1b[{row_1};{col_1}H").as_bytes());
        }

        // Restore OSC window title (control bytes stripped to avoid escape injection).
        if let Some(title) = self.tracker.title() {
            let sanitized = sanitize_osc_title(title);
            out.extend_from_slice(format!("\x1b]2;{sanitized}\x07").as_bytes());
        }

        // Append single-pass input mode preamble (Kitty keyboard protocol + Win32 input mode).
        out.extend_from_slice(&self.tracker.replay_preamble());

        VtReplaySnapshot {
            payload: out,
            rows: screen_lines as u32,
            cols: cols as u32,
            retained_history_lines,
            reset_occurred: false,
        }
    }
}

impl VtEngine for AlacrittyVtEngine {
    fn feed(&mut self, bytes: &[u8]) -> VtFeedOutcome {
        if bytes.is_empty() {
            return VtFeedOutcome::default();
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.tracker.begin_batch();
            {
                let mut handler = SinglePassHandler {
                    term: &mut self.term,
                    tracker: &mut self.tracker,
                };
                self.processor.advance(&mut handler, bytes);
            }
            self.enforce_history_caps_after_feed(bytes);
            self.tracker.take_title_change()
        }));

        match result {
            Ok(title_changed) => VtFeedOutcome {
                title_changed,
                reset_occurred: false,
            },
            Err(_) => {
                // Isolate the fault: reset ONLY this single terminal instance.
                self.rebuild_clean();
                VtFeedOutcome {
                    title_changed: None,
                    reset_occurred: true,
                }
            }
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let new_cols = cols.max(2);
        let new_rows = rows.max(1);
        let old_rows = self.rows;
        self.cols = new_cols;
        self.rows = new_rows;

        let is_alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        if !self.resize_pull_scrollback && new_rows > old_rows && !is_alt {
            // Preserve scrollback verbatim instead of letting alacritty_terminal pull lines
            // down into the visible viewport when growing height (Windows ConPTY contract).
            let grid_hist = self.term.grid().history_size();
            for offset in (1..=grid_hist).rev() {
                let row = self.term.grid()[Line(-(offset as i32))].clone();
                self.pinned_scrollback.push_back(row);
            }
            self.term.grid_mut().update_history(0);
            self.term.resize(TermDimensions {
                cols: new_cols as usize,
                rows: new_rows as usize,
            });
            self.term.grid_mut().update_history(self.max_history_lines);
        } else {
            self.term.resize(TermDimensions {
                cols: new_cols as usize,
                rows: new_rows as usize,
            });
        }
        self.tracker.on_resize(new_rows as usize);
        self.enforce_history_line_cap();
        self.enforce_history_byte_cap_exact();
    }

    fn serialize_replay(&mut self, options: ReplayOptions) -> VtReplaySnapshot {
        let result = catch_unwind(AssertUnwindSafe(|| self.serialize_inner(options)));
        match result {
            Ok(snapshot) => snapshot,
            Err(_) => {
                self.rebuild_clean();
                let mut fallback = self.serialize_inner(ReplayOptions::default());
                fallback.reset_occurred = true;
                fallback
            }
        }
    }

    fn input_mode_tracker(&self) -> &TerminalInputModeTracker {
        &self.tracker
    }

    fn dimensions(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    fn resize_pull_scrollback(&self) -> bool {
        self.resize_pull_scrollback
    }

    fn history_lines(&self) -> usize {
        self.total_history_lines()
    }

    fn history_bytes(&self) -> usize {
        if !self.history_bytes_dirty {
            self.cached_history_bytes
        } else {
            self.compute_exact_history_bytes()
        }
    }

    fn title(&self) -> Option<&str> {
        self.tracker.title()
    }

    fn set_title(&mut self, title: Option<String>) {
        self.tracker.set_explicit_title(title);
    }

    fn viewport_text(&self) -> Vec<String> {
        let grid = self.term.grid();
        let cols = grid.columns();
        (0..grid.screen_lines())
            .map(|r| row_to_plain_string(&grid[Line(r as i32)], cols))
            .collect()
    }

    fn history_text(&self) -> Vec<String> {
        let grid = self.term.grid();
        let cols = grid.columns();
        let mut lines = Vec::with_capacity(self.total_history_lines());
        for row in &self.pinned_scrollback {
            lines.push(row_to_plain_string(row, row.len().min(cols)));
        }
        let grid_hist = grid.history_size();
        for idx in 0..grid_hist {
            let line = Line(-((grid_hist - idx) as i32));
            lines.push(row_to_plain_string(&grid[line], cols));
        }
        lines
    }

    fn cursor_position(&self) -> (usize, usize) {
        let p = self.term.grid().cursor.point;
        (p.line.0.max(0) as usize, p.column.0)
    }

    fn mode_bits(&self) -> u32 {
        self.term.mode().bits()
    }

    fn reset(&mut self) {
        self.rebuild_clean();
    }
}

fn build_term(cols: u16, rows: u16, max_history_lines: usize) -> Term<VoidListener> {
    let config = TermConfig {
        scrolling_history: max_history_lines,
        kitty_keyboard: true,
        ..TermConfig::default()
    };
    let dims = TermDimensions {
        cols: cols.max(2) as usize,
        rows: rows.max(1) as usize,
    };
    Term::new(config, &dims, VoidListener)
}

fn estimate_row_bytes(row: &Row<Cell>) -> usize {
    let mut bytes = 1usize; // logical line delimiter
    let len = row.len();
    let mut last_non_default = 0usize;
    for col in 0..len {
        let cell = &row[Column(col)];
        if !is_default_blank_cell(cell) {
            last_non_default = col + 1;
        }
    }
    for col in 0..last_non_default {
        let cell = &row[Column(col)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        bytes += cell.c.len_utf8();
        if let Some(zw) = cell.zerowidth() {
            for ch in zw {
                bytes += ch.len_utf8();
            }
        }
        if let Some(link) = cell.hyperlink() {
            bytes += link.uri().len();
        }
    }
    bytes
}

fn is_default_blank_cell(cell: &Cell) -> bool {
    cell.c == ' '
        && cell.fg == Color::Named(NamedColor::Foreground)
        && cell.bg == Color::Named(NamedColor::Background)
        && (cell.flags - Flags::WRAPLINE).is_empty()
        && cell.zerowidth().is_none_or(<[char]>::is_empty)
        && cell.underline_color().is_none()
        && cell.hyperlink().is_none()
}

fn row_to_plain_string(row: &Row<Cell>, max_cols: usize) -> String {
    let limit = row.len().min(max_cols);
    let mut out = String::new();
    for col in 0..limit {
        let cell = &row[Column(col)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        out.push(cell.c);
        if let Some(zw) = cell.zerowidth() {
            for &ch in zw {
                out.push(ch);
            }
        }
    }
    out.trim_end_matches(' ').to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SgrState {
    fg: Color,
    bg: Color,
    underline_color: Option<Color>,
    flags: Flags,
}

impl Default for SgrState {
    fn default() -> Self {
        Self {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            underline_color: None,
            flags: Flags::empty(),
        }
    }
}

impl SgrState {
    const STYLE_MASK: Flags = Flags::BOLD
        .union(Flags::DIM)
        .union(Flags::ITALIC)
        .union(Flags::UNDERLINE)
        .union(Flags::DOUBLE_UNDERLINE)
        .union(Flags::UNDERCURL)
        .union(Flags::DOTTED_UNDERLINE)
        .union(Flags::DASHED_UNDERLINE)
        .union(Flags::INVERSE)
        .union(Flags::HIDDEN)
        .union(Flags::STRIKEOUT);

    fn is_default(&self) -> bool {
        self.fg == Color::Named(NamedColor::Foreground)
            && self.bg == Color::Named(NamedColor::Background)
            && self.underline_color.is_none()
            && self.flags.is_empty()
    }

    fn emit_reset_if_needed(&mut self, out: &mut Vec<u8>) {
        if !self.is_default() {
            out.extend_from_slice(b"\x1b[0m");
            *self = Self::default();
        }
    }

    fn transition_to(&mut self, cell: &Cell, out: &mut Vec<u8>) {
        let target_flags = cell.flags & Self::STYLE_MASK;
        let target_ul = cell.underline_color();
        if self.fg == cell.fg
            && self.bg == cell.bg
            && self.underline_color == target_ul
            && self.flags == target_flags
        {
            return;
        }

        let target = Self {
            fg: cell.fg,
            bg: cell.bg,
            underline_color: target_ul,
            flags: target_flags,
        };
        if target.is_default() {
            out.extend_from_slice(b"\x1b[0m");
            *self = target;
            return;
        }

        let mut params = Vec::with_capacity(12);
        params.push("0".to_owned());

        if target.flags.contains(Flags::BOLD) {
            params.push("1".to_owned());
        }
        if target.flags.contains(Flags::DIM) {
            params.push("2".to_owned());
        }
        if target.flags.contains(Flags::ITALIC) {
            params.push("3".to_owned());
        }
        if target.flags.contains(Flags::DOUBLE_UNDERLINE) {
            params.push("4:2".to_owned());
        } else if target.flags.contains(Flags::UNDERCURL) {
            params.push("4:3".to_owned());
        } else if target.flags.contains(Flags::DOTTED_UNDERLINE) {
            params.push("4:4".to_owned());
        } else if target.flags.contains(Flags::DASHED_UNDERLINE) {
            params.push("4:5".to_owned());
        } else if target.flags.contains(Flags::UNDERLINE) {
            params.push("4".to_owned());
        }
        if target.flags.contains(Flags::INVERSE) {
            params.push("7".to_owned());
        }
        if target.flags.contains(Flags::HIDDEN) {
            params.push("8".to_owned());
        }
        if target.flags.contains(Flags::STRIKEOUT) {
            params.push("9".to_owned());
        }

        push_sgr_color(&mut params, target.fg, true);
        push_sgr_color(&mut params, target.bg, false);
        if let Some(ul_color) = target.underline_color {
            push_sgr_underline_color(&mut params, ul_color);
        }

        out.extend_from_slice(b"\x1b[");
        out.extend_from_slice(params.join(";").as_bytes());
        out.push(b'm');
        *self = target;
    }
}

fn push_sgr_color(params: &mut Vec<String>, color: Color, is_fg: bool) {
    match color {
        Color::Named(named) => match named {
            NamedColor::Foreground | NamedColor::Background => {}
            NamedColor::Black => params.push(if is_fg { "30" } else { "40" }.to_owned()),
            NamedColor::Red => params.push(if is_fg { "31" } else { "41" }.to_owned()),
            NamedColor::Green => params.push(if is_fg { "32" } else { "42" }.to_owned()),
            NamedColor::Yellow => params.push(if is_fg { "33" } else { "43" }.to_owned()),
            NamedColor::Blue => params.push(if is_fg { "34" } else { "44" }.to_owned()),
            NamedColor::Magenta => params.push(if is_fg { "35" } else { "45" }.to_owned()),
            NamedColor::Cyan => params.push(if is_fg { "36" } else { "46" }.to_owned()),
            NamedColor::White => params.push(if is_fg { "37" } else { "47" }.to_owned()),
            NamedColor::BrightBlack => params.push(if is_fg { "90" } else { "100" }.to_owned()),
            NamedColor::BrightRed => params.push(if is_fg { "91" } else { "101" }.to_owned()),
            NamedColor::BrightGreen => params.push(if is_fg { "92" } else { "102" }.to_owned()),
            NamedColor::BrightYellow => params.push(if is_fg { "93" } else { "103" }.to_owned()),
            NamedColor::BrightBlue => params.push(if is_fg { "94" } else { "104" }.to_owned()),
            NamedColor::BrightMagenta => params.push(if is_fg { "95" } else { "105" }.to_owned()),
            NamedColor::BrightCyan => params.push(if is_fg { "96" } else { "106" }.to_owned()),
            NamedColor::BrightWhite => params.push(if is_fg { "97" } else { "107" }.to_owned()),
            other => {
                let code = if is_fg { 38 } else { 48 };
                params.push(format!("{code};5;{}", other as u8));
            }
        },
        Color::Indexed(idx) => {
            let code = if is_fg { 38 } else { 48 };
            params.push(format!("{code};5;{idx}"));
        }
        Color::Spec(rgb) => {
            let code = if is_fg { 38 } else { 48 };
            params.push(format!("{code};2;{};{};{}", rgb.r, rgb.g, rgb.b));
        }
    }
}

fn push_sgr_underline_color(params: &mut Vec<String>, color: Color) {
    match color {
        Color::Indexed(idx) => params.push(format!("58;5;{idx}")),
        Color::Spec(rgb) => params.push(format!("58;2;{};{};{}", rgb.r, rgb.g, rgb.b)),
        Color::Named(named) => {
            let idx = named as u8;
            if idx < 16 {
                params.push(format!("58;5;{idx}"));
            }
        }
    }
}

fn serialize_row(
    row: &Row<Cell>,
    max_cols: usize,
    sgr: &mut SgrState,
    active_hyperlink: &mut Option<String>,
    out: &mut Vec<u8>,
) -> bool {
    let limit = row.len().min(max_cols);
    let wrapped = limit > 0 && row[Column(limit - 1)].flags.contains(Flags::WRAPLINE);

    // Emit up to the last non-default cell unless the line wraps across the right margin.
    let end = if wrapped {
        limit
    } else {
        let mut last = 0usize;
        for col in 0..limit {
            if !is_default_blank_cell(&row[Column(col)]) {
                last = col + 1;
            }
        }
        last
    };

    let mut utf8_buf = [0u8; 4];
    for col in 0..end {
        let cell = &row[Column(col)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let cell_link = cell.hyperlink().map(|h| h.uri().to_owned());
        if *active_hyperlink != cell_link {
            close_hyperlink_if_needed(active_hyperlink, out);
            if let Some(ref uri) = cell_link {
                let clean = sanitize_osc_title(uri);
                out.extend_from_slice(format!("\x1b]8;;{clean}\x07").as_bytes());
                *active_hyperlink = cell_link;
            }
        }
        sgr.transition_to(cell, out);
        out.extend_from_slice(cell.c.encode_utf8(&mut utf8_buf).as_bytes());
        if let Some(zw) = cell.zerowidth() {
            for &ch in zw {
                out.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
            }
        }
    }
    wrapped
}

fn close_hyperlink_if_needed(active_hyperlink: &mut Option<String>, out: &mut Vec<u8>) {
    if active_hyperlink.take().is_some() {
        out.extend_from_slice(b"\x1b]8;;\x07");
    }
}

fn emit_private_mode(out: &mut Vec<u8>, mode_num: u16, enabled: bool) {
    let suffix = if enabled { 'h' } else { 'l' };
    out.extend_from_slice(format!("\x1b[?{mode_num}{suffix}").as_bytes());
}

fn sanitize_osc_title(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\x07' && c != '\x1b' && c != '\0')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_20000_line_feed_enforces_line_and_byte_caps_fast() {
        let mut vt = AlacrittyVtEngine::new(VtConfig::new(120, 24));
        let mut payload = String::with_capacity(20_000 * 64);
        for i in 0..20_000 {
            payload.push_str(&format!("LINE-{i:05} {}\r\n", "0".repeat(48)));
        }
        for chunk in payload.as_bytes().chunks(1024) {
            vt.feed(chunk);
        }
        assert_eq!(vt.history_lines(), DEFAULT_MAX_HISTORY_LINES);
        assert!(vt.history_bytes() <= DEFAULT_MAX_HISTORY_BYTES);
    }

    #[test]
    fn replay_36_row_vt_with_7_content_lines_into_24_row_vt_keeps_all_lines_visible() {
        let mut src = AlacrittyVtEngine::new(VtConfig::new(80, 36));
        src.feed(
            b"Microsoft Windows\r\n\
              (c) Microsoft\r\n\
              \r\n\
              C:\\repo> echo FINAL_SURVIVE_MARKER\r\n\
              FINAL_SURVIVE_MARKER\r\n\
              \r\n\
              C:\\repo> ",
        );
        assert_eq!(src.history_lines(), 0);
        assert_eq!(src.cursor_position(), (6, 9));

        let snapshot = src.serialize_replay(ReplayOptions::default());
        assert_eq!(snapshot.rows, 36);

        let mut dst = AlacrittyVtEngine::new(VtConfig::new(80, 24));
        let outcome = dst.feed(&snapshot.payload);
        assert!(!outcome.reset_occurred);
        assert_eq!(
            dst.history_lines(),
            0,
            "trailing blank lines must not push visible lines into scrollback"
        );
        let vp = dst.viewport_text();
        assert_eq!(vp[0], "Microsoft Windows");
        assert_eq!(vp[1], "(c) Microsoft");
        assert_eq!(vp[3], "C:\\repo> echo FINAL_SURVIVE_MARKER");
        assert_eq!(vp[4], "FINAL_SURVIVE_MARKER");
        assert_eq!(vp[6], "C:\\repo>");
        assert_eq!(dst.cursor_position(), (6, 9));
    }

    #[test]
    fn replay_36_row_vt_with_history_and_7_content_lines_preserves_cursor_row() {
        let mut src = AlacrittyVtEngine::with_conpty_policy(VtConfig::new(80, 24), true);
        for i in 0..4 {
            src.feed(format!("HIST-{i}\r\n").as_bytes());
        }
        src.feed(b"\x1b[2J\x1b[H");
        // Grow from 24 to 36 rows so ConPTY pins history while screen has only 7 content rows.
        src.resize(80, 36);
        src.feed(
            b"LINE-1\r\nLINE-2\r\nLINE-3\r\nLINE-4\r\nLINE-5\r\nLINE-6\r\nPROMPT> ",
        );
        assert_eq!(src.cursor_position(), (6, 8));

        let snapshot = src.serialize_replay(ReplayOptions::default());
        let mut dst = AlacrittyVtEngine::new(VtConfig::new(80, 24));
        let outcome = dst.feed(&snapshot.payload);
        assert!(!outcome.reset_occurred);
        let vp = dst.viewport_text();
        let prompt_row = vp.iter().position(|line| line == "PROMPT>").expect("PROMPT> visible");
        assert_eq!(dst.cursor_position(), (prompt_row, 8));
    }
}
