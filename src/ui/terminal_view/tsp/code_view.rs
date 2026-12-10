//! Syntax-highlighted `code` blocks and strictly read-only `diff` blocks for TSP surfaces.
//!
//! `diff` nodes use `gpui_kit::component::diff::Diff` with retained `DiffState`
//! cached on `TspSurfaceStore` and Lyrel's hybrid Tree-sitter + TextMate
//! highlighter. Standard `diff` nodes never expose Patch Approval Card actions,
//! conflict resolution, annotations, or any workspace write path (ADR-0012).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::diff::{Diff, DiffFile, DiffMode, DiffParseOptions, DiffState};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::{
    AnyElement, App, AppContext as _, ElementId, Entity, HighlightStyle, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, Styled as _, StyledText,
    TestSupportExt as _, div, prelude::FluentBuilder as _, rems,
};
use lyrel_workbench_editor::highlighter::{
    canonical_language_name, has_highlighter, highlight_code_lines, highlight_code_spans,
    language_display_label,
};
use serde_json::Value;

use super::render::RenderCtx;
use super::store::RenderedNode;

const MAX_CACHED_CODE_BLOCKS: usize = 128;
/// Diff row/header heights in rem units (20px and 32px at the default 16px
/// rem) so the inline diff card scales with the user's font size instead of
/// clipping rows at fixed pixels.
const DIFF_ROW_HEIGHT_REMS: f32 = 1.25;
const DIFF_HEADER_HEIGHT_REMS: f32 = 2.0;
const MAX_INLINE_DIFF_ROWS: usize = 18;

struct CachedCodeLines {
    source: String,
    theme: Arc<HighlightTheme>,
    lines: Vec<Vec<(Range<usize>, HighlightStyle)>>,
    tick: u64,
}

thread_local! {
    static CODE_LINE_CACHE: RefCell<(u64, HashMap<(String, u64), CachedCodeLines>)> =
        RefCell::new((0, HashMap::new()));
    #[cfg(test)]
    static CODE_HIGHLIGHT_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn code_highlight_misses() -> usize {
    CODE_HIGHLIGHT_MISSES.with(std::cell::Cell::get)
}

fn hash_source(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn highlight_code_lines_cached(
    language: &str,
    source: &str,
    theme: &Arc<HighlightTheme>,
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    if source.is_empty() {
        return Vec::new();
    }
    let canonical = canonical_language_name(language);
    if canonical == "text" || !has_highlighter(&canonical) {
        return Vec::new();
    }
    let key = (canonical, hash_source(source));
    CODE_LINE_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.0 = cache.0.wrapping_add(1);
        let now = cache.0;
        if let Some(entry) = cache.1.get_mut(&key)
            && entry.source == source
            && Arc::ptr_eq(&entry.theme, theme)
        {
            entry.tick = now;
            return entry.lines.clone();
        }
        #[cfg(test)]
        CODE_HIGHLIGHT_MISSES.with(|m| m.set(m.get() + 1));
        let lines = highlight_code_lines(&key.0, source, theme.as_ref());
        if !cache.1.contains_key(&key)
            && cache.1.len() >= MAX_CACHED_CODE_BLOCKS
            && let Some(evict) = cache
                .1
                .iter()
                .min_by_key(|(_, entry)| entry.tick)
                .map(|(k, _)| k.clone())
        {
            cache.1.remove(&evict);
        }
        cache.1.insert(
            key,
            CachedCodeLines {
                source: source.to_owned(),
                theme: Arc::clone(theme),
                lines: lines.clone(),
                tick: now,
            },
        );
        lines
    })
}

fn node_language(node: &RenderedNode) -> String {
    if let Some(lang) = node
        .p
        .get("lang")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return lang.to_owned();
    }
    if let Some(path) = node.p.get("path").and_then(Value::as_str) {
        if let Some(lang) = lyrel_content_diff::language_for_path(path) {
            return lang.to_owned();
        }
        if let Some(ext) = std::path::Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
        {
            return ext.to_owned();
        }
    }
    "text".to_owned()
}

fn highlighted_line(line: &str, spans: Option<&[(Range<usize>, HighlightStyle)]>) -> AnyElement {
    let display = if line.is_empty() {
        " ".to_owned()
    } else if line.contains('\t') {
        line.replace('\t', "    ")
    } else {
        line.to_owned()
    };
    match spans {
        Some(spans) if !spans.is_empty() && !line.contains('\t') => div()
            .child(
                StyledText::new(SharedString::from(display.clone()))
                    .with_highlights(spans.to_vec()),
            )
            .test_text(display)
            .into_any_element(),
        _ => div()
            .child(display.clone())
            .test_text(display)
            .into_any_element(),
    }
}

