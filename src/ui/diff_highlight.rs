//! Syntax highlighting, byte-offset remapping, caching, and circuit breakers
//! for Git Diff (split/unified) and content-aware Diff views.
//!
//! Reuses Lyrel's unified hybrid Tree-sitter + TextMate highlighter
//! (`lyrel_workbench_editor::highlighter`) and active `HighlightTheme`.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::{App, HighlightStyle, Hsla, StyledText};
use lyrel_workbench_editor::code_editor::{detect_language_from_shebang, language_for_path};
use lyrel_workbench_editor::highlighter::{has_highlighter, highlight_code_lines};

use crate::ui::content_diff::ContentFile;
use crate::ui::diff_code::{LinePaint, PaintRole};
use crate::ui::diff_rows::{Side, expand_tabs};
use crate::ui::scm::diff::{FileDiff, Hunk, LineKind};

/// Maximum total source bytes (per file or hunk-side) to syntax-highlight.
/// Files larger than this automatically degrade to plain text without stalling
/// diff scrolling.
pub(crate) const MAX_HIGHLIGHT_BYTES: usize = 512 * 1024;

/// Maximum total line count (per file or hunk-side) to syntax-highlight.
pub(crate) const MAX_HIGHLIGHT_LINES: usize = 10_000;

/// Maximum byte length of an individual line to syntax-highlight (e.g.
/// minified JS/JSON bundles). Lines exceeding this degrade to plain text.
pub(crate) const MAX_HIGHLIGHT_LINE_BYTES: usize = 4_096;

/// Must match `crate::ui::diff_rows::TAB_WIDTH`.
const TAB_WIDTH: usize = 4;

pub(crate) type HighlightRun = (Range<usize>, HighlightStyle);
pub(crate) type LineHighlights = Vec<HighlightRun>;

/// Resolves the canonical syntax language for a diff file from its path,
/// falling back to shebang detection on line 1 for extensionless files.
pub(crate) fn detect_diff_language(path: &str, first_line: Option<&str>) -> &'static str {
    let lang = language_for_path(Path::new(path));
    if lang != "text" {
        return lang;
    }
    if let Some(line) = first_line
        && let Some(shebang_lang) = detect_language_from_shebang(line)
    {
        return shebang_lang;
    }
    "text"
}

fn is_unstyled(style: &HighlightStyle) -> bool {
    style.color.is_none()
        && style.font_weight.is_none()
        && style.font_style.is_none()
        && style.background_color.is_none()
        && style.underline.is_none()
        && style.strikethrough.is_none()
        && style.fade_out.is_none()
}

/// Maps byte ranges in `raw_line` to byte ranges in `expanded_line` (where each
/// `'\t'` has been expanded from 1 byte to `TAB_WIDTH` spaces).
///
/// Filters out unstyled/default runs and guarantees that every returned range
/// is strictly sorted, non-overlapping, non-empty, within `0..expanded_line.len()`,
/// and on valid UTF-8 char boundaries.
pub(crate) fn remap_tab_expanded_runs(
    raw_line: &str,
    expanded_line: &str,
    runs: &[HighlightRun],
) -> LineHighlights {
    if runs.is_empty() || raw_line.is_empty() || expanded_line.is_empty() {
        return Vec::new();
    }

    let raw_bytes = raw_line.as_bytes();
    let has_tabs = raw_bytes.contains(&b'\t');

    // Precompute cumulative tab counts only when the line actually contains tabs.
    let tab_prefix: Vec<usize> = if has_tabs {
        let mut prefix = Vec::with_capacity(raw_bytes.len() + 1);
        let mut count = 0usize;
        prefix.push(0);
        for &b in raw_bytes {
            if b == b'\t' {
                count += 1;
            }
            prefix.push(count);
        }
        prefix
    } else {
        Vec::new()
    };

    let map_offset = |raw_offset: usize| -> usize {
        let clamped = raw_offset.min(raw_bytes.len());
        if has_tabs {
            clamped + tab_prefix[clamped] * (TAB_WIDTH - 1)
        } else {
            clamped
        }
    };

    let mut out = Vec::with_capacity(runs.len());
    let mut cursor = 0usize;
    let max_len = expanded_line.len();

    for (range, style) in runs {
        if is_unstyled(style) {
            continue;
        }
        let start = map_offset(range.start).max(cursor).min(max_len);
        let end = map_offset(range.end).min(max_len);
        if start >= end {
            continue;
        }
        if !expanded_line.is_char_boundary(start) || !expanded_line.is_char_boundary(end) {
            continue;
        }
        out.push((start..end, *style));
        cursor = end;
    }
    out
}

