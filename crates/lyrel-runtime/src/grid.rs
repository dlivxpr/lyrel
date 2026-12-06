use lyrel_wire::terminal::{
    Cursor, HistoryRange, RecoveryReason, ResourceContent, ResourceId, Row, Size, TerminalModes,
    ViewportResources,
};

pub(crate) struct Grid {
    terminal: lyrel_vt::Grid,
    scanner: crate::resources::Resources,
    previous_history: Vec<Row>,
    pub(crate) missing: Option<RecoveryReason>,
    pub(crate) size: Size,
}

impl Grid {
    pub(crate) fn new(size: Size) -> Self {
        Self {
            terminal: lyrel_vt::Grid::new(size, 2048),
            scanner: Default::default(),
            previous_history: Vec::new(),
            missing: None,
            size,
        }
    }

    pub(crate) fn resize(&mut self, size: Size) {
        self.terminal.resize(size);
        self.size = size;
    }

    pub(crate) fn feed(&mut self, offset: u64, bytes: &[u8], reply: bool) -> Vec<(u64, Vec<u8>)> {
        let mut responses = Vec::new();
        let mut begin = 0;
        for (index, &byte) in bytes.iter().enumerate() {
            let requirement = self.scanner.advance(byte, self.terminal.last_atlas_id());
            if reply || requirement.is_some() {
                let replies = self.terminal.advance(&bytes[begin..=index]);
                begin = index + 1;
                if reply && !replies.is_empty() {
                    responses.push((
                        offset + index as u64 + 1,
                        replies.into_iter().flatten().collect(),
                    ));
                }
            }
            if let Some(requirement) = requirement {
                self.missing = self.missing.or_else(|| requirement.missing(&self.terminal));
            }
        }
        if begin < bytes.len() {
            self.terminal.advance(&bytes[begin..]);
        }
        responses
    }

    pub(crate) fn viewport_resources(&self, viewport: Size, rows: &[Row]) -> ViewportResources {
        let mut resources = self.terminal.resources(
            Size {
                cols: viewport.cols.min(self.size.cols),
                rows: viewport.rows.min(self.size.rows),
            },
            rows,
        );
        resources.revision = Some(self.scanner.revision);
        for placement in &mut resources.placements {
            placement.row += self.previous_history.len() as i64;
        }
        resources
    }

    pub(crate) fn resource(&self, id: ResourceId) -> Option<ResourceContent> {
        self.terminal.resource(id)
    }

    pub(crate) fn image(
        &self,
        image: lyrel_wire::terminal::ImageRef,
    ) -> Option<lyrel_vt::ImagePixels> {
        self.terminal.image(image)
    }

    pub(crate) fn history(&self) -> HistoryRange {
        let live = self.terminal.history();
        let previous = self.previous_history.len() as u64;
        HistoryRange {
            first: if live.first == 0 {
                0
            } else {
                previous + live.first
            },
            end: previous + live.end,
        }
    }

    pub(crate) fn rows(&self, viewport: Size) -> Vec<Row> {
        let mut rows = self.terminal.rows(viewport);
        for row in &mut rows {
            row.anchor += self.previous_history.len() as u64;
        }
        rows
    }

    pub(crate) fn page(&self, before: u64, limit: u16) -> Vec<Row> {
        let available = self.history();
        let end = before.clamp(available.first, available.end);
        let first = available
            .first
            .max(end.saturating_sub(u64::from(limit.min(64))));
        let previous = self.previous_history.len() as u64;
        let mut rows = if first < previous {
            self.previous_history[first as usize..end.min(previous) as usize].to_vec()
        } else {
            Vec::new()
        };
        rows.extend(self.terminal.page(
            end.saturating_sub(previous),
            (end - first) as u16 - rows.len() as u16,
        ));
        for (i, row) in rows.iter_mut().enumerate() {
            row.index = i as u16;
            row.anchor = first + i as u64;
        }
        rows
    }

    pub(crate) fn hibernation_rows(&self) -> Vec<Row> {
        let available = self.history();
        let mut end = available.end;
        let first = available.first.max(end.saturating_sub(2048));
        let mut pages = Vec::new();
        while end > first {
            let rows = self.page(end, (end - first).min(64) as u16);
            end -= rows.len() as u64;
            pages.push(rows);
        }
        pages
            .into_iter()
            .rev()
            .flatten()
            .chain(self.rows(self.size))
            .collect()
    }

    pub(crate) fn restore_history(&mut self, rows: Vec<Row>) {
        self.previous_history = rows;
    }
    pub(crate) fn cursor(&self, viewport: Size) -> Cursor {
        self.terminal.cursor(viewport)
    }
    pub(crate) fn modes(&self) -> TerminalModes {
        self.terminal.modes()
    }
}
