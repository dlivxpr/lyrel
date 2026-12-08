use std::collections::VecDeque;

use anyhow::{Result, bail};
use lyrel_vt::{EncodedPage, Position};
use lyrel_wire::holder::HistorySpan;
use lyrel_wire::push::{
    Control, HISTORY_BYTES, HISTORY_ROWS, HistoryGap, HistoryItem, HistoryLoss, HistoryPage,
    HistoryPoint, HistoryRequest, HistoryRow, MIN_HISTORY_BYTES,
};
use lyrel_wire::terminal::{
    Cursor, HistoryRange, RecoveryReason, ResourceContent, ResourceId, Row, Size, TerminalModes,
    TerminalNotification, TerminalProgress, ViewportResources,
};

use crate::cold::{ColdHistory, quota_spans};

const MAX_PROMPT_ANCHORS: usize = 256;

pub(crate) struct Grid {
    terminal: lyrel_vt::Grid,
    scanner: crate::resources::Resources,
    previous_history: Vec<Row>,
    pub(crate) cold: Option<ColdHistory>,
    pub(crate) missing: Option<RecoveryReason>,
    pub(crate) size: Size,
    progress: Option<TerminalProgress>,
    last_notification: Option<TerminalNotification>,
    notification_seq: u64,
    prompt_anchors: VecDeque<u64>,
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
            progress: None,
            last_notification: None,
            notification_seq: 0,
            prompt_anchors: VecDeque::new(),
        }
    }

    pub(crate) fn at_cut(&self) -> bool {
        self.scanner.at_cut()
    }

    pub(crate) fn checkpoint(&self) -> Option<String> {
        if !self.scanner.at_cut() || self.missing.is_some() {
            return None;
        }
        self.serialize_checkpoint(self.terminal.checkpoint()?)
    }

    pub(crate) fn checkpoint_after_swap(&mut self, pages: usize) -> Option<String> {
        if !self.scanner.at_cut() || self.missing.is_some() {
            return None;
        }
        let state = self.terminal.checkpoint_after_cold_swap(pages)?;
        self.serialize_checkpoint(state)
    }

    fn serialize_checkpoint(&self, state: String) -> Option<String> {
        serde_json::to_string(&(state, self.scanner.revision, &self.previous_history)).ok()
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
            progress: None,
            last_notification: None,
            notification_seq: 0,
            prompt_anchors: VecDeque::new(),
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

    pub(crate) fn feed(
        &mut self,
        offset: u64,
        bytes: &[u8],
        reply: bool,
        surface_issue: Option<RecoveryReason>,
    ) -> Vec<(u64, Vec<u8>)> {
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
                self.missing = self
                    .missing
                    .or_else(|| requirement.missing(&self.terminal, surface_issue));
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

    pub(crate) fn title(&self) -> Option<&str> {
        self.terminal.title()
    }

    pub(crate) fn cwd(&self) -> Option<&str> {
        self.terminal.cwd()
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

    pub(crate) fn cold_ready(&mut self, idle: std::time::Duration) -> usize {
        self.terminal.cold_ready(idle)
    }

    pub(crate) fn encode_cold_pages(&self, count: usize) -> Vec<EncodedPage> {
        (0..count)
            .map_while(|index| self.terminal.encode_cold_page(index))
            .collect()
    }

    pub(crate) fn release_cold_prefix(&mut self, pages: usize) {
        self.terminal.release_cold_prefix(pages);
    }

    pub(crate) fn pin_history(&mut self, allowance: usize) {
        self.terminal.pin_history(allowance);
    }

    pub(crate) fn history_pin_usage(&self) -> Option<usize> {
        self.terminal.history_pin_usage()
    }

    pub(crate) fn history_pin_valid(&self) -> bool {
        self.terminal.history_pin_valid()
    }

    pub(crate) fn finish_history_pin(&mut self) {
        self.terminal.finish_history_pin();
    }

    pub(crate) fn quota_losses(&self) -> Vec<HistorySpan> {
        let mut spans = self
            .cold
            .as_ref()
            .map_or_else(Vec::new, |cold| cold.evicted().to_vec());
        if let Some((first, end)) = self.terminal.history_truncation() {
            spans.push(HistorySpan {
                first: first.into(),
                end: end.into(),
            });
        }
        quota_spans(spans)
    }

    pub(crate) fn logical_history(&self, request: HistoryRequest) -> Result<HistoryPage> {
        let rows = usize::from(request.rows.min(HISTORY_ROWS));
        let bytes = request.bytes.min(HISTORY_BYTES) as usize;
        if rows == 0 || bytes < MIN_HISTORY_BYTES as usize {
            bail!("history requires a nonzero row limit and at least {MIN_HISTORY_BYTES} bytes");
        }
        let earliest = self
            .cold
            .as_ref()
            .and_then(ColdHistory::earliest)
            .or_else(|| self.terminal.history_first_point());
        let losses = self.quota_losses();
        let prefix = losses
            .partition_point(|span| earliest.is_none_or(|first| Position::from(span.end) <= first));
        let truncated = (prefix != 0).then(|| HistoryGap {
            first: Position::from(losses[0].first).into(),
            end: Position::from(losses[prefix - 1].end).into(),
            reason: HistoryLoss::Quota,
        });
        let mut reply = Control::History(HistoryPage {
            terminal: request.terminal,
            earliest: earliest.map(Into::into),
            truncated,
            items: Vec::new(),
            // Reserve enough space for any real continuation.
            next: Some(HistoryPoint {
                anchor: u64::MAX,
                grapheme: u64::MAX,
            }),
        });
        let mut size = json_size(&reply)?;
        let Control::History(page) = &mut reply else {
            unreachable!()
        };
        let before = request.before.map(Position::from);
        let mut available = self
            .terminal
            .logical_history(before)
            .map(HistoryItem::Row)
            .chain(
                self.cold
                    .iter()
                    .flat_map(|cold| cold.logical_rows(before, rows + 1)),
            )
            .peekable();
        let mut lost = losses
            .into_iter()
            .skip(prefix)
            .rev()
            .filter(|span| before.is_none_or(|at| Position::from(span.first) < at))
            .peekable();
        let mut candidates = std::iter::from_fn(|| {
            if let Some(span) = lost.peek()
                && available.peek().is_none_or(|item| {
                    Position::from(span.first) > Position::from(history_start(item))
                })
            {
                let span = lost.next().unwrap();
                return Some(HistoryItem::Gap(HistoryGap {
                    first: Position::from(span.first).into(),
                    end: before
                        .map_or(span.end.into(), |at| at.min(span.end.into()))
                        .into(),
                    reason: HistoryLoss::Quota,
                }));
            }
            available.next()
        });
        let mut more = false;
        let mut oldest = None;
        for mut item in &mut candidates {
            if page.items.len() == rows {
                more = true;
                break;
            }
            let mut item_size = json_size(&item)? + usize::from(!page.items.is_empty());
            if size + item_size > bytes {
                more = true;
                if !page.items.is_empty() {
                    break;
                }
                while size + item_size > bytes {
                    let HistoryItem::Row(row) = &mut item else {
                        bail!("a history gap exceeds the requested byte limit");
                    };
                    if !drop_first_grapheme(row) {
                        bail!("a history grapheme exceeds the requested byte limit");
                    }
                    item_size = json_size(&item)?;
                }
            }
            oldest = Some(match &item {
                HistoryItem::Row(row) => row.start,
                HistoryItem::Gap(gap) => gap.first,
            });
            size += item_size;
            page.items.push(item);
            if more {
                break;
            }
        }
        page.items.reverse();
        page.next = if more { oldest } else { None };
        let Control::History(page) = reply else {
            unreachable!()
        };
        Ok(page)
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
    pub(crate) fn cursor_anchor(&self) -> u64 {
        self.terminal.cursor_anchor()
    }
    pub(crate) fn cursor_row_anchor(&self) -> u64 {
        if self.modes().contains(TerminalModes::ALT_SCREEN) {
            return u64::from(self.cursor(self.size).row);
        }
        self.history().end + u64::from(self.cursor(self.size).row)
    }
    pub(crate) fn modes(&self) -> TerminalModes {
        self.terminal.modes()
    }
    pub(crate) fn progress(&self) -> Option<TerminalProgress> {
        self.progress
    }
    pub(crate) fn set_progress(&mut self, progress: Option<TerminalProgress>) -> bool {
        let changed = self.progress != progress;
        self.progress = progress;
        changed
    }
    pub(crate) fn last_notification(&self) -> Option<TerminalNotification> {
        self.last_notification.clone()
    }
    pub(crate) fn record_notification(
        &mut self,
        title: String,
        body: String,
    ) -> TerminalNotification {
        self.notification_seq = self.notification_seq.saturating_add(1);
        let note = TerminalNotification {
            seq: self.notification_seq,
            title,
            body,
        };
        self.last_notification = Some(note.clone());
        note
    }
    pub(crate) fn prompt_anchors(&self) -> Vec<u64> {
        self.prompt_anchors.iter().copied().collect()
    }
    pub(crate) fn record_prompt_anchor(&mut self, anchor: u64) -> bool {
        if self.prompt_anchors.back().copied() == Some(anchor) {
            return false;
        }
        self.prompt_anchors.push_back(anchor);
        while self.prompt_anchors.len() > MAX_PROMPT_ANCHORS {
            self.prompt_anchors.pop_front();
        }
        true
    }
    pub(crate) fn has_osc_state(&self) -> bool {
        self.progress.is_some()
            || self.last_notification.is_some()
            || !self.prompt_anchors.is_empty()
    }
    pub(crate) fn restore_osc_state(
        &mut self,
        progress: Option<TerminalProgress>,
        last_notification: Option<TerminalNotification>,
        prompt_anchors: Vec<u64>,
    ) {
        self.progress = progress;
        self.notification_seq = last_notification.as_ref().map_or(0, |n| n.seq);
        self.last_notification = last_notification;
        self.prompt_anchors.clear();
        let skip = prompt_anchors.len().saturating_sub(MAX_PROMPT_ANCHORS);
        self.prompt_anchors
            .extend(prompt_anchors.into_iter().skip(skip));
    }
}

fn history_start(item: &HistoryItem) -> HistoryPoint {
    match item {
        HistoryItem::Row(row) => row.start,
        HistoryItem::Gap(gap) => gap.first,
    }
}

fn json_size(value: &impl serde::Serialize) -> Result<usize> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Count(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

fn drop_first_grapheme(row: &mut HistoryRow) -> bool {
    if row.start.grapheme + 1 >= row.end_grapheme {
        return false;
    }
    row.start.grapheme += 1;
    row.runs[0].cells.remove(0);
    row.runs[0].column += 1;
    loop {
        let first = &mut row.runs[0];
        match first.cells.first() {
            None => {
                row.runs.remove(0);
            }
            Some(cell) if cell.is_empty() => {
                first.cells.remove(0);
                first.column += 1;
            }
            _ => break,
        }
    }
    true
}