/// Shifts tab-expanded per-line highlight runs by `prefix_bytes` (for example,
/// `"{marker} "` in a split diff cell) and validates all ranges against
/// `rendered_text` so `StyledText::with_highlights` can never panic.
pub(crate) fn offset_runs_for_prefix(
    runs: &[HighlightRun],
    prefix_bytes: usize,
    rendered_text: &str,
) -> LineHighlights {
    if runs.is_empty() || rendered_text.is_empty() || prefix_bytes >= rendered_text.len() {
        return Vec::new();
    }
    let max_len = rendered_text.len();
    let mut out = Vec::with_capacity(runs.len());
    let mut cursor = prefix_bytes;

    for (range, style) in runs {
        if is_unstyled(style) {
            continue;
        }
        let Some(raw_start) = range.start.checked_add(prefix_bytes) else {
            continue;
        };
        let Some(raw_end) = range.end.checked_add(prefix_bytes) else {
            continue;
        };
        let start = raw_start.max(cursor).min(max_len);
        let end = raw_end.min(max_len);
        if start >= end {
            continue;
        }
        if !rendered_text.is_char_boundary(start) || !rendered_text.is_char_boundary(end) {
            continue;
        }
        out.push((start..end, *style));
        cursor = end;
    }
    out
}

/// Builds a [`StyledText`] for a diff row, offsetting cached tab-expanded runs
/// past `prefix_bytes` (e.g. `marker.len() + 1` in split view, `0` in unified).
pub(crate) fn build_styled_diff_text(
    rendered_text: String,
    runs: &[HighlightRun],
    prefix_bytes: usize,
) -> StyledText {
    if runs.is_empty() {
        return StyledText::new(rendered_text);
    }
    let shifted = offset_runs_for_prefix(runs, prefix_bytes, &rendered_text);
    if shifted.is_empty() {
        StyledText::new(rendered_text)
    } else {
        StyledText::new(rendered_text).with_highlights(shifted)
    }
}

impl PaintRole {
    pub(super) fn color(self, cx: &App) -> Hsla {
        match self {
            Self::Insert => cx.theme().success,
            Self::Delete => cx.theme().danger,
            Self::Update => cx.theme().warning,
            Self::Move => cx.theme().info,
        }
    }
}

/// Compose backgrounds with syntax at the union of their boundaries. Move
/// paint sits below any individual edit it contains.
pub(super) fn content_runs(
    raw: &str,
    syntax: &[HighlightRun],
    paint: &LinePaint,
    emphasis: Option<lyrel_content_diff::ByteRange>,
    cx: &App,
) -> LineHighlights {
    if paint.spans.is_empty() && emphasis.is_none() {
        return syntax.to_vec();
    }
    let mut events = Vec::with_capacity((paint.spans.len() + usize::from(emphasis.is_some())) * 2);
    for span in &paint.spans {
        events.push((span.range.start, span.role as usize, true));
        events.push((span.range.end, span.role as usize, false));
    }
    const EMPHASIS: usize = 4;
    if let Some(range) = emphasis {
        events.push((range.start, EMPHASIS, true));
        events.push((range.end, EMPHASIS, false));
    }
    events.sort_unstable();
    let mut events = events.into_iter().peekable();
    let mut counts = [0usize; EMPHASIS + 1];
    let roles = [
        PaintRole::Move,
        PaintRole::Insert,
        PaintRole::Delete,
        PaintRole::Update,
    ];
    let tab_extra = TAB_WIDTH - 1;
    let mut raw_cursor = 0;
    let mut extra = 0;
    let mut position = 0;
    let mut syntax = syntax.iter().peekable();
    let mut runs = Vec::new();
    while events.peek().is_some() || syntax.peek().is_some() {
        let paint_boundary = events.peek().map_or(usize::MAX, |&(offset, _, _)| {
            extra += raw.as_bytes()[raw_cursor..offset]
                .iter()
                .filter(|&&b| b == b'\t')
                .count()
                * tab_extra;
            raw_cursor = offset;
            offset + extra
        });
        let syntax_boundary = syntax.peek().map_or(usize::MAX, |(range, _)| {
            if position < range.start {
                range.start
            } else {
                range.end
            }
        });
        let end = paint_boundary.min(syntax_boundary);
        if position < end {
            let mut style = syntax
                .peek()
                .and_then(|(range, style)| range.contains(&position).then_some(*style));
            let emphasized = counts[EMPHASIS] != 0;
            let role = counts[..EMPHASIS]
                .iter()
                .rposition(|&count| count != 0)
                .map(|index| roles[index]);
            if let Some(role) = role.or(emphasized.then_some(PaintRole::Move)) {
                style.get_or_insert_with(Default::default).background_color =
                    Some(role.color(cx).opacity(if emphasized { 0.48 } else { 0.28 }));
            }
            if let Some(style) = style {
                runs.push((position..end, style));
            }
            position = end;
        }
        if end == syntax_boundary
            && syntax
                .peek()
                .is_some_and(|(range, _)| position == range.end)
        {
            syntax.next();
        }
        if end == paint_boundary
            && let Some((_, role, starts)) = events.next()
        {
            if starts {
                counts[role] += 1;
            } else {
                counts[role] -= 1;
            }
        }
    }
    runs
}

