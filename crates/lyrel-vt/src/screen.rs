use lyrel_wire::terminal::{
    Color, Cursor, HistoryRange, Hyperlink, Placement, Row, Size, Style, TerminalModes,
};
use rio_vt::ansi::{CursorShape, KeyboardModes};
use rio_vt::crosswords::pos::{CharsetIndex, StandardCharset};
use serde::{Deserialize, Serialize};

use crate::storage::{Cell, DEFAULT_STYLE, History, Kind, Line, Position};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Caret {
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) wrap: bool,
    pub(crate) style: Style,
    #[serde(with = "crate::checkpoint::charsets")]
    pub(crate) charset: [StandardCharset; 4],
}

impl Default for Caret {
    fn default() -> Self {
        Self {
            row: 0,
            col: 0,
            wrap: false,
            style: DEFAULT_STYLE,
            charset: Default::default(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Screen {
    pub(crate) lines: Vec<Line>,
    pub(crate) caret: Caret,
    pub(crate) saved: Caret,
    pub(crate) link: Option<Hyperlink>,
    #[serde(with = "crate::checkpoint::keyboard")]
    pub(crate) keyboard: Vec<KeyboardModes>,
}

impl Screen {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            caret: Caret::default(),
            saved: Caret::default(),
            link: None,
            keyboard: Vec::new(),
        }
    }

    fn locate(&self, caret: Caret) -> Position {
        let line = &self.lines[caret.row];
        Position {
            anchor: line.position.anchor,
            grapheme: line.position.grapheme + line.graphemes(caret.col + usize::from(caret.wrap)),
        }
    }

    fn resize<'a>(
        &mut self,
        size: Size,
        reflow: bool,
        history: &mut History,
        next: &mut u64,
        placements: impl Iterator<Item = &'a mut Placement>,
    ) {
        let cols = usize::from(size.cols);
        let rows = usize::from(size.rows);
        let cursor = self.locate(self.caret);
        let saved = self.locate(self.saved);
        let origin = self.lines[0].position;
        let grown = rows.saturating_sub(self.lines.len());
        let mut first = 0;
        if reflow && (self.lines[0].cells.len() != cols || grown > 0) {
            let mut retained = history.take_lines();
            first = retained.len();
            retained.append(&mut self.lines);
            self.lines = retained;
        }
        if reflow && self.lines[0].cells.len() != cols {
            let first_row = history.first as i64;
            let old_cols = self.lines[0].cells.len();
            let end_row = first_row + self.lines.len() as i64;
            let mut placements: Vec<_> = placements
                .filter(|p| (first_row..end_row).contains(&p.row) && p.column < old_cols)
                .collect();
            placements.sort_unstable_by_key(|p| (p.row, p.column));
            let mut remaining = placements.as_mut_slice();
            let mut output: Vec<Line> = Vec::new();
            let mut col = 0;
            let mut previous_wrapped = false;
            for (row, old) in self.lines.drain(..).enumerate() {
                let old_row = first_row + row as i64;
                let count = remaining.partition_point(|p| p.row == old_row);
                let (on_row, rest) = remaining.split_at_mut(count);
                remaining = rest;
                if !previous_wrapped {
                    output.push(Line::new(cols, old.position, DEFAULT_STYLE.bg));
                    col = 0;
                }
                previous_wrapped = old.wrapped;
                let mut end = old.content_len();
                if let Some(p) = on_row.last() {
                    end = end.max(p.column + 1);
                }
                let mut on_row = on_row.iter_mut().peekable();
                for position in [cursor, saved] {
                    if position.anchor == old.position.anchor
                        && position.grapheme >= old.position.grapheme
                    {
                        end = end
                            .max((position.grapheme - old.position.grapheme) as usize)
                            .min(old.cells.len());
                    }
                }
                for i in 0..end {
                    let kind = old.cells[i].kind();
                    if kind == Kind::Padding {
                        continue;
                    }
                    let line = output.last_mut().unwrap();
                    if col == cols || (kind == Kind::Wide && col + 1 == cols && cols > 1) {
                        if col < cols {
                            line.cells[col] =
                                line.dict.cell(Kind::Padding, '\0', DEFAULT_STYLE, None);
                        }
                        line.wrapped = true;
                        let position = Position {
                            anchor: line.position.anchor,
                            grapheme: line.position.grapheme + line.graphemes(cols),
                        };
                        output.push(Line::new(cols, position, DEFAULT_STYLE.bg));
                        col = 0;
                    }
                    let row_index = output.len() - 1;
                    let line = output.last_mut().unwrap();
                    if cols == 1 && kind == Kind::Tail {
                        continue;
                    }
                    while on_row.peek().is_some_and(|p| p.column <= i) {
                        let placement = on_row.next().unwrap();
                        placement.row = first_row + row_index as i64;
                        placement.column = col;
                    }
                    line.copy_cell(&old, i, col);
                    col += 1;
                }
            }
            first = caret_at(&output, origin, self.caret).row;
            self.lines = output;
            self.caret = caret_at(&self.lines, cursor, self.caret);
            self.saved = caret_at(&self.lines, saved, self.saved);
        } else {
            for line in &mut self.lines {
                line.cells.resize(cols, Cell::default());
            }
            self.caret.row += first;
            self.saved.row += first;
        }
        let estimated_origin = first.saturating_sub(grown);
        let above = estimated_origin.max(self.caret.row.saturating_sub(rows - 1));
        for line in self.lines.drain(..above) {
            if reflow {
                history.push(line);
            }
        }
        self.caret.row -= above;
        self.saved.row = self.saved.row.saturating_sub(above);
        self.lines.truncate(rows);
        self.lines
            .resize_with(rows, || fresh_line(next, cols, DEFAULT_STYLE.bg));
        for caret in [&mut self.caret, &mut self.saved] {
            caret.row = caret.row.min(rows - 1);
            caret.col = caret.col.min(cols - 1);
        }
    }
}

fn caret_at(lines: &[Line], position: Position, mut caret: Caret) -> Caret {
    let Some((row, line)) = lines.iter().enumerate().rfind(|(_, line)| {
        line.position.anchor == position.anchor && line.position.grapheme <= position.grapheme
    }) else {
        return caret;
    };
    let offset = position.grapheme - line.position.grapheme;
    let mut col = 0;
    let mut grapheme = 0;
    while col < line.cells.len() {
        let ordinary = !matches!(line.cells[col].kind(), Kind::Tail | Kind::Padding);
        if ordinary && offset == grapheme {
            break;
        }
        grapheme += u64::from(ordinary);
        col += 1;
    }
    caret.row = row;
    caret.wrap = col == line.cells.len();
    caret.col = col.min(line.cells.len() - 1);
    caret
}

fn fresh_line(next: &mut u64, cols: usize, bg: Color) -> Line {
    let anchor = *next;
    *next += 1;
    Line::new(
        cols,
        Position {
            anchor,
            grapheme: 0,
        },
        bg,
    )
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Terminal {
    pub(crate) size: Size,
    pub(crate) screen: Screen,
    other: Screen,
    pub(crate) history: History,
    next_anchor: u64,
    pub(crate) scrolling: std::ops::Range<usize>,
    pub(crate) tabs: Vec<bool>,
    pub(crate) modes: TerminalModes,
    pub(crate) shape: CursorShape,
    #[serde(with = "crate::checkpoint::charset_index")]
    pub(crate) charset: CharsetIndex,
    #[serde(skip)]
    pub(crate) replies: Vec<Vec<u8>>,
    pub(crate) preceding: Option<char>,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    #[serde(with = "crate::graphics::snapshot")]
    pub(crate) graphics: crate::graphics::Images,
}

impl Terminal {
    pub(crate) fn new(size: Size, history_rows: usize) -> Self {
        let cols = usize::from(size.cols);
        let rows = usize::from(size.rows);
        let mut screen = Screen::new();
        let mut next_anchor = 0;
        screen.lines.resize_with(rows, || {
            fresh_line(&mut next_anchor, cols, DEFAULT_STYLE.bg)
        });
        let mut modes = TerminalModes::default();
        for mode in [
            TerminalModes::SHOW_CURSOR,
            TerminalModes::LINE_WRAP,
            TerminalModes::ALTERNATE_SCROLL,
            TerminalModes::URGENCY_HINTS,
            TerminalModes::GRAPHEME_CLUSTER,
        ] {
            modes.insert(mode);
        }
        Self {
            size,
            screen,
            other: Screen::new(),
            history: History::new(history_rows),
            next_anchor,
            scrolling: 0..rows,
            tabs: default_tabs(cols),
            modes,
            shape: CursorShape::Block,
            charset: CharsetIndex::G0,
            preceding: None,
            title: None,
            cwd: None,
            replies: Vec::new(),
            graphics: crate::graphics::Images::default(),
        }
    }

    pub(crate) fn valid_checkpoint(&self) -> bool {
        if !self.size.valid() || self.next_anchor == u64::MAX {
            return false;
        }
        let rows = usize::from(self.size.rows);
        let cols = usize::from(self.size.cols);
        let screen_valid = |screen: &Screen| {
            screen.lines.len() == rows
                && [screen.caret, screen.saved]
                    .into_iter()
                    .all(|caret| caret.row < rows && caret.col < cols)
                && screen
                    .lines
                    .iter()
                    .all(|line| line.valid_checkpoint(cols, self.next_anchor))
        };
        screen_valid(&self.screen)
            && (if self.other.lines.is_empty() {
                !self.alternate()
            } else {
                screen_valid(&self.other)
            })
            && self.scrolling.start < self.scrolling.end
            && self.scrolling.end <= rows
            && self.tabs.len() == cols
            && self.history.valid_checkpoint(self.next_anchor)
    }

    pub(crate) fn reset(&mut self) {
        let next = self.next_anchor;
        let preceding = self.preceding;
        let mut history = History::new(self.history.limit());
        std::mem::swap(&mut self.history, &mut history);
        history.clear();
        let replies = std::mem::take(&mut self.replies);
        *self = Self::new(self.size, history.limit());
        self.modes.insert(TerminalModes::SIXEL_PRIV_PALETTE);
        self.replies = replies;
        self.preceding = preceding;
        self.history = history;
        self.next_anchor = next;
        for line in &mut self.screen.lines {
            line.position.anchor = self.next_anchor;
            self.next_anchor += 1;
        }
    }

    pub(crate) fn alternate(&self) -> bool {
        self.modes.contains(TerminalModes::ALT_SCREEN)
    }

    pub(crate) fn cursor_anchor(&self) -> u64 {
        self.screen
            .lines
            .get(self.screen.caret.row)
            .map_or(0, |line| line.position.anchor)
    }

    pub(crate) fn swap_screen(&mut self, alternate: bool) {
        if self.alternate() == alternate {
            return;
        }
        if alternate {
            self.other = Screen::new();
            self.other.caret = self.screen.caret;
            self.other.link = self.screen.link.clone();
            self.other
                .lines
                .resize_with(usize::from(self.size.rows), || {
                    fresh_line(
                        &mut self.next_anchor,
                        self.size.cols.into(),
                        DEFAULT_STYLE.bg,
                    )
                });
            self.screen.saved = self.screen.caret;
            self.graphics.clear_inactive();
        }
        std::mem::swap(&mut self.screen, &mut self.other);
        self.graphics.swap_screen();
    }

    pub(crate) fn resize(&mut self, size: Size) {
        let alt = self.alternate();
        let primary = self.graphics.primary_placements(alt);
        let (primary_screen, alternate_screen) = if alt {
            (&mut self.other, &mut self.screen)
        } else {
            (&mut self.screen, &mut self.other)
        };
        primary_screen.resize(
            size,
            true,
            &mut self.history,
            &mut self.next_anchor,
            primary,
        );
        if !alternate_screen.lines.is_empty() {
            alternate_screen.resize(
                size,
                false,
                &mut self.history,
                &mut self.next_anchor,
                std::iter::empty(),
            );
        }
        let old_cols = self.tabs.len();
        self.tabs.resize_with(usize::from(size.cols), || false);
        for i in old_cols..self.tabs.len() {
            self.tabs[i] = i % 8 == 0;
        }
        self.scrolling = 0..usize::from(size.rows);
        self.size = size;
    }

    pub(crate) fn range(&self) -> HistoryRange {
        if self.alternate() {
            return HistoryRange { first: 0, end: 0 };
        }
        HistoryRange {
            first: self.history.first,
            end: self.history.first + self.history.len as u64,
        }
    }

    pub(crate) fn rows(&self, viewport: Size) -> Vec<Row> {
        let start = self.range().end;
        let cols = viewport.cols.min(self.size.cols);
        self.screen
            .lines
            .iter()
            .take(usize::from(viewport.rows))
            .enumerate()
            .map(|(i, line)| line.row(i as u16, start + i as u64, cols))
            .collect()
    }

    pub(crate) fn cursor(&self, viewport: Size) -> Cursor {
        let caret = self.screen.caret;
        let row = caret.row as u16;
        let col = caret.col.saturating_sub(usize::from(
            self.screen.lines[caret.row].cells[caret.col].kind() == Kind::Tail,
        )) as u16;
        let shape = if self.modes.contains(TerminalModes::SHOW_CURSOR) {
            self.shape
        } else {
            CursorShape::Hidden
        };
        Cursor {
            row,
            col,
            visible: shape != CursorShape::Hidden && row < viewport.rows && col < viewport.cols,
            shape: shape as u8,
        }
    }

    pub(crate) fn goto(&mut self, row: usize, col: usize) {
        self.screen.caret.row = row.min(usize::from(self.size.rows) - 1);
        self.screen.caret.col = col.min(usize::from(self.size.cols) - 1);
        self.screen.caret.wrap = false;
    }

    pub(crate) fn scroll_up(&mut self, start: usize, count: usize) {
        let end = self.scrolling.end;
        let bg = self.screen.caret.style.bg;
        for _ in 0..count.min(end.saturating_sub(start)) {
            let old = self.screen.lines.remove(start);
            self.screen.lines.insert(
                end - 1,
                fresh_line(&mut self.next_anchor, self.size.cols.into(), bg),
            );
            if start == 0 && !self.alternate() {
                self.history.push(old);
            }
        }
    }

    pub(crate) fn scroll_down(&mut self, start: usize, count: usize) {
        let end = self.scrolling.end;
        let bg = self.screen.caret.style.bg;
        for _ in 0..count.min(end.saturating_sub(start)) {
            self.screen.lines.remove(end - 1);
            self.screen.lines.insert(
                start,
                fresh_line(&mut self.next_anchor, self.size.cols.into(), bg),
            );
        }
    }

    pub(crate) fn linefeed(&mut self) {
        let row = self.screen.caret.row;
        if row + 1 == self.scrolling.end {
            self.scroll_up(self.scrolling.start, 1);
        } else if row + 1 < self.screen.lines.len() {
            self.screen.caret.row += 1;
        }
    }

    pub(crate) fn wrap(&mut self) {
        let line = &mut self.screen.lines[self.screen.caret.row];
        line.wrapped = true;
        let position = Position {
            anchor: line.position.anchor,
            grapheme: line.position.grapheme + line.graphemes(line.cells.len()),
        };
        self.linefeed();
        self.screen.lines[self.screen.caret.row].position = position;
        self.screen.caret.col = 0;
        self.screen.caret.wrap = false;
    }

    pub(crate) fn erase(&mut self, row: usize, start: usize, end: usize) {
        let line = &mut self.screen.lines[row];
        let start = if start > 0
            && line
                .cells
                .get(start)
                .is_some_and(|cell| cell.kind() == Kind::Tail)
        {
            start - 1
        } else {
            start
        };
        let end = if line
            .cells
            .get(end)
            .is_some_and(|cell| cell.kind() == Kind::Tail)
        {
            end + 1
        } else {
            end
        };
        line.reclaim();
        let blank = line.blank(self.screen.caret.style.bg);
        line.cells[start..end].fill(blank);
        if end == line.cells.len() {
            line.wrapped = false;
        }
    }

    pub(crate) fn put(&mut self, ch: char, width: usize) {
        if (ch > '\u{ff}' && self.append_grapheme(ch, width)) || width == 0 {
            return;
        }
        let width = width.min(usize::from(self.size.cols));
        let wrap = self.modes.contains(TerminalModes::LINE_WRAP);
        if self.screen.caret.wrap && wrap {
            self.wrap();
        }
        if width == 2 && self.screen.caret.col + 1 == usize::from(self.size.cols) {
            if !wrap {
                self.screen.caret.wrap = true;
                return;
            }
            let caret = self.screen.caret;
            let line = &mut self.screen.lines[caret.row];
            line.cells[caret.col] =
                line.dict
                    .cell(Kind::Padding, '\0', caret.style, self.screen.link.as_ref());
            self.wrap();
        }
        let caret = self.screen.caret;
        let line = &mut self.screen.lines[caret.row];
        line.reclaim();
        let col = caret.col;
        if self.modes.contains(TerminalModes::INSERT) {
            let count = line.cells.len() - width;
            if col < count {
                line.cells.copy_within(col..count, col + width);
            }
        }
        if col > 0 && line.cells[col].kind() == Kind::Tail {
            line.cells[col - 1] = Cell::default();
        }
        if line
            .cells
            .get(col + width)
            .is_some_and(|cell| cell.kind() == Kind::Tail)
        {
            line.cells[col + width] = Cell::default();
        }
        let kind = if width == 2 { Kind::Wide } else { Kind::Text };
        let link = self.screen.link.as_ref();
        line.cells[col] = line.dict.cell(kind, ch, caret.style, link);
        if width == 2 {
            line.cells[col + 1] = line.dict.cell(Kind::Tail, '\0', caret.style, link);
        }
        let next = col + width;
        self.screen.caret.wrap = next == line.cells.len();
        self.screen.caret.col = next.min(line.cells.len() - 1);
    }

    fn append_grapheme(&mut self, ch: char, width: usize) -> bool {
        use rio_vt::grapheme_lut::{class_of, cluster_width, is_break_lut, start_state};

        const CLUSTER_CODEPOINTS: usize = 65;
        let clustering = self.modes.contains(TerminalModes::GRAPHEME_CLUSTER);
        if !clustering && width != 0 {
            return false;
        }
        let caret = self.screen.caret;
        let line = &mut self.screen.lines[caret.row];
        let Some(mut col) = (caret.col + usize::from(caret.wrap)).checked_sub(1) else {
            return false;
        };
        if line.cells[col].kind() == Kind::Tail {
            col = col.saturating_sub(1);
        }
        let cell = line.cells[col];
        if !matches!(cell.kind(), Kind::Text | Kind::Wide) {
            return false;
        }
        let mut scalar = [0; 4];
        let previous = line
            .dict
            .cluster(cell)
            .unwrap_or_else(|| cell.scalar().encode_utf8(&mut scalar));
        let mut chars = previous.chars();
        let mut last = class_of(chars.next().unwrap());
        let mut state = start_state(last);
        let mut count = 1;
        for mark in chars {
            let class = class_of(mark);
            is_break_lut(last, class, &mut state);
            last = class;
            count += 1;
        }
        if clustering && is_break_lut(last, class_of(ch), &mut state) {
            return false;
        }
        if count >= CLUSTER_CODEPOINTS {
            return true;
        }

        let old_width = if cell.kind() == Kind::Wide { 2 } else { 1 };
        let new_width = if clustering {
            let mut scalars = [0; CLUSTER_CODEPOINTS];
            for (i, c) in previous.chars().chain(std::iter::once(ch)).enumerate() {
                scalars[i] = u32::from(c);
            }
            usize::from(cluster_width(&scalars[..=count]).1)
        } else {
            old_width
        };
        let mut text = previous.to_owned();
        text.push(ch);
        line.reclaim();
        let merged = line.dict.with_cluster(line.cells[col], text);
        let cols = line.cells.len();
        if new_width == old_width || (cols == 1 && new_width == 2) {
            line.cells[col] = merged;
            return true;
        }
        if new_width == 1 {
            line.cells[col] = merged.with_kind(Kind::Text);
            line.cells[col + 1] = Cell::default();
        } else if col + 1 < cols {
            line.cells[col] = merged.with_kind(Kind::Wide);
            if line
                .cells
                .get(col + 2)
                .is_some_and(|cell| cell.kind() == Kind::Tail)
            {
                line.cells[col + 2] = Cell::default();
            }
            line.cells[col + 1] = merged.continuation(Kind::Tail);
        } else if self.modes.contains(TerminalModes::LINE_WRAP) {
            let mut saved = Line::new(1, Position::default(), DEFAULT_STYLE.bg);
            saved.import_cell(&line.dict, merged.with_kind(Kind::Wide), 0);
            line.cells[col] = merged.continuation(Kind::Padding);
            self.wrap();
            let line = &mut self.screen.lines[self.screen.caret.row];
            line.copy_cell(&saved, 0, 0);
            if line
                .cells
                .get(2)
                .is_some_and(|cell| cell.kind() == Kind::Tail)
            {
                line.cells[2] = Cell::default();
            }
            line.cells[1] = line.cells[0].continuation(Kind::Tail);
            col = 0;
        } else {
            line.cells[col] = merged;
            return true;
        }
        self.screen.caret.col = (col + new_width).min(cols - 1);
        self.screen.caret.wrap = col + new_width == cols;
        true
    }
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|i| i % 8 == 0).collect()
}
