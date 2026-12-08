use lyrel_wire::terminal::{Color, Hyperlink, TerminalModes as Bits};
use rio_vt::ansi::mode::{Mode, PrivateMode};
use rio_vt::ansi::{
    ClearMode, CursorShape, KeyboardModes, KeyboardModesApplyBehavior, LineClearMode,
    TabulationClearMode,
};
use rio_vt::config::colors::{AnsiColor, ColorRgb};
use rio_vt::crosswords::attr::Attr;
use rio_vt::crosswords::pos::{CharsetIndex, Column, Line, StandardCharset};
use rio_vt::crosswords::square::Hyperlink as ParsedLink;
use rio_vt::performer::handler::Handler;

use crate::screen::Terminal;
use crate::storage::DEFAULT_STYLE;

fn color(color: AnsiColor) -> Color {
    match color {
        AnsiColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AnsiColor::Indexed(index) => Color::Indexed(index),
        AnsiColor::Named(named) => Color::Named(u8::try_from(named as usize).unwrap_or(u8::MAX)),
    }
}

fn mode_bit(mode: u16) -> Option<Bits> {
    Some(match mode {
        1 => Bits::APP_CURSOR,
        6 => Bits::ORIGIN,
        7 => Bits::LINE_WRAP,
        9 => Bits::MOUSE_REPORT_X10,
        25 => Bits::SHOW_CURSOR,
        80 => Bits::SIXEL_DISPLAY,
        1000 => Bits::MOUSE_REPORT_CLICK,
        1002 => Bits::MOUSE_DRAG,
        1003 => Bits::MOUSE_MOTION,
        1004 => Bits::FOCUS_IN_OUT,
        1005 => Bits::UTF8_MOUSE,
        1006 => Bits::SGR_MOUSE,
        1007 => Bits::ALTERNATE_SCROLL,
        1042 => Bits::URGENCY_HINTS,
        1049 => Bits::ALT_SCREEN,
        1070 => Bits::SIXEL_PRIV_PALETTE,
        2004 => Bits::BRACKETED_PASTE,
        2026 => Bits::SYNC_UPDATE,
        2027 => Bits::GRAPHEME_CLUSTER,
        8452 => Bits::SIXEL_CURSOR_TO_THE_RIGHT,
        _ => return None,
    })
}

fn report_state(known: Option<Bits>, currently: Bits) -> u8 {
    known.map_or(0, |mode| if currently.contains(mode) { 1 } else { 2 })
}

impl Terminal {
    fn set_bit(&mut self, bit: Bits, enabled: bool) {
        if enabled {
            self.modes.insert(bit);
        } else {
            self.modes.remove(bit);
        }
    }

    fn set_dec(&mut self, mode: u16, enabled: bool) {
        if mode == 1049 {
            self.swap_screen(enabled);
        }
        if mode == 3 {
            self.scrolling = 0..usize::from(self.size.rows);
            self.clear_screen(ClearMode::All);
        }
        if enabled && matches!(mode, 9 | 1000 | 1002 | 1003) {
            for other in [9, 1000, 1002, 1003] {
                self.set_bit(mode_bit(other).unwrap(), false);
            }
        }
        if enabled && matches!(mode, 1005 | 1006) {
            self.set_bit(
                mode_bit(if mode == 1005 { 1006 } else { 1005 }).unwrap(),
                false,
            );
        }
        if let Some(bit) = mode_bit(mode) {
            self.set_bit(bit, enabled);
        }
        if mode == 1049 {
            self.apply_keyboard();
        }
    }

    pub(crate) fn reply(&mut self, reply: impl Into<Vec<u8>>) {
        self.replies.push(reply.into());
    }

    fn apply_keyboard(&mut self) {
        let flags = self
            .screen
            .keyboard
            .last()
            .copied()
            .unwrap_or_default()
            .bits();
        for (i, flag) in [
            Bits::DISAMBIGUATE_ESC_CODES,
            Bits::REPORT_EVENT_TYPES,
            Bits::REPORT_ALTERNATE_KEYS,
            Bits::REPORT_ALL_KEYS_AS_ESC,
            Bits::REPORT_ASSOCIATED_TEXT,
        ]
        .into_iter()
        .enumerate()
        {
            self.set_bit(flag, flags & (1 << i) != 0);
        }
    }

