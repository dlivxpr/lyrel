//! Single-pass terminal input mode and VT metadata tracker executed strictly once per parse batch
//! via a `vte::ansi::Handler` proxy forwarding directly to `alacritty_terminal::Term`.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, NamedPrivateMode,
    PrivateMode, Rgb, ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode,
};

const MAX_STACK_DEPTH: usize = 4096;

/// DEC private mode number for Win32 input mode (`CSI ? 9001 h` / `CSI ? 9001 l`).
pub const DEC_MODE_WIN32_INPUT: u16 = 9001;

/// Tracks keyboard input protocols (Kitty keyboard protocol & Win32 input mode) and auxiliary VT
/// state that `alacritty_terminal::Term` does not expose directly via public getters (scroll region,
/// cursor style/blink, OSC title stack).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInputModeTracker {
    screen_lines: usize,
    alt_screen: bool,
    primary_kitty_stack: Vec<u8>,
    alt_kitty_stack: Vec<u8>,
    primary_kitty_active: u8,
    alt_kitty_active: u8,
    win32_input_mode: bool,
    cursor_style: CursorStyle,
    scroll_region: Option<(usize, usize)>,
    title: Option<String>,
    title_stack: Vec<Option<String>>,
    title_dirty: bool,
    parse_batches: u64,
}

impl TerminalInputModeTracker {
    /// Creates a new tracker initialized for the given viewport row count.
    pub fn new(screen_lines: usize) -> Self {
        Self {
            screen_lines: screen_lines.max(1),
            alt_screen: false,
            primary_kitty_stack: Vec::new(),
            alt_kitty_stack: Vec::new(),
            primary_kitty_active: 0,
            alt_kitty_active: 0,
            win32_input_mode: false,
            cursor_style: CursorStyle::default(),
            scroll_region: None,
            title: None,
            title_stack: Vec::new(),
            title_dirty: false,
            parse_batches: 0,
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
    pub fn begin_batch(&mut self) {
        self.parse_batches = self.parse_batches.saturating_add(1);
    }

    /// Total number of VT parse batches observed by this tracker.
    pub fn parse_batches(&self) -> u64 {
        self.parse_batches
    }

    /// Currently active Kitty keyboard protocol bitmask.
    pub fn kitty_keyboard_flags(&self) -> u8 {
        if self.alt_screen {
            self.alt_kitty_active
        } else {
            self.primary_kitty_active
        }
    }

    /// Full active Kitty keyboard mode stack (bottom to top) for lossless replay.
    pub fn kitty_keyboard_stack(&self) -> &[u8] {
        if self.alt_screen {
            &self.alt_kitty_stack
        } else {
            &self.primary_kitty_stack
        }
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
        self.title = title;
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

    /// Emits ANSI escape sequences restoring Kitty keyboard protocol flags and Win32 input mode.
    pub fn replay_preamble(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let stack = self.kitty_keyboard_stack();
        let active = self.kitty_keyboard_flags();

        if !stack.is_empty() {
            for &flags in stack {
                out.extend_from_slice(format!("\x1b[>{flags}u").as_bytes());
            }
            if stack.last().copied() != Some(active) {
                out.extend_from_slice(format!("\x1b[={active};1u").as_bytes());
            }
        } else if active != 0 {
            out.extend_from_slice(format!("\x1b[={active};1u").as_bytes());
        }

        if self.win32_input_mode {
            out.extend_from_slice(b"\x1b[?9001h");
        }
        out
    }

    fn active_kitty_mut(&mut self) -> (&mut Vec<u8>, &mut u8) {
        if self.alt_screen {
            (&mut self.alt_kitty_stack, &mut self.alt_kitty_active)
        } else {
            (
                &mut self.primary_kitty_stack,
                &mut self.primary_kitty_active,
            )
        }
    }

    fn record_push_keyboard_mode(&mut self, mode: KeyboardModes) {
        let bits = mode.bits();
        let (stack, active) = self.active_kitty_mut();
        if stack.len() >= MAX_STACK_DEPTH {
            stack.remove(0);
        }
        stack.push(bits);
        *active = bits;
    }

    fn record_pop_keyboard_modes(&mut self, to_pop: u16) {
        let (stack, active) = self.active_kitty_mut();
        let new_len = stack.len().saturating_sub(to_pop as usize);
        stack.truncate(new_len);
        *active = stack.last().copied().unwrap_or(0);
    }

    fn record_set_keyboard_mode(
        &mut self,
        mode: KeyboardModes,
        behavior: KeyboardModesApplyBehavior,
    ) {
        let bits = mode.bits();
        let (stack, active) = self.active_kitty_mut();
        match behavior {
            KeyboardModesApplyBehavior::Replace => *active = bits,
            KeyboardModesApplyBehavior::Union => *active |= bits,
            KeyboardModesApplyBehavior::Difference => *active &= !bits,
        }
        if let Some(top) = stack.last_mut() {
            *top = *active;
        }
    }

    fn record_set_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                self.alt_screen = true;
            }
            PrivateMode::Named(NamedPrivateMode::BlinkingCursor) => {
                self.cursor_style.blinking = true;
            }
            PrivateMode::Unknown(DEC_MODE_WIN32_INPUT) => {
                self.win32_input_mode = true;
            }
            _ => {}
        }
    }

