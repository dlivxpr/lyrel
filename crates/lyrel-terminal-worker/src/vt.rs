//! Narrow [`VtEngine`] trait and pure-Rust `rio-vt` backend with O(1) zero-decompression
//! `16 MiB` logical scrollback accounting, bounded incremental LZ4 history compression,
//! Windows ConPTY two-stage `resizePullScrollback = false`, single-terminal `catch_unwind`
//! panic isolation, 64 KiB streaming snapshots with `continuation` stitching, sparse
//! high-viewport protection, and 500-line slow-client catch-up replay.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rio_vt::ansi::CursorShape;
use rio_vt::config::colors::ColorRgb;
use rio_vt::crosswords::formatter::{FormatOptions, write_sgr};
use rio_vt::crosswords::grid::row::SemanticPrompt;
use rio_vt::crosswords::grid::{Dimensions, Grid};
use rio_vt::crosswords::pos::{Column, Line, Pos};
use rio_vt::crosswords::square::{ContentTag, Square};
use rio_vt::crosswords::style::Style;
use rio_vt::crosswords::{Crosswords, CrosswordsSize, Mode, ReplySink};
use rio_vt::event::{EventListener, WindowId};
use rio_vt::performer::handler::Processor;

use crate::framing::ProgramStatusEvent;
use crate::input_mode::{
    SinglePassHandler, TerminalInputModeTracker, VtCommandEvent, VtEventCollector, VtProtocolEvent,
    VtReplyCallback,
};
use crate::kitty_replay::{DEFAULT_SNAPSHOT_IMAGE_BUDGET_BYTES, build_kitty_replay_plan};
use crate::palette::TerminalPaletteSpec;
use crate::pty_manager::strip_windows_verbatim_prefix;

/// Direct reply callback type used by [`VtEngine::set_reply_sink`].
pub type VtReplySink = VtReplyCallback;

/// Default cell width in pixels for headless worker Kitty overlay geometry (`8px`).
const WORKER_DEFAULT_CELL_WIDTH_PX: u32 = 8;

/// Default cell height in pixels for headless worker Kitty overlay geometry (`18px`).
const WORKER_DEFAULT_CELL_HEIGHT_PX: u32 = 18;

/// Default maximum scrollback history lines (`10,000`).
pub const DEFAULT_MAX_HISTORY_LINES: usize = 10_000;

/// Default maximum scrollback history byte budget (`16 MiB`).
pub const DEFAULT_MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;

/// Number of history lines included during slow-client catch-up replay (`500`).
pub const DEFAULT_CATCHUP_HISTORY_LINES: usize = 500;

/// Maximum incomplete sequence bytes tracked by `Processor::track_continuation` (`16 KiB`).
pub const DEFAULT_CONTINUATION_MAX_BYTES: usize = 16 * 1024;

/// Number of history rows per `rio-vt` LZ4 compression block (`256`).
pub const HISTORY_COMPRESS_BLOCK_ROWS: usize = 256;

/// Default bounded number of history blocks compressed per incremental pass.
pub const DEFAULT_COMPRESS_MAX_BLOCKS: usize = 2;

/// Native per-terminal Kitty graphics cache limit (`64 MiB`).
pub const DEFAULT_GRAPHICS_TOTAL_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Resolves whether scrollback lines may be pulled into the viewport when growing terminal height.
///
/// Under Windows ConPTY this is ALWAYS forced to `false`.
pub const fn resolve_resize_pull_scrollback(requested: bool, is_windows_conpty: bool) -> bool {
    if is_windows_conpty { false } else { requested }
}

/// Configuration for a headless VT instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtConfig {
    /// Initial terminal column count (clamped to `>= 2`).
    pub cols: u16,
    /// Initial terminal row count (clamped to `>= 1`).
    pub rows: u16,
    /// Hard maximum scrollback history line count (default `10,000`).
    pub max_history_lines: usize,
    /// Hard maximum scrollback history byte budget (default `16 MiB`).
    pub max_history_bytes: usize,
    /// Requested resize pull-scrollback policy; forced `false` on Windows ConPTY.
    pub resize_pull_scrollback: bool,
    /// Maximum total encoded PNG bytes included in a full reconnect snapshot (`8 MiB` default).
    pub snapshot_image_budget_bytes: usize,
}

impl VtConfig {
    /// Builds a default configuration (`10,000` lines, `16 MiB`, `8 MiB` snapshot PNG cap, ConPTY-safe resize policy).
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
            max_history_lines: DEFAULT_MAX_HISTORY_LINES,
            max_history_bytes: DEFAULT_MAX_HISTORY_BYTES,
            resize_pull_scrollback: resolve_resize_pull_scrollback(false, cfg!(windows)),
            snapshot_image_budget_bytes: DEFAULT_SNAPSHOT_IMAGE_BUDGET_BYTES,
        }
    }

    /// Returns the effective `resizePullScrollback` setting for the current host platform.
    pub const fn effective_resize_pull_scrollback(&self) -> bool {
        resolve_resize_pull_scrollback(self.resize_pull_scrollback, cfg!(windows))
    }
}

/// Options controlling ANSI replay or plain-text capture serialization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayOptions {
    /// Optional cap on how many trailing scrollback lines to serialize (e.g. `Some(500)` for catch-up).
    pub max_history_lines: Option<usize>,
    /// When `true`, emits `FormatOptions::plain().with_scrollback(true)` UTF-8 text (unwrapped
    /// soft-wraps and trimmed trailing blank rows) instead of VT/ANSI escape sequences.
    pub plain: bool,
}