    fn edit_chars(&mut self, n: usize, insert: bool) {
        let caret = self.screen.caret;
        let cols = usize::from(self.size.cols);
        let n = n.min(cols - caret.col);
        let line = &mut self.screen.lines[caret.row];
        let fill = line.blank(caret.style.bg);
        if insert {
            line.cells.copy_within(caret.col..cols - n, caret.col + n);
            line.cells[caret.col..caret.col + n].fill(fill);
        } else {
            line.cells.copy_within(caret.col + n.., caret.col);
            line.cells[cols - n..].fill(fill);
        }
        line.wrapped = false;
        let mut was_wide = false;
        for i in 0..cols {
            use crate::storage::Kind;
            let kind = line.cells[i].kind();
            if kind == Kind::Tail && !was_wide {
                line.cells[i] = fill;
            }
            if was_wide && kind != Kind::Tail {
                line.cells[i - 1] = fill;
            }
            was_wide = kind == Kind::Wide;
        }
        if was_wide {
            line.cells[cols - 1] = fill;
        }
    }
}

impl Handler for Terminal {
    fn input(&mut self, ch: char) {
        self.preceding = Some(ch);
        let ch = self.screen.caret.charset[self.charset as usize].map(ch);
        if let Some(width) = rio_vt::codepoint_width::codepoint_width(u32::from(ch)) {
            self.put(ch, usize::from(width));
        }
    }

