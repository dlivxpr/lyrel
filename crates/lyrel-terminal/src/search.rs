//! Terminal search matching and highlight spans over `lyrel_wire::terminal::Row`.

use lyrel_wire::terminal::Row;

use crate::smart_select::row_text_with_columns;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

#[derive(Clone, Debug, Default)]
pub struct TerminalSearch {
    query: String,
    case_sensitive: bool,
    matches: Vec<SearchMatch>,
    active: Option<usize>,
}

impl TerminalSearch {
    pub fn set_query(&mut self, query: impl Into<String>, case_sensitive: bool, rows: &[Row]) {
        self.query = query.into();
        self.case_sensitive = case_sensitive;
        self.recompute(rows);
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn matches(&self) -> &[SearchMatch] {
        &self.matches
    }

    pub fn active_match(&self) -> Option<SearchMatch> {
        self.active.and_then(|idx| self.matches.get(idx).copied())
    }

    pub fn next_match(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            return None;
        }
        let next = self
            .active
            .map_or(0, |idx| (idx + 1) % self.matches.len());
        self.active = Some(next);
        self.matches.get(next).copied()
    }

    pub fn prev_match(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            return None;
        }
        let prev = self.active.map_or(self.matches.len() - 1, |idx| {
            if idx == 0 {
                self.matches.len() - 1
            } else {
                idx - 1
            }
        });
        self.active = Some(prev);
        self.matches.get(prev).copied()
    }

    pub fn recompute(&mut self, rows: &[Row]) {
        self.matches = find_matches(rows, &self.query, self.case_sensitive);
        self.active = if self.matches.is_empty() {
            None
        } else {
            Some(self.active.unwrap_or(0).min(self.matches.len() - 1))
        };
    }
}

pub fn find_matches(rows: &[Row], query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = if case_sensitive {
        query.to_owned()
    } else {
        query.to_lowercase()
    };
    let mut out = Vec::new();
    for (row_idx, row) in rows.iter().enumerate() {
        let (text, col_to_byte) = row_text_with_columns(row);
        if text.is_empty() {
            continue;
        }
        let haystack = if case_sensitive {
            text.clone()
        } else {
            text.to_lowercase()
        };
        let mut search_from = 0usize;
        while let Some(rel) = haystack[search_from..].find(&needle) {
            let start_b = search_from + rel;
            let end_b = start_b + needle.len();
            let start_col = col_to_byte.iter().position(|&b| b >= start_b).unwrap_or(0);
            let end_col = col_to_byte
                .iter()
                .rposition(|&b| b < end_b)
                .unwrap_or(start_col);
            out.push(SearchMatch {
                row: row_idx,
                start_col,
                end_col,
            });
            search_from = end_b.max(search_from + 1);
            if search_from >= haystack.len() {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_wire::terminal::{Color, Style, StyleRun};

    fn make_row(text: &str) -> Row {
        Row {
            index: 0,
            anchor: 0,
            runs: vec![StyleRun {
                column: 0,
                cells: text.chars().map(|c| c.to_string()).collect(),
                style: Style {
                    fg: Color::Named(0),
                    bg: Color::Named(0),
                    flags: 0,
                },
                hyperlink: None,
            }],
            wrapped: false,
        }
    }

    #[test]
    fn finds_and_cycles_case_insensitive_matches() {
        let rows = vec![make_row("Hello Lyrel"), make_row("lyrel next")];
        let mut search = TerminalSearch::default();
        search.set_query("LYREL", false, &rows);
        assert_eq!(search.matches().len(), 2);
        assert_eq!(search.active_match().unwrap().row, 0);
        assert_eq!(search.next_match().unwrap().row, 1);
        assert_eq!(search.prev_match().unwrap().row, 0);
    }
}
