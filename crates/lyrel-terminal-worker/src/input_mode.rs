//! Single-pass terminal input mode and VT metadata tracker executed strictly once per parse batch
//! via a `rio_vt::performer::handler::Handler` proxy forwarding every method (including SIMD batch
//! fast paths and graphics/protocol hooks) directly to `rio_vt::crosswords::Crosswords`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rio_graphics::GraphicData;
use rio_graphics::glyph_layout::GlyphLayout;
pub use rio_vt::ansi::CursorShape;
use rio_vt::ansi::glyph_protocol::{GlyphFormat, GlyphPayload, RegisterError};
use rio_vt::ansi::kitty_graphics_protocol::{DeleteRequest, KittyGraphicsState, PlacementRequest};
use rio_vt::ansi::mode::{Mode, PrivateMode};
use rio_vt::ansi::sixel;
use rio_vt::ansi::{
    ClearMode, KeyboardModes, KeyboardModesApplyBehavior, LineClearMode, ProtectedMode,
    TabulationClearMode,
};
use rio_vt::config::colors::{ColorRgb, NamedColor};
use rio_vt::crosswords::Crosswords;
use rio_vt::crosswords::attr::Attr;
use rio_vt::crosswords::pos::{CharsetIndex, Column, Line, StandardCharset};
use rio_vt::crosswords::semantic::SemanticMark;
use rio_vt::crosswords::square::Hyperlink;
use rio_vt::event::{
    BlockedKind as RioBlockedKind, EventListener, ProgramState as RioProgramState, ProgramStatus,
    ProgramStatusEvent as RioProgramStatusEvent, ProgressReport, RioEvent, WindowId,
};
use rio_vt::performer::handler::{Handler, ScpCharPath, ScpUpdateMode};
use rio_vt::performer::parser::Params;

use crate::framing::{
    CommandZonePhase, ProgramBlockedKind, ProgramStatusEvent, ProgramStatusReport,
    ProgramStatusState,
};

/// DEC private mode number for Win32 input mode (`CSI ? 9001 h` / `CSI ? 9001 l`).
pub const DEC_MODE_WIN32_INPUT: u16 = 9001;

/// One OSC 133 **Command zone** lifecycle transition captured during a VT parse batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VtCommandEvent {
    /// Command zone lifecycle phase.
    pub phase: CommandZonePhase,
    /// Optional exit code reported on OSC 133 `D`.
    pub exit_code: Option<i32>,
    /// Optional command execution duration in milliseconds computed by `rio-vt`.
    pub duration_ms: Option<u64>,
}

/// Chronologically ordered protocol signal emitted during a single VT parse batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VtProtocolEvent {
    /// An OSC 133 **Command zone** phase transition.
    Command(VtCommandEvent),
    /// An OSC 7501 **Program status** report or lifecycle event (`PromptStart` / `Reset`).
    ProgramStatus(ProgramStatusEvent),
}