/// Outcome returned from feeding a raw PTY output batch into a [`VtEngine`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VtFeedOutcome {
    /// `Some(title_opt)` when an OSC title sequence changed the title during this batch.
    pub title_changed: Option<Option<String>>,
    /// `Some(cwd_opt)` when an OSC 7 or OSC 9;9 sequence changed or cleared the working directory.
    pub cwd_changed: Option<Option<String>>,
    /// Chronologically interleaved OSC 133 and OSC 7501 protocol events captured during this batch.
    pub protocol_events: Vec<VtProtocolEvent>,
    /// `true` if a VT parse panic was caught and only this terminal instance was reset.
    pub reset_occurred: bool,
}

impl VtFeedOutcome {
    /// Iterates over OSC 133 **Command zone** lifecycle transitions captured during this batch.
    pub fn command_events(&self) -> impl Iterator<Item = &VtCommandEvent> {
        self.protocol_events.iter().filter_map(|ev| match ev {
            VtProtocolEvent::Command(cmd) => Some(cmd),
            VtProtocolEvent::ProgramStatus(_) => None,
        })
    }

    /// Iterates over OSC 7501 **Program status** events captured during this batch.
    pub fn program_status_events(&self) -> impl Iterator<Item = &ProgramStatusEvent> {
        self.protocol_events.iter().filter_map(|ev| match ev {
            VtProtocolEvent::ProgramStatus(ps) => Some(ps),
            VtProtocolEvent::Command(_) => None,
        })
    }
}

/// On-demand snapshot of the most recent OSC 133 **Command zone** output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VtCommandOutput {
    /// Clean command output text (excluding prompt and command input), if available.
    pub output: Option<String>,
    /// Exit code reported by OSC 133 `D` when the command finished, if available.
    pub exit_code: Option<i32>,
    /// Whether the most recent command is currently still running.
    pub running: bool,
    /// Whether output was truncated because the command's prompt left scrollback.
    pub truncated: bool,
}

/// Self-contained ANSI replay snapshot produced by [`VtEngine::serialize_replay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtReplaySnapshot {
    /// Serialized ANSI/VT state stream restoring screen, scrollback, modes, cursor, title, and continuation.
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

/// Snapshot of LZ4 scrollback compression metrics for a [`VtEngine`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VtHistoryMemory {
    /// Number of scrollback rows currently stored in LZ4 compressed blocks.
    pub compressed_rows: usize,
    /// Number of scrollback rows currently stored uncompressed.
    pub plain_rows: usize,
    /// Physical heap bytes occupied by compressed LZ4 blocks.
    pub compressed_bytes: usize,
    /// Physical heap bytes occupied by decoded/cached copies of compressed blocks.
    pub decoded_bytes: usize,
}

/// Narrow headless VT engine contract decoupled from the underlying emulator crate.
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
    /// Returns total accounted scrollback byte size (O(1) without decompressing history blocks).
    fn history_bytes(&self) -> usize;
    /// Returns the current display title, if set via OSC or explicit title update.
    fn title(&self) -> Option<&str>;
    /// Explicitly updates the stored title without marking a dirty OSC transition.
    fn set_title(&mut self, title: Option<String>);
    /// Returns the current working directory tracked by the VT engine, if known.
    fn current_directory(&self) -> Option<&str> {
        None
    }
    /// Explicitly sets the stored working directory without marking a dirty OSC transition.
    fn set_current_directory(&mut self, _cwd: Option<String>) {}
    /// Returns visible screen text (for diagnostics/verification).
    fn viewport_text(&self) -> Vec<String>;
    /// Returns retained scrollback text from oldest to newest (for diagnostics/verification).
    fn history_text(&self) -> Vec<String>;
    /// Returns 0-based cursor `(row, col)` inside the visible viewport.
    fn cursor_position(&self) -> (usize, usize);
    /// Returns active `Mode` bitflags encoded as `u32` (visibility, DECCKM, alt screen, etc.).
    fn mode_bits(&self) -> u32;
    /// Resets only this terminal instance to a clean initial state.
    fn reset(&mut self);
    /// Runs bounded incremental LZ4 scrollback compression. Returns `true` if more blocks remain.
    fn compress_history(&mut self, _max_blocks: Option<usize>) -> bool {
        false
    }
    /// Returns current LZ4 scrollback compression memory statistics.
    fn history_memory(&self) -> VtHistoryMemory {
        VtHistoryMemory::default()
    }
    /// Returns cumulative count of compressed scrollback blocks decoded by reads.
    fn history_decodes(&self) -> u64 {
        0
    }
    /// Returns `true` when incremental compression work is pending (full block, quiet idle, or post-decode).
    fn needs_history_compression(&self) -> bool {
        false
    }
    /// Installs or clears the direct reply sink used to write in-band query answers straight to the PTY.
    fn set_reply_sink(&mut self, _sink: Option<VtReplySink>) {}
    /// Updates the default color palette used to answer `OSC 10/11/12` and `OSC 4` color queries.
    fn set_default_colors(&mut self, _palette: &TerminalPaletteSpec) {}
    /// Queries the clean output, exit code, running flag, and truncation flag of the most recent
    /// OSC 133 **Command zone**.
    fn last_command_output(&self) -> VtCommandOutput {
        VtCommandOutput::default()
    }
}

/// Type alias preserving `VtEventListener` compatibility on top of [`VtEventCollector`].
pub type VtEventListener = VtEventCollector;

