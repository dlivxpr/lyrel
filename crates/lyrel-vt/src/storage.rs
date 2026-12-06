use std::collections::VecDeque;
use std::mem::size_of;
use std::time::{Duration, Instant};

use bincode::Options;
use lyrel_wire::terminal::{Color, Hyperlink, Row, Style, StyleRun};
use lyrel_wire::{holder, push};
use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_STYLE: Style = Style {
    fg: Color::Named(255),
    bg: Color::Named(255),
    flags: 0,
};
const PAYLOAD_BITS: u32 = 22;
const KEY_BITS: u32 = 19;
const PAYLOAD_MASK: u64 = (1 << PAYLOAD_BITS) - 1;

fn blank_style(bg: Color) -> Style {
    let bg = match bg {
        Color::Named(index @ 0..=15) => Color::Indexed(index),
        other => other,
    };
    Style {
        bg,
        ..DEFAULT_STYLE
    }
}
const KEY_MASK: u64 = (1 << KEY_BITS) - 1;
const CLUSTER: u32 = 0x11_0000;
const LINK_SHIFT: u32 = PAYLOAD_BITS + KEY_BITS;
const KIND_SHIFT: u32 = LINK_SHIFT + KEY_BITS;
const PAGE_CELLS: usize = 64 * 1024 / size_of::<Cell>();

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(transparent)]
pub(crate) struct Cell(u64);

const _: [(); 8] = [(); size_of::<Cell>()];

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Blank,
    Text,
    Wide,
    Tail,
    Padding,
}

impl Cell {
    pub(crate) fn kind(self) -> Kind {
        match self.0 >> KIND_SHIFT {
            0 => Kind::Blank,
            1 => Kind::Text,
            2 => Kind::Wide,
            3 => Kind::Tail,
            _ => Kind::Padding,
        }
    }

    pub(crate) fn with_kind(self, kind: Kind) -> Self {
        Self((self.0 & ((1 << KIND_SHIFT) - 1)) | ((kind as u64) << KIND_SHIFT))
    }

    pub(crate) fn continuation(self, kind: Kind) -> Self {
        Self(self.with_kind(kind).0 & !PAYLOAD_MASK)
    }

    pub(crate) fn scalar(self) -> char {
        char::from_u32(self.payload()).unwrap()
    }

    fn payload(self) -> u32 {
        (self.0 & PAYLOAD_MASK) as u32
    }

    fn style(self) -> usize {
        (self.0 >> PAYLOAD_BITS & KEY_MASK) as usize
    }

