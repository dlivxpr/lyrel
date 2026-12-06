use lyrel_wire::terminal::{
    Cursor, HistoryRange, RecoveryReason, ResourceContent, ResourceId, Row, Size, TerminalModes,
    ViewportResources,
};

use crate::cold::ColdHistory;

pub(crate) struct Grid {
    terminal: lyrel_vt::Grid,
    scanner: crate::resources::Resources,
    previous_history: Vec<Row>,
    pub(crate) cold: Option<ColdHistory>,
    pub(crate) missing: Option<RecoveryReason>,
    pub(crate) size: Size,
}

impl Grid {
    pub(crate) fn new(size: Size) -> Self {
        Self {
            terminal: lyrel_vt::Grid::new(size, 2048),
            scanner: Default::default(),
            previous_history: Vec::new(),
            cold: None,
            missing: None,
            size,
        }
    }

    pub(crate) fn checkpoint(&self) -> Option<String> {
        if !self.scanner.at_cut() || self.missing.is_some() {
            return None;
        }
        serde_json::to_string(&(
            self.terminal.checkpoint()?,
            self.scanner.revision,
            &self.previous_history,
        ))
        .ok()
    }

    pub(crate) fn from_checkpoint(state: &str) -> Option<Self> {
        let (state, revision, previous_history): (String, u64, Vec<Row>) =
            serde_json::from_str(state).ok()?;
        let terminal = lyrel_vt::Grid::restore(&state)?;
        let size = terminal.size();
        let mut scanner = crate::resources::Resources::default();
        scanner.revision = revision;
        Some(Self {
            terminal,
            scanner,
            previous_history,
            cold: None,
            missing: None,
            size,
        })
    }

    fn history_prefix(&self) -> (u64, u64) {
        let live = self.terminal.history();
        match &self.cold {
            Some(cold) => (self.previous_history.len() as u64 + cold.len(), live.first),
            None => (self.previous_history.len() as u64, 0),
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
        let (prefix, origin) = self.history_prefix();
        for placement in &mut resources.placements {
            placement.row = placement
                .row
                .saturating_sub(origin as i64)
                .saturating_add(prefix as i64);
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
        let (prefix, origin) = self.history_prefix();
        HistoryRange {
            first: if self.cold.is_some() || live.first == 0 {
                0
            } else {
                prefix + live.first
            },
            end: prefix + live.end - origin,
        }
    }

    pub(crate) fn rows(&self, viewport: Size) -> Vec<Row> {
        let mut rows = self.terminal.rows(viewport);
        let (prefix, origin) = self.history_prefix();
        for row in &mut rows {
            row.anchor = row.anchor.saturating_sub(origin) + prefix;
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
        let mut rows = Vec::new();
        if first < previous {
            rows.extend(
                self.previous_history[first as usize..end.min(previous) as usize]
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(index, mut row)| {
                        row.anchor = first + index as u64;
                        row
                    }),
            );
        }
        let (prefix, origin) = self.history_prefix();
        if let Some(cold) = &self.cold {
            rows.extend(
                cold.rows(first.saturating_sub(previous), end.saturating_sub(previous))
                    .map(|(anchor, mut row)| {
                        row.anchor = previous + anchor;
                        row
                    }),
            );
        }
        let live_count = end.saturating_sub(first.max(prefix));
        if live_count != 0 {
            rows.extend(
                self.terminal
                    .page(end - prefix + origin, live_count as u16)
                    .into_iter()
                    .map(|mut row| {
                        row.anchor = prefix + row.anchor - origin;
                        row
                    }),
            );
        }
        for (index, row) in rows.iter_mut().enumerate() {
            row.index = index as u16;
        }
        rows
    }

    pub(crate) fn hibernation_rows(&self) -> Vec<Row> {
        let available = self.history();
        let mut end = available.end;
        let first = available.first.max(end.saturating_sub(2048));
        let mut pages = Vec::new();
        while end > first {
            let count = (end - first).min(64);
            let rows = self.page(end, count as u16);
            end -= count;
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