/// Highlights a full source text (used by content-aware Diff) into tab-expanded
/// per-line runs, enforcing total-size, line-count, and per-line-length circuit
/// breakers.
pub(crate) fn highlight_full_text(
    language: &str,
    text: &str,
    theme: &HighlightTheme,
) -> Vec<LineHighlights> {
    if text.is_empty()
        || text.len() > MAX_HIGHLIGHT_BYTES
        || language == "text"
        || !has_highlighter(language)
    {
        return Vec::new();
    }

    let raw_lines: Vec<&str> = text.lines().collect();
    if raw_lines.len() > MAX_HIGHLIGHT_LINES {
        return Vec::new();
    }

    let has_overlong = raw_lines
        .iter()
        .any(|line| line.len() > MAX_HIGHLIGHT_LINE_BYTES);

    let per_line_raw = if has_overlong {
        // Replace individual ultra-long lines (e.g. minified bundles) with
        // empty placeholders so line indices stay 1:1 while the parser never
        // stalls on a single huge line.
        let mut sanitized = String::with_capacity(text.len().min(MAX_HIGHLIGHT_BYTES));
        for (idx, line) in raw_lines.iter().enumerate() {
            if idx > 0 {
                sanitized.push('\n');
            }
            if line.len() <= MAX_HIGHLIGHT_LINE_BYTES {
                sanitized.push_str(line);
            }
        }
        highlight_code_lines(language, &sanitized, theme)
    } else {
        highlight_code_lines(language, text, theme)
    };

    raw_lines
        .iter()
        .enumerate()
        .map(|(idx, raw_line)| {
            if raw_line.len() > MAX_HIGHLIGHT_LINE_BYTES {
                return Vec::new();
            }
            let Some(runs) = per_line_raw.get(idx) else {
                return Vec::new();
            };
            if runs.is_empty() {
                return Vec::new();
            }
            if raw_line.contains('\t') {
                let expanded = expand_tabs(raw_line);
                remap_tab_expanded_runs(raw_line, &expanded, runs)
            } else {
                remap_tab_expanded_runs(raw_line, raw_line, runs)
            }
        })
        .collect()
}

/// Cached tab-expanded highlights for one hunk of a standard Git diff.
///
/// Both `old` and `new` are indexed by the line's position in `hunk.lines`.
#[derive(Default)]
pub(crate) struct HunkHighlights {
    pub(crate) old: Vec<LineHighlights>,
    pub(crate) new: Vec<LineHighlights>,
}

/// Cached tab-expanded highlights for all hunks of a standard Git [`FileDiff`].
#[derive(Default)]
pub(crate) struct FileDiffHighlights {
    pub(crate) hunks: Vec<HunkHighlights>,
}

impl FileDiffHighlights {
    pub(crate) fn empty() -> Self {
        Self { hunks: Vec::new() }
    }