fn convert_program_status_event(ev: RioProgramStatusEvent) -> ProgramStatusEvent {
    match ev {
        RioProgramStatusEvent::Report(status) => ProgramStatusEvent::Report {
            status: ProgramStatusReport {
                state: match status.state {
                    RioProgramState::Idle => ProgramStatusState::Idle,
                    RioProgramState::Working => ProgramStatusState::Working,
                    RioProgramState::Done => ProgramStatusState::Done,
                    RioProgramState::Blocked => ProgramStatusState::Blocked,
                    RioProgramState::Error => ProgramStatusState::Error,
                    RioProgramState::Clear => ProgramStatusState::Clear,
                },
                kind: status.kind.map(|k| match k {
                    RioBlockedKind::Permission => ProgramBlockedKind::Permission,
                    RioBlockedKind::Question => ProgramBlockedKind::Question,
                    RioBlockedKind::Auth => ProgramBlockedKind::Auth,
                }),
                app: status.app,
                msg: status.msg,
                title: status.title,
                progress: status.progress,
                id: status.id,
            },
        },
        RioProgramStatusEvent::PromptStart => ProgramStatusEvent::PromptStart,
        RioProgramStatusEvent::Reset => ProgramStatusEvent::Reset,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CommandFinishedSample {
    pub(crate) exit_code: Option<i32>,
    pub(crate) duration_ms: u64,
}

/// Lightweight [`EventListener`] capturing structured `rio-vt` events (`CommandFinished`,
/// `CurrentDirectoryChanged`, and `ProgramStatus`) for consumption inside [`crate::vt::RioVtEngine`].
#[derive(Debug, Clone, Default)]
pub struct VtEventCollector {
    command_finished: Arc<Mutex<Option<CommandFinishedSample>>>,
    cwd_changed: Arc<AtomicBool>,
    program_status_events: Arc<Mutex<Vec<ProgramStatusEvent>>>,
}

impl VtEventCollector {
    /// Consumes the most recently recorded `RioEvent::CommandFinished`, if any.
    pub(crate) fn take_command_finished(&self) -> Option<CommandFinishedSample> {
        self.command_finished
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Consumes whether a `RioEvent::CurrentDirectoryChanged` was emitted during the last batch.
    pub(crate) fn take_cwd_changed(&self) -> bool {
        self.cwd_changed.swap(false, Ordering::AcqRel)
    }

    /// Drains all `RioEvent::ProgramStatus` events recorded since the previous drain in order.
    pub(crate) fn take_program_status_events(&self) -> Vec<ProgramStatusEvent> {
        let mut guard = self
            .program_status_events
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }
}

impl EventListener for VtEventCollector {
    fn send_event(&self, event: RioEvent, _id: WindowId) {
        match event {
            RioEvent::CommandFinished {
                exit_status,
                duration,
                ..
            } => {
                let duration_ms = duration.as_millis().min(u128::from(u64::MAX)) as u64;
                *self
                    .command_finished
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(CommandFinishedSample {
                    exit_code: exit_status,
                    duration_ms,
                });
            }
            RioEvent::CurrentDirectoryChanged(_) => {
                self.cwd_changed.store(true, Ordering::Release);
            }
            RioEvent::ProgramStatus(ev) => {
                self.program_status_events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(convert_program_status_event(ev));
            }
            _ => {}
        }
    }
}

/// Cursor presentation style (shape + blinking state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorStyle {
    /// Active cursor geometry.
    pub shape: CursorShape,
    /// Whether the cursor blinks.
    pub blinking: bool,
}

impl Default for CursorStyle {
    fn default() -> Self {
        Self {
            shape: CursorShape::Block,
            blinking: false,
        }
    }
}

/// Tracks Win32 input mode (`DECSET/DECRST 9001`), parse batch/fast-path counters, hyperlink byte
/// deltas, and lightweight mirrors of `Crosswords` state for single-pass VT processing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInputModeTracker {
    screen_lines: usize,
    kitty_keyboard_flags: u8,
    win32_input_mode: bool,
    cursor_style: CursorStyle,
    scroll_region: Option<(usize, usize)>,
    title: Option<String>,
    title_dirty: bool,
    parse_batches: u64,
    bytes_parsed: u64,
    ascii_fast_path_calls: u64,
    str_fast_path_calls: u64,
    codepoints_fast_path_calls: u64,
    char_input_calls: u64,
    batch_hyperlink_bytes: usize,
    history_cleared: bool,
    last_command_exit_code: Option<i32>,
    batch_protocol_events: Vec<VtProtocolEvent>,
}

impl TerminalInputModeTracker {
    /// Creates a new tracker initialized for the given viewport row count.
    pub fn new(screen_lines: usize) -> Self {
        Self {
            screen_lines: screen_lines.max(1),
            kitty_keyboard_flags: 0,
            win32_input_mode: false,
            cursor_style: CursorStyle::default(),
            scroll_region: None,
            title: None,
            title_dirty: false,
            parse_batches: 0,
            bytes_parsed: 0,
            ascii_fast_path_calls: 0,
            str_fast_path_calls: 0,
            codepoints_fast_path_calls: 0,
            char_input_calls: 0,
            batch_hyperlink_bytes: 0,
            history_cleared: false,
            last_command_exit_code: None,
            batch_protocol_events: Vec::new(),
        }
    }

    /// Resets all tracked modes and metadata to power-on defaults (preserving viewport height).
    pub fn reset(&mut self, screen_lines: usize) {
        *self = Self::new(screen_lines);
    }

    /// Updates tracked viewport height on resize; matches VT spec by clearing custom scroll region.
    pub fn on_resize(&mut self, screen_lines: usize) {
        self.screen_lines = screen_lines.max(1);
        self.scroll_region = None;
    }

    /// Marks the start of one single-pass VT parse batch.
    pub fn begin_batch(&mut self, byte_len: usize) {
        self.parse_batches = self.parse_batches.saturating_add(1);
        self.bytes_parsed = self.bytes_parsed.saturating_add(byte_len as u64);
        self.batch_hyperlink_bytes = 0;
        self.history_cleared = false;
        self.batch_protocol_events.clear();
    }

    /// Synchronizes state owned natively by `Crosswords` after a parse batch finishes.
    pub(crate) fn sync_from_crosswords<U: EventListener>(&mut self, cw: &Crosswords<U>) {
        self.kitty_keyboard_flags = cw.keyboard_mode().bits();
        self.cursor_style = CursorStyle {
            shape: cw.cursor_shape,
            blinking: cw.blinking_cursor,
        };
        let next_title = if cw.title.is_empty() {
            None
        } else {
            Some(cw.title.clone())
        };
        if self.title != next_title {
            self.title = next_title;
            self.title_dirty = true;
        }
    }

    /// Total number of VT parse batches observed by this tracker.
    pub fn parse_batches(&self) -> u64 {
        self.parse_batches
    }

    /// Total raw PTY bytes fed through this tracker.
    pub fn bytes_parsed(&self) -> u64 {
        self.bytes_parsed
    }

    /// Number of contiguous ASCII batch fast-path calls forwarded to `Crosswords::input_ascii_str`.
    pub fn ascii_fast_path_calls(&self) -> u64 {
        self.ascii_fast_path_calls
    }

    /// Number of UTF-8 string batch fast-path calls forwarded to `Crosswords::input_str`.
    pub fn str_fast_path_calls(&self) -> u64 {
        self.str_fast_path_calls
    }

    /// Number of pre-decoded Unicode codepoint batch fast-path calls forwarded to `Crosswords::input_codepoints`.
    pub fn codepoints_fast_path_calls(&self) -> u64 {
        self.codepoints_fast_path_calls
    }

    /// Number of single-character `Handler::input` calls forwarded to `Crosswords::input`.
    pub fn char_input_calls(&self) -> u64 {
        self.char_input_calls
    }

    /// Currently active Kitty keyboard protocol bitmask (from `Crosswords::keyboard_mode`).
    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.kitty_keyboard_flags
    }

    /// Whether Win32 input mode (`CSI ? 9001 h`) is currently enabled.
    pub fn win32_input_mode(&self) -> bool {
        self.win32_input_mode
    }

    /// Currently active cursor style (shape + blinking).
    pub fn cursor_style(&self) -> CursorStyle {
        self.cursor_style
    }

    /// Active custom DECSTBM scroll region as 1-based inclusive `(top, bottom)`, or `None` for full screen.
    pub fn scroll_region(&self) -> Option<(usize, usize)> {
        self.scroll_region
    }

    /// Current OSC window title, if any.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Explicitly updates the tracked title (e.g. from frozen `setTitle` control command).
    pub fn set_explicit_title(&mut self, title: Option<String>) {
        self.title = title.filter(|t| !t.is_empty());
        self.title_dirty = false;
    }

    /// Consumes a pending OSC title change produced during the most recent parse batch.
    pub fn take_title_change(&mut self) -> Option<Option<String>> {
        if self.title_dirty {
            self.title_dirty = false;
            Some(self.title.clone())
        } else {
            None
        }
    }

    /// Returns hyperlink URI bytes observed in the most recent parse batch and resets the counter.
    pub(crate) fn take_batch_hyperlink_bytes(&mut self) -> usize {
        std::mem::take(&mut self.batch_hyperlink_bytes)
    }

    /// Returns whether scrollback history was cleared (`CSI 3 J` or `RIS`) in the most recent batch.
    pub(crate) fn take_history_cleared(&mut self) -> bool {
        std::mem::take(&mut self.history_cleared)
    }

    /// Returns the exit code reported by the most recently finished OSC 133 command, if any.
    pub fn last_command_exit_code(&self) -> Option<i32> {
        self.last_command_exit_code
    }

    /// Drains chronologically interleaved OSC 133 and OSC 7501 events captured during the batch.
    pub(crate) fn take_protocol_events(&mut self) -> Vec<VtProtocolEvent> {
        std::mem::take(&mut self.batch_protocol_events)
    }

    pub(crate) fn push_command_event(&mut self, ev: VtCommandEvent) {
        self.batch_protocol_events
            .push(VtProtocolEvent::Command(ev));
    }

    pub(crate) fn push_program_status_events(
        &mut self,
        events: impl IntoIterator<Item = ProgramStatusEvent>,
    ) {
        for ev in events {
            self.batch_protocol_events
                .push(VtProtocolEvent::ProgramStatus(ev));
        }
    }

    /// Returns the ANSI escape sequence enabling Win32 input mode when active, or empty slice.
    pub fn win32_replay_sequence(&self) -> &'static [u8] {
        if self.win32_input_mode {
            b"\x1b[?9001h"
        } else {
            b""
        }
    }

    fn record_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let bottom = bottom.unwrap_or(self.screen_lines).min(self.screen_lines);
        if top == 0 || top >= bottom {
            return;
        }
        let clamped_top = top.min(self.screen_lines);
        if clamped_top == 1 && bottom == self.screen_lines {
            self.scroll_region = None;
        } else {
            self.scroll_region = Some((clamped_top, bottom));
        }
    }
}

