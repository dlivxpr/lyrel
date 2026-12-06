use std::collections::VecDeque;

use anyhow::{Result, bail};
use lyrel_wire::push::{
    HISTORY_BYTES, HISTORY_ROWS, HistoryItem, HistoryPoint, HistoryRequest, HistoryRow,
};
use lyrel_wire::terminal::Terminal;

use crate::PushClient;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistorySelection {
    pub terminal: Terminal,
    pub first: HistoryPoint,
    pub end: HistoryPoint,
}

impl PushClient {
    /// Find a literal in the newest readable logical line containing it.
    pub fn find_history(
        &mut self,
        terminal: Terminal,
        literal: &str,
    ) -> Result<Option<HistorySelection>> {
        if literal.is_empty() {
            bail!("search text cannot be empty");
        }
        let mut before = None;
        let mut line = VecDeque::<HistoryRow>::new();
        loop {
            let page = self.history_page(history_request(terminal, before))?;
            for item in page.items.into_iter().rev() {
                let same = matches!(&item, HistoryItem::Row(row) if line.front().is_some_and(|newer| {
                    row.start.anchor == newer.start.anchor && row.end_grapheme == newer.start.grapheme
                }));
                if !same {
                    if let Some(hit) = find_in_line(terminal, &line, literal) {
                        return Ok(Some(hit));
                    }
                    line.clear();
                }
                if let HistoryItem::Row(row) = item {
                    line.push_front(row);
                }
            }
            let Some(next) = page.next else {
                return Ok(find_in_line(terminal, &line, literal));
            };
            checked_progress(before, next)?;
            before = Some(next);
        }
    }

    /// Select the same graphemes after reflow or reattachment.
    pub fn history_selection_text(&mut self, selection: HistorySelection) -> Result<String> {
        if selection.first.anchor != selection.end.anchor || selection.first >= selection.end {
            bail!("invalid logical history selection");
        }
        let mut before = Some(selection.end);
        let mut rows = VecDeque::new();
        let mut end = selection.end.grapheme;
        loop {
            let page = self.history_page(history_request(selection.terminal, before))?;
            for item in page.items.into_iter().rev() {
                let HistoryItem::Row(row) = item else {
                    bail!("selection crosses unavailable history");
                };
                if row.start.anchor != selection.first.anchor || row.end_grapheme != end {
                    bail!("the selected history is no longer available");
                }
                end = row.start.grapheme;
                rows.push_front(row);
                if end <= selection.first.grapheme {
                    let skip = (selection.first.grapheme - end) as usize;
                    return Ok(rows.iter().flat_map(cells).skip(skip).collect());
                }
            }
            let Some(next) = page.next else {
                bail!("the selected history is no longer available");
            };
            checked_progress(before, next)?;
            before = Some(next);
        }
    }
}

fn history_request(terminal: Terminal, before: Option<HistoryPoint>) -> HistoryRequest {
    HistoryRequest {
        terminal,
        before,
        rows: HISTORY_ROWS,
        bytes: HISTORY_BYTES,
    }
}

fn checked_progress(before: Option<HistoryPoint>, next: HistoryPoint) -> Result<()> {
    if before.is_some_and(|before| next >= before) {
        bail!("history pagination did not advance");
    }
    Ok(())
}

fn cells(row: &HistoryRow) -> impl Iterator<Item = &str> {
    row.runs
        .iter()
        .flat_map(|run| run.cells.iter().map(String::as_str))
        .filter(|cell| !cell.is_empty())
}

fn find_in_line(
    terminal: Terminal,
    rows: &VecDeque<HistoryRow>,
    literal: &str,
) -> Option<HistorySelection> {
    let at = rows.front()?.start;
    let text: String = rows.iter().flat_map(cells).collect();
    let start = text.rfind(literal)?;
    let stop = start + literal.len();
    let mut offset = 0;
    let mut first = None;
    for (index, cell) in rows.iter().flat_map(cells).enumerate() {
        offset += cell.len();
        if offset > start && first.is_none() {
            first = Some(at.grapheme + index as u64);
        }
        if offset >= stop {
            return Some(HistorySelection {
                terminal,
                first: HistoryPoint {
                    grapheme: first?,
                    ..at
                },
                end: HistoryPoint {
                    grapheme: at.grapheme + index as u64 + 1,
                    ..at
                },
            });
        }
    }
    None
}