    pub(crate) fn line_runs(&self, hunk: usize, line: usize, side: Side) -> &[HighlightRun] {
        let Some(h) = self.hunks.get(hunk) else {
            return &[];
        };
        let slot = match side {
            Side::Old => h.old.get(line),
            Side::New => h.new.get(line),
        };
        slot.map(Vec::as_slice).unwrap_or(&[])
    }
}

fn highlight_hunk_side(
    language: &str,
    hunk: &Hunk,
    side: Side,
    theme: &HighlightTheme,
) -> Vec<LineHighlights> {
    let mut result = vec![Vec::new(); hunk.lines.len()];
    let mut mapping: Vec<(usize, &str, bool)> = Vec::with_capacity(hunk.lines.len());
    let mut reconstructed = String::new();

    for (idx, line) in hunk.lines.iter().enumerate() {
        let included = match side {
            Side::Old => line.kind != LineKind::Added,
            Side::New => line.kind != LineKind::Removed,
        };
        if !included {
            continue;
        }
        let overlong = line.text.len() > MAX_HIGHLIGHT_LINE_BYTES;
        if !mapping.is_empty() {
            reconstructed.push('\n');
        }
        if !overlong {
            reconstructed.push_str(&line.text);
        }
        mapping.push((idx, line.text.as_str(), overlong));
    }

    if mapping.is_empty() || reconstructed.is_empty() {
        return result;
    }
    if reconstructed.len() > MAX_HIGHLIGHT_BYTES || mapping.len() > MAX_HIGHLIGHT_LINES {
        return result;
    }

    let per_line = highlight_code_lines(language, &reconstructed, theme);
    for (pos, (hunk_idx, raw_line, overlong)) in mapping.into_iter().enumerate() {
        if overlong {
            continue;
        }
        let Some(runs) = per_line.get(pos) else {
            continue;
        };
        if runs.is_empty() {
            continue;
        }
        result[hunk_idx] = if raw_line.contains('\t') {
            let expanded = expand_tabs(raw_line);
            remap_tab_expanded_runs(raw_line, &expanded, runs)
        } else {
            remap_tab_expanded_runs(raw_line, raw_line, runs)
        };
    }
    result
}

/// Highlights a standard Git [`FileDiff`] by reconstructing per-hunk old-side
/// and new-side text directly from the existing diff hunks (zero extra Git
/// fetches).
pub(crate) fn highlight_file_diff(file: &FileDiff, theme: &HighlightTheme) -> FileDiffHighlights {
    if file.binary || file.hunks.is_empty() {
        return FileDiffHighlights::empty();
    }

    // Circuit breaker on total diff size for this file.
    let mut total_bytes = 0usize;
    let mut total_lines = 0usize;
    for hunk in &file.hunks {
        total_lines += hunk.lines.len();
        if total_lines > MAX_HIGHLIGHT_LINES {
            return FileDiffHighlights::empty();
        }
        for line in &hunk.lines {
            total_bytes = total_bytes.saturating_add(line.text.len() + 1);
            if total_bytes > MAX_HIGHLIGHT_BYTES {
                return FileDiffHighlights::empty();
            }
        }
    }

    // First-line shebang fallback if path has no recognized extension.
    let first_line = file.hunks.first().and_then(|hunk| {
        hunk.lines
            .iter()
            .find(|line| line.new_no == Some(1))
            .or_else(|| hunk.lines.iter().find(|line| line.old_no == Some(1)))
            .map(|line| line.text.as_str())
    });
    let language = detect_diff_language(&file.path, first_line);
    if language == "text" || !has_highlighter(language) {
        return FileDiffHighlights::empty();
    }

    let hunks = file
        .hunks
        .iter()
        .map(|hunk| HunkHighlights {
            old: highlight_hunk_side(language, hunk, Side::Old, theme),
            new: highlight_hunk_side(language, hunk, Side::New, theme),
        })
        .collect();

    FileDiffHighlights { hunks }
}

/// Cached tab-expanded highlights for a content-aware [`ContentFile`],
/// computed over the already-fetched full old and new file texts.
#[derive(Default)]
pub(crate) struct ContentDiffHighlights {
    pub(crate) old_lines: Vec<LineHighlights>,
    pub(crate) new_lines: Vec<LineHighlights>,
}

