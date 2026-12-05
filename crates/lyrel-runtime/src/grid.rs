use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use lyrel_wire::holder::CHECKPOINT_BYTES;
use lyrel_wire::terminal::{
    Color, Cursor, GlyphColors, GlyphLayout, HistoryRange, Placement, RecoveryReason,
    ResourceContent, ResourceId, Row, Size, Style, StyleRun, TerminalModes, ViewportResources,
};
use rio_graphics::glyph::glyph_registry::StoredPayload;
use rio_graphics::{ColorType, GraphicData, atlas_image_key};
use rio_vt::ansi::CursorShape;
use rio_vt::ansi::graphics::UpdateQueues;
use rio_vt::config::colors::{AnsiColor, ColorRgb};
use rio_vt::crosswords::grid::Dimensions;
use rio_vt::crosswords::pos::{Column, Pos};
use rio_vt::crosswords::square::{CellFlags, Wide};
use rio_vt::crosswords::style::StyleFlags;
use rio_vt::crosswords::{Crosswords, Mode};
use rio_vt::event::{EventListener, RioEvent, WindowId};
use rio_vt::performer::handler::Processor;

struct DimensionsOf(Size);

impl Dimensions for DimensionsOf {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows.into()
    }
    fn columns(&self) -> usize {
        self.0.cols.into()
    }
    fn square_width(&self) -> f32 {
        8.0
    }
    fn square_height(&self) -> f32 {
        16.0
    }
}

#[derive(Clone, Default)]
struct Replies(Arc<Mutex<Vec<Vec<u8>>>>, Arc<Mutex<Vec<UpdateQueues>>>);

impl EventListener for Replies {
    fn send_event(&self, event: RioEvent, _: WindowId) {
        let reply = match event {
            RioEvent::UpdateGraphics { queues, .. } => {
                self.1.lock().unwrap().push(queues);
                return;
            }
            RioEvent::PtyWrite(_, text) => text,
            RioEvent::ColorRequest(_, color, format) => {
                let rgb = if color == 257 {
                    ColorRgb { r: 0, g: 0, b: 0 }
                } else {
                    ColorRgb {
                        r: 255,
                        g: 255,
                        b: 255,
                    }
                };
                format(rgb)
            }
            _ => return,
        };
        self.0.lock().unwrap().push(reply.into_bytes());
    }
}

pub(crate) struct Grid {
    terminal: Crosswords<Replies>,
    processor: Processor,
    replies: Replies,
    scanner: crate::resources::Resources,
    atlas: BTreeMap<u64, GraphicData>,
    previous_history: Vec<Row>,
    pub(crate) missing: Option<RecoveryReason>,
    pub(crate) size: Size,
}

impl Grid {
    pub(crate) fn new(size: Size) -> Self {
        let replies = Replies::default();
        let mut terminal = Crosswords::new(
            DimensionsOf(size),
            CursorShape::Block,
            replies.clone(),
            WindowId::from(0),
            0,
            2048,
        );
        terminal.graphics.total_limit = CHECKPOINT_BYTES;
        Self {
            terminal,
            scanner: Default::default(),
            atlas: BTreeMap::new(),
            previous_history: Vec::new(),
            missing: None,
            processor: Processor::default(),
            replies,
            size,
        }
    }

    pub(crate) fn resize(&mut self, size: Size) {
        self.terminal.resize(DimensionsOf(size));
        self.collect_graphics();
        self.size = size;
    }

    pub(crate) fn feed(&mut self, offset: u64, bytes: &[u8], reply: bool) -> Vec<(u64, Vec<u8>)> {
        let mut responses = Vec::new();
        let mut begin = 0;
        for (index, &byte) in bytes.iter().enumerate() {
            let resource = self.scanner.advance(byte, self.terminal.graphics.last_id);
            if reply || resource.is_some() {
                self.processor
                    .advance(&mut self.terminal, &bytes[begin..=index]);
                begin = index + 1;
            }
            if let Some(resource) = resource {
                self.missing = self.missing.or_else(|| resource.missing(&self.terminal));
            }
            if !reply {
                continue;
            }
            let mut replies = self.replies.0.lock().unwrap();
            if !replies.is_empty() {
                responses.push((
                    offset + index as u64 + 1,
                    replies.drain(..).flatten().collect(),
                ));
            }
        }
        if !reply {
            self.processor.advance(&mut self.terminal, &bytes[begin..]);
            self.replies.0.lock().unwrap().clear();
        }
        self.collect_graphics();
        responses
    }