pub(super) fn render_code_block(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let theme = ctx.theme;
    let text = node
        .p
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let lang = node_language(node);
    let lines = highlight_code_lines_cached(&lang, text, &theme.highlight_theme);
    let show_numbers = node
        .p
        .get("numbers")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let start = node.p.get("start").and_then(Value::as_i64).unwrap_or(1);
    let wrap = node.p.get("wrap").and_then(Value::as_bool).unwrap_or(false);

    let header = node
        .p
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| language_display_label(&lang).map(|s| s.to_string()));

    let mut body = div()
        .w_full()
        .px_2()
        .py_1p5()
        .font_family(lyrel_ui_base::presentation::editor_font_family(cx))
        .text_xs()
        .text_color(theme.foreground)
        .flex()
        .flex_col();
    for (ix, line) in text.lines().enumerate() {
        let mut row = div().w_full().flex().flex_row().gap_2();
        if show_numbers {
            let number = (start + ix as i64).to_string();
            row = row.child(
                div()
                    .w_8()
                    .flex_none()
                    .text_right()
                    .text_color(theme.muted_foreground.opacity(0.7))
                    .child(number.clone())
                    .test_text(number),
            );
        }
        row = row.child(
            div()
                .flex_1()
                .min_w_0()
                .when(!wrap, |d| d.whitespace_nowrap())
                .when(wrap, |d| d.whitespace_normal())
                .child(highlighted_line(line, lines.get(ix).map(Vec::as_slice))),
        );
        body = body.child(row);
    }

    let mut block = div()
        .id(elem_id)
        .test_support()
        .w_full()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary.opacity(0.5))
        .overflow_hidden()
        .flex()
        .flex_col();
    if let Some(header) = header.filter(|h| !h.is_empty()) {
        block = block.child(
            div()
                .w_full()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(header.clone())
                .test_text(header),
        );
    }
    super::menu::with_node_context_menu(block.child(body), surface_id, node, ctx)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DiffFingerprint(u64);

pub(super) fn diff_fingerprint(node: &RenderedNode) -> DiffFingerprint {
    let mut hasher = DefaultHasher::new();
    for key in ["text", "diff", "path", "lang", "mode"] {
        node.p.get(key).and_then(Value::as_str).hash(&mut hasher);
    }
    if let Some(hunks) = node.p.get("hunks") {
        hunks.to_string().hash(&mut hasher);
    }
    DiffFingerprint(hasher.finish())
}

pub(super) fn diff_mode(node: &RenderedNode) -> DiffMode {
    match node.p.get("mode").and_then(Value::as_str) {
        Some("split") => DiffMode::Split,
        _ => DiffMode::Unified,
    }
}

fn synthesize_unified_from_hunks(path: &str, hunks: &[Value]) -> Option<String> {
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for hunk in hunks {
        let old_start = hunk
            .get("oldStart")
            .or_else(|| hunk.get("old_start"))
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let new_start = hunk
            .get("newStart")
            .or_else(|| hunk.get("new_start"))
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let lines = hunk.get("lines").and_then(Value::as_array)?;
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for line in lines {
            match line.as_str().unwrap_or("").as_bytes().first() {
                Some(b'+') => new_count += 1,
                Some(b'-') => old_count += 1,
                _ => {
                    old_count += 1;
                    new_count += 1;
                }
            }
        }
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for line in lines {
            let line = line.as_str().unwrap_or("");
            if line.is_empty() {
                out.push_str(" \n");
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    Some(out)
}

/// Parses full unified/Git patches, bare `@@` hunks, or TSP structured `hunks`
/// into native `DiffFile`s plus a display row estimate.
pub(super) fn parse_diff_files(node: &RenderedNode) -> Option<(Vec<DiffFile>, usize)> {
    let path = node
        .p
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| !p.trim().is_empty())
        .unwrap_or("file");
    let raw = if let Some(hunks) = node.p.get("hunks").and_then(Value::as_array) {
        synthesize_unified_from_hunks(path, hunks)?
    } else {
        node.p
            .get("text")
            .or_else(|| node.p.get("diff"))
            .and_then(Value::as_str)?
            .to_owned()
    };
    if raw.trim().is_empty() {
        return None;
    }
    let has_file_header = raw
        .lines()
        .any(|line| line.starts_with("diff --git ") || line.starts_with("--- "));
    let normalized = if has_file_header {
        raw
    } else if raw.lines().any(|line| line.starts_with("@@ ")) {
        format!("--- a/{path}\n+++ b/{path}\n{raw}")
    } else {
        return None;
    };
    let mut files =
        DiffFile::parse_with(&normalized, DiffParseOptions::new().truncated_hunks(true)).ok()?;
    if files.is_empty() {
        return None;
    }
    if let Some(lang) = node
        .p
        .get("lang")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|lang| !lang.is_empty())
    {
        files = files
            .into_iter()
            .map(|file| file.with_language(lang.to_owned()))
            .collect();
    }
    let rows = files
        .iter()
        .map(|file| file.source_lines().count())
        .sum::<usize>()
        .max(1);
    Some((files, rows))
}

pub(super) fn make_diff_highlighter(
    theme: Arc<HighlightTheme>,
) -> impl Fn(&str, &str) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync + 'static {
    move |lang, code| {
        if lang.trim().is_empty() || canonical_language_name(lang) == "text" {
            return Vec::new();
        }
        highlight_code_spans(lang, code, &theme)
    }
}