impl ContentDiffHighlights {
    pub(crate) fn line_runs(&self, line_no: Option<u32>, side: Side) -> &[HighlightRun] {
        let Some(idx) = line_no.and_then(|no| no.checked_sub(1)).map(|n| n as usize) else {
            return &[];
        };
        let lines = match side {
            Side::Old => &self.old_lines,
            Side::New => &self.new_lines,
        };
        lines.get(idx).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Highlights the full old and new texts of a content-aware diff file.
pub(crate) fn highlight_content_file(
    path: &str,
    old_text: &str,
    new_text: &str,
    theme: &HighlightTheme,
) -> ContentDiffHighlights {
    let first_line = new_text.lines().next().or_else(|| old_text.lines().next());
    let language = detect_diff_language(path, first_line);
    if language == "text" || !has_highlighter(language) {
        return ContentDiffHighlights::default();
    }
    ContentDiffHighlights {
        old_lines: highlight_full_text(language, old_text, theme),
        new_lines: highlight_full_text(language, new_text, theme),
    }
}

/// Per-overlay syntax-highlight cache for both standard Git diffs and
/// content-aware diffs.
///
/// Lazily computes highlights only for visible files, retains them across
/// scroll frames, and invalidates cleanly whenever the active
/// [`HighlightTheme`] pointer or underlying snapshot/content identity changes.
#[derive(Default)]
pub(crate) struct DiffHighlightCache {
    theme: Option<Arc<HighlightTheme>>,
    standard_source: Option<(usize, Option<usize>)>,
    standard: HashMap<String, Arc<FileDiffHighlights>>,
    content: HashMap<(String, usize), Arc<ContentDiffHighlights>>,
}

impl DiffHighlightCache {
    fn ensure_theme(&mut self, theme: &Arc<HighlightTheme>) {
        if self
            .theme
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, theme))
        {
            self.standard.clear();
            self.content.clear();
            self.theme = Some(Arc::clone(theme));
        }
    }

    pub(crate) fn standard_file(
        &mut self,
        file: &FileDiff,
        snap_ptr: usize,
        preview_ptr: Option<usize>,
        theme: &Arc<HighlightTheme>,
    ) -> Arc<FileDiffHighlights> {
        self.ensure_theme(theme);
        let source = (snap_ptr, preview_ptr);
        if self.standard_source != Some(source) {
            self.standard.clear();
            self.standard_source = Some(source);
        }
        if let Some(cached) = self.standard.get(&file.path) {
            return Arc::clone(cached);
        }
        let computed = Arc::new(highlight_file_diff(file, theme.as_ref()));
        self.standard
            .insert(file.path.clone(), Arc::clone(&computed));
        computed
    }

    pub(crate) fn content_file(
        &mut self,
        path: &str,
        content: &Arc<ContentFile>,
        theme: &Arc<HighlightTheme>,
    ) -> Arc<ContentDiffHighlights> {
        self.ensure_theme(theme);
        let key = (path.to_string(), Arc::as_ptr(content) as usize);
        if let Some(cached) = self.content.get(&key) {
            return Arc::clone(cached);
        }
        let computed = Arc::new(highlight_content_file(
            path,
            content.code.text(Side::Old),
            content.code.text(Side::New),
            theme.as_ref(),
        ));
        self.content.insert(key, Arc::clone(&computed));
        computed
    }

    pub(crate) fn clear(&mut self) {
        self.standard.clear();
        self.content.clear();
        self.standard_source = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::scm::diff::{DiffLine, FileStatus};
    use gpui_kit::component::input::HighlightStyleResolver as _;
    use lyrel_ui_base::presentation::build_highlight_theme;
    use lyrel_ui_base::presets;

    fn test_theme(dark: bool) -> Arc<HighlightTheme> {
        let preset = presets::builtins()
            .into_iter()
            .find(|p| p.dark == dark)
            .expect("builtin theme preset");
        Arc::new(build_highlight_theme(&preset))
    }

    fn diff_line(kind: LineKind, old_no: Option<u32>, new_no: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_no,
            new_no,
            text: text.to_string(),
        }
    }