    fn collect_graphics(&mut self) {
        let queues = std::mem::take(&mut *self.replies.1.lock().unwrap());
        for queued in queues
            .into_iter()
            .chain(self.terminal.graphics_take_queues())
        {
            for key in queued.remove_queue {
                self.atlas.remove(&key);
            }
            for image in queued.pending {
                let key = atlas_image_key(image.id.get());
                if self.terminal.graphics.atlas_key_refs.contains_key(&key) {
                    self.atlas.insert(key, image);
                }
            }
        }
    }

    pub(crate) fn viewport_resources(&self, viewport: Size, rows: &[Row]) -> ViewportResources {
        let graphics = &self.terminal.graphics;
        let offset = self.previous_history.len() as i64;
        let start = self.history().end as i64 - offset;
        let end = start + i64::from(viewport.rows.min(self.size.rows));
        let columns = usize::from(viewport.cols.min(self.size.cols));
        let visible = |row: i64, col: usize, height: u32| {
            row < end && row + i64::from(height) > start && col < columns
        };
        let mut placements: Vec<_> = graphics
            .kitty_placements
            .values()
            .filter(|p| visible(p.dest_row, p.dest_col, p.rows))
            .map(|p| Placement {
                graphic: ResourceId::Kitty(p.image_id),
                id: p.placement_id,
                row: p.dest_row + offset,
                column: p.dest_col,
                columns: p.columns,
                rows: p.rows,
                source: [p.source_x, p.source_y, p.source_width, p.source_height],
                pixel_offset: [p.cell_x_offset, p.cell_y_offset],
                z: p.z_index,
            })
            .collect();
        placements.extend(
            graphics
                .atlas_placements
                .iter()
                .filter(|p| visible(p.abs_row, p.col, p.rows as u32))
                .map(|p| Placement {
                    graphic: ResourceId::Atlas(p.image_key),
                    id: 0,
                    row: p.abs_row + offset,
                    column: p.col,
                    columns: p.columns as u32,
                    rows: p.rows as u32,
                    source: [p.src_x, p.src_y, p.src_width, p.src_height],
                    pixel_offset: [0; 2],
                    z: 0,
                }),
        );
        placements.sort_by_key(|p| (p.z, p.row, p.column, p.graphic, p.id));
        let glyphs = self
            .terminal
            .glyph_registry
            .as_ref()
            .map_or_else(Vec::new, |registry| {
                rows.iter()
                    .flat_map(|row| row.runs.iter())
                    .flat_map(|run| run.cells.iter())
                    .flat_map(|cell| cell.chars())
                    .map(u32::from)
                    .filter(|cp| registry.contains(*cp))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            });
        ViewportResources {
            revision: Some(self.scanner.revision),
            placements,
            glyphs,
        }
    }

    pub(crate) fn resource(&self, id: ResourceId) -> Option<ResourceContent> {
        let image = match id {
            ResourceId::Kitty(id) => &self.terminal.graphics.get_kitty_image(id)?.data,
            ResourceId::Atlas(key) => self.atlas.get(&key)?,
            ResourceId::Glyph(cp) => {
                let glyph = self.terminal.glyph_registry.as_ref()?.get(cp)?;
                let (outlines, colors) = match &*glyph.payload {
                    StoredPayload::Glyf { glyf } => (vec![glyf.clone()], None),
                    StoredPayload::ColrV0 { glyphs, colr, cpal }
                    | StoredPayload::ColrV1 { glyphs, colr, cpal } => (
                        glyphs.clone(),
                        Some(GlyphColors {
                            version: u8::from(matches!(
                                &*glyph.payload,
                                StoredPayload::ColrV1 { .. }
                            )),
                            colr: colr.clone(),
                            cpal: cpal.clone(),
                        }),
                    ),
                };
                return Some(ResourceContent::Glyph {
                    units_per_em: glyph.upm,
                    width: glyph.width,
                    layout: GlyphLayout {
                        advance: glyph.layout.aw,
                        height: glyph.layout.lh,
                        ymin: glyph.layout.ymin,
                        size: glyph.layout.size as u8,
                        align_horizontal: glyph.layout.align_h as u8,
                        align_vertical: glyph.layout.align_v as u8,
                        padding: glyph.layout.pad.map(f32::to_bits),
                    },
                    outlines,
                    colors,
                });
            }
        };
        Some(ResourceContent::Pixels {
            width: image.width,
            height: image.height,
            channels: match image.color_type {
                ColorType::Rgb => 3,
                ColorType::Rgba => 4,
            },
            bytes: image.pixels.clone(),
        })
    }