    fn record_unset_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                self.alt_screen = false;
            }
            PrivateMode::Named(NamedPrivateMode::BlinkingCursor) => {
                self.cursor_style.blinking = false;
            }
            PrivateMode::Unknown(DEC_MODE_WIN32_INPUT) => {
                self.win32_input_mode = false;
            }
            _ => {}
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

/// Single-pass `vte::ansi::Handler` wrapper updating [`TerminalInputModeTracker`] while forwarding
/// every action directly to `alacritty_terminal::Term`.
pub(crate) struct SinglePassHandler<'a, T: EventListener> {
    pub(crate) term: &'a mut Term<T>,
    pub(crate) tracker: &'a mut TerminalInputModeTracker,
}

impl<T: EventListener> Handler for SinglePassHandler<'_, T> {
    fn set_title(&mut self, title: Option<String>) {
        if self.tracker.title != title {
            self.tracker.title.clone_from(&title);
            self.tracker.title_dirty = true;
        }
        self.term.set_title(title);
    }

    fn set_cursor_style(&mut self, style: Option<CursorStyle>) {
        self.tracker.cursor_style = style.unwrap_or_default();
        self.term.set_cursor_style(style);
    }

    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.tracker.cursor_style.shape = shape;
        self.term.set_cursor_shape(shape);
    }

    fn input(&mut self, c: char) {
        self.term.input(c);
    }

    fn goto(&mut self, line: i32, col: usize) {
        self.term.goto(line, col);
    }

    fn goto_line(&mut self, line: i32) {
        self.term.goto_line(line);
    }

    fn goto_col(&mut self, col: usize) {
        self.term.goto_col(col);
    }

    fn insert_blank(&mut self, count: usize) {
        self.term.insert_blank(count);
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

    fn move_forward(&mut self, cols: usize) {
        self.term.move_forward(cols);
    }

    fn move_backward(&mut self, cols: usize) {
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

    fn linefeed(&mut self) {
        self.term.linefeed();
    }

    fn bell(&mut self) {
        self.term.bell();
    }

    fn substitute(&mut self) {
        self.term.substitute();
    }

    fn newline(&mut self) {
        self.term.newline();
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

    fn erase_chars(&mut self, count: usize) {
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
        self.term.clear_screen(mode);
    }

    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        self.term.clear_tabs(mode);
    }

    fn set_tabs(&mut self, interval: u16) {
        self.term.set_tabs(interval);
    }

    fn reset_state(&mut self) {
        let lines = self.tracker.screen_lines;
        let batches = self.tracker.parse_batches;
        let prev_title = self.tracker.title.clone();
        self.tracker.reset(lines);
        self.tracker.parse_batches = batches;
        if prev_title.is_some() {
            self.tracker.title_dirty = true;
        }
        self.term.reset_state();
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
        self.tracker.record_set_private_mode(mode);
        self.term.set_private_mode(mode);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        self.tracker.record_unset_private_mode(mode);
        self.term.unset_private_mode(mode);
    }

    fn report_private_mode(&mut self, mode: PrivateMode) {
        self.term.report_private_mode(mode);
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        self.tracker.record_scrolling_region(top, bottom);
        self.term.set_scrolling_region(top, bottom);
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

    fn set_color(&mut self, index: usize, color: Rgb) {
        self.term.set_color(index, color);
    }

    fn dynamic_color_sequence(&mut self, prefix: String, index: usize, terminator: &str) {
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
        if self.tracker.title_stack.len() >= MAX_STACK_DEPTH {
            self.tracker.title_stack.remove(0);
        }
        self.tracker.title_stack.push(self.tracker.title.clone());
        self.term.push_title();
    }

    fn pop_title(&mut self) {
        if let Some(popped) = self.tracker.title_stack.pop()
            && self.tracker.title != popped
        {
            self.tracker.title = popped;
            self.tracker.title_dirty = true;
        }
        self.term.pop_title();
    }

    fn text_area_size_pixels(&mut self) {
        self.term.text_area_size_pixels();
    }

    fn text_area_size_chars(&mut self) {
        self.term.text_area_size_chars();
    }

    fn set_hyperlink(&mut self, hyperlink: Option<Hyperlink>) {
        self.term.set_hyperlink(hyperlink);
    }

    fn report_keyboard_mode(&mut self) {
        self.term.report_keyboard_mode();
    }

    fn push_keyboard_mode(&mut self, mode: KeyboardModes) {
        self.tracker.record_push_keyboard_mode(mode);
        self.term.push_keyboard_mode(mode);
    }

    fn pop_keyboard_modes(&mut self, to_pop: u16) {
        self.tracker.record_pop_keyboard_modes(to_pop);
        self.term.pop_keyboard_modes(to_pop);
    }

    fn set_keyboard_mode(&mut self, mode: KeyboardModes, behavior: KeyboardModesApplyBehavior) {
        self.tracker.record_set_keyboard_mode(mode, behavior);
        self.term.set_keyboard_mode(mode, behavior);
    }

    fn set_modify_other_keys(&mut self, mode: ModifyOtherKeys) {
        self.term.set_modify_other_keys(mode);
    }

    fn report_modify_other_keys(&mut self) {
        self.term.report_modify_other_keys();
    }

    fn set_scp(&mut self, char_path: ScpCharPath, update_mode: ScpUpdateMode) {
        self.term.set_scp(char_path, update_mode);
    }
}
