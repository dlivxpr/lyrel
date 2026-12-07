//! Hyperlink hover detection (OSC 8 explicit hyperlinks + URL/path patterns)
//! over `lyrel_wire::terminal::Row`.

use std::sync::OnceLock;

use lyrel_wire::terminal::Row;
use regex::Regex;

use crate::smart_select::row_text_with_columns;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoveredLink {
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
    pub target: String,
    pub explicit_osc8: bool,
}

fn url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s<>"'()\[\]{}]+"#).expect("valid hyperlink regex"))
}

/// Detects an OSC 8 hyperlink or plain URL under `(row_idx, col)`.
pub fn link_at(rows: &[Row], row_idx: usize, col: usize) -> Option<HoveredLink> {
    let row = rows.get(row_idx)?;
    // 1. Prefer explicit OSC 8 hyperlinks encoded on `StyleRun`.
    for run in &row.runs {
        let start = usize::from(run.column);
        let end = start + run.cells.len();
        if col >= start && col < end {
            if let Some(link) = &run.hyperlink {
                return Some(HoveredLink {
                    row: row_idx,
                    start_col: start,
                    end_col: end.saturating_sub(1),
                    target: link.uri.clone(),
                    explicit_osc8: true,
                });
            }
        }
    }

    // 2. Fallback to URL detection on the row's plain text.
    let (text, col_to_byte) = row_text_with_columns(row);
    let byte_offset = *col_to_byte.get(col)?;
    for mat in url_regex().find_iter(&text) {
        if byte_offset >= mat.start() && byte_offset < mat.end() {
            let start_col = col_to_byte
                .iter()
                .position(|&b| b >= mat.start())
                .unwrap_or(col);
            let end_col = col_to_byte
                .iter()
                .rposition(|&b| b < mat.end())
                .unwrap_or(start_col);
            return Some(HoveredLink {
                row: row_idx,
                start_col,
                end_col,
                target: mat.as_str().to_owned(),
                explicit_osc8: false,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_wire::terminal::{Color, Hyperlink, Style, StyleRun};

    fn plain_style() -> Style {
        Style {
            fg: Color::Named(0),
            bg: Color::Named(0),
            flags: 0,
        }
    }

    #[test]
    fn detects_osc8_and_plain_urls() {
        let row = Row {
            index: 0,
            anchor: 0,
            runs: vec![
                StyleRun {
                    column: 0,
                    cells: "docs".chars().map(|c| c.to_string()).collect(),
                    style: plain_style(),
                    hyperlink: Some(Hyperlink {
                        id: String::new(),
                        uri: "https://lyrel.dev/docs".into(),
                    }),
                },
                StyleRun {
                    column: 5,
                    cells: "https://example.com"
                        .chars()
                        .map(|c| c.to_string())
                        .collect(),
                    style: plain_style(),
                    hyperlink: None,
                },
            ],
            wrapped: false,
        };
        let osc = link_at(&[row.clone()], 0, 2).unwrap();
        assert!(osc.explicit_osc8);
        assert_eq!(osc.target, "https://lyrel.dev/docs");

        let plain = link_at(&[row], 0, 10).unwrap();
        assert!(!plain.explicit_osc8);
        assert_eq!(plain.target, "https://example.com");
    }
}