    pub(crate) fn history(&self) -> HistoryRange {
        let evicted = self.terminal.grid.lines_evicted() as u64;
        let previous = self.previous_history.len() as u64;
        HistoryRange {
            first: if evicted == 0 { 0 } else { previous + evicted },
            end: previous + evicted + self.terminal.grid.history_size() as u64,
        }
    }

    pub(crate) fn rows(&self, viewport: Size) -> Vec<Row> {
        let end = self.history().end;
        let cols = viewport.cols.min(self.size.cols);
        let rows = viewport.rows.min(self.size.rows);
        (0..rows)
            .map(|row| self.row(i32::from(row), row, end + u64::from(row), cols))
            .collect()
    }

    pub(crate) fn page(&self, before: u64, limit: u16) -> Vec<Row> {
        let history = self.history();
        let end = before.clamp(history.first, history.end);
        let first = history
            .first
            .max(end.saturating_sub(u64::from(limit.min(64))));
        self.history_rows(first..end).collect()
    }

    fn history_rows(&self, range: std::ops::Range<u64>) -> impl Iterator<Item = Row> + '_ {
        let end = self.history().end;
        range.enumerate().map(move |(index, anchor)| {
            if let Some(row) = self.previous_history.get(anchor as usize) {
                let mut row = row.clone();
                row.index = index as u16;
                row.anchor = anchor;
                row
            } else {
                self.row(
                    -((end - anchor) as i32),
                    index as u16,
                    anchor,
                    self.size.cols,
                )
            }
        })
    }

    pub(crate) fn hibernation_rows(&self) -> Vec<Row> {
        let history = self.history();
        let first = history.first.max(history.end.saturating_sub(2048));
        self.history_rows(first..history.end)
            .chain(self.rows(self.size))
            .collect()
    }

    pub(crate) fn restore_history(&mut self, rows: Vec<Row>) {
        self.previous_history = rows;
    }

    fn row(&self, row: i32, index: u16, anchor: u64, cols: u16) -> Row {
        let grid = &self.terminal.grid;
        let mut result = Row {
            index,
            anchor,
            wrapped: false,
            runs: Vec::new(),
        };
        for column in 0..cols {
            let cell = grid[Pos::new(rio_vt::crosswords::pos::Line(row), Column(column.into()))];
            let raw = grid.style_of(&cell);
            let style = Style {
                fg: color(raw.fg),
                bg: color(raw.bg),
                flags: flags(raw.flags),
            };
            if !result.runs.last().is_some_and(|run| run.style == style) {
                result.runs.push(StyleRun {
                    column,
                    style,
                    cells: Vec::new(),
                });
            }
            let mut text = String::new();
            if !matches!(cell.wide(), Wide::Spacer | Wide::LeadingSpacer) {
                text.push(cell.c());
                if let Some(extra) = cell
                    .extras_id_checked()
                    .and_then(|id| grid.extras_table.get(id))
                {
                    text.extend(extra.zerowidth.iter());
                }
            }
            result.runs.last_mut().unwrap().cells.push(text);
            result.wrapped |= cell.contains_cell_flag(CellFlags::WRAPLINE);
        }
        result
    }

    pub(crate) fn cursor(&self, viewport: Size) -> Cursor {
        let cursor = self.terminal.cursor();
        let row = cursor.pos.row.0 as u16;
        let col = cursor.pos.col.0 as u16;
        Cursor {
            row,
            col,
            visible: cursor.content != CursorShape::Hidden
                && row < viewport.rows
                && col < viewport.cols,
            shape: cursor.content as u8,
        }
    }

    pub(crate) fn modes(&self) -> TerminalModes {
        let rio = self.terminal.mode();
        let mut wire = TerminalModes::default();
        for (engine, protocol) in [
            (Mode::SHOW_CURSOR, TerminalModes::SHOW_CURSOR),
            (Mode::APP_CURSOR, TerminalModes::APP_CURSOR),
            (Mode::APP_KEYPAD, TerminalModes::APP_KEYPAD),
            (Mode::MOUSE_REPORT_CLICK, TerminalModes::MOUSE_REPORT_CLICK),
            (Mode::BRACKETED_PASTE, TerminalModes::BRACKETED_PASTE),
            (Mode::SGR_MOUSE, TerminalModes::SGR_MOUSE),
            (Mode::MOUSE_MOTION, TerminalModes::MOUSE_MOTION),
            (Mode::LINE_WRAP, TerminalModes::LINE_WRAP),
            (Mode::LINE_FEED_NEW_LINE, TerminalModes::LINE_FEED_NEW_LINE),
            (Mode::ORIGIN, TerminalModes::ORIGIN),
            (Mode::INSERT, TerminalModes::INSERT),
            (Mode::FOCUS_IN_OUT, TerminalModes::FOCUS_IN_OUT),
            (Mode::ALT_SCREEN, TerminalModes::ALT_SCREEN),
            (Mode::MOUSE_DRAG, TerminalModes::MOUSE_DRAG),
            (Mode::UTF8_MOUSE, TerminalModes::UTF8_MOUSE),
            (Mode::ALTERNATE_SCROLL, TerminalModes::ALTERNATE_SCROLL),
            (Mode::VI, TerminalModes::VI),
            (Mode::URGENCY_HINTS, TerminalModes::URGENCY_HINTS),
            (
                Mode::DISAMBIGUATE_ESC_CODES,
                TerminalModes::DISAMBIGUATE_ESC_CODES,
            ),
            (Mode::REPORT_EVENT_TYPES, TerminalModes::REPORT_EVENT_TYPES),
            (
                Mode::REPORT_ALTERNATE_KEYS,
                TerminalModes::REPORT_ALTERNATE_KEYS,
            ),
            (
                Mode::REPORT_ALL_KEYS_AS_ESC,
                TerminalModes::REPORT_ALL_KEYS_AS_ESC,
            ),
            (
                Mode::REPORT_ASSOCIATED_TEXT,
                TerminalModes::REPORT_ASSOCIATED_TEXT,
            ),
            (Mode::MOUSE_REPORT_X10, TerminalModes::MOUSE_REPORT_X10),
            (Mode::GRAPHEME_CLUSTER, TerminalModes::GRAPHEME_CLUSTER),
            (Mode::SYNC_UPDATE, TerminalModes::SYNC_UPDATE),
            (Mode::SIXEL_DISPLAY, TerminalModes::SIXEL_DISPLAY),
            (Mode::SIXEL_PRIV_PALETTE, TerminalModes::SIXEL_PRIV_PALETTE),
            (
                Mode::SIXEL_CURSOR_TO_THE_RIGHT,
                TerminalModes::SIXEL_CURSOR_TO_THE_RIGHT,
            ),
        ] {
            if rio.contains(engine) {
                wire.insert(protocol);
            }
        }
        wire
    }
}

fn color(color: AnsiColor) -> Color {
    match color {
        AnsiColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AnsiColor::Indexed(index) => Color::Indexed(index),
        AnsiColor::Named(named) => Color::Named(u8::try_from(named as usize).unwrap_or(u8::MAX)),
    }
}

fn flags(flags: StyleFlags) -> u32 {
    [
        (StyleFlags::BOLD, 1),
        (StyleFlags::DIM, 2),
        (StyleFlags::ITALIC, 4),
        (StyleFlags::UNDERLINE, 8),
        (StyleFlags::INVERSE, 32),
        (StyleFlags::HIDDEN, 64),
        (StyleFlags::STRIKEOUT, 128),
        (StyleFlags::DOUBLE_UNDERLINE, 256),
        (StyleFlags::UNDERCURL, 512),
        (StyleFlags::DOTTED_UNDERLINE, 1024),
        (StyleFlags::DASHED_UNDERLINE, 2048),
    ]
    .into_iter()
    .filter(|(flag, _)| flags.contains(*flag))
    .map(|(_, bit)| bit)
    .sum()
}
