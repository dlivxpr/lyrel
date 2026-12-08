//! Lyrel's authoritative terminal grid. Rio supplies the VT byte parser and
//! graphics codec primitives. Only this grid owns terminal cells and history.
mod checkpoint;
mod graphics;
mod handler;
mod screen;
mod storage;

use lyrel_wire::push::HistoryRow;
use lyrel_wire::terminal::{
    Cursor, HistoryRange, ResourceContent, ResourceId, Row, Size, TerminalModes, ViewportResources,
};
use rio_vt::performer::handler::Processor;

pub use checkpoint::SafeCut;
use screen::Terminal;
pub use storage::{ColdRows, EncodedPage, HistoryMemory, Position};

pub struct Grid {
    terminal: Terminal,
    parser: Processor,
}

impl Grid {
    pub fn new(size: Size, history_rows: usize) -> Self {
        assert!(size.cols != 0 && size.rows != 0);
        Self {
            terminal: Terminal::new(size, history_rows),
            parser: Processor::default(),
        }
    }

    pub fn advance(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.parser.advance(&mut self.terminal, bytes);
        std::mem::take(&mut self.terminal.replies)
    }

    pub fn resize(&mut self, size: Size) {
        if size.cols != 0 && size.rows != 0 && size != self.terminal.size {
            self.terminal.resize(size);
        }
    }

    pub fn history(&self) -> HistoryRange {
        self.terminal.range()
    }
    pub fn rows(&self, size: Size) -> Vec<Row> {
        self.terminal.rows(size)
    }
    pub fn page(&self, before: u64, limit: u16) -> Vec<Row> {
        if self.terminal.alternate() {
            Vec::new()
        } else {
            self.terminal.history.page(before, limit)
        }
    }
    pub fn cursor(&self, size: Size) -> Cursor {
        self.terminal.cursor(size)
    }
    pub fn cursor_anchor(&self) -> u64 {
        self.terminal.cursor_anchor()
    }
    pub fn modes(&self) -> TerminalModes {
        self.terminal.modes
    }
    pub fn title(&self) -> Option<&str> {
        self.terminal.title.as_deref()
    }
    pub fn cwd(&self) -> Option<&str> {
        self.terminal.cwd.as_deref()
    }

    pub fn earliest_history_position(&self) -> Option<Position> {
        self.history_position(self.history().first)
    }

    pub fn history_position(&self, display_row: u64) -> Option<Position> {
        if self.terminal.alternate() {
            None
        } else {
            self.terminal.history.position_at(display_row)
        }
    }
    pub fn history_text(&self, position: Position) -> Option<String> {
        self.terminal.history.text(position)
    }
    pub fn history_memory(&self) -> HistoryMemory {
        self.terminal.history.memory()
    }

    pub fn history_truncation(&self) -> Option<(Position, Position)> {
        self.terminal.history.truncated()
    }

    pub fn history_first_point(&self) -> Option<Position> {
        self.terminal.history.first_point()
    }

    pub fn logical_history(
        &self,
        before: Option<Position>,
    ) -> impl Iterator<Item = HistoryRow> + '_ {
        self.terminal.history.logical_rows(before)
    }

    pub fn pin_history(&mut self, allowance: usize) {
        self.terminal.history.pin(allowance);
    }

    pub fn history_pin_usage(&self) -> Option<usize> {
        self.terminal.history.pin_usage()
    }

    pub fn history_pin_valid(&self) -> bool {
        self.terminal.history.pin_valid()
    }

    pub fn finish_history_pin(&mut self) {
        self.terminal.history.finish_pin();
    }

    pub fn cold_ready(&mut self, idle: std::time::Duration) -> usize {
        self.terminal.history.ready_pages(idle)
    }

    pub fn release_cold_prefix(&mut self, pages: usize) {
        self.terminal.history.take_prefix(pages);
        self.terminal.history.clear_truncation();
    }

    pub fn encode_cold_page(&self, index: usize) -> Option<EncodedPage> {
        self.terminal.history.encode_cold_page(index)
    }

    pub fn last_atlas_id(&self) -> u64 {
        self.terminal.graphics.last_id
    }
    pub fn has_glyph(&self, cp: u32) -> bool {
        self.terminal.graphics.has_glyph(cp)
    }
    pub fn has_kitty(&self, id: u32) -> bool {
        self.terminal.graphics.has_kitty(id)
    }
    pub fn kitty_by_number(&self, number: u32) -> Option<u32> {
        self.terminal.graphics.kitty_by_number(number)
    }
    pub fn has_kitty_placement(&self, image: u32, placement: u32) -> bool {
        self.terminal.graphics.has_kitty_placement(image, placement)
    }
    pub fn resource(&self, id: ResourceId) -> Option<ResourceContent> {
        self.terminal.graphics.resource(id)
    }
    pub fn image(&self, image: lyrel_wire::terminal::ImageRef) -> Option<ImagePixels> {
        self.terminal.graphics.image(image).map(ImagePixels)
    }
    pub fn resources(&self, size: Size, rows: &[Row]) -> ViewportResources {
        self.terminal
            .graphics
            .viewport(size, self.history().end, rows)
    }
}

pub struct ImagePixels(std::sync::Arc<rio_graphics::GraphicData>);

impl ImagePixels {
    pub fn width(&self) -> usize {
        self.0.width
    }
    pub fn height(&self) -> usize {
        self.0.height
    }
    pub fn channels(&self) -> u8 {
        match self.0.color_type {
            rio_graphics::ColorType::Rgb => 3,
            rio_graphics::ColorType::Rgba => 4,
        }
    }
    pub fn pixels(&self) -> &[u8] {
        &self.0.pixels
    }
}