    #[test]
    fn detect_language_handles_extension_filename_and_shebang() {
        assert_eq!(detect_diff_language("src/main.rs", None), "rust");
        assert_eq!(detect_diff_language("Dockerfile", None), "dockerfile");
        assert_eq!(
            detect_diff_language("bin/deploy", Some("#!/usr/bin/env python3")),
            "python"
        );
        assert_eq!(
            detect_diff_language("scripts/run", Some("#!/bin/bash")),
            "bash"
        );
        assert_eq!(detect_diff_language("README", Some("plain text")), "text");
    }

    #[test]
    fn remap_tab_expanded_runs_aligns_tabs_and_multibyte_utf8() {
        let theme = test_theme(true);
        let raw = "\tlet msg = \"你好\t世界\";";
        let expanded = expand_tabs(raw);
        let raw_lines = highlight_code_lines("rust", raw, &theme);
        let remapped = remap_tab_expanded_runs(raw, &expanded, &raw_lines[0]);

        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let let_span = remapped.iter().find(|(range, style)| {
            &expanded[range.clone()] == "let" && style.color == keyword_color
        });
        assert!(
            let_span.is_some(),
            "expected `let` at expanded bytes 4..7, got {:?}",
            remapped
                .iter()
                .map(|(r, _)| (&expanded[r.clone()], r.clone()))
                .collect::<Vec<_>>()
        );
        assert_eq!(let_span.unwrap().0, 4..7);

        // Every span must lie on valid UTF-8 char boundaries and be strictly ordered.
        let mut prev_end = 0;
        for (range, _) in &remapped {
            assert!(range.start >= prev_end);
            assert!(range.start < range.end);
            assert!(range.end <= expanded.len());
            assert!(expanded.is_char_boundary(range.start));
            assert!(expanded.is_char_boundary(range.end));
            prev_end = range.end;
        }
    }

    #[test]
    fn offset_runs_for_prefix_aligns_ascii_and_unicode_markers() {
        let theme = test_theme(true);
        let raw = "\tfn demo() {}";
        let expanded = expand_tabs(raw);
        let raw_lines = highlight_code_lines("rust", raw, &theme);
        let tab_runs = remap_tab_expanded_runs(raw, &expanded, &raw_lines[0]);

        // Unicode minus marker `−` is 3 bytes in UTF-8, so `− ` is 4 bytes.
        let removed_rendered = format!("− {expanded}");
        let removed_prefix = "−".len() + 1;
        assert_eq!(removed_prefix, 4);
        let removed_runs = offset_runs_for_prefix(&tab_runs, removed_prefix, &removed_rendered);
        assert!(
            removed_runs
                .iter()
                .all(|(r, _)| r.start >= removed_prefix && r.end <= removed_rendered.len()),
            "marker prefix must remain unstyled"
        );
        assert!(
            removed_runs
                .iter()
                .any(|(r, _)| &removed_rendered[r.clone()] == "fn"),
            "expected `fn` aligned after Unicode `− ` prefix"
        );

        // ASCII `+ ` marker is 2 bytes.
        let added_rendered = format!("+ {expanded}");
        let added_prefix = "+".len() + 1;
        assert_eq!(added_prefix, 2);
        let added_runs = offset_runs_for_prefix(&tab_runs, added_prefix, &added_rendered);
        assert!(
            added_runs
                .iter()
                .any(|(r, _)| &added_rendered[r.clone()] == "fn"),
            "expected `fn` aligned after ASCII `+ ` prefix"
        );
    }

    #[test]
    fn highlight_file_diff_reconstructs_old_and_new_hunk_sides() {
        let theme = test_theme(true);
        let file = FileDiff {
            path: "src/lib.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            added: 2,
            removed: 1,
            binary: false,
            truncated: None,
            hunks: vec![Hunk {
                header: "@@ -1,3 +1,4 @@".into(),
                lines: vec![
                    diff_line(LineKind::Context, Some(1), Some(1), "fn greet() {"),
                    diff_line(LineKind::Removed, Some(2), None, "\tlet old = 1;"),
                    diff_line(LineKind::Added, None, Some(2), "\t/* multi-line"),
                    diff_line(LineKind::Added, None, Some(3), "\t   comment */"),
                    diff_line(LineKind::Context, Some(3), Some(4), "}"),
                ],
            }],
        };

        let hl = highlight_file_diff(&file, &theme);
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let comment_color = theme.style("comment").and_then(|s| s.color);

        // Old line 1 (`\tlet old = 1;`) should highlight `let` at tab-expanded offset 4..7.
        let old_runs = hl.line_runs(0, 1, Side::Old);
        let expanded_old = expand_tabs("\tlet old = 1;");
        assert!(
            old_runs
                .iter()
                .any(|(r, s)| &expanded_old[r.clone()] == "let" && s.color == keyword_color),
            "expected removed Rust line to highlight `let`"
        );
        // Removed line has no New-side runs.
        assert!(hl.line_runs(0, 1, Side::New).is_empty());

        // New line 3 (`\t   comment */`) continues the multi-line comment from line 2!
        let new_comment_runs = hl.line_runs(0, 3, Side::New);
        assert!(
            new_comment_runs
                .iter()
                .any(|(_, s)| s.color == comment_color),
            "expected multi-line comment continuation to stay highlighted on the new side"
        );
    }