/// Pure-Rust [`VtEngine`] implementation backed by `rio-vt`.
pub struct RioVtEngine {
    cols: u16,
    rows: u16,
    max_history_lines: usize,
    max_history_bytes: usize,
    resize_pull_scrollback: bool,
    snapshot_image_budget_bytes: usize,
    events: VtEventCollector,
    crosswords: Crosswords<VtEventCollector>,
    processor: Processor,
    tracker: TerminalInputModeTracker,
    current_directory: Option<String>,
    reply_sink: Option<VtReplySink>,
    palette: TerminalPaletteSpec,
    default_cursor_color: ColorRgb,
    /// Per-row logical byte sizes for primary scrollback (oldest at front, newest at back),
    /// maintained purely from uncompressed `RowHeader::occ()` + hyperlink URI deltas.
    history_row_bytes: VecDeque<usize>,
    history_bytes_total: usize,
    pending_hyperlink_bytes: usize,
    last_seen_lines_evicted: u64,
    uncompressed_rows_since_compress: usize,
    last_observed_history_decodes: u64,
    needs_recompress: bool,
}

impl RioVtEngine {
    /// Creates a new `rio-vt`-backed headless VT engine seeded with the default dark palette.
    pub fn new(config: VtConfig) -> Self {
        let effective_pull = config.effective_resize_pull_scrollback();
        let cols = config.cols.max(2);
        let rows = config.rows.max(1);
        let events = VtEventCollector::default();
        let palette = TerminalPaletteSpec::default_dark();
        let (color_list, default_cursor_color) = palette.to_rio_color_list();
        let mut crosswords = build_crosswords(cols, rows, config.max_history_lines, events.clone());
        crosswords.set_default_colors(color_list);
        let processor = build_processor();
        Self {
            cols,
            rows,
            max_history_lines: config.max_history_lines,
            max_history_bytes: config.max_history_bytes,
            resize_pull_scrollback: effective_pull,
            snapshot_image_budget_bytes: config.snapshot_image_budget_bytes,
            events,
            crosswords,
            processor,
            tracker: TerminalInputModeTracker::new(rows as usize),
            current_directory: None,
            reply_sink: None,
            palette,
            default_cursor_color,
            history_row_bytes: VecDeque::new(),
            history_bytes_total: 0,
            pending_hyperlink_bytes: 0,
            last_seen_lines_evicted: 0,
            uncompressed_rows_since_compress: 0,
            last_observed_history_decodes: 0,
            needs_recompress: false,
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

    /// Exposes read-only access to the underlying `Crosswords` for integration and future protocol layers.
    pub fn crosswords(&self) -> &Crosswords<VtEventCollector> {
        &self.crosswords
    }

    /// Exposes mutable access to the underlying `Crosswords` for integration and future protocol layers.
    pub fn crosswords_mut(&mut self) -> &mut Crosswords<VtEventCollector> {
        &mut self.crosswords
    }

    /// Returns the parser's current incomplete sequence/UTF-8 continuation bytes, if any.
    pub fn parser_continuation(&self) -> Option<Vec<u8>> {
        self.processor.continuation()
    }

    fn rebuild_clean(&mut self) {
        self.events = VtEventCollector::default();
        let mut cw = build_crosswords(
            self.cols,
            self.rows,
            self.max_history_lines,
            self.events.clone(),
        );
        let (color_list, cursor_color) = self.palette.to_rio_color_list();
        cw.set_default_colors(color_list);
        self.default_cursor_color = cursor_color;
        if let Some(ref sink) = self.reply_sink {
            let sink_clone = Arc::clone(sink);
            cw.set_reply_sink(Some(ReplySink(Box::new(move |reply| sink_clone(reply)))));
        }
        self.crosswords = cw;
        self.processor = build_processor();
        self.tracker.reset(self.rows as usize);
        self.current_directory = None;
        self.history_row_bytes.clear();
        self.history_bytes_total = 0;
        self.pending_hyperlink_bytes = 0;
        self.last_seen_lines_evicted = 0;
        self.uncompressed_rows_since_compress = 0;
        self.last_observed_history_decodes = 0;
        self.needs_recompress = false;
    }

    /// Rebuilds the logical byte ring by inspecting ONLY uncompressed `RowHeader::occ()` values.
    /// Never accesses row cells or decodes LZ4 blocks.
    fn rebuild_history_budget_from_headers(&mut self) {
        if self.crosswords.mode().contains(Mode::ALT_SCREEN) {
            return;
        }
        let grid = &self.crosswords.grid;
        let hist = grid.history_size();
        self.history_row_bytes.clear();
        self.history_row_bytes.reserve(hist);
        let mut total = 0usize;
        for idx in 0..hist {
            let line = Line(-((hist - idx) as i32));
            let row_bytes = 1usize.saturating_add(grid.header(line).occ());
            self.history_row_bytes.push_back(row_bytes);
            total = total.saturating_add(row_bytes);
        }
        self.history_bytes_total = total;
        self.last_seen_lines_evicted = grid.lines_evicted();
    }

    /// Updates the O(1) logical byte ring after a feed or shrink using ONLY uncompressed
    /// `RowHeader::occ()` + observed hyperlink URI deltas. Returns the number of newly pushed rows.
    fn update_history_budget_after_feed(
        &mut self,
        batch_hyperlink_bytes: usize,
        history_cleared: bool,
    ) -> usize {
        if self.crosswords.mode().contains(Mode::ALT_SCREEN) {
            return 0;
        }

        self.pending_hyperlink_bytes = self
            .pending_hyperlink_bytes
            .saturating_add(batch_hyperlink_bytes);

        let cur_hist = self.crosswords.grid.history_size();
        let cur_evicted = self.crosswords.grid.lines_evicted();

        let new_rows = if history_cleared {
            self.pending_hyperlink_bytes = 0;
            self.rebuild_history_budget_from_headers();
            cur_hist
        } else {
            let evicted_delta = cur_evicted.saturating_sub(self.last_seen_lines_evicted) as usize;
            if evicted_delta >= self.history_row_bytes.len() {
                self.history_row_bytes.clear();
                self.history_bytes_total = 0;
            } else {
                for _ in 0..evicted_delta {
                    if let Some(dropped) = self.history_row_bytes.pop_front() {
                        self.history_bytes_total = self.history_bytes_total.saturating_sub(dropped);
                    }
                }
            }

            if self.history_row_bytes.len() > cur_hist {
                self.rebuild_history_budget_from_headers();
            }

            let pushed = cur_hist.saturating_sub(self.history_row_bytes.len());
            if let Some(pushed_nz) = std::num::NonZeroUsize::new(pushed) {
                let link_bytes = std::mem::take(&mut self.pending_hyperlink_bytes);
                let per_row_link = link_bytes / pushed_nz;
                let rem_link = link_bytes % pushed_nz;
                let grid = &self.crosswords.grid;
                for idx in 0..pushed {
                    let line = Line(-((pushed - idx) as i32));
                    let occ = grid.header(line).occ();
                    let extra_link = per_row_link + usize::from(idx < rem_link);
                    let row_bytes = 1usize.saturating_add(occ).saturating_add(extra_link);
                    self.history_row_bytes.push_back(row_bytes);
                    self.history_bytes_total = self.history_bytes_total.saturating_add(row_bytes);
                }
            }
            pushed
        };

        self.enforce_history_byte_cap_zero_decode();
        new_rows
    }

    /// Trims oldest scrollback rows when logical bytes exceed `max_history_bytes`, never decoding
    /// compressed LZ4 blocks.
    fn enforce_history_byte_cap_zero_decode(&mut self) {
        if self.crosswords.mode().contains(Mode::ALT_SCREEN) {
            return;
        }
        while self.history_bytes_total > self.max_history_bytes
            && !self.history_row_bytes.is_empty()
        {
            if let Some(oldest) = self.history_row_bytes.pop_front() {
                self.history_bytes_total = self.history_bytes_total.saturating_sub(oldest);
            }
        }
        let keep = self.history_row_bytes.len();
        let current = self.crosswords.grid.history_size();
        if keep < current {
            self.crosswords.grid.update_history(keep);
            self.crosswords.grid.update_history(self.max_history_lines);
        }
        self.last_seen_lines_evicted = self.crosswords.grid.lines_evicted();
    }

    fn maybe_compress_incremental(&mut self, max_blocks: usize) {
        let decodes_now = self.crosswords.history_decodes();
        let decoded_grew = decodes_now > self.last_observed_history_decodes;
        if self.uncompressed_rows_since_compress >= HISTORY_COMPRESS_BLOCK_ROWS
            || decoded_grew
            || self.needs_recompress
        {
            let more = self.crosswords.compress_history(Some(max_blocks));
            self.uncompressed_rows_since_compress = 0;
            self.last_observed_history_decodes = self.crosswords.history_decodes();
            self.needs_recompress = more;
        }
    }

    fn serialize_inner(&self, options: ReplayOptions) -> VtReplaySnapshot {
        let mode = self.crosswords.mode();
        let is_alt = mode.contains(Mode::ALT_SCREEN);
        let screen_lines = self.crosswords.grid.screen_lines();
        let cols = self.crosswords.grid.columns();
        let total_hist = if is_alt {
            0
        } else {
            self.crosswords.grid.history_size()
        };

        if options.plain {
            let plain = self
                .crosswords
                .format(FormatOptions::plain().with_scrollback(true));
            return VtReplaySnapshot {
                payload: plain.into_bytes(),
                rows: screen_lines as u32,
                cols: cols as u32,
                retained_history_lines: total_hist as u64,
                reset_occurred: false,
            };
        }

        let mut out = Vec::with_capacity(4096);
        let retained_history_lines: u64;

        if let Some(limit) = options.max_history_lines {
            // Slow-client catch-up replay: skip image retransmission, retain up to `limit`
            // (e.g. 500) trailing primary history rows + full dual-screen + modes + cursor
            // + tabs + charsets + Kitty keyboard stack.
            if !is_alt {
                let take = limit.min(total_hist);
                retained_history_lines = take as u64;
                out.extend_from_slice(b"\x1b[?1049l\x1b[0m\x1b[H\x1b[J\x1b[3J");
                if take > 0 {
                    serialize_history_tail_vt(&self.crosswords.grid, take, &mut out);
                    for _ in 0..screen_lines {
                        out.extend_from_slice(b"\r\n");
                    }
                }
                let _ = self
                    .crosswords
                    .format_to(FormatOptions::snapshot().with_scrollback(false), &mut out);
            } else {
                retained_history_lines = self.serialize_alt_catchup_vt(limit, &mut out);
            }
        } else {
            // Full reconnect snapshot: prepend live `U=1` Kitty PNG transmissions & virtual
            // placements within the `8 MiB` budget before `FormatOptions::snapshot()`, and
            // append live direct Kitty placements after.
            let kitty_plan = build_kitty_replay_plan(
                &self.crosswords,
                self.snapshot_image_budget_bytes,
                self.tracker.scroll_region().map(|(top, _)| top),
            );
            if !kitty_plan.prefix.is_empty() {
                out.extend_from_slice(&kitty_plan.prefix);
            }

            retained_history_lines = total_hist as u64;
            let cursor_row = (self.crosswords.grid.cursor.pos.row.0.max(0) as usize)
                .min(screen_lines.saturating_sub(1));
            let sparse_primary_with_history = !is_alt && total_hist > 0 && screen_lines > 0 && {
                let last = highest_non_blank_screen_row(&self.crosswords.grid).max(cursor_row);
                last + 1 < screen_lines
            };

            if sparse_primary_with_history {
                // Push all retained primary scrollback rows into the receiver's scrollback
                // buffer, then delegate the visible screen and ALL terminal state (OSC 133,
                // tab stops, charsets, saved cursor, full Kitty keyboard stack, active pen &
                // hyperlink, OSC 7) to `FormatOptions::snapshot().with_scrollback(false)`,
                // which trims trailing blank screen rows (preventing shorter-viewport pushout)
                // and keeps direct Kitty placement screen coordinates aligned 1:1.
                out.extend_from_slice(b"\x1b[?1049l\x1b[0m\x1b[H\x1b[J\x1b[3J");
                serialize_history_tail_vt(&self.crosswords.grid, total_hist, &mut out);
                for _ in 0..screen_lines {
                    out.extend_from_slice(b"\r\n");
                }
                let _ = self
                    .crosswords
                    .format_to(FormatOptions::snapshot().with_scrollback(false), &mut out);
            } else {
                let _ = self
                    .crosswords
                    .format_to(FormatOptions::snapshot(), &mut out);
            }

            if !kitty_plan.suffix.is_empty() {
                out.extend_from_slice(&kitty_plan.suffix);
            }
        }

        // Epilogue order invariant: emit Win32 input mode BEFORE parser continuation bytes
        // because continuation leaves the receiver inside an open sequence/UTF-8 character.
        out.extend_from_slice(self.tracker.win32_replay_sequence());
        if let Some(cont) = self.processor.continuation()
            && !cont.is_empty()
        {
            out.extend_from_slice(&cont);
        }

        VtReplaySnapshot {
            payload: out,
            rows: screen_lines as u32,
            cols: cols as u32,
            retained_history_lines,
            reset_occurred: false,
        }
    }

    /// Serializes a slow-client catch-up snapshot while the alternate screen is active:
    /// clears stale receiver scrollback (`CSI 3 J`), retains up to `limit` trailing primary
    /// history rows plus full dual-screen state, and omits Kitty images.
    fn serialize_alt_catchup_vt(&self, limit: usize, out: &mut Vec<u8>) -> u64 {
        let mem = self.crosswords.history_memory();
        let has_primary_history = mem.compressed_rows.saturating_add(mem.plain_rows) > 0;
        if limit == 0 || !has_primary_history {
            out.extend_from_slice(b"\x1b[3J");
            let _ = self
                .crosswords
                .format_to(FormatOptions::snapshot().with_scrollback(false), out);
            return 0;
        }

        // Stream the dual-screen snapshot in 64 KiB chunks into a bounded temporary `Crosswords`
        // whose scrollback capacity is capped at `limit`, preserving exact trailing primary
        // history rows (with SGR, soft-wraps, OSC 8, OSC 133) + full dual-screen VT state
        // without accessing private `inactive_grid` internals.
        let mut bounded = Crosswords::new(
            make_worker_crosswords_size(self.cols, self.rows),
            CursorShape::Block,
            NoopEventListener,
            WindowId::from(0),
            0,
            limit,
        );
        let mut writer = StreamingCrosswordsWriter {
            cw: &mut bounded,
            processor: Processor::default(),
        };
        let _ = self
            .crosswords
            .format_to(FormatOptions::snapshot(), &mut writer);
        let _ = bounded.format_to(FormatOptions::snapshot(), out);
        bounded.history_memory().plain_rows.min(limit) as u64
    }
}

impl VtEngine for RioVtEngine {
    fn feed(&mut self, bytes: &[u8]) -> VtFeedOutcome {
        if bytes.is_empty() {
            return VtFeedOutcome::default();
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _ = self.events.take_cwd_changed();
            let _ = self.events.take_program_status_events();
            self.tracker.begin_batch(bytes.len());
            {
                let mut handler = SinglePassHandler {
                    term: &mut self.crosswords,
                    tracker: &mut self.tracker,
                    events: &self.events,
                    reply_sink: self.reply_sink.as_ref(),
                    default_cursor_color: self.default_cursor_color,
                };
                self.processor.advance(&mut handler, bytes);
            }
            // Safety-net drain in case any other `Crosswords` path emitted a ProgramStatus event.
            self.tracker
                .push_program_status_events(self.events.take_program_status_events());
            self.tracker.sync_from_crosswords(&self.crosswords);
            let batch_hyperlink_bytes = self.tracker.take_batch_hyperlink_bytes();
            let history_cleared = self.tracker.take_history_cleared();
            let new_rows =
                self.update_history_budget_after_feed(batch_hyperlink_bytes, history_cleared);
            self.uncompressed_rows_since_compress = self
                .uncompressed_rows_since_compress
                .saturating_add(new_rows);
            self.maybe_compress_incremental(DEFAULT_COMPRESS_MAX_BLOCKS);
            let cwd_changed = if self.events.take_cwd_changed() {
                let next_cwd = self
                    .crosswords
                    .current_directory
                    .as_deref()
                    .and_then(normalize_reported_cwd);
                if next_cwd != self.current_directory {
                    self.current_directory = next_cwd.clone();
                    Some(next_cwd)
                } else {
                    None
                }
            } else {
                None
            };

            (
                self.tracker.take_title_change(),
                cwd_changed,
                self.tracker.take_protocol_events(),
            )
        }));

        match result {
            Ok((title_changed, cwd_changed, protocol_events)) => VtFeedOutcome {
                title_changed,
                cwd_changed,
                protocol_events,
                reset_occurred: false,
            },
            Err(_) => {
                // Isolate the fault: reset ONLY this single terminal instance.
                self.rebuild_clean();
                VtFeedOutcome {
                    title_changed: None,
                    cwd_changed: None,
                    protocol_events: Vec::new(),
                    reset_occurred: true,
                }
            }
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let new_cols = cols.max(2);
        let new_rows = rows.max(1);
        let old_cols = self.cols;
        let old_rows = self.rows;
        self.cols = new_cols;
        self.rows = new_rows;

        let is_alt = self.crosswords.mode().contains(Mode::ALT_SCREEN);
        if !self.resize_pull_scrollback && new_rows > old_rows && !is_alt {
            // Two-stage ConPTY resize:
            // 1. Perform pure column reflow at the old height so wrapped history rows settle.
            if new_cols != old_cols {
                self.crosswords
                    .resize(make_worker_crosswords_size(new_cols, old_rows));
            }
            let hist_before = self.crosswords.grid.history_size();
            let growth = (new_rows - old_rows) as usize;
            let pulled = hist_before.min(growth);

            // 2. Pure vertical growth, then push the exact `pulled` rows back into scrollback
            //    over the full screen range (bypassing any prior DECSTBM/horizontal margins)
            //    and roll back both primary and saved cursors by `pulled`.
            self.crosswords
                .resize(make_worker_crosswords_size(new_cols, new_rows));
            if pulled > 0 {
                let full_screen = Line(0)..Line(new_rows as i32);
                self.crosswords.grid.scroll_up(&full_screen, pulled);
                let delta = pulled as i32;
                self.crosswords.grid.cursor.pos.row = Line(
                    self.crosswords
                        .grid
                        .cursor
                        .pos
                        .row
                        .0
                        .saturating_sub(delta)
                        .max(0),
                );
                self.crosswords.grid.saved_cursor.pos.row = Line(
                    self.crosswords
                        .grid
                        .saved_cursor
                        .pos
                        .row
                        .0
                        .saturating_sub(delta)
                        .max(0),
                );
            }
        } else {
            self.crosswords
                .resize(make_worker_crosswords_size(new_cols, new_rows));
        }

        self.tracker.on_resize(new_rows as usize);
        self.tracker.sync_from_crosswords(&self.crosswords);
        if !is_alt {
            if new_cols != old_cols {
                self.rebuild_history_budget_from_headers();
            } else if new_rows > old_rows && self.resize_pull_scrollback {
                let cur_hist = self.crosswords.grid.history_size();
                while self.history_row_bytes.len() > cur_hist {
                    if let Some(pulled_bytes) = self.history_row_bytes.pop_back() {
                        self.history_bytes_total =
                            self.history_bytes_total.saturating_sub(pulled_bytes);
                    }
                }
                self.last_seen_lines_evicted = self.crosswords.grid.lines_evicted();
            } else if new_rows < old_rows {
                let _ = self.update_history_budget_after_feed(0, false);
            }
            self.enforce_history_byte_cap_zero_decode();
        }
    }

    fn serialize_replay(&mut self, options: ReplayOptions) -> VtReplaySnapshot {
        let decodes_before = self.crosswords.history_decodes();
        let result = catch_unwind(AssertUnwindSafe(|| self.serialize_inner(options)));
        match result {
            Ok(snapshot) => {
                // Re-compress decoded history blocks incrementally after snapshot reads.
                if self.crosswords.history_decodes() > decodes_before {
                    let more = self
                        .crosswords
                        .compress_history(Some(DEFAULT_COMPRESS_MAX_BLOCKS));
                    self.last_observed_history_decodes = self.crosswords.history_decodes();
                    self.needs_recompress = more;
                }
                snapshot
            }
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
        self.crosswords.history_size()
    }

    fn history_bytes(&self) -> usize {
        if self.crosswords.mode().contains(Mode::ALT_SCREEN) {
            0
        } else {
            self.history_bytes_total
        }
    }

    fn title(&self) -> Option<&str> {
        self.tracker.title()
    }

    fn set_title(&mut self, title: Option<String>) {
        self.crosswords.title = title.clone().unwrap_or_default();
        self.tracker.set_explicit_title(title);
    }

    fn current_directory(&self) -> Option<&str> {
        self.current_directory.as_deref()
    }

    fn set_current_directory(&mut self, cwd: Option<String>) {
        let normalized = cwd
            .as_deref()
            .and_then(|s| normalize_reported_cwd(Path::new(s)));
        self.crosswords.current_directory = normalized.as_deref().map(PathBuf::from);
        self.current_directory = normalized;
        let _ = self.events.take_cwd_changed();
    }

    fn viewport_text(&self) -> Vec<String> {
        let grid = &self.crosswords.grid;
        let cols = grid.columns();
        (0..grid.screen_lines())
            .map(|r| grid_row_to_plain_string(grid, Line(r as i32), cols))
            .collect()
    }

    fn history_text(&self) -> Vec<String> {
        let grid = &self.crosswords.grid;
        let cols = grid.columns();
        let hist = grid.history_size();
        let mut lines = Vec::with_capacity(hist);
        for idx in 0..hist {
            let line = Line(-((hist - idx) as i32));
            lines.push(grid_row_to_plain_string(grid, line, cols));
        }
        lines
    }

    fn cursor_position(&self) -> (usize, usize) {
        let p = self.crosswords.grid.cursor.pos;
        (p.row.0.max(0) as usize, p.col.0)
    }

    fn mode_bits(&self) -> u32 {
        self.crosswords.mode().bits()
    }

    fn reset(&mut self) {
        self.rebuild_clean();
    }

    fn compress_history(&mut self, max_blocks: Option<usize>) -> bool {
        let more = self.crosswords.compress_history(max_blocks);
        self.uncompressed_rows_since_compress = 0;
        self.last_observed_history_decodes = self.crosswords.history_decodes();
        self.needs_recompress = more;
        more
    }

    fn history_memory(&self) -> VtHistoryMemory {
        let mem = self.crosswords.history_memory();
        VtHistoryMemory {
            compressed_rows: mem.compressed_rows,
            plain_rows: mem.plain_rows,
            compressed_bytes: mem.compressed_bytes,
            decoded_bytes: mem.decoded_bytes,
        }
    }

    fn history_decodes(&self) -> u64 {
        self.crosswords.history_decodes()
    }

    fn needs_history_compression(&self) -> bool {
        self.needs_recompress
            || self.crosswords.history_decodes() > self.last_observed_history_decodes
            || self.uncompressed_rows_since_compress >= HISTORY_COMPRESS_BLOCK_ROWS
            || self.crosswords.history_memory().decoded_bytes > 0
    }

    fn set_reply_sink(&mut self, sink: Option<VtReplySink>) {
        self.reply_sink = sink.clone();
        self.crosswords
            .set_reply_sink(sink.map(|cb| ReplySink(Box::new(move |reply| cb(reply)))));
    }

    fn set_default_colors(&mut self, palette: &TerminalPaletteSpec) {
        self.palette = palette.clone();
        let (list, cursor_color) = palette.to_rio_color_list();
        self.default_cursor_color = cursor_color;
        self.crosswords.set_default_colors(list);
    }

    fn last_command_output(&self) -> VtCommandOutput {
        let Some(cmd) = self.crosswords.last_command_output() else {
            return VtCommandOutput::default();
        };
        let output = self.crosswords.command_output_text(&cmd);
        let exit_code = if cmd.running {
            None
        } else {
            self.tracker.last_command_exit_code()
        };
        VtCommandOutput {
            output,
            exit_code,
            running: cmd.running,
            truncated: cmd.truncated,
        }
    }
}

fn make_worker_crosswords_size(cols: u16, rows: u16) -> CrosswordsSize {
    let c = cols.max(2) as usize;
    let r = rows.max(1) as usize;
    CrosswordsSize::new_with_dimensions(
        c,
        r,
        (c as u32).saturating_mul(WORKER_DEFAULT_CELL_WIDTH_PX),
        (r as u32).saturating_mul(WORKER_DEFAULT_CELL_HEIGHT_PX),
        WORKER_DEFAULT_CELL_WIDTH_PX,
        WORKER_DEFAULT_CELL_HEIGHT_PX,
    )
}

fn build_crosswords(
    cols: u16,
    rows: u16,
    max_history_lines: usize,
    events: VtEventCollector,
) -> Crosswords<VtEventCollector> {
    let size = make_worker_crosswords_size(cols, rows);
    let mut cw = Crosswords::new(
        size,
        CursorShape::Block,
        events,
        WindowId::from(0),
        0,
        max_history_lines,
    );
    cw.graphics.total_limit = DEFAULT_GRAPHICS_TOTAL_LIMIT_BYTES;
    cw.set_program_status_enabled(true);
    cw
}

#[derive(Clone, Default)]
struct NoopEventListener;

impl EventListener for NoopEventListener {}

struct StreamingCrosswordsWriter<'a> {
    cw: &'a mut Crosswords<NoopEventListener>,
    processor: Processor,
}

impl std::io::Write for StreamingCrosswordsWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.processor.advance(self.cw, buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Normalizes a working directory reported by `rio-vt` OSC 7 / OSC 9;9 into a clean string.
/// Strips Windows `\\?\` verbatim prefixes and normalizes drive-letter forward slashes on Windows
/// without altering POSIX paths.
fn normalize_reported_cwd(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = strip_windows_verbatim_prefix(trimmed);
    #[cfg(windows)]
    {
        let bytes = stripped.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Some(stripped.replace('/', r"\"));
        }
    }
    Some(stripped)
}

fn build_processor() -> Processor {
    let mut processor = Processor::default();
    processor.track_continuation(DEFAULT_CONTINUATION_MAX_BYTES);
    processor
}

fn is_default_blank_square(grid: &Grid<Square>, sq: Square) -> bool {
    sq.content_tag() == ContentTag::Codepoint
        && matches!(sq.c(), '\0' | ' ')
        && !sq.has_grapheme()
        && sq.extras_id_checked().is_none()
        && !sq.is_spacer()
        && !sq.is_leading_spacer()
        && grid.style_of(&sq) == Style::default()
}

fn highest_non_blank_screen_row(grid: &Grid<Square>) -> usize {
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let mut highest = 0usize;
    for row_idx in 0..rows {
        let line = Line(row_idx as i32);
        if grid.header(line).occ() == 0 {
            continue;
        }
        let row = grid.row(line);
        let limit = row.len().min(cols);
        if (0..limit).any(|col| !is_default_blank_square(grid, row[Column(col)])) {
            highest = row_idx;
        }
    }
    highest
}

fn grid_row_to_plain_string(grid: &Grid<Square>, line: Line, max_cols: usize) -> String {
    let row = grid.row(line);
    let limit = row.len().min(max_cols);
    let mut out = String::new();
    for col in 0..limit {
        let sq = row[Column(col)];
        if sq.is_spacer() || sq.is_leading_spacer() {
            continue;
        }
        if sq.content_tag() != ContentTag::Codepoint {
            out.push(' ');
            continue;
        }
        let base = sq.c();
        if base == '\0' {
            out.push(' ');
        } else {
            out.push(base);
        }
        if sq.has_grapheme() {
            for &ch in grid.marks_at(Pos::new(line, Column(col))) {
                out.push(ch);
            }
        }
    }
    out.trim_end_matches(' ').to_owned()
}

fn serialize_history_tail_vt(grid: &Grid<Square>, take: usize, out: &mut Vec<u8>) {
    let cols = grid.columns();
    let mut text = String::with_capacity(take.saturating_mul(cols / 2 + 8));
    let mut active_style = Style::default();
    let mut active_link: Option<String> = None;
    let mut prev_wrapped = false;
    let mut saw_semantic = false;

    for idx in 0..take {
        let line = Line(-((take - idx) as i32));
        if idx > 0 && !prev_wrapped {
            reset_style_and_link(&mut active_style, &mut active_link, &mut text);
            text.push_str("\r\n");
        }
        let allow_wrap = idx + 1 < take;
        prev_wrapped = serialize_grid_row_vt(
            grid,
            line,
            cols,
            allow_wrap,
            &mut active_style,
            &mut active_link,
            &mut text,
        );
        let row = grid.row(line);
        let mark = row.semantic_prompt();
        match mark {
            SemanticPrompt::Prompt => {
                text.push_str("\x1b]133;P\x1b\\");
                saw_semantic = true;
            }
            SemanticPrompt::PromptContinuation => {
                text.push_str("\x1b]133;P;k=s\x1b\\");
                saw_semantic = true;
            }
            SemanticPrompt::None => {}
        }
        if row.command_start() {
            text.push_str("\x1b]133;C\x1b\\");
            match mark {
                SemanticPrompt::Prompt => text.push_str("\x1b]133;P\x1b\\"),
                SemanticPrompt::PromptContinuation => text.push_str("\x1b]133;P;k=s\x1b\\"),
                SemanticPrompt::None => {}
            }
            saw_semantic = true;
        }
    }

    if saw_semantic {
        text.push_str("\x1b]133;D\x1b\\");
    }
    reset_style_and_link(&mut active_style, &mut active_link, &mut text);
    out.extend_from_slice(text.as_bytes());
}

fn serialize_grid_row_vt(
    grid: &Grid<Square>,
    line: Line,
    max_cols: usize,
    allow_wrap: bool,
    active_style: &mut Style,
    active_link: &mut Option<String>,
    out: &mut String,
) -> bool {
    let row = grid.row(line);
    let limit = row.len().min(max_cols);
    let wrapped = allow_wrap && limit > 0 && row[Column(limit - 1)].wrapline();

    let end = if wrapped {
        limit
    } else {
        let mut last = 0usize;
        for col in 0..limit {
            if !is_default_blank_square(grid, row[Column(col)]) {
                last = col + 1;
            }
        }
        last
    };

    for col in 0..end {
        let sq = row[Column(col)];
        if sq.is_spacer() || sq.is_leading_spacer() {
            continue;
        }
        let cell_link = sq
            .extras_id_checked()
            .and_then(|id| grid.extras_table.get(id))
            .and_then(|ex| ex.hyperlink.as_ref())
            .map(|h| h.uri().to_owned());
        if *active_link != cell_link {
            close_link_if_open(active_link, out);
            if let Some(ref uri) = cell_link {
                let clean = sanitize_osc_text(uri);
                let _ = write!(out, "\x1b]8;;{clean}\x1b\\");
                *active_link = cell_link;
            }
        }
        let style = grid.style_of(&sq);
        if *active_style != style {
            write_sgr(out, &style);
            *active_style = style;
        }
        if sq.content_tag() != ContentTag::Codepoint {
            out.push(' ');
        } else {
            let base = sq.c();
            out.push(if base == '\0' { ' ' } else { base });
            if sq.has_grapheme() {
                for &ch in grid.marks_at(Pos::new(line, Column(col))) {
                    out.push(ch);
                }
            }
        }
    }
    wrapped
}

fn close_link_if_open(active_link: &mut Option<String>, out: &mut String) {
    if active_link.take().is_some() {
        out.push_str("\x1b]8;;\x1b\\");
    }
}

fn reset_style_and_link(
    active_style: &mut Style,
    active_link: &mut Option<String>,
    out: &mut String,
) {
    close_link_if_open(active_link, out);
    if *active_style != Style::default() {
        out.push_str("\x1b[0m");
        *active_style = Style::default();
    }
}

fn sanitize_osc_text(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\x07' && c != '\x1b' && c != '\0')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_20000_line_feed_enforces_line_and_byte_caps_fast() {
        let mut vt = RioVtEngine::new(VtConfig::new(120, 24));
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
        let mut src = RioVtEngine::new(VtConfig::new(80, 36));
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

        let mut dst = RioVtEngine::new(VtConfig::new(80, 24));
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
        let mut src = RioVtEngine::with_conpty_policy(VtConfig::new(80, 24), true);
        for i in 0..4 {
            src.feed(format!("HIST-{i}\r\n").as_bytes());
        }
        src.feed(b"\x1b[2J\x1b[H");
        // Grow from 24 to 36 rows so ConPTY keeps history while screen has only 7 content rows.
        src.resize(80, 36);
        src.feed(b"LINE-1\r\nLINE-2\r\nLINE-3\r\nLINE-4\r\nLINE-5\r\nLINE-6\r\nPROMPT> ");
        assert_eq!(src.cursor_position(), (6, 8));

        let snapshot = src.serialize_replay(ReplayOptions::default());
        let mut dst = RioVtEngine::new(VtConfig::new(80, 24));
        let outcome = dst.feed(&snapshot.payload);
        assert!(!outcome.reset_occurred);
        let vp = dst.viewport_text();
        let prompt_row = vp
            .iter()
            .position(|line| line == "PROMPT>")
            .expect("PROMPT> visible");
        assert_eq!(dst.cursor_position(), (prompt_row, 8));
    }
}