    fn link(self) -> usize {
        (self.0 >> LINK_SHIFT & KEY_MASK) as usize
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Dictionary {
    styles: Vec<Style>,
    links: Vec<Hyperlink>,
    clusters: Vec<String>,
}

fn intern<T: Clone + Eq>(table: &mut Vec<T>, entry: &T) -> u64 {
    if let Some(index) = table.iter().rposition(|stored| stored == entry) {
        return index as u64;
    }
    let index = table.len() as u64;
    table.push(entry.clone());
    index
}

impl Dictionary {
    fn valid_cell(&self, cell: Cell) -> bool {
        cell.0 >> KIND_SHIFT <= Kind::Padding as u64
            && cell.style() <= self.styles.len()
            && cell.link() <= self.links.len()
            && if cell.payload() >= CLUSTER {
                cell.payload() - CLUSTER < self.clusters.len() as u32
            } else {
                char::from_u32(cell.payload()).is_some()
            }
    }

    pub(crate) fn cell(
        &mut self,
        kind: Kind,
        c: char,
        style: Style,
        link: Option<&Hyperlink>,
    ) -> Cell {
        let style = if style == DEFAULT_STYLE {
            0
        } else {
            1 + intern(&mut self.styles, &style)
        };
        let link = link.map_or(0, |link| 1 + intern(&mut self.links, link));
        debug_assert!(style <= KEY_MASK && link <= KEY_MASK);
        Cell(
            (kind as u64) << KIND_SHIFT | link << LINK_SHIFT | style << PAYLOAD_BITS | u64::from(c),
        )
    }

    pub(crate) fn with_cluster(&mut self, cell: Cell, text: String) -> Cell {
        let index = if let Some(index) = self.clusters.iter().rposition(|stored| *stored == text) {
            index
        } else {
            let index = self.clusters.len();
            self.clusters.push(text);
            index
        };
        let payload = u64::from(CLUSTER) + index as u64;
        debug_assert!(payload <= PAYLOAD_MASK);
        Cell(cell.0 & !PAYLOAD_MASK | payload)
    }

    fn style(&self, cell: Cell) -> Style {
        cell.style()
            .checked_sub(1)
            .map_or(DEFAULT_STYLE, |key| self.styles[key])
    }

    fn link(&self, cell: Cell) -> Option<&Hyperlink> {
        cell.link().checked_sub(1).map(|key| &self.links[key])
    }

    pub(crate) fn cluster(&self, cell: Cell) -> Option<&str> {
        cell.payload()
            .checked_sub(CLUSTER)
            .map(|key| self.clusters[key as usize].as_str())
    }

    pub(crate) fn text(&self, cell: Cell) -> String {
        let mut out = String::new();
        self.append_to(&mut out, cell);
        out
    }

    pub(crate) fn append_to(&self, out: &mut String, cell: Cell) {
        match cell.kind() {
            Kind::Blank => out.push(' '),
            Kind::Tail | Kind::Padding => {}
            _ => {
                if let Some(cluster) = self.cluster(cell) {
                    out.push_str(cluster);
                } else {
                    out.push(cell.scalar());
                }
            }
        }
    }

    fn import(&mut self, from: &Self, cell: Cell) -> Cell {
        let mut imported = self.cell(
            cell.kind(),
            char::from_u32(cell.payload()).unwrap_or('\0'),
            from.style(cell),
            from.link(cell),
        );
        if let Some(cluster) = from.cluster(cell) {
            imported = self.with_cluster(imported, cluster.to_owned());
        }
        imported
    }

    fn bytes(&self) -> usize {
        self.styles.capacity() * size_of::<Style>()
            + self.links.capacity() * size_of::<Hyperlink>()
            + self
                .links
                .iter()
                .map(|link| link.id.capacity() + link.uri.capacity())
                .sum::<usize>()
            + self.clusters.capacity() * size_of::<String>()
            + self.clusters.iter().map(String::capacity).sum::<usize>()
    }

    fn warrants_reclaim(&self, cells: usize) -> bool {
        self.styles
            .len()
            .max(self.links.len())
            .max(self.clusters.len())
            > cells.max(128) * 2
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Position {
    pub anchor: u64,
    pub grapheme: u64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Line {
    pub(crate) cells: Vec<Cell>,
    pub(crate) dict: Dictionary,
    pub(crate) position: Position,
    pub(crate) wrapped: bool,
}

impl Line {
    pub(crate) fn valid_checkpoint(&self, cols: usize, next_anchor: u64) -> bool {
        self.cells.len() == cols
            && self.position.anchor < next_anchor
            && self.position.grapheme <= u64::MAX - cols as u64
            && self.cells.iter().all(|cell| self.dict.valid_cell(*cell))
    }

    pub(crate) fn new(cols: usize, position: Position, bg: Color) -> Self {
        let mut dict = Dictionary::default();
        let blank = dict.cell(Kind::Blank, '\0', blank_style(bg), None);
        Self {
            cells: vec![blank; cols],
            dict,
            position,
            wrapped: false,
        }
    }

    pub(crate) fn blank(&mut self, bg: Color) -> Cell {
        self.dict.cell(Kind::Blank, '\0', blank_style(bg), None)
    }

    pub(crate) fn reclaim(&mut self) {
        if self.dict.warrants_reclaim(self.cells.len()) {
            let mut dict = Dictionary::default();
            for cell in &mut self.cells {
                *cell = dict.import(&self.dict, *cell);
            }
            self.dict = dict;
        }
    }

    pub(crate) fn copy_cell(&mut self, old: &Self, index: usize, target: usize) {
        self.cells[target] = self.dict.import(&old.dict, old.cells[index]);
    }

    pub(crate) fn import_cell(&mut self, dict: &Dictionary, cell: Cell, target: usize) {
        self.cells[target] = self.dict.import(dict, cell);
    }

    pub(crate) fn content_len(&self) -> usize {
        if self.wrapped {
            return self.cells.len();
        }
        self.cells
            .iter()
            .rposition(|cell| *cell != Cell::default())
            .map_or(0, |last| last + 1)
    }

    pub(crate) fn graphemes(&self, end: usize) -> u64 {
        self.cells[..end]
            .iter()
            .filter(|cell| !matches!(cell.kind(), Kind::Tail | Kind::Padding))
            .count() as u64
    }

    pub(crate) fn row(&self, index: u16, anchor: u64, cols: u16) -> Row {
        project(
            self.cells.iter().copied().take(cols.into()),
            &self.dict,
            index,
            anchor,
            self.wrapped,
        )
    }
}

fn project(
    cells: impl Iterator<Item = Cell>,
    dict: &Dictionary,
    index: u16,
    anchor: u64,
    wrapped: bool,
) -> Row {
    let mut runs: Vec<StyleRun> = Vec::new();
    for (column, cell) in cells.enumerate() {
        let style = dict.style(cell);
        let hyperlink = dict.link(cell);
        if !runs
            .last()
            .is_some_and(|run| run.style == style && run.hyperlink.as_ref() == hyperlink)
        {
            runs.push(StyleRun {
                column: column as u16,
                style,
                hyperlink: hyperlink.cloned(),
                cells: Vec::new(),
            });
        }
        runs.last_mut().unwrap().cells.push(dict.text(cell));
    }
    Row {
        index,
        anchor,
        wrapped,
        runs,
    }
}

#[derive(Serialize, Deserialize)]
struct StoredRow {
    position: Position,
    wrapped: bool,
    cells: Payload,
}

impl StoredRow {
    fn extent(&self) -> u64 {
        let mut end = self.position.grapheme;
        let mut content = end;
        self.cells.visit(|cell| {
            if !matches!(cell.kind(), Kind::Padding | Kind::Tail) {
                end += 1;
                if self.wrapped || cell != Cell::default() {
                    content = end;
                }
            }
        });
        content
    }

    fn logical(&self, dict: &Dictionary, before: Option<Position>) -> Option<push::HistoryRow> {
        let start = self.position;
        if before.is_some_and(|before| start >= before) {
            return None;
        }
        let max = before
            .filter(|at| at.anchor == start.anchor)
            .map_or(u64::MAX, |at| at.grapheme);
        let mut cells = Vec::new();
        let mut grapheme = start.grapheme;
        self.cells.visit(|cell| match cell.kind() {
            Kind::Padding => {}
            Kind::Tail if grapheme <= max => cells.push(cell),
            Kind::Tail => {}
            _ => {
                if grapheme < max {
                    cells.push(cell);
                }
                grapheme += 1;
            }
        });
        if !self.wrapped && max >= grapheme {
            while cells.last() == Some(&Cell::default()) {
                cells.pop();
                grapheme -= 1;
            }
        }
        let wrapped = self.wrapped || max < grapheme;
        Some(push::HistoryRow {
            start: start.into(),
            end_grapheme: grapheme.min(max),
            wrapped,
            runs: project(cells.into_iter(), dict, 0, start.anchor, wrapped).runs,
        })
    }
}

impl From<Position> for push::HistoryPoint {
    fn from(position: Position) -> Self {
        Self {
            anchor: position.anchor,
            grapheme: position.grapheme,
        }
    }
}

impl From<push::HistoryPoint> for Position {
    fn from(point: push::HistoryPoint) -> Self {
        Self {
            anchor: point.anchor,
            grapheme: point.grapheme,
        }
    }
}

impl From<Position> for holder::HistoryPoint {
    fn from(position: Position) -> Self {
        Self {
            anchor: position.anchor,
            grapheme: position.grapheme,
        }
    }
}

impl From<holder::HistoryPoint> for Position {
    fn from(point: holder::HistoryPoint) -> Self {
        Self {
            anchor: point.anchor,
            grapheme: point.grapheme,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Payload {
    Dense(Vec<Cell>),
    Packed(Box<[u8]>),
}

impl Payload {
    fn compress(&mut self) {
        let Self::Dense(cells) = self else { return };
        let mut out = Vec::new();
        let mut from = 0;
        while from < cells.len() {
            let cell = cells[from];
            let mut count = 1;
            if cell == Cell::default() {
                while count < 128 && cells.get(from + count) == Some(&cell) {
                    count += 1;
                }
            }
            if cell == Cell::default() {
                out.push((count - 1) as u8 | 0x80);
            } else {
                // Reserve the first byte's high bit for blank runs. The
                // remaining bytes use unsigned LEB128 continuation bits.
                let value = ((cell.0 & ((1 << KIND_SHIFT) - 1)) << 3) | (cell.0 >> KIND_SHIFT);
                let mut rest = value >> 6;
                out.push((value as u8 & 0x3f) | if rest != 0 { 0x40 } else { 0 });
                while rest != 0 {
                    let next = rest >> 7;
                    out.push((rest as u8 & 0x7f) | if next != 0 { 0x80 } else { 0 });
                    rest = next;
                }
            }
            from += count;
            if out.len() >= cells.capacity() * size_of::<Cell>() {
                return;
            }
        }
        *self = Self::Packed(out.into_boxed_slice());
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Dense(cells) => cells.capacity() * size_of::<Cell>(),
            Self::Packed(bytes) => bytes.len(),
        }
    }

    fn visit(&self, visit: impl FnMut(Cell)) {
        assert!(self.decode(visit));
    }

    fn decode(&self, mut visit: impl FnMut(Cell)) -> bool {
        match self {
            Self::Dense(cells) => cells.iter().copied().for_each(visit),
            Self::Packed(bytes) => {
                let mut bytes = bytes.iter().copied();
                while let Some(first) = bytes.next() {
                    if first & 0x80 != 0 {
                        for _ in 0..=first & 0x7f {
                            visit(Cell::default());
                        }
                    } else {
                        let mut value = u64::from(first & 0x3f);
                        if first & 0x40 != 0 {
                            let mut shift = 6;
                            loop {
                                let Some(byte) = bytes.next() else {
                                    return false;
                                };
                                let part = u64::from(byte & 0x7f);
                                if shift >= 64 || part > u64::MAX >> shift {
                                    return false;
                                }
                                value |= part << shift;
                                if byte & 0x80 == 0 {
                                    break;
                                }
                                shift += 7;
                            }
                        }
                        visit(Cell((value >> 3) | ((value & 7) << KIND_SHIFT)));
                    }
                }
            }
        }
        true
    }
}

#[derive(Default, Serialize, Deserialize)]
struct HistoryPage {
    rows: Vec<StoredRow>,
    dict: Dictionary,
    cells: usize,
    #[serde(skip)]
    touched: Option<Instant>,
}

impl HistoryPage {
    fn valid(&self, next_anchor: Option<u64>) -> bool {
        let mut count = 0;
        self.rows.len() <= PAGE_CELLS
            && self.rows.iter().all(|row| {
                let mut cells = 0;
                let mut valid = true;
                let decoded = row.cells.decode(|cell| {
                    cells += 1;
                    valid &= self.dict.valid_cell(cell);
                });
                count += cells;
                decoded
                    && valid
                    && (1..=400).contains(&cells)
                    && row.position.grapheme <= u64::MAX - cells as u64
                    && next_anchor.is_none_or(|anchor| row.position.anchor < anchor)
            })
            && count == self.cells
            && count <= PAGE_CELLS
    }

    fn bytes(&self) -> usize {
        self.rows.capacity() * size_of::<StoredRow>()
            + self.dict.bytes()
            + self.rows.iter().map(|row| row.cells.bytes()).sum::<usize>()
    }

    fn push(&mut self, line: Line) {
        self.cells += line.cells.len();
        let cells = line
            .cells
            .into_iter()
            .map(|cell| self.dict.import(&line.dict, cell))
            .collect();
        self.rows.push(StoredRow {
            position: line.position,
            wrapped: line.wrapped,
            cells: Payload::Dense(cells),
        });
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryMemory {
    pub plain_bytes: usize,
    pub resident_bytes: usize,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct History {
    pages: VecDeque<(HistoryPage, HistoryMemory)>,
    open: HistoryPage,
    pub(crate) first: u64,
    pub(crate) len: usize,
    row_limit: usize,
    #[serde(skip)]
    truncated: Option<(Position, Position)>,
    #[serde(skip)]
    pin: Option<HistoryPin>,
}

struct HistoryPin {
    end: Position,
    allowance: usize,
    promised: Vec<(Position, u64)>,
    used: usize,
    pages: VecDeque<HistoryPage>,
    saturated: bool,
    preparing: bool,
}

pub(crate) struct HistoryPrefix(VecDeque<(HistoryPage, HistoryMemory)>, usize);

impl History {
    pub(crate) fn valid_checkpoint(&self, next_anchor: u64) -> bool {
        self.row_limit <= 2048
            && self.len <= self.row_limit
            && self.first.checked_add(self.len as u64).is_some()
            && self.rows().count() == self.len
            && self
                .pages
                .iter()
                .map(|(page, _)| page)
                .chain(std::iter::once(&self.open))
                .all(|page| page.valid(Some(next_anchor)))
    }

    pub(crate) fn new(row_limit: usize) -> Self {
        Self {
            pages: VecDeque::new(),
            open: HistoryPage::default(),
            first: 0,
            len: 0,
            row_limit,
            truncated: None,
            pin: None,
        }
    }

    pub(crate) fn limit(&self) -> usize {
        self.row_limit
    }

    pub(crate) fn pin(&mut self, allowance: usize) {
        let last = self.open.bounds().or_else(|| self.pages.back()?.0.bounds());
        if let Some((_, end)) = last {
            let promised = self
                .rows()
                .map(|(row, _)| (row.position, row.extent()))
                .collect();
            self.pin = Some(HistoryPin {
                end,
                allowance,
                promised,
                used: 0,
                pages: VecDeque::new(),
                saturated: false,
                preparing: true,
            });
        }
    }

    pub(crate) fn pin_usage(&self) -> Option<usize> {
        match &self.pin {
            Some(pin) if pin.saturated => None,
            Some(pin) => Some(pin.used),
            None => Some(0),
        }
    }
    pub(crate) fn pin_valid(&self) -> bool {
        let Some(pin) = &self.pin else { return true };
        if pin.saturated {
            return false;
        }
        let mut actual = pin
            .pages
            .iter()
            .flat_map(|page| &page.rows)
            .chain(self.rows().map(|(row, _)| row))
            .map(|row| (row.position, row.extent()))
            .peekable();
        for &(start, end) in &pin.promised {
            while actual.peek().is_some_and(|(point, end)| {
                point.anchor < start.anchor
                    || point.anchor == start.anchor
                        && *end <= start.grapheme
                        && point.grapheme < start.grapheme
            }) {
                actual.next();
            }
            let mut covered = start.grapheme;
            loop {
                let Some(&(point, end_of_row)) = actual.peek() else {
                    return false;
                };
                if point.anchor != start.anchor || point.grapheme > covered {
                    return false;
                }
                covered = covered.max(end_of_row);
                if covered >= end {
                    break;
                }
                actual.next();
            }
        }
        true
    }

    pub(crate) fn finish_pin(&mut self) {
        if let Some(pin) = &mut self.pin {
            pin.preparing = false;
            pin.promised = Vec::new();
        }
    }

    fn remove_page(&mut self, page: HistoryPage) {
        let Some((first, end)) = page.bounds() else {
            return;
        };
        if let Some(pin) = &mut self.pin {
            if pin.preparing && first < pin.end && !pin.saturated {
                let used = pin
                    .used
                    .saturating_add(size_of::<HistoryPage>() + page.bytes());
                if used <= pin.allowance {
                    pin.pages.push_back(page);
                    pin.used = used;
                    return;
                }
                pin.saturated = true;
            } else if !pin.preparing {
                let pin = self.pin.take().unwrap();
                if let Some((first, _)) = pin.pages.front().and_then(HistoryPage::bounds) {
                    self.truncated = Some((self.truncated.map_or(first, |range| range.0), end));
                }
            }
        }
        self.truncated = Some((self.truncated.map_or(first, |range| range.0), end));
    }

    pub(crate) fn clear(&mut self) {
        self.first += self.len as u64;
        self.len = 0;
        if self.pin.is_none() {
            self.pages.clear();
            self.open = HistoryPage::default();
            return;
        }
        while let Some((page, _)) = self.pages.pop_front() {
            self.remove_page(page);
        }
        let page = std::mem::take(&mut self.open);
        self.remove_page(page);
    }

    pub(crate) fn take_lines(&mut self) -> Vec<Line> {
        let mut lines = Vec::with_capacity(self.len);
        let open = std::mem::take(&mut self.open);
        for page in self
            .pages
            .drain(..)
            .map(|(page, _)| page)
            .chain(std::iter::once(open))
        {
            for row in page.rows {
                let mut dict = Dictionary::default();
                let mut cells = Vec::new();
                row.cells
                    .visit(|cell| cells.push(dict.import(&page.dict, cell)));
                lines.push(Line {
                    cells,
                    dict,
                    position: row.position,
                    wrapped: row.wrapped,
                });
            }
        }
        self.len = 0;
        lines
    }

    pub(crate) fn push(&mut self, line: Line) {
        if !self.open.rows.is_empty() && self.open.cells + line.cells.len() > PAGE_CELLS {
            self.seal();
        }
        self.open.push(line);
        self.open.touched = Some(Instant::now());
        self.len += 1;
        while self.len > self.row_limit {
            self.evict_oldest_page();
        }
    }

    fn evict_oldest_page(&mut self) {
        let page = self
            .pages
            .pop_front()
            .map_or_else(|| std::mem::take(&mut self.open), |(page, _)| page);
        self.first += page.rows.len() as u64;
        self.len -= page.rows.len();
        self.remove_page(page);
    }

    pub(crate) fn seal(&mut self) {
        if self.open.rows.is_empty() {
            return;
        }
        let mut page = std::mem::take(&mut self.open);
        let plain_bytes = page.bytes();
        for row in &mut page.rows {
            row.cells.compress();
        }
        let resident_bytes = page.bytes();
        self.pages.push_back((
            page,
            HistoryMemory {
                plain_bytes,
                resident_bytes,
            },
        ));
    }

    pub(crate) fn memory(&self) -> HistoryMemory {
        let plain = self.open.bytes();
        self.pages.iter().fold(
            HistoryMemory {
                plain_bytes: plain,
                resident_bytes: plain,
            },
            |mut sum, (_, used)| {
                sum.plain_bytes += used.plain_bytes;
                sum.resident_bytes += used.resident_bytes;
                sum
            },
        )
    }

    pub(crate) fn truncated(&self) -> Option<(Position, Position)> {
        self.truncated
    }

    pub(crate) fn logical_rows(
        &self,
        before: Option<Position>,
    ) -> impl Iterator<Item = push::HistoryRow> + '_ {
        self.open
            .rows
            .iter()
            .rev()
            .map(|row| (row, &self.open.dict))
            .chain(
                self.pages
                    .iter()
                    .rev()
                    .flat_map(|(page, _)| page.rows.iter().rev().map(|row| (row, &page.dict))),
            )
            .chain(self.pin.iter().flat_map(|pin| {
                pin.pages
                    .iter()
                    .rev()
                    .flat_map(|page| page.rows.iter().rev().map(|row| (row, &page.dict)))
            }))
            .filter_map(move |(row, dict)| row.logical(dict, before))
    }

    pub(crate) fn first_point(&self) -> Option<Position> {
        self.pin
            .as_ref()
            .and_then(|pin| pin.pages.front()?.bounds().map(|(first, _)| first))
            .or_else(|| self.rows().next().map(|(row, _)| row.position))
    }

    pub(crate) fn take_prefix(&mut self, count: usize) -> HistoryPrefix {
        let kept = self.pages.split_off(count);
        let prefix = std::mem::replace(&mut self.pages, kept);
        let rows: usize = prefix.iter().map(|(page, _)| page.rows.len()).sum();
        self.len -= rows;
        self.first += rows as u64;
        HistoryPrefix(prefix, rows)
    }

    pub(crate) fn restore_prefix(&mut self, HistoryPrefix(prefix, rows): HistoryPrefix) {
        self.first -= rows as u64;
        self.len += rows;
        let kept = std::mem::replace(&mut self.pages, prefix);
        self.pages.extend(kept);
    }

    pub(crate) fn ready_pages(&mut self, idle: Duration) -> usize {
        let now = Instant::now();
        if !self.open.rows.is_empty()
            && now.duration_since(*self.open.touched.get_or_insert(now)) >= idle
        {
            self.seal();
        }
        let mut ready = 0;
        for (page, _) in &mut self.pages {
            if now.duration_since(*page.touched.get_or_insert(now)) < idle {
                break;
            }
            ready += 1;
        }
        ready
    }

    pub(crate) fn clear_truncation(&mut self) {
        self.truncated = None;
    }

    fn rows(&self) -> impl Iterator<Item = (&StoredRow, &Dictionary)> {
        self.pages
            .iter()
            .map(|(page, _)| page)
            .chain(std::iter::once(&self.open))
            .flat_map(|page| page.rows.iter().map(|row| (row, &page.dict)))
    }

    pub(crate) fn position_at(&self, row: u64) -> Option<Position> {
        let index = usize::try_from(row.checked_sub(self.first)?).ok()?;
        self.rows().nth(index).map(|(row, _)| row.position)
    }

    pub(crate) fn text(&self, position: Position) -> Option<String> {
        let mut found = false;
        let mut text = String::new();
        for (row, dict) in self
            .rows()
            .filter(|(row, _)| row.position.anchor == position.anchor)
        {
            if !found && row.position.grapheme > position.grapheme {
                return None;
            }
            let mut offset = row.position.grapheme;
            let mut trailing = 0;
            row.cells.visit(|cell| {
                if matches!(cell.kind(), Kind::Tail | Kind::Padding) {
                    return;
                }
                if offset >= position.grapheme {
                    found = true;
                    if cell == Cell::default() && !row.wrapped {
                        trailing += 1;
                    } else {
                        text.extend(std::iter::repeat_n(' ', trailing));
                        dict.append_to(&mut text, cell);
                        trailing = 0;
                    }
                }
                offset += 1;
            });
        }
        found.then_some(text)
    }

    pub(crate) fn page(&self, before: u64, limit: u16) -> Vec<Row> {
        let end = (before.saturating_sub(self.first) as usize).min(self.len);
        let first = end.saturating_sub(usize::from(limit.min(64)));
        self.rows()
            .skip(first)
            .take(end - first)
            .enumerate()
            .map(|(index, (row, dict))| {
                let mut cells = Vec::new();
                row.cells.visit(|cell| cells.push(cell));
                project(
                    cells.into_iter(),
                    dict,
                    index as u16,
                    self.first + (first + index) as u64,
                    row.wrapped,
                )
            })
            .collect()
    }
}

/// A compressed history page decoded from authenticated cold storage.
pub struct ColdRows(HistoryPage);

impl ColdRows {
    pub fn decode(page: &holder::ColdPage, plaintext: &[u8]) -> Option<Self> {
        let rows: HistoryPage = crate::checkpoint::codec(1024 * 1024)
            .deserialize(plaintext)
            .ok()?;
        (rows.valid(None)
            && rows.bounds()? == (page.first.into(), page.end.into())
            && rows.rows.len() == usize::from(page.rows))
        .then_some(Self(rows))
    }

    pub fn rows(&self) -> impl Iterator<Item = (Position, Row)> + '_ {
        self.0.rows.iter().enumerate().map(|(index, row)| {
            let mut cells = Vec::new();
            row.cells.visit(|cell| cells.push(cell));
            let at = row.position;
            (
                at,
                project(
                    cells.into_iter(),
                    &self.0.dict,
                    index as u16,
                    at.anchor,
                    row.wrapped,
                ),
            )
        })
    }

    pub fn logical_rows(
        &self,
        before: Option<Position>,
    ) -> impl Iterator<Item = push::HistoryRow> + '_ {
        self.0
            .rows
            .iter()
            .rev()
            .filter_map(move |row| row.logical(&self.0.dict, before))
    }
}

impl HistoryPage {
    fn bounds(&self) -> Option<(Position, Position)> {
        let first = self.rows.first()?.position;
        let last = self.rows.last()?;
        let end = if last.wrapped {
            let mut width = 0;
            last.cells.visit(|cell| {
                width += u64::from(!matches!(cell.kind(), Kind::Tail | Kind::Padding));
            });
            Position {
                anchor: last.position.anchor,
                grapheme: last.position.grapheme.checked_add(width)?,
            }
        } else {
            Position {
                anchor: last.position.anchor.checked_add(1)?,
                grapheme: 0,
            }
        };
        Some((first, end))
    }
}

/// A page ready to encrypt and commit to the cold history index.
pub struct EncodedPage {
    pub first: holder::HistoryPoint,
    pub end: holder::HistoryPoint,
    pub rows: u16,
    pub data: Vec<u8>,
}

impl History {
    pub(crate) fn encode_cold_page(&self, index: usize) -> Option<EncodedPage> {
        let page = &self.pages.get(index)?.0;
        let (first, end) = page.bounds()?;
        let data = crate::checkpoint::codec(1024 * 1024 - 16)
            .serialize(page)
            .ok()?;
        Some(EncodedPage {
            first: first.into(),
            end: end.into(),
            rows: page.rows.len() as u16,
            data,
        })
    }
}