    fn goto(&mut self, row: Line, column: Column) {
        let base = if self.modes.contains(Bits::ORIGIN) {
            self.scrolling.start
        } else {
            0
        };
        let limit = if self.modes.contains(Bits::ORIGIN) {
            self.scrolling.end
        } else {
            self.size.rows.into()
        };
        Self::goto(
            self,
            (base + row.0.max(0) as usize).min(limit - 1),
            column.0,
        );
    }
    fn goto_col(&mut self, col: Column) {
        Self::goto(self, self.screen.caret.row, col.0);
    }
    fn goto_line(&mut self, line: Line) {
        Handler::goto(self, line, Column(self.screen.caret.col));
    }
    fn move_up(&mut self, n: usize) {
        let caret = self.screen.caret;
        let bound = if caret.row >= self.scrolling.start {
            self.scrolling.start
        } else {
            0
        };
        Self::goto(self, caret.row.saturating_sub(n).max(bound), caret.col);
    }
    fn move_down(&mut self, n: usize) {
        let caret = self.screen.caret;
        let bound = if caret.row < self.scrolling.end {
            self.scrolling.end
        } else {
            self.size.rows.into()
        };
        Self::goto(self, caret.row.saturating_add(n).min(bound - 1), caret.col);
    }
    fn move_forward(&mut self, n: Column) {
        self.goto_col(Column(self.screen.caret.col.saturating_add(n.0)));
    }
    fn move_backward(&mut self, n: Column) {
        self.goto_col(Column(self.screen.caret.col.saturating_sub(n.0)));
    }
    fn move_down_and_cr(&mut self, n: usize) {
        self.move_down(n);
        self.carriage_return();
    }
    fn move_up_and_cr(&mut self, n: usize) {
        self.move_up(n);
        self.carriage_return();
    }
    fn backspace(&mut self) {
        if self.screen.caret.col > 0 {
            self.move_backward(Column(1));
        }
    }
    fn carriage_return(&mut self) {
        self.goto_col(Column(0));
    }
    fn linefeed(&mut self) {
        Self::linefeed(self);
    }
    fn newline(&mut self) {
        Self::linefeed(self);
        if self.modes.contains(Bits::LINE_FEED_NEW_LINE) {
            self.carriage_return();
        }
    }
    fn reverse_index(&mut self) {
        if self.screen.caret.row == self.scrolling.start {
            self.scroll_down(self.scrolling.start, 1);
        } else {
            self.move_up(1);
        }
    }
    fn scroll_up(&mut self, n: usize) {
        Self::scroll_up(self, self.scrolling.start, n);
    }
    fn scroll_down(&mut self, n: usize) {
        Self::scroll_down(self, self.scrolling.start, n);
    }
    fn insert_blank_lines(&mut self, n: usize) {
        if self.scrolling.contains(&self.screen.caret.row) {
            self.scroll_down(self.screen.caret.row, n);
        }
    }
    fn delete_lines(&mut self, n: usize) {
        if self.scrolling.contains(&self.screen.caret.row) {
            self.scroll_up(self.screen.caret.row, n);
        }
    }
    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let start = top.saturating_sub(1);
        let end = bottom
            .unwrap_or(self.size.rows.into())
            .min(self.size.rows.into());
        if start + 1 < end {
            self.scrolling = start..end;
            Handler::goto(self, Line(0), Column(0));
        }
    }
    fn insert_blank(&mut self, n: usize) {
        self.edit_chars(n, true);
    }
    fn delete_chars(&mut self, n: usize) {
        self.edit_chars(n, false);
    }
    fn erase_chars(&mut self, n: Column) {
        let caret = self.screen.caret;
        self.erase(
            caret.row,
            caret.col,
            caret.col.saturating_add(n.0).min(self.size.cols.into()),
        );
    }
    fn clear_line(&mut self, mode: LineClearMode) {
        let caret = self.screen.caret;
        let cols = self.size.cols.into();
        let (start, end) = match mode {
            LineClearMode::Right => (caret.col, cols),
            LineClearMode::Left => (0, caret.col + 1),
            LineClearMode::All => (0, cols),
        };
        self.erase(caret.row, start, end);
    }
    fn clear_screen(&mut self, mode: ClearMode) {
        let row = self.screen.caret.row;
        let rows = self.size.rows.into();
        let cols = self.size.cols.into();
        match mode {
            ClearMode::Above => {
                for r in 0..row {
                    self.erase(r, 0, cols);
                }
                self.clear_line(LineClearMode::Left);
            }
            ClearMode::Below => {
                self.clear_line(LineClearMode::Right);
                for r in row + 1..rows {
                    self.erase(r, 0, cols);
                }
            }
            ClearMode::All => {
                if !self.alternate() {
                    let occupied = self
                        .screen
                        .lines
                        .iter()
                        .rposition(|line| line.content_len() > 0)
                        .map_or(0, |r| r + 1);
                    let region = std::mem::replace(&mut self.scrolling, 0..rows);
                    self.scroll_up(0, occupied);
                    self.scrolling = region;
                }
                for r in 0..rows {
                    self.erase(r, 0, cols);
                }
            }
            ClearMode::Saved => {
                if !self.alternate() {
                    self.history.clear();
                }
            }
        }
    }
    fn put_tab(&mut self, count: u16) {
        if self.screen.caret.wrap && self.modes.contains(Bits::LINE_WRAP) {
            self.wrap();
        } else {
            self.move_forward_tabs(count);
        }
    }
    fn move_forward_tabs(&mut self, count: u16) {
        for _ in 0..count {
            let col = self.screen.caret.col;
            self.goto_col(Column(
                self.tabs[col + 1..]
                    .iter()
                    .position(|tab| *tab)
                    .map_or(self.tabs.len() - 1, |next| col + 1 + next),
            ));
        }
    }
    fn move_backward_tabs(&mut self, count: u16) {
        for _ in 0..count {
            self.goto_col(Column(
                self.tabs[..self.screen.caret.col]
                    .iter()
                    .rposition(|tab| *tab)
                    .unwrap_or(0),
            ));
        }
    }
    fn set_horizontal_tabstop(&mut self) {
        self.tabs[self.screen.caret.col] = true;
    }
    fn set_tabs(&mut self, interval: u16) {
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            *tab = i % usize::from(interval.max(1)) == 0;
        }
    }
    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        match mode {
            TabulationClearMode::All => self.tabs.fill(false),
            TabulationClearMode::Current => self.tabs[self.screen.caret.col] = false,
        }
    }
    fn save_cursor_position(&mut self) {
        self.screen.saved = self.screen.caret;
    }
    fn restore_cursor_position(&mut self) {
        self.screen.caret = self.screen.saved;
    }
    fn set_active_charset(&mut self, charset: CharsetIndex) {
        self.charset = charset;
    }
    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        self.screen.caret.charset[index as usize] = charset;
    }
    fn set_cursor_style(&mut self, shape: Option<CursorShape>, _: bool) {
        self.shape = shape.unwrap_or_default();
    }
    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.shape = shape;
    }
    fn reset_state(&mut self) {
        self.reset();
    }
    fn decaln(&mut self) {
        for line in &mut self.screen.lines {
            let cell = line
                .dict
                .cell(crate::storage::Kind::Text, 'E', DEFAULT_STYLE, None);
            line.cells.fill(cell);
            line.wrapped = false;
        }
    }
    fn terminal_attribute(&mut self, attr: Attr) {
        let style = &mut self.screen.caret.style;
        const UNDERLINES: u32 = 8 | 256 | 512 | 1024 | 2048;
        match attr {
            Attr::Reset => *style = DEFAULT_STYLE,
            Attr::Foreground(c) => style.fg = color(c),
            Attr::Background(c) => style.bg = color(c),
            Attr::Bold => style.flags |= 1,
            Attr::Dim => style.flags |= 2,
            Attr::Italic => style.flags |= 4,
            Attr::Reverse => style.flags |= 32,
            Attr::Hidden => style.flags |= 64,
            Attr::Strike => style.flags |= 128,
            Attr::Underline => style.flags = (style.flags & !UNDERLINES) | 8,
            Attr::DoubleUnderline => style.flags = (style.flags & !UNDERLINES) | 256,
            Attr::Undercurl => style.flags = (style.flags & !UNDERLINES) | 512,
            Attr::DottedUnderline => style.flags = (style.flags & !UNDERLINES) | 1024,
            Attr::DashedUnderline => style.flags = (style.flags & !UNDERLINES) | 2048,
            Attr::CancelBold => style.flags &= !1,
            Attr::CancelBoldDim => style.flags &= !3,
            Attr::CancelItalic => style.flags &= !4,
            Attr::CancelReverse => style.flags &= !32,
            Attr::CancelHidden => style.flags &= !64,
            Attr::CancelStrike => style.flags &= !128,
            Attr::CancelUnderline => style.flags &= !UNDERLINES,
            Attr::BlinkSlow | Attr::BlinkFast | Attr::CancelBlink | Attr::UnderlineColor(_) => {}
        }
    }
    fn set_hyperlink(&mut self, link: Option<ParsedLink>) {
        self.screen.link = link.map(|link| Hyperlink {
            id: link.id().into(),
            uri: link.uri().into(),
        });
    }
    fn set_mode(&mut self, mode: Mode) {
        if let Some(bit) = ansi_mode(mode.raw()) {
            self.set_bit(bit, true);
        }
    }
    fn unset_mode(&mut self, mode: Mode) {
        if let Some(bit) = ansi_mode(mode.raw()) {
            self.set_bit(bit, false);
        }
    }
    fn report_mode(&mut self, mode: Mode) {
        self.reply(format!(
            "\x1b[{};{}$y",
            mode.raw(),
            report_state(ansi_mode(mode.raw()), self.modes)
        ));
    }
    fn set_private_mode(&mut self, mode: PrivateMode) {
        self.set_dec(mode.raw(), true);
    }
    fn unset_private_mode(&mut self, mode: PrivateMode) {
        self.set_dec(mode.raw(), false);
    }
    fn report_private_mode(&mut self, mode: PrivateMode) {
        self.reply(format!(
            "\x1b[?{};{}$y",
            mode.raw(),
            report_state(mode_bit(mode.raw()), self.modes)
        ));
    }
    fn set_keypad_application_mode(&mut self) {
        self.set_bit(Bits::APP_KEYPAD, true);
    }
    fn unset_keypad_application_mode(&mut self) {
        self.set_bit(Bits::APP_KEYPAD, false);
    }
    fn identify_terminal(&mut self, intermediate: Option<char>) {
        match intermediate {
            None => self.reply(b"\x1b[?62;4;6;22;52c".to_vec()),
            Some('>') => self.reply(b"\x1b[>0;532;1c".to_vec()),
            _ => {}
        }
    }
    fn device_status(&mut self, query: usize) {
        match query {
            5 => self.reply(b"\x1b[0n".to_vec()),
            6 => self.reply(format!(
                "\x1b[{};{}R",
                self.screen.caret.row + 1,
                self.screen.caret.col + 1
            )),
            _ => {}
        }
    }
    fn report_version(&mut self) {
        self.reply(b"\x1bP>|Rio 0.5.32\x1b\\".to_vec());
    }
    fn report_keyboard_mode(&mut self) {
        self.reply(format!(
            "\x1b[?{}u",
            self.screen
                .keyboard
                .last()
                .copied()
                .unwrap_or_default()
                .bits()
        ));
    }
    fn push_keyboard_mode(&mut self, mode: KeyboardModes) {
        if self.screen.keyboard.len() == 32 {
            self.screen.keyboard.remove(0);
        }
        self.screen.keyboard.push(mode);
        self.apply_keyboard();
    }
    fn pop_keyboard_modes(&mut self, count: u16) {
        self.screen
            .keyboard
            .truncate(self.screen.keyboard.len().saturating_sub(count.into()));
        self.apply_keyboard();
    }
    fn set_keyboard_mode(&mut self, mode: KeyboardModes, behavior: KeyboardModesApplyBehavior) {
        if self.screen.keyboard.is_empty() {
            self.screen.keyboard.push(KeyboardModes::default());
        }
        let old = self.screen.keyboard.last_mut().unwrap();
        *old = match behavior {
            KeyboardModesApplyBehavior::Replace => mode,
            KeyboardModesApplyBehavior::Union => *old | mode,
            KeyboardModesApplyBehavior::Difference => *old - mode,
        };
        self.apply_keyboard();
    }
    fn xtgettcap_response(&mut self, reply: String) {
        self.reply(reply);
    }
    fn kitty_graphics_response(&mut self, reply: String) {
        self.reply(reply);
    }
    fn glyph_protocol_response(&mut self, reply: String) {
        self.reply(reply);
    }
    fn dynamic_color_sequence(&mut self, prefix: String, index: usize, terminator: &str) {
        let value = if index == 257 {
            "0000/0000/0000"
        } else {
            "ffff/ffff/ffff"
        };
        self.reply(format!("\x1b]{prefix};rgb:{value}{terminator}"));
    }
    fn text_area_size_pixels(&mut self) {
        self.reply(format!(
            "\x1b[4;{};{}t",
            u32::from(self.size.rows) * 16,
            u32::from(self.size.cols) * 8
        ));
    }
    fn cells_size_pixels(&mut self) {
        self.reply(b"\x1b[6;16;8t".to_vec());
    }
    fn text_area_size_chars(&mut self) {
        self.reply(format!("\x1b[8;{};{}t", self.size.rows, self.size.cols));
    }

    fn kitty_chunking_state_mut(
        &mut self,
    ) -> Option<&mut rio_vt::ansi::kitty_graphics_protocol::KittyGraphicsState> {
        Some(&mut self.graphics.chunks)
    }
    fn store_graphic(&mut self, image: rio_graphics::GraphicData) {
        self.graphics.store_kitty(image);
    }
    fn kitty_transmit_and_display(
        &mut self,
        image: rio_graphics::GraphicData,
        placement: rio_vt::ansi::kitty_graphics_protocol::PlacementRequest,
    ) {
        self.graphics.store_kitty(image);
        self.place_graphic(placement);
    }
    fn place_graphic(
        &mut self,
        placement: rio_vt::ansi::kitty_graphics_protocol::PlacementRequest,
    ) -> bool {
        self.place_kitty(placement)
    }
    fn delete_graphics(&mut self, request: rio_vt::ansi::kitty_graphics_protocol::DeleteRequest) {
        self.delete_kitty(request);
    }
    fn insert_graphic(
        &mut self,
        image: rio_graphics::GraphicData,
        palette: Option<Vec<ColorRgb>>,
        movement: Option<u8>,
    ) {
        self.atlas_image(image, palette, movement);
    }
    fn sixel_graphic_start(&mut self, params: &rio_vt::performer::parser::Params) {
        let palette = if self.modes.contains(Bits::SIXEL_PRIV_PALETTE) {
            None
        } else {
            self.graphics.palette.take()
        };
        self.graphics.sixel = Some(Box::new(rio_vt::ansi::sixel::Parser::new(params, palette)));
    }
    fn is_sixel_graphic_active(&self) -> bool {
        self.graphics.sixel.is_some()
    }
    fn sixel_graphic_put(&mut self, byte: u8) -> Result<(), rio_vt::ansi::sixel::Error> {
        self.graphics
            .sixel
            .as_mut()
            .ok_or(rio_vt::ansi::sixel::Error::NonExistentParser)?
            .put(byte)
    }
    fn sixel_graphic_reset(&mut self) {
        self.graphics.sixel = None;
    }
    fn sixel_graphic_finish(&mut self) {
        if let Some(parser) = self.graphics.sixel.take()
            && let Ok((image, palette)) = parser.finish()
        {
            self.atlas_image(image, Some(palette), None);
        }
    }
    fn glyph_register(
        &mut self,
        cp: u32,
        payload: rio_vt::ansi::glyph_protocol::GlyphPayload,
        width: u8,
        layout: rio_graphics::glyph_layout::GlyphLayout,
    ) -> Result<(), rio_vt::ansi::glyph_protocol::RegisterError> {
        self.graphics.register_glyph(cp, payload, width, layout)
    }
    fn glyph_clear(&mut self, cp: Option<u32>) {
        self.graphics.clear_glyph(cp);
    }
    fn set_title(&mut self, title: Option<String>) {
        self.title = title.filter(|s| !s.trim().is_empty());
    }
    fn set_current_directory(&mut self, path: Option<std::path::PathBuf>) {
        self.cwd = path
            .map(|p| {
                let raw = p.to_string_lossy().into_owned();
                let bytes = raw.as_bytes();
                if bytes.len() >= 3
                    && bytes[0] == b'/'
                    && bytes[1].is_ascii_alphabetic()
                    && bytes[2] == b':'
                {
                    raw[1..].replace('/', "\\")
                } else {
                    raw
                }
            })
            .filter(|s| !s.trim().is_empty());
    }
}

fn ansi_mode(mode: u16) -> Option<Bits> {
    match mode {
        4 => Some(Bits::INSERT),
        20 => Some(Bits::LINE_FEED_NEW_LINE),
        _ => None,
    }
}