/// Direct reply callback invoked synchronously when the VT parser answers an in-band query.
pub type VtReplyCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Single-pass `rio_vt::performer::handler::Handler` proxy forwarding every method (including
/// SIMD batch fast paths and Kitty/Sixel/Glyph/OSC/margin hooks) to `Crosswords` while tracking
/// Win32 input mode (`?9001`), parse batch metrics, and hyperlink budget deltas.
pub(crate) struct SinglePassHandler<'a> {
    pub(crate) term: &'a mut Crosswords<VtEventCollector>,
    pub(crate) tracker: &'a mut TerminalInputModeTracker,
    pub(crate) events: &'a VtEventCollector,
    pub(crate) reply_sink: Option<&'a VtReplyCallback>,
    pub(crate) default_cursor_color: ColorRgb,
}

impl Handler for SinglePassHandler<'_> {
    fn set_title(&mut self, title: Option<String>) {
        self.term.set_title(title);
    }

    fn set_current_directory(&mut self, path: Option<PathBuf>) {
        self.term.set_current_directory(path);
    }

    fn set_semantic_mark(&mut self, mark: SemanticMark) {
        self.term.set_semantic_mark(mark);
        if matches!(mark, SemanticMark::Input { .. }) {
            self.tracker.push_command_event(VtCommandEvent {
                phase: CommandZonePhase::Input,
                exit_code: None,
                duration_ms: None,
            });
        }
    }

    fn set_cursor_style(&mut self, style: Option<CursorShape>, blinking: bool) {
        self.term.set_cursor_style(style, blinking);
    }

    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.term.set_cursor_shape(shape);
    }

    #[inline]
    fn input(&mut self, c: char) {
        self.tracker.char_input_calls = self.tracker.char_input_calls.saturating_add(1);
        self.term.input(c);
    }

    #[inline]
    fn input_str(&mut self, s: &str) {
        self.tracker.str_fast_path_calls = self.tracker.str_fast_path_calls.saturating_add(1);
        self.term.input_str(s);
    }

    #[inline]
    fn input_ascii_str(&mut self, s: &str) {
        self.tracker.ascii_fast_path_calls = self.tracker.ascii_fast_path_calls.saturating_add(1);
        self.term.input_ascii_str(s);
    }

    #[inline]
    fn input_codepoints(&mut self, codepoints: &[u32]) {
        self.tracker.codepoints_fast_path_calls =
            self.tracker.codepoints_fast_path_calls.saturating_add(1);
        self.term.input_codepoints(codepoints);
    }

    fn goto(&mut self, line: Line, col: Column) {
        self.term.goto(line, col);
    }

    fn goto_line(&mut self, line: Line) {
        self.term.goto_line(line);
    }

    fn goto_col(&mut self, col: Column) {
        self.term.goto_col(col);
    }

    fn insert_blank(&mut self, count: usize) {
        self.term.insert_blank(count);
    }

    fn insert_columns(&mut self, count: usize) {
        self.term.insert_columns(count);
    }

    fn delete_columns(&mut self, count: usize) {
        self.term.delete_columns(count);
    }

    fn back_index(&mut self) {
        self.term.back_index();
    }

    fn forward_index(&mut self) {
        self.term.forward_index();
    }

    fn move_up(&mut self, rows: usize) {
        self.term.move_up(rows);
    }

    fn move_down(&mut self, rows: usize) {
        self.term.move_down(rows);
    }

    fn identify_terminal(&mut self, intermediate: Option<char>) {
        self.term.identify_terminal(intermediate);
    }

    fn device_status(&mut self, arg: usize) {
        self.term.device_status(arg);
    }

    fn move_forward(&mut self, cols: Column) {
        self.term.move_forward(cols);
    }

    fn move_backward(&mut self, cols: Column) {
        self.term.move_backward(cols);
    }

    fn move_down_and_cr(&mut self, rows: usize) {
        self.term.move_down_and_cr(rows);
    }

    fn move_up_and_cr(&mut self, rows: usize) {
        self.term.move_up_and_cr(rows);
    }

    fn put_tab(&mut self, count: u16) {
        self.term.put_tab(count);
    }

    fn backspace(&mut self) {
        self.term.backspace();
    }

    fn carriage_return(&mut self) {
        self.term.carriage_return();
    }

    fn index(&mut self) {
        self.term.index();
    }

    fn bell(&mut self) {
        self.term.bell();
    }

    fn desktop_notification(&mut self, title: String, body: String) {
        self.term.desktop_notification(title, body);
    }

    fn substitute(&mut self) {
        self.term.substitute();
    }

    fn linefeed(&mut self) {
        self.term.linefeed();
    }

    fn set_horizontal_tabstop(&mut self) {
        self.term.set_horizontal_tabstop();
    }

    fn scroll_up(&mut self, lines: usize) {
        self.term.scroll_up(lines);
    }

    fn scroll_down(&mut self, lines: usize) {
        self.term.scroll_down(lines);
    }

    fn insert_blank_lines(&mut self, lines: usize) {
        self.term.insert_blank_lines(lines);
    }

    fn delete_lines(&mut self, lines: usize) {
        self.term.delete_lines(lines);
    }

    fn erase_chars(&mut self, count: Column) {
        self.term.erase_chars(count);
    }

    fn delete_chars(&mut self, count: usize) {
        self.term.delete_chars(count);
    }

    fn move_backward_tabs(&mut self, count: u16) {
        self.term.move_backward_tabs(count);
    }

    fn move_forward_tabs(&mut self, count: u16) {
        self.term.move_forward_tabs(count);
    }

    fn save_cursor_position(&mut self) {
        self.term.save_cursor_position();
    }

    fn restore_cursor_position(&mut self) {
        self.term.restore_cursor_position();
    }

    fn clear_line(&mut self, mode: LineClearMode) {
        self.term.clear_line(mode);
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        if matches!(mode, ClearMode::Saved) {
            self.tracker.history_cleared = true;
        }
        self.term.clear_screen(mode);
    }

    fn set_protected_mode(&mut self, mode: ProtectedMode) {
        self.term.set_protected_mode(mode);
    }

    fn selective_clear_line(&mut self, mode: LineClearMode) {
        self.term.selective_clear_line(mode);
    }

    fn selective_clear_screen(&mut self, mode: ClearMode) {
        self.term.selective_clear_screen(mode);
    }

    fn set_tabs(&mut self, interval: u16) {
        self.term.set_tabs(interval);
    }

    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        self.term.clear_tabs(mode);
    }

    fn reset_state(&mut self) {
        self.tracker.win32_input_mode = false;
        self.tracker.scroll_region = None;
        self.tracker.history_cleared = true;
        self.tracker.last_command_exit_code = None;
        self.term.reset_state();
        self.tracker
            .push_program_status_events(self.events.take_program_status_events());
    }

    fn reverse_index(&mut self) {
        self.term.reverse_index();
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        self.term.terminal_attribute(attr);
    }

    fn set_mode(&mut self, mode: Mode) {
        self.term.set_mode(mode);
    }

    fn unset_mode(&mut self, mode: Mode) {
        self.term.unset_mode(mode);
    }

    fn report_mode(&mut self, mode: Mode) {
        self.term.report_mode(mode);
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Unknown(DEC_MODE_WIN32_INPUT) {
            self.tracker.win32_input_mode = true;
        }
        self.term.set_private_mode(mode);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Unknown(DEC_MODE_WIN32_INPUT) {
            self.tracker.win32_input_mode = false;
        }
        self.term.unset_private_mode(mode);
    }

    fn report_private_mode(&mut self, mode: PrivateMode) {
        self.term.report_private_mode(mode);
    }

    fn report_version(&mut self) {
        self.term.report_version();
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        self.tracker.record_scrolling_region(top, bottom);
        self.term.set_scrolling_region(top, bottom);
    }

    fn left_right_margin_mode(&self) -> bool {
        self.term.left_right_margin_mode()
    }

    fn set_left_and_right_margins(&mut self, left: usize, right: Option<usize>) {
        self.term.set_left_and_right_margins(left, right);
    }

    fn set_keypad_application_mode(&mut self) {
        self.term.set_keypad_application_mode();
    }

    fn unset_keypad_application_mode(&mut self) {
        self.term.unset_keypad_application_mode();
    }

    fn set_active_charset(&mut self, index: CharsetIndex) {
        self.term.set_active_charset(index);
    }

    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        self.term.configure_charset(index, charset);
    }

    fn set_color(&mut self, index: usize, color: ColorRgb) {
        self.term.set_color(index, color);
    }

    fn dynamic_color_sequence(&mut self, prefix: String, index: usize, terminator: &str) {
        if index == NamedColor::Cursor as usize && self.term.colors[index].is_none() {
            if let Some(sink) = self.reply_sink {
                let c = self.default_cursor_color;
                sink(format!(
                    "\x1b]{};rgb:{1:02x}{1:02x}/{2:02x}{2:02x}/{3:02x}{3:02x}{4}",
                    prefix, c.r, c.g, c.b, terminator
                ));
            }
            return;
        }
        self.term.dynamic_color_sequence(prefix, index, terminator);
    }

    fn reset_color(&mut self, index: usize) {
        self.term.reset_color(index);
    }

    fn clipboard_store(&mut self, clipboard: u8, base64: &[u8]) {
        self.term.clipboard_store(clipboard, base64);
    }

    fn clipboard_load(&mut self, clipboard: u8, terminator: &str) {
        self.term.clipboard_load(clipboard, terminator);
    }

    fn decaln(&mut self) {
        self.term.decaln();
    }

    fn push_title(&mut self) {
        self.term.push_title();
    }

    fn pop_title(&mut self) {
        self.term.pop_title();
    }

    fn text_area_size_pixels(&mut self) {
        self.term.text_area_size_pixels();
    }

    fn cells_size_pixels(&mut self) {
        self.term.cells_size_pixels();
    }

    fn text_area_size_chars(&mut self) {
        self.term.text_area_size_chars();
    }

    fn graphics_attribute(&mut self, pi: u16, pa: u16) {
        self.term.graphics_attribute(pi, pa);
    }

    fn sixel_graphic_start(&mut self, params: &Params) {
        self.term.sixel_graphic_start(params);
    }

    fn is_sixel_graphic_active(&self) -> bool {
        self.term.is_sixel_graphic_active()
    }

    fn sixel_graphic_put(&mut self, byte: u8) -> Result<(), sixel::Error> {
        self.term.sixel_graphic_put(byte)
    }

    fn sixel_graphic_reset(&mut self) {
        self.term.sixel_graphic_reset();
    }

    fn sixel_graphic_finish(&mut self) {
        self.term.sixel_graphic_finish();
    }

    fn insert_graphic(
        &mut self,
        data: GraphicData,
        palette: Option<Vec<ColorRgb>>,
        cursor_movement: Option<u8>,
    ) {
        self.term.insert_graphic(data, palette, cursor_movement);
    }

    fn store_graphic(&mut self, data: GraphicData) {
        self.term.store_graphic(data);
    }

    fn kitty_transmit_and_display(&mut self, data: GraphicData, placement: PlacementRequest) {
        self.term.kitty_transmit_and_display(data, placement);
    }

    fn place_graphic(&mut self, placement: PlacementRequest) -> bool {
        self.term.place_graphic(placement)
    }

    fn delete_graphics(&mut self, delete: DeleteRequest) {
        self.term.delete_graphics(delete);
    }

    fn set_hyperlink(&mut self, hyperlink: Option<Hyperlink>) {
        if let Some(ref link) = hyperlink {
            self.tracker.batch_hyperlink_bytes = self
                .tracker
                .batch_hyperlink_bytes
                .saturating_add(link.uri().len());
        }
        self.term.set_hyperlink(hyperlink);
    }

    fn set_progress_report(&mut self, report: ProgressReport) {
        self.term.set_progress_report(report);
    }

    fn set_program_status(&mut self, status: ProgramStatus) {
        self.term.set_program_status(status);
        self.tracker
            .push_program_status_events(self.events.take_program_status_events());
    }

    fn report_program_status_support(&mut self, terminator: &str) {
        self.term.report_program_status_support(terminator);
    }

    fn prompt_start(&mut self) {
        self.term.prompt_start();
        self.tracker
            .push_program_status_events(self.events.take_program_status_events());
        self.tracker.push_command_event(VtCommandEvent {
            phase: CommandZonePhase::Prompt,
            exit_code: None,
            duration_ms: None,
        });
    }

    fn command_start(&mut self) {
        self.term.command_start();
        self.tracker.last_command_exit_code = None;
        self.tracker.push_command_event(VtCommandEvent {
            phase: CommandZonePhase::Running,
            exit_code: None,
            duration_ms: None,
        });
    }

    fn command_end(&mut self, exit_status: Option<i32>) {
        let _ = self.events.take_command_finished();
        self.term.command_end(exit_status);
        if let Some(sample) = self.events.take_command_finished() {
            self.tracker.last_command_exit_code = sample.exit_code;
            self.tracker.push_command_event(VtCommandEvent {
                phase: CommandZonePhase::Finished,
                exit_code: sample.exit_code,
                duration_ms: Some(sample.duration_ms),
            });
        }
    }

    fn report_keyboard_mode(&mut self) {
        self.term.report_keyboard_mode();
    }

    fn push_keyboard_mode(&mut self, mode: KeyboardModes) {
        self.term.push_keyboard_mode(mode);
    }

    fn pop_keyboard_modes(&mut self, to_pop: u16) {
        self.term.pop_keyboard_modes(to_pop);
    }

    fn set_keyboard_mode(&mut self, mode: KeyboardModes, behavior: KeyboardModesApplyBehavior) {
        self.term.set_keyboard_mode(mode, behavior);
    }

    fn xtgettcap_response(&mut self, response: String) {
        self.term.xtgettcap_response(response);
    }

    fn set_modify_other_keys(&mut self, level: u8) {
        self.term.set_modify_other_keys(level);
    }

    fn kitty_graphics_response(&mut self, response: String) {
        self.term.kitty_graphics_response(response);
    }

    fn glyph_protocol_response(&mut self, response: String) {
        self.term.glyph_protocol_response(response);
    }

    fn glyph_register(
        &mut self,
        cp: u32,
        payload: GlyphPayload,
        width: u8,
        layout: GlyphLayout,
    ) -> Result<(), RegisterError> {
        self.term.glyph_register(cp, payload, width, layout)
    }

    fn glyph_clear(&mut self, cp: Option<u32>) {
        self.term.glyph_clear(cp);
    }

    fn glyph_query(&mut self, cp: u32) {
        self.term.glyph_query(cp);
    }

    fn glyph_formats(&self) -> &'static [GlyphFormat] {
        self.term.glyph_formats()
    }

    fn glyph_grapheme_query_enabled(&self) -> bool {
        self.term.glyph_grapheme_query_enabled()
    }

    fn glyph_query_grapheme(&mut self, cps: Vec<char>) {
        self.term.glyph_query_grapheme(cps);
    }

    fn kitty_chunking_state_mut(&mut self) -> Option<&mut KittyGraphicsState> {
        self.term.kitty_chunking_state_mut()
    }

    fn apc_max_bytes(&self) -> usize {
        self.term.apc_max_bytes()
    }

    fn apc(&mut self, data: &[u8], truncated: bool) {
        self.term.apc(data, truncated);
    }

    fn set_scp(&mut self, char_path: ScpCharPath, update_mode: ScpUpdateMode) {
        self.term.set_scp(char_path, update_mode);
    }
}