#[derive(Clone, Debug)]
pub(super) struct CachedDiffView {
    fingerprint: DiffFingerprint,
    rows: usize,
    theme: Arc<HighlightTheme>,
    state: Entity<DiffState>,
}

impl CachedDiffView {
    pub(super) fn new(
        fingerprint: DiffFingerprint,
        files: Vec<DiffFile>,
        rows: usize,
        mode: DiffMode,
        theme: Arc<HighlightTheme>,
        cx: &mut App,
    ) -> Self {
        let hl_theme = theme.clone();
        let state = cx.new(|cx| {
            DiffState::new(files, cx)
                .with_mode(mode)
                .with_syntax_highlighter(make_diff_highlighter(hl_theme))
        });
        Self {
            fingerprint,
            rows,
            theme,
            state,
        }
    }

    pub(super) fn state(&self) -> &Entity<DiffState> {
        &self.state
    }

    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    pub(super) fn matches(
        &self,
        fingerprint: DiffFingerprint,
        theme: &Arc<HighlightTheme>,
    ) -> bool {
        self.fingerprint == fingerprint && Arc::ptr_eq(&self.theme, theme)
    }

    pub(super) fn fingerprint_changed(&self, fingerprint: DiffFingerprint) -> bool {
        self.fingerprint != fingerprint
    }

    pub(super) fn sync(
        &mut self,
        fingerprint: DiffFingerprint,
        files: Option<Vec<DiffFile>>,
        rows: usize,
        mode: DiffMode,
        theme: Arc<HighlightTheme>,
        cx: &mut App,
    ) {
        let content_changed = self.fingerprint != fingerprint;
        let theme_changed = !Arc::ptr_eq(&self.theme, &theme);
        if !content_changed && !theme_changed && self.state.read(cx).mode() == mode {
            return;
        }
        self.state.update(cx, |state, cx| {
            if content_changed && let Some(files) = files {
                state.set_files(files, cx);
            }
            if state.mode() != mode {
                state.set_mode(mode, cx);
            }
            if theme_changed {
                state.set_syntax_highlighter(make_diff_highlighter(theme.clone()), cx);
            }
        });
        if content_changed {
            self.fingerprint = fingerprint;
            self.rows = rows;
        }
        self.theme = theme;
    }
}

pub(super) fn render_diff_block(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let theme = ctx.theme;
    let wrap = node.p.get("wrap").and_then(Value::as_bool).unwrap_or(true);
    if let Some(cached) = ctx.store.diff_view(surface_id, &node.id) {
        let rows = cached.rows().clamp(2, MAX_INLINE_DIFF_ROWS) as f32;
        let height = rems(rows * DIFF_ROW_HEIGHT_REMS + DIFF_HEADER_HEIGHT_REMS);
        let el = div()
            .id(elem_id)
            .test_support()
            .w_full()
            .h(height)
            .rounded_sm()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .child(
                Diff::new(cached.state())
                    .line_number(true)
                    .syntax_highlight(true)
                    .header_visible(true)
                    .sticky_header(false)
                    .soft_wrap(wrap),
            );
        return super::menu::with_node_context_menu(el, surface_id, node, ctx);
    }

    let raw = node
        .p
        .get("text")
        .or_else(|| node.p.get("diff"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let lines = highlight_code_lines_cached("diff", raw, &theme.highlight_theme);
    let mut body = div()
        .id(elem_id)
        .test_support()
        .w_full()
        .p_2()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary.opacity(0.4))
        .font_family(lyrel_ui_base::presentation::editor_font_family(cx))
        .text_xs()
        .text_color(theme.foreground)
        .flex()
        .flex_col();
    for (ix, line) in raw.lines().take(200).enumerate() {
        body = body.child(highlighted_line(line, lines.get(ix).map(Vec::as_slice)));
    }
    super::menu::with_node_context_menu(body, surface_id, node, ctx)
}