    #[test]
    fn circuit_breaker_degrades_oversized_files_and_minified_lines() {
        let theme = test_theme(true);

        // 1. Oversized text (> MAX_HIGHLIGHT_BYTES) degrades completely to plain text.
        let huge = "let x = 1;\n".repeat((MAX_HIGHLIGHT_BYTES / 11) + 100);
        assert!(huge.len() > MAX_HIGHLIGHT_BYTES);
        assert!(
            highlight_full_text("rust", &huge, &theme).is_empty(),
            "oversized file must degrade to plain text"
        );

        // 2. Too many lines (> MAX_HIGHLIGHT_LINES) degrades completely to plain text.
        let many_lines = "x\n".repeat(MAX_HIGHLIGHT_LINES + 5);
        assert!(
            highlight_full_text("rust", &many_lines, &theme).is_empty(),
            "file exceeding MAX_HIGHLIGHT_LINES must degrade to plain text"
        );

        // 3. Single ultra-long minified line degrades to plain text while normal lines still highlight.
        let minified = format!(
            "let blob = \"{}\";",
            "a".repeat(MAX_HIGHLIGHT_LINE_BYTES + 64)
        );
        let mixed = format!("fn normal() {{}}\n{minified}\nlet after = 42;\n");
        let lines = highlight_full_text("rust", &mixed, &theme);
        assert_eq!(lines.len(), 3);
        assert!(
            !lines[0].is_empty(),
            "normal line before minified line should stay highlighted"
        );
        assert!(
            lines[1].is_empty(),
            "ultra-long minified line must degrade to plain text"
        );
        assert!(
            !lines[2].is_empty(),
            "normal line after minified line should stay highlighted"
        );
    }

    #[test]
    fn highlight_content_file_preserves_multiline_context_and_textmate_fallback() {
        let theme = test_theme(true);
        let old_src = "FROM alpine:3.19\nRUN echo old\n";
        let new_src = "FROM alpine:3.20\nRUN echo new\n";
        let hl = highlight_content_file("Dockerfile", old_src, new_src, &theme);
        assert!(
            !hl.line_runs(Some(1), Side::Old).is_empty(),
            "expected TextMate fallback highlights for Dockerfile old side"
        );
        assert!(
            !hl.line_runs(Some(1), Side::New).is_empty(),
            "expected TextMate fallback highlights for Dockerfile new side"
        );
    }

    #[test]
    fn cache_reuses_entries_and_invalidates_on_theme_change() {
        let dark = test_theme(true);
        let light = test_theme(false);
        let mut cache = DiffHighlightCache::default();

        let file = FileDiff {
            path: "a.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            added: 1,
            removed: 0,
            binary: false,
            truncated: None,
            hunks: vec![Hunk {
                header: "@@ -0,0 +1,1 @@".into(),
                lines: vec![diff_line(LineKind::Added, None, Some(1), "fn a() {}")],
            }],
        };

        let first = cache.standard_file(&file, 1, None, &dark);
        let second = cache.standard_file(&file, 1, None, &dark);
        assert!(
            Arc::ptr_eq(&first, &second),
            "repeated lookups with same theme and snapshot should reuse cached Arc"
        );

        let after_theme = cache.standard_file(&file, 1, None, &light);
        assert!(
            !Arc::ptr_eq(&first, &after_theme),
            "theme switch must invalidate cached highlights"
        );
    }
}
