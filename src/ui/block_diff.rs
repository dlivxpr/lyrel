//! Git, multi-file commit snapshot, intraline word-diff, and `lyrel-content-diff`
//! multimodal Diff Block renderer (Code, AST Content-Aware, Picture, SVG, PDF/Archive/Font)
//! hosted natively inside `BlockView::Diff` (ADR-0012 / ADR-0014).

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClipboardItem, ElementId, FontWeight, HighlightStyle, InteractiveElement as _,
    MouseButton, RenderImage, SharedString, StatefulInteractiveElement as _, StyledText, Window,
    combine_highlights, div, img, prelude::*, px, rems,
};
use lyrel_content_diff::non_text::{
    ContainerKind, ContentContainer, ContentDiff, ContentNotice, MemberStatus,
    compare_non_text_owned,
};
use lyrel_content_diff::picture::{Picture, PictureMagnitude};
use lyrel_content_diff::svg::{SourceDiff, compare_source};
use lyrel_foundation::core::config::DiffViewMode;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};
use smallvec::SmallVec;

use crate::ui::document_column::{
    glyph_content, glyph_split, glyph_unified, switch_cell, switch_ink, switch_track,
};

#[derive(Clone, Debug)]
pub(crate) struct DiffSplitRow {
    pub(crate) old_line: Option<usize>,
    pub(crate) old_text: String,
    pub(crate) old_changed: bool,
    pub(crate) old_word_ranges: Vec<Range<usize>>,
    pub(crate) new_line: Option<usize>,
    pub(crate) new_text: String,
    pub(crate) new_changed: bool,
    pub(crate) new_word_ranges: Vec<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnifiedKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug)]
pub(crate) struct DiffUnifiedRow {
    pub(crate) kind: UnifiedKind,
    pub(crate) old_line: Option<usize>,
    pub(crate) new_line: Option<usize>,
    pub(crate) text: String,
    pub(crate) word_ranges: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
pub(crate) struct DiffHunk {
    pub(crate) header: String,
    pub(crate) split_rows: Vec<DiffSplitRow>,
    pub(crate) unified_rows: Vec<DiffUnifiedRow>,
}

impl DiffHunk {
    /// Formats this hunk as a standard unified diff fragment (`@@ ... @@\n...`)
    /// compatible with `PatchEdit::UnifiedDiff`.
    pub(crate) fn to_hunk_diff_body(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.header);
        out.push('\n');
        for row in &self.unified_rows {
            let prefix = match row.kind {
                UnifiedKind::Context => ' ',
                UnifiedKind::Added => '+',
                UnifiedKind::Removed => '-',
            };
            out.push(prefix);
            out.push_str(&row.text);
            out.push('\n');
        }
        out
    }

    /// Formats this hunk as a git-applicable unified patch for `rel_path`.
    pub(crate) fn to_unified_patch(&self, rel_path: &str) -> String {
        let norm = rel_path.replace('\\', "/");
        format!("--- a/{norm}\n+++ b/{norm}\n{}", self.to_hunk_diff_body())
    }

    /// Reverts just this hunk inside `modified`, restoring the hunk's removed lines
    /// and stripping its added lines. Returns `None` if the hunk bounds do not match.
    pub(crate) fn revert_in_modified(&self, modified: &str) -> Option<String> {
        let trailing_newline = modified.ends_with('\n');
        let line_sep = if modified.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let mod_lines: Vec<&str> = modified.lines().collect();
        let (new_start_1, new_count) = parse_hunk_new_range(&self.header)?;
        let start_idx = if new_count == 0 {
            new_start_1.min(mod_lines.len())
        } else {
            new_start_1.checked_sub(1)?
        };
        let end_idx = start_idx.checked_add(new_count)?;
        if end_idx > mod_lines.len() {
            return None;
        }
        let mut replacement: Vec<&str> = Vec::new();
        for row in &self.unified_rows {
            match row.kind {
                UnifiedKind::Context | UnifiedKind::Removed => {
                    replacement.push(row.text.as_str());
                }
                UnifiedKind::Added => {}
            }
        }
        let mut rebuilt: Vec<&str> =
            Vec::with_capacity(mod_lines.len().saturating_sub(new_count) + replacement.len());
        rebuilt.extend_from_slice(&mod_lines[..start_idx]);
        rebuilt.extend(replacement);
        rebuilt.extend_from_slice(&mod_lines[end_idx..]);
        let mut out = rebuilt.join(line_sep);
        if trailing_newline && !out.is_empty() {
            out.push_str(line_sep);
        }
        Some(out)
    }
}

fn parse_hunk_new_range(header: &str) -> Option<(usize, usize)> {
    let plus = header.find('+')?;
    let rest = &header[plus + 1..];
    let end = rest.find(' ')?;
    let spec = &rest[..end];
    if let Some((start, count)) = spec.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((spec.parse().ok()?, 1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StructuredOpKind {
    Insert,
    Delete,
    Update,
    Move,
}

#[derive(Clone, Debug)]
pub(crate) struct StructuredChangeItem {
    pub(crate) kind: StructuredOpKind,
    pub(crate) declaration: Option<String>,
    pub(crate) old_line: Option<usize>,
    pub(crate) old_snippet: Option<String>,
    pub(crate) new_line: Option<usize>,
    pub(crate) new_snippet: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PictureDisplayMode {
    #[default]
    SideBySide,
    OnionBlend,
    Heatmap,
}

#[derive(Clone)]
pub(crate) struct RenderedPictureDiff {
    pub(crate) dimensions: (u32, u32),
    pub(crate) before_dims: Option<(u32, u32)>,
    pub(crate) after_dims: Option<(u32, u32)>,
    pub(crate) format_label: String,
    pub(crate) changed_pixels: u32,
    pub(crate) compared_pixels: u32,
    pub(crate) region_count: u32,
    pub(crate) magnitude: PictureMagnitude,
    pub(crate) before_img: Option<Arc<RenderImage>>,
    pub(crate) after_img: Option<Arc<RenderImage>>,
    pub(crate) onion_img: Option<Arc<RenderImage>>,
    pub(crate) heatmap_img: Option<Arc<RenderImage>>,
}

impl std::fmt::Debug for RenderedPictureDiff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedPictureDiff")
            .field("dimensions", &self.dimensions)
            .field("format_label", &self.format_label)
            .field("changed_pixels", &self.changed_pixels)
            .field("magnitude", &self.magnitude)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) enum RichDiffPayload {
    Text,
    Svg {
        visual: Option<RenderedPictureDiff>,
        #[allow(dead_code)]
        failure_note: Option<String>,
    },
    Picture(RenderedPictureDiff),
    Container(Box<ContentContainer>),
    Binary {
        before_bytes: Option<usize>,
        after_bytes: Option<usize>,
    },
    Notice(ContentNotice),
}

type HighlightCache = Option<(
    String,
    Option<Vec<Vec<(Range<usize>, HighlightStyle)>>>,
    Option<Vec<Vec<(Range<usize>, HighlightStyle)>>>,
)>;

#[derive(Clone, Debug)]
pub(crate) struct DiffFileEntry {
    pub(crate) file_path: String,
    pub(crate) orig_path: Option<String>,
    pub(crate) staged: bool,
    pub(crate) status_badge: char,
    pub(crate) language: Option<&'static str>,
    pub(crate) original_text: String,
    pub(crate) modified_text: String,
    pub(crate) hunks: Vec<DiffHunk>,
    pub(crate) added: usize,
    pub(crate) removed: usize,
    pub(crate) structural_changes: usize,
    pub(crate) magnitude_label: Option<String>,
    pub(crate) structured_ops: Vec<StructuredChangeItem>,
    pub(crate) payload: RichDiffPayload,
    pub(crate) collapsed: Arc<Mutex<bool>>,
    pub(crate) picture_mode: Arc<Mutex<PictureDisplayMode>>,
    pub(crate) svg_show_markup: Arc<Mutex<bool>>,
    highlight_cache: Arc<Mutex<HighlightCache>>,
}

impl DiffFileEntry {
    pub(crate) fn from_texts(
        file_path: String,
        orig_path: Option<String>,
        staged: bool,
        status_badge: char,
        original_text: String,
        modified_text: String,
    ) -> Self {
        let language = lyrel_content_diff::language_for_path(&file_path);
        let (structural_changes, magnitude_label, structured_ops) =
            compute_structured_ops(language, &original_text, &modified_text);
        let (hunks, added, removed) = compute_hunks(&original_text, &modified_text);
        Self {
            file_path,
            orig_path,
            staged,
            status_badge,
            language,
            original_text,
            modified_text,
            hunks,
            added,
            removed,
            structural_changes,
            magnitude_label,
            structured_ops,
            payload: RichDiffPayload::Text,
            collapsed: Arc::new(Mutex::new(false)),
            picture_mode: Arc::new(Mutex::new(PictureDisplayMode::SideBySide)),
            svg_show_markup: Arc::new(Mutex::new(false)),
            highlight_cache: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn from_bytes(
        file_path: String,
        orig_path: Option<String>,
        staged: bool,
        status_badge: char,
        mut old_bytes: Vec<u8>,
        mut new_bytes: Vec<u8>,
    ) -> Self {
        if let Some(non_text) = compare_non_text_owned(&mut old_bytes, &mut new_bytes) {
            let payload = match non_text {
                ContentDiff::Picture(pic) => RichDiffPayload::Picture(render_picture(&pic)),
                ContentDiff::Animation(anim) => RichDiffPayload::Notice(match anim.magnitude() {
                    PictureMagnitude::Invisible => ContentNotice::UnknownBinary,
                    _ => ContentNotice::UnknownBinary,
                }),
                ContentDiff::Container(container) => RichDiffPayload::Container(container),
                ContentDiff::Binary(sizes) => RichDiffPayload::Binary {
                    before_bytes: sizes.before,
                    after_bytes: sizes.after,
                },
                ContentDiff::Notice(notice) => RichDiffPayload::Notice(notice),
                ContentDiff::Code(code) => {
                    return Self::from_texts(
                        file_path,
                        orig_path,
                        staged,
                        status_badge,
                        code.before,
                        code.after,
                    );
                }
            };
            return Self {
                file_path,
                orig_path,
                staged,
                status_badge,
                language: None,
                original_text: String::new(),
                modified_text: String::new(),
                hunks: Vec::new(),
                added: 0,
                removed: 0,
                structural_changes: 0,
                magnitude_label: None,
                structured_ops: Vec::new(),
                payload,
                collapsed: Arc::new(Mutex::new(false)),
                picture_mode: Arc::new(Mutex::new(PictureDisplayMode::SideBySide)),
                svg_show_markup: Arc::new(Mutex::new(false)),
                highlight_cache: Arc::new(Mutex::new(None)),
            };
        }

        let old_path_ref = orig_path.as_deref().unwrap_or(&file_path).to_owned();
        if (file_path.to_ascii_lowercase().ends_with(".svg")
            || old_path_ref.to_ascii_lowercase().ends_with(".svg"))
            && let Ok(SourceDiff::Svg(svg_diff)) = compare_source(
                &old_path_ref,
                &file_path,
                old_bytes.clone(),
                new_bytes.clone(),
            )
        {
            let (_decoded, visual_res) = svg_diff.into_parts();
            let orig_str = String::from_utf8_lossy(&old_bytes).into_owned();
            let mod_str = String::from_utf8_lossy(&new_bytes).into_owned();
            let mut entry = Self::from_texts(
                file_path,
                orig_path,
                staged,
                status_badge,
                orig_str,
                mod_str,
            );
            let (visual, failure_note) = match visual_res {
                Ok(pic) => (Some(render_picture(&pic)), None),
                Err(fail) => (None, Some(format!("{fail:?}"))),
            };
            entry.payload = RichDiffPayload::Svg {
                visual,
                failure_note,
            };
            return entry;
        }

        let is_binary = old_bytes.iter().take(8192).any(|&b| b == 0)
            || new_bytes.iter().take(8192).any(|&b| b == 0);
        if is_binary {
            return Self {
                file_path,
                orig_path,
                staged,
                status_badge,
                language: None,
                original_text: String::new(),
                modified_text: String::new(),
                hunks: Vec::new(),
                added: 0,
                removed: 0,
                structural_changes: 0,
                magnitude_label: None,
                structured_ops: Vec::new(),
                payload: RichDiffPayload::Binary {
                    before_bytes: (!old_bytes.is_empty()).then_some(old_bytes.len()),
                    after_bytes: (!new_bytes.is_empty()).then_some(new_bytes.len()),
                },
                collapsed: Arc::new(Mutex::new(false)),
                picture_mode: Arc::new(Mutex::new(PictureDisplayMode::SideBySide)),
                svg_show_markup: Arc::new(Mutex::new(false)),
                highlight_cache: Arc::new(Mutex::new(None)),
            };
        }

        let orig_text = String::from_utf8_lossy(&old_bytes).into_owned();
        let mod_text = String::from_utf8_lossy(&new_bytes).into_owned();
        Self::from_texts(
            file_path,
            orig_path,
            staged,
            status_badge,
            orig_text,
            mod_text,
        )
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct DiffBlockViewState {
    pub(crate) repo_root: PathBuf,
    pub(crate) commit_title: Option<String>,
    pub(crate) files: Vec<DiffFileEntry>,
    pub(crate) active_file_index: Arc<Mutex<usize>>,
    pub(crate) file_path: String,
    pub(crate) staged: bool,
    pub(crate) status_badge: char,
    pub(crate) language: Option<&'static str>,
    pub(crate) original_text: String,
    pub(crate) modified_text: String,
    pub(crate) hunks: Vec<DiffHunk>,
    pub(crate) added: usize,
    pub(crate) removed: usize,
    pub(crate) structural_changes: usize,
    pub(crate) magnitude_label: Option<String>,
    pub(crate) structured_ops: Vec<StructuredChangeItem>,
    pub(crate) collapsed: bool,
}

impl DiffBlockViewState {
    pub(crate) fn set_file_staged(&mut self, file_path: &str, staged: bool) {
        if self.file_path == file_path {
            self.staged = staged;
        }
        for entry in &mut self.files {
            if entry.file_path == file_path {
                entry.staged = staged;
            }
        }
    }

    pub(crate) fn from_texts(
        repo_root: PathBuf,
        file_path: String,
        staged: bool,
        status_badge: char,
        original_text: String,
        modified_text: String,
    ) -> Self {
        let entry = DiffFileEntry::from_texts(
            file_path,
            None,
            staged,
            status_badge,
            original_text,
            modified_text,
        );
        Self::from_files(repo_root, None, vec![entry], 0)
    }

    pub(crate) fn from_files(
        repo_root: PathBuf,
        commit_title: Option<String>,
        files: Vec<DiffFileEntry>,
        active_file_index: usize,
    ) -> Self {
        let idx = active_file_index.min(files.len().saturating_sub(1));
        let primary = files.get(idx).cloned().unwrap_or_else(|| {
            DiffFileEntry::from_texts(
                String::new(),
                None,
                false,
                'M',
                String::new(),
                String::new(),
            )
        });
        let total_added: usize = files.iter().map(|f| f.added).sum();
        let total_removed: usize = files.iter().map(|f| f.removed).sum();
        Self {
            repo_root,
            commit_title,
            files,
            active_file_index: Arc::new(Mutex::new(idx)),
            file_path: primary.file_path,
            staged: primary.staged,
            status_badge: primary.status_badge,
            language: primary.language,
            original_text: primary.original_text,
            modified_text: primary.modified_text,
            hunks: primary.hunks,
            added: total_added,
            removed: total_removed,
            structural_changes: primary.structural_changes,
            magnitude_label: primary.magnitude_label,
            structured_ops: primary.structured_ops,
            collapsed: false,
        }
    }

    pub(crate) fn absolute_path(&self) -> PathBuf {
        self.repo_root.join(&self.file_path)
    }
}

fn rgba_to_render_image(width: u32, height: u32, rgba: &[u8]) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || rgba.len() != (width as usize).checked_mul(height as usize)? * 4
    {
        return None;
    }
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    let img_buf = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(
        image::Frame::new(img_buf),
        1,
    ))))
}

fn render_picture(pic: &Picture) -> RenderedPictureDiff {
    let (w, h) = pic.dimensions();
    let before_img = pic
        .before()
        .and_then(|s| rgba_to_render_image(w, h, s.rgba()));
    let after_img = pic
        .after()
        .and_then(|s| rgba_to_render_image(w, h, s.rgba()));
    let onion_img = if let (Some(b), Some(a)) = (pic.before(), pic.after()) {
        let mut blended = Vec::with_capacity(b.rgba().len());
        for (bp, ap) in b
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(a.rgba().as_chunks::<4>().0.iter())
        {
            blended.push(((u16::from(bp[0]) + u16::from(ap[0])) / 2) as u8);
            blended.push(((u16::from(bp[1]) + u16::from(ap[1])) / 2) as u8);
            blended.push(((u16::from(bp[2]) + u16::from(ap[2])) / 2) as u8);
            blended.push(bp[3].max(ap[3]));
        }
        rgba_to_render_image(w, h, &blended)
    } else {
        None
    };
    let heatmap_img =
        if !pic.heatmap().is_empty() && pic.heatmap().len() == (w as usize * h as usize) {
            let base = pic.after().or_else(|| pic.before()).map(|s| s.rgba());
            let mut hm_rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
            for (i, &delta) in pic.heatmap().iter().enumerate() {
                if delta > 8 {
                    let intensity = delta.max(96);
                    hm_rgba.extend_from_slice(&[255, 48, 72, intensity]);
                } else if let Some(b) = base {
                    let off = i * 4;
                    let lum = ((u16::from(b[off]) + u16::from(b[off + 1]) + u16::from(b[off + 2]))
                        / 3) as u8;
                    hm_rgba.extend_from_slice(&[lum, lum, lum, (b[off + 3] / 3).max(28)]);
                } else {
                    hm_rgba.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
            rgba_to_render_image(w, h, &hm_rgba)
        } else {
            None
        };
    let format_label = pic
        .after()
        .or_else(|| pic.before())
        .map(|s| s.format().label().to_owned())
        .unwrap_or_else(|| "Image".to_owned());
    let stats = pic.stats();
    RenderedPictureDiff {
        dimensions: (w, h),
        before_dims: pic.before().map(|s| s.original_dimensions()),
        after_dims: pic.after().map(|s| s.original_dimensions()),
        format_label,
        changed_pixels: stats.changed,
        compared_pixels: stats.compared,
        region_count: stats.region_count,
        magnitude: pic.magnitude(),
        before_img,
        after_img,
        onion_img,
        heatmap_img,
    }
}

fn line_number_at_byte(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    text.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn slice_safe(text: &str, start: usize, end: usize) -> String {
    let mut s = start.min(text.len());
    let mut e = end.min(text.len());
    while s > 0 && !text.is_char_boundary(s) {
        s -= 1;
    }
    while e < text.len() && !text.is_char_boundary(e) {
        e += 1;
    }
    if s >= e {
        return String::new();
    }
    let raw = &text[s..e];
    let lines: Vec<&str> = raw.lines().take(12).collect();
    let mut out = lines.join("\n");
    if raw.lines().count() > 12 {
        out.push_str("\n…");
    }
    out
}

fn line_slice(lines: &[&str], start_1: usize, end_1: usize, max_lines: usize) -> String {
    if lines.is_empty() || start_1 == 0 || end_1 < start_1 {
        return String::new();
    }
    let s = start_1.saturating_sub(1).min(lines.len().saturating_sub(1));
    let e = end_1.min(lines.len());
    if s >= e {
        return String::new();
    }
    let slice = &lines[s..e];
    let mut out = slice
        .iter()
        .take(max_lines)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if slice.len() > max_lines {
        out.push_str("\n…");
    }
    out
}

fn merge_line_span(
    existing: Option<(usize, usize)>,
    incoming: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    match (existing, incoming) {
        (Some((a1, a2)), Some((b1, b2))) => Some((a1.min(b1), a2.max(b2))),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn spans_near(a: Option<(usize, usize)>, b: Option<(usize, usize)>, gap: usize) -> bool {
    match (a, b) {
        (Some((a1, a2)), Some((b1, b2))) => {
            b1 <= a2.saturating_add(gap) && a1 <= b2.saturating_add(gap)
        }
        _ => false,
    }
}

fn compute_structured_ops(
    language: Option<&'static str>,
    original_text: &str,
    modified_text: &str,
) -> (usize, Option<String>, Vec<StructuredChangeItem>) {
    let mut structural_changes = 0usize;
    let mut magnitude_label = None;
    let mut structured_ops = Vec::new();
    let is_zh = current_language_code() == "zh-CN";
    if let Some(lang) = language
        && let Ok(diff) = lyrel_content_diff::structured_diff(
            lang,
            original_text,
            modified_text,
            lyrel_content_diff::PaintingPreset::default(),
        )
    {
        magnitude_label = Some(
            match (diff.magnitude, is_zh) {
                (lyrel_content_diff::ChangeMagnitude::Unchanged, true) => "无实质变化",
                (lyrel_content_diff::ChangeMagnitude::Unchanged, false) => "Unchanged",
                (lyrel_content_diff::ChangeMagnitude::LineEndingOnly, true) => "仅换行符变化",
                (lyrel_content_diff::ChangeMagnitude::LineEndingOnly, false) => "Line endings only",
                (lyrel_content_diff::ChangeMagnitude::WhitespaceOnly, true) => "仅空白字符变化",
                (lyrel_content_diff::ChangeMagnitude::WhitespaceOnly, false) => "Whitespace only",
                (lyrel_content_diff::ChangeMagnitude::CommentOnly, true) => "仅注释变化",
                (lyrel_content_diff::ChangeMagnitude::CommentOnly, false) => "Comments only",
                (lyrel_content_diff::ChangeMagnitude::FormattingOnly, true) => "仅格式变化",
                (lyrel_content_diff::ChangeMagnitude::FormattingOnly, false) => "Formatting only",
                (lyrel_content_diff::ChangeMagnitude::MoveOnly, true) => "仅代码移动",
                (lyrel_content_diff::ChangeMagnitude::MoveOnly, false) => "Moved only",
                (lyrel_content_diff::ChangeMagnitude::Edited, true) => "语义/结构修改",
                (lyrel_content_diff::ChangeMagnitude::Edited, false) => "Semantic edit",
            }
            .to_string(),
        );
        struct GroupedOp {
            kind: StructuredOpKind,
            declaration: Option<String>,
            old_span: Option<(usize, usize)>,
            new_span: Option<(usize, usize)>,
        }
        let decl_header = |src: &str, d: Option<lyrel_content_diff::ByteRange>| {
            d.map(|r| {
                slice_safe(src, r.start, r.end)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string()
            })
            .filter(|s| !s.is_empty())
        };
        let byte_lines = |src: &str, r: lyrel_content_diff::ByteRange| -> (usize, usize) {
            let s = line_number_at_byte(src, r.start);
            let e = line_number_at_byte(src, r.end.saturating_sub(1).max(r.start));
            (s, e.max(s))
        };
        let mut groups: Vec<GroupedOp> = Vec::new();
        for op in diff.operations {
            let (kind, decl, old_span, new_span, is_blank_token) = match op {
                lyrel_content_diff::DiffOperation::Insert { new } => {
                    let tok = slice_safe(modified_text, new.range.start, new.range.end);
                    (
                        StructuredOpKind::Insert,
                        decl_header(modified_text, new.declaration),
                        None,
                        Some(byte_lines(modified_text, new.range)),
                        tok.trim().is_empty(),
                    )
                }
                lyrel_content_diff::DiffOperation::Delete { old } => {
                    let tok = slice_safe(original_text, old.range.start, old.range.end);
                    (
                        StructuredOpKind::Delete,
                        decl_header(original_text, old.declaration),
                        Some(byte_lines(original_text, old.range)),
                        None,
                        tok.trim().is_empty(),
                    )
                }
                lyrel_content_diff::DiffOperation::Update { old, new } => {
                    let decl = decl_header(modified_text, new.declaration)
                        .or_else(|| decl_header(original_text, old.declaration));
                    (
                        StructuredOpKind::Update,
                        decl,
                        Some(byte_lines(original_text, old.range)),
                        Some(byte_lines(modified_text, new.range)),
                        false,
                    )
                }
                lyrel_content_diff::DiffOperation::Move { old, new } => {
                    let decl = decl_header(modified_text, new.declaration)
                        .or_else(|| decl_header(original_text, old.declaration));
                    (
                        StructuredOpKind::Move,
                        decl,
                        Some(byte_lines(original_text, old.range)),
                        Some(byte_lines(modified_text, new.range)),
                        false,
                    )
                }
            };
            if is_blank_token && decl.is_none() {
                continue;
            }
            let merged = groups.last_mut().is_some_and(|last| {
                let same_decl = decl.is_some() && last.declaration == decl;
                let near = spans_near(last.old_span, old_span, 2)
                    || spans_near(last.new_span, new_span, 2);
                if same_decl || (last.declaration == decl && near && last.kind == kind) {
                    last.old_span = merge_line_span(last.old_span, old_span);
                    last.new_span = merge_line_span(last.new_span, new_span);
                    if last.kind != kind
                        && !matches!(last.kind, StructuredOpKind::Move)
                        && !matches!(kind, StructuredOpKind::Move)
                    {
                        last.kind = StructuredOpKind::Update;
                    }
                    true
                } else {
                    false
                }
            });
            if !merged && !is_blank_token {
                groups.push(GroupedOp {
                    kind,
                    declaration: decl,
                    old_span,
                    new_span,
                });
            }
        }
        let orig_lines: Vec<&str> = original_text.lines().collect();
        let mod_lines: Vec<&str> = modified_text.lines().collect();
        for group in groups.into_iter().take(80) {
            let old_snippet = group
                .old_span
                .map(|(s, e)| line_slice(&orig_lines, s, e, 24))
                .filter(|s| !s.trim().is_empty());
            let new_snippet = group
                .new_span
                .map(|(s, e)| line_slice(&mod_lines, s, e, 24))
                .filter(|s| !s.trim().is_empty());
            if old_snippet.is_none() && new_snippet.is_none() {
                continue;
            }
            structured_ops.push(StructuredChangeItem {
                kind: group.kind,
                declaration: group.declaration,
                old_line: group.old_span.map(|(s, _)| s),
                old_snippet,
                new_line: group.new_span.map(|(s, _)| s),
                new_snippet,
            });
        }
        structural_changes = structured_ops.len();
    }
    (structural_changes, magnitude_label, structured_ops)
}

fn intraline_word_ranges(old_line: &str, new_line: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let ops = lyrel_content_diff::patch_word_changes(old_line, new_line);
    if ops.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut old_r = Vec::new();
    let mut new_r = Vec::new();
    for op in ops {
        match op {
            lyrel_content_diff::DiffOperation::Delete { old } => {
                if old.range.start < old.range.end {
                    old_r.push(old.range.start..old.range.end.min(old_line.len()));
                }
            }
            lyrel_content_diff::DiffOperation::Insert { new } => {
                if new.range.start < new.range.end {
                    new_r.push(new.range.start..new.range.end.min(new_line.len()));
                }
            }
            lyrel_content_diff::DiffOperation::Update { old, new }
            | lyrel_content_diff::DiffOperation::Move { old, new } => {
                if old.range.start < old.range.end {
                    old_r.push(old.range.start..old.range.end.min(old_line.len()));
                }
                if new.range.start < new.range.end {
                    new_r.push(new.range.start..new.range.end.min(new_line.len()));
                }
            }
        }
    }
    old_r.sort_by_key(|r| r.start);
    new_r.sort_by_key(|r| r.start);
    (old_r, new_r)
}

fn compute_hunks(original: &str, modified: &str) -> (Vec<DiffHunk>, usize, usize) {
    let old_lines: Vec<&str> = original.lines().collect();
    let new_lines: Vec<&str> = modified.lines().collect();
    let equal_ranges = lyrel_content_diff::aligned_lines(&old_lines, &new_lines);

    #[derive(Clone)]
    struct Segment {
        old_start: usize,
        old_end: usize,
        new_start: usize,
        new_end: usize,
        equal: bool,
    }
    let mut segs: Vec<Segment> = Vec::new();
    let mut o_pos = 0usize;
    let mut n_pos = 0usize;
    let mut total_added = 0usize;
    let mut total_removed = 0usize;

    for (eq_o, eq_n) in equal_ranges {
        if o_pos < eq_o.start || n_pos < eq_n.start {
            total_removed += eq_o.start.saturating_sub(o_pos);
            total_added += eq_n.start.saturating_sub(n_pos);
            segs.push(Segment {
                old_start: o_pos,
                old_end: eq_o.start,
                new_start: n_pos,
                new_end: eq_n.start,
                equal: false,
            });
        }
        if !eq_o.is_empty() {
            segs.push(Segment {
                old_start: eq_o.start,
                old_end: eq_o.end,
                new_start: eq_n.start,
                new_end: eq_n.end,
                equal: true,
            });
        }
        o_pos = eq_o.end;
        n_pos = eq_n.end;
    }
    if o_pos < old_lines.len() || n_pos < new_lines.len() {
        total_removed += old_lines.len().saturating_sub(o_pos);
        total_added += new_lines.len().saturating_sub(n_pos);
        segs.push(Segment {
            old_start: o_pos,
            old_end: old_lines.len(),
            new_start: n_pos,
            new_end: new_lines.len(),
            equal: false,
        });
    }

    const CTX: usize = 3;
    let mut hunks: Vec<DiffHunk> = Vec::new();
    let mut cur_split: Vec<DiffSplitRow> = Vec::new();
    let mut cur_unified: Vec<DiffUnifiedRow> = Vec::new();
    let mut hunk_o_start: Option<usize> = None;
    let mut hunk_n_start: Option<usize> = None;
    let mut hunk_o_end: usize = 0;
    let mut hunk_n_end: usize = 0;

    let flush_hunk = |hunks: &mut Vec<DiffHunk>,
                      cur_split: &mut Vec<DiffSplitRow>,
                      cur_unified: &mut Vec<DiffUnifiedRow>,
                      hunk_o_start: &mut Option<usize>,
                      hunk_n_start: &mut Option<usize>,
                      hunk_o_end: usize,
                      hunk_n_end: usize| {
        if cur_split.is_empty() && cur_unified.is_empty() {
            return;
        }
        let os = hunk_o_start.take().unwrap_or(0);
        let ns = hunk_n_start.take().unwrap_or(0);
        let oc = hunk_o_end.saturating_sub(os);
        let nc = hunk_n_end.saturating_sub(ns);
        let header = format!(
            "@@ -{},{} +{},{} @@",
            if oc == 0 { os } else { os + 1 },
            oc,
            if nc == 0 { ns } else { ns + 1 },
            nc
        );
        hunks.push(DiffHunk {
            header,
            split_rows: std::mem::take(cur_split),
            unified_rows: std::mem::take(cur_unified),
        });
    };

    let seg_count = segs.len();
    for (idx, seg) in segs.iter().enumerate() {
        if seg.equal {
            let len = seg.old_end - seg.old_start;
            let has_prev_edit = idx > 0;
            let has_next_edit = idx + 1 < seg_count;
            if !has_prev_edit && !has_next_edit {
                break;
            }
            if has_prev_edit && has_next_edit && len <= CTX * 2 {
                for k in 0..len {
                    let ol = seg.old_start + k;
                    let nl = seg.new_start + k;
                    hunk_o_start.get_or_insert(ol);
                    hunk_n_start.get_or_insert(nl);
                    hunk_o_end = ol + 1;
                    hunk_n_end = nl + 1;
                    let line = old_lines[ol].to_string();
                    cur_split.push(DiffSplitRow {
                        old_line: Some(ol + 1),
                        old_text: line.clone(),
                        old_changed: false,
                        old_word_ranges: Vec::new(),
                        new_line: Some(nl + 1),
                        new_text: line.clone(),
                        new_changed: false,
                        new_word_ranges: Vec::new(),
                    });
                    cur_unified.push(DiffUnifiedRow {
                        kind: UnifiedKind::Context,
                        old_line: Some(ol + 1),
                        new_line: Some(nl + 1),
                        text: line,
                        word_ranges: Vec::new(),
                    });
                }
            } else {
                if has_prev_edit {
                    let take_head = len.min(CTX);
                    for k in 0..take_head {
                        let ol = seg.old_start + k;
                        let nl = seg.new_start + k;
                        hunk_o_start.get_or_insert(ol);
                        hunk_n_start.get_or_insert(nl);
                        hunk_o_end = ol + 1;
                        hunk_n_end = nl + 1;
                        let line = old_lines[ol].to_string();
                        cur_split.push(DiffSplitRow {
                            old_line: Some(ol + 1),
                            old_text: line.clone(),
                            old_changed: false,
                            old_word_ranges: Vec::new(),
                            new_line: Some(nl + 1),
                            new_text: line.clone(),
                            new_changed: false,
                            new_word_ranges: Vec::new(),
                        });
                        cur_unified.push(DiffUnifiedRow {
                            kind: UnifiedKind::Context,
                            old_line: Some(ol + 1),
                            new_line: Some(nl + 1),
                            text: line,
                            word_ranges: Vec::new(),
                        });
                    }
                    flush_hunk(
                        &mut hunks,
                        &mut cur_split,
                        &mut cur_unified,
                        &mut hunk_o_start,
                        &mut hunk_n_start,
                        hunk_o_end,
                        hunk_n_end,
                    );
                }
                if has_next_edit {
                    let take_tail = len.min(CTX);
                    let start_k = len - take_tail;
                    for k in start_k..len {
                        let ol = seg.old_start + k;
                        let nl = seg.new_start + k;
                        hunk_o_start.get_or_insert(ol);
                        hunk_n_start.get_or_insert(nl);
                        hunk_o_end = ol + 1;
                        hunk_n_end = nl + 1;
                        let line = old_lines[ol].to_string();
                        cur_split.push(DiffSplitRow {
                            old_line: Some(ol + 1),
                            old_text: line.clone(),
                            old_changed: false,
                            old_word_ranges: Vec::new(),
                            new_line: Some(nl + 1),
                            new_text: line.clone(),
                            new_changed: false,
                            new_word_ranges: Vec::new(),
                        });
                        cur_unified.push(DiffUnifiedRow {
                            kind: UnifiedKind::Context,
                            old_line: Some(ol + 1),
                            new_line: Some(nl + 1),
                            text: line,
                            word_ranges: Vec::new(),
                        });
                    }
                }
            }
        } else {
            let old_len = seg.old_end - seg.old_start;
            let new_len = seg.new_end - seg.new_start;
            hunk_o_start.get_or_insert(seg.old_start);
            if old_len > 0 {
                hunk_o_end = seg.old_end;
            } else {
                hunk_o_end = hunk_o_end.max(seg.old_start);
            }
            hunk_n_start.get_or_insert(seg.new_start);
            if new_len > 0 {
                hunk_n_end = seg.new_end;
            } else {
                hunk_n_end = hunk_n_end.max(seg.new_start);
            }
            let max_rows = old_len.max(new_len);
            let mut paired_old_words: Vec<Vec<Range<usize>>> = vec![Vec::new(); old_len];
            let mut paired_new_words: Vec<Vec<Range<usize>>> = vec![Vec::new(); new_len];
            let pair_count = old_len.min(new_len);
            for k in 0..pair_count {
                let (ow, nw) = intraline_word_ranges(
                    old_lines[seg.old_start + k],
                    new_lines[seg.new_start + k],
                );
                paired_old_words[k] = ow;
                paired_new_words[k] = nw;
            }
            for k in 0..max_rows {
                let (ol, ot, oc, ow) = if k < old_len {
                    (
                        Some(seg.old_start + k + 1),
                        old_lines[seg.old_start + k].to_string(),
                        true,
                        paired_old_words[k].clone(),
                    )
                } else {
                    (None, String::new(), false, Vec::new())
                };
                let (nl, nt, nc, nw) = if k < new_len {
                    (
                        Some(seg.new_start + k + 1),
                        new_lines[seg.new_start + k].to_string(),
                        true,
                        paired_new_words[k].clone(),
                    )
                } else {
                    (None, String::new(), false, Vec::new())
                };
                cur_split.push(DiffSplitRow {
                    old_line: ol,
                    old_text: ot,
                    old_changed: oc,
                    old_word_ranges: ow,
                    new_line: nl,
                    new_text: nt,
                    new_changed: nc,
                    new_word_ranges: nw,
                });
            }
            for (k, word_ranges) in paired_old_words.into_iter().enumerate() {
                cur_unified.push(DiffUnifiedRow {
                    kind: UnifiedKind::Removed,
                    old_line: Some(seg.old_start + k + 1),
                    new_line: None,
                    text: old_lines[seg.old_start + k].to_string(),
                    word_ranges,
                });
            }
            for (k, word_ranges) in paired_new_words.into_iter().enumerate() {
                cur_unified.push(DiffUnifiedRow {
                    kind: UnifiedKind::Added,
                    old_line: None,
                    new_line: Some(seg.new_start + k + 1),
                    text: new_lines[seg.new_start + k].to_string(),
                    word_ranges,
                });
            }
        }
    }
    flush_hunk(
        &mut hunks,
        &mut cur_split,
        &mut cur_unified,
        &mut hunk_o_start,
        &mut hunk_n_start,
        hunk_o_end,
        hunk_n_end,
    );
    (hunks, total_added, total_removed)
}

fn styled_code_line_with_words(
    text: &str,
    spans: Option<&Vec<(Range<usize>, HighlightStyle)>>,
    word_ranges: &[Range<usize>],
    word_bg: Option<gpui_kit::Hsla>,
) -> AnyElement {
    let display = if text.is_empty() {
        " ".to_string()
    } else {
        text.replace('\t', "    ")
    };
    if text.contains('\t') {
        return div().child(display).into_any_element();
    }
    let syntax_clamped: Vec<(Range<usize>, HighlightStyle)> = spans
        .map(|sp| {
            sp.iter()
                .filter_map(|(r, s)| {
                    let start = r.start.min(display.len());
                    let end = r.end.min(display.len());
                    (start < end).then_some((start..end, *s))
                })
                .collect()
        })
        .unwrap_or_default();
    let word_clamped: Vec<(Range<usize>, HighlightStyle)> = if let Some(bg) = word_bg {
        word_ranges
            .iter()
            .filter_map(|r| {
                let start = r.start.min(display.len());
                let end = r.end.min(display.len());
                (start < end).then_some((
                    start..end,
                    HighlightStyle {
                        background_color: Some(bg),
                        ..Default::default()
                    },
                ))
            })
            .collect()
    } else {
        Vec::new()
    };
    let merged: Vec<(Range<usize>, HighlightStyle)> =
        combine_highlights(word_clamped, syntax_clamped).collect();
    if !merged.is_empty() {
        return StyledText::new(SharedString::from(display))
            .with_highlights(merged)
            .into_any_element();
    }
    div().child(display).into_any_element()
}

pub(crate) struct DiffBlockCallbacks {
    pub(crate) on_set_view_mode: Rc<dyn Fn(DiffViewMode, &mut Window, &mut App)>,
    pub(crate) on_open_file: Rc<dyn Fn(PathBuf, &mut Window, &mut App)>,
    pub(crate) on_stage_toggle: Rc<dyn Fn(String, bool, &mut Window, &mut App)>,
    pub(crate) on_discard_file: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub(crate) on_stage_hunk: Option<Rc<dyn Fn(String, bool, String, &mut Window, &mut App)>>,
    pub(crate) on_discard_hunk: Option<Rc<dyn Fn(String, usize, &mut Window, &mut App)>>,
    pub(crate) on_approve_hunk: Option<Rc<dyn Fn(String, String, &mut Window, &mut App)>>,
    pub(crate) on_close: Rc<dyn Fn(&mut Window, &mut App)>,
}

fn short_header_path(path: &str) -> String {
    if path.chars().count() <= 34 {
        return path.to_string();
    }
    let name = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path);
    let prefix: String = path.chars().take(16).collect();
    format!("{prefix}…{name}")
}

fn render_picture_card(
    file_ix: usize,
    pic: &RenderedPictureDiff,
    mode_cell: &Arc<Mutex<PictureDisplayMode>>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_zh = current_language_code() == "zh-CN";
    let cur_mode = mode_cell.lock().map(|g| *g).unwrap_or_default();
    let pct = if pic.compared_pixels > 0 {
        (pic.changed_pixels as f64 / pic.compared_pixels as f64) * 100.0
    } else {
        0.0
    };
    let mag_text = match (pic.magnitude, is_zh) {
        (PictureMagnitude::Invisible, true) => "像素完全一致",
        (PictureMagnitude::Invisible, false) => "Pixel-identical",
        (PictureMagnitude::Imperceptible, true) => "肉眼不可辨差异",
        (PictureMagnitude::Imperceptible, false) => "Imperceptible delta",
        (PictureMagnitude::Artifacts, true) => "压缩伪影级差异",
        (PictureMagnitude::Artifacts, false) => "Compression artifacts",
        (PictureMagnitude::Edited, true) => "局部图像编辑",
        (PictureMagnitude::Edited, false) => "Edited regions",
        (PictureMagnitude::Redrawn, true) => "大面积重绘",
        (PictureMagnitude::Redrawn, false) => "Redrawn",
        (PictureMagnitude::Replaced, true) => "图像完全替换",
        (PictureMagnitude::Replaced, false) => "Replaced",
    };

    let make_mode_btn = |id_suffix: &str, label: &str, target: PictureDisplayMode| {
        let cell = mode_cell.clone();
        let active = cur_mode == target;
        Button::new(ElementId::Name(SharedString::from(format!(
            "diff-pic-mode-{file_ix}-{id_suffix}"
        ))))
        .xsmall()
        .when(active, |b| b.primary())
        .when(!active, |b| b.ghost())
        .label(label.to_owned())
        .on_click(move |_, w, _cx| {
            if let Ok(mut g) = cell.lock() {
                *g = target;
            }
            w.refresh();
        })
    };

    let stats_bar = h_flex()
        .flex_none()
        .px_3()
        .py_1p5()
        .gap_3()
        .items_center()
        .justify_between()
        .bg(theme.secondary.opacity(0.45))
        .border_b_1()
        .border_color(theme.border.opacity(0.4))
        .text_xs()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(theme.primary.opacity(0.14))
                        .text_color(theme.primary)
                        .child(format!("{} · {}", pic.format_label, mag_text)),
                )
                .child(div().text_color(theme.muted_foreground).child(format!(
                    "{}×{} · {:.2}% ({} regions)",
                    pic.dimensions.0, pic.dimensions.1, pct, pic.region_count
                ))),
        )
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .child(make_mode_btn(
                    "side",
                    if is_zh {
                        "并排对比"
                    } else {
                        "Side-by-Side"
                    },
                    PictureDisplayMode::SideBySide,
                ))
                .when(pic.onion_img.is_some(), |d| {
                    d.child(make_mode_btn(
                        "onion",
                        if is_zh { "叠影 50%" } else { "Onion 50%" },
                        PictureDisplayMode::OnionBlend,
                    ))
                })
                .when(pic.heatmap_img.is_some(), |d| {
                    d.child(make_mode_btn(
                        "heat",
                        if is_zh {
                            "像素差异图"
                        } else {
                            "Pixel Diff"
                        },
                        PictureDisplayMode::Heatmap,
                    ))
                }),
        );

    let render_img_slot = |title: String, image_opt: Option<Arc<RenderImage>>| -> AnyElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .p_3()
            .gap_1p5()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border.opacity(0.5))
            .bg(theme.muted.opacity(0.25))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(if let Some(im) = image_opt {
                img(im).max_w(px(420.)).max_h(px(320.)).into_any_element()
            } else {
                div()
                    .py_8()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if is_zh {
                        "(无此侧图像)"
                    } else {
                        "(Not present)"
                    })
                    .into_any_element()
            })
            .into_any_element()
    };

    let body = match cur_mode {
        PictureDisplayMode::SideBySide => h_flex()
            .p_3()
            .gap_3()
            .items_start()
            .child(render_img_slot(
                format!(
                    "{} {}",
                    if is_zh { "修改前" } else { "Before" },
                    pic.before_dims
                        .map(|(w, h)| format!("({w}×{h})"))
                        .unwrap_or_default()
                ),
                pic.before_img.clone(),
            ))
            .child(render_img_slot(
                format!(
                    "{} {}",
                    if is_zh { "修改后" } else { "After" },
                    pic.after_dims
                        .map(|(w, h)| format!("({w}×{h})"))
                        .unwrap_or_default()
                ),
                pic.after_img.clone(),
            ))
            .into_any_element(),
        PictureDisplayMode::OnionBlend => div()
            .p_3()
            .child(render_img_slot(
                if is_zh {
                    "50% 叠影对齐预览".to_owned()
                } else {
                    "50% Onion Skin Overlay".to_owned()
                },
                pic.onion_img.clone().or_else(|| pic.after_img.clone()),
            ))
            .into_any_element(),
        PictureDisplayMode::Heatmap => div()
            .p_3()
            .child(render_img_slot(
                if is_zh {
                    "像素差异高亮热力图".to_owned()
                } else {
                    "Per-pixel Difference Heatmap".to_owned()
                },
                pic.heatmap_img.clone().or_else(|| pic.after_img.clone()),
            ))
            .into_any_element(),
    };

    v_flex()
        .flex_none()
        .w_full()
        .child(stats_bar)
        .child(body)
        .into_any_element()
}

fn render_container_card(container: &ContentContainer, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let is_zh = current_language_code() == "zh-CN";
    let kind_label = match (container.kind, is_zh) {
        (ContainerKind::Pdf, true) => "PDF 页面结构对比",
        (ContainerKind::Pdf, false) => "PDF Document Diff",
        (ContainerKind::Archive, true) => "归档包成员对比",
        (ContainerKind::Archive, false) => "Archive Members Diff",
        (ContainerKind::Font, true) => "字体字形对比",
        (ContainerKind::Font, false) => "Font Glyphs Diff",
        (ContainerKind::Members, true) => "容器成员对比",
        (ContainerKind::Members, false) => "Container Members Diff",
    };

    let mut stack = v_flex().flex_none().p_3().gap_1p5().text_xs().child(
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(kind_label),
            )
            .child(div().text_color(theme.muted_foreground).child(format!(
                "{} changed · {} unchanged",
                container.members.len(),
                container.unchanged
            ))),
    );

    for (m_ix, member) in container.members.iter().take(60).enumerate() {
        let (badge, color) = match member.status {
            MemberStatus::Added => ("A", theme.success),
            MemberStatus::Deleted => ("D", theme.danger),
            MemberStatus::Modified => ("M", theme.warning),
        };
        let mut card = v_flex()
            .flex_none()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border.opacity(0.55))
            .overflow_hidden()
            .child(
                h_flex()
                    .px_2p5()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .bg(theme.secondary.opacity(0.4))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(badge),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(theme.foreground)
                            .child(member.id.clone()),
                    ),
            );
        if let ContentDiff::Picture(pic) = &member.content {
            let rendered = render_picture(pic);
            let mode = Arc::new(Mutex::new(PictureDisplayMode::SideBySide));
            card = card.child(render_picture_card(1000 + m_ix, &rendered, &mode, cx));
        }
        stack = stack.child(card);
    }
    stack.into_any_element()
}

pub(crate) fn render_diff_block_view(
    block_key: &str,
    diff: &DiffBlockViewState,
    view_mode: DiffViewMode,
    syntax_highlight: bool,
    font_size: f32,
    callbacks: DiffBlockCallbacks,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let is_zh = current_language_code() == "zh-CN";
    let is_commit_snapshot = diff.commit_title.is_some();

    let entries: Vec<DiffFileEntry> = if diff.files.is_empty() {
        vec![DiffFileEntry::from_texts(
            diff.file_path.clone(),
            None,
            diff.staged,
            diff.status_badge,
            diff.original_text.clone(),
            diff.modified_text.clone(),
        )]
    } else {
        diff.files.clone()
    };

    let active_ix = diff
        .active_file_index
        .lock()
        .map(|g| (*g).min(entries.len().saturating_sub(1)))
        .unwrap_or(0);

    let on_split = callbacks.on_set_view_mode.clone();
    let on_unified = callbacks.on_set_view_mode.clone();
    let on_content = callbacks.on_set_view_mode.clone();
    let mode_switch = switch_track(
        ElementId::Name(SharedString::from(format!("diff-mode-switch-{block_key}"))),
        cx,
    )
    .child(switch_cell(
        ElementId::Name(SharedString::from(format!("diff-mode-split-{block_key}"))),
        view_mode == DiffViewMode::Split,
        t(L10nKey::DiffViewSplit).into(),
        glyph_split(switch_ink(view_mode == DiffViewMode::Split, cx)),
        move |w, cx| on_split(DiffViewMode::Split, w, cx),
        cx,
    ))
    .child(switch_cell(
        ElementId::Name(SharedString::from(format!("diff-mode-unified-{block_key}"))),
        view_mode == DiffViewMode::Unified,
        t(L10nKey::DiffViewUnified).into(),
        glyph_unified(switch_ink(view_mode == DiffViewMode::Unified, cx)),
        move |w, cx| on_unified(DiffViewMode::Unified, w, cx),
        cx,
    ))
    .child(switch_cell(
        ElementId::Name(SharedString::from(format!("diff-mode-content-{block_key}"))),
        view_mode == DiffViewMode::Content,
        t(L10nKey::DiffViewContent).into(),
        glyph_content(switch_ink(view_mode == DiffViewMode::Content, cx)),
        move |w, cx| on_content(DiffViewMode::Content, w, cx),
        cx,
    ));

    let crumb_label = if let Some(title) = &diff.commit_title {
        format!("{} ({} files)", short_header_path(title), entries.len())
    } else if entries.len() > 1 {
        format!(
            "{} ({}/{})",
            short_header_path(&entries[active_ix].file_path),
            active_ix + 1,
            entries.len()
        )
    } else {
        short_header_path(&entries[active_ix].file_path)
    };

    let on_close_btn = callbacks.on_close.clone();
    let header = h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "diff-block-header-{block_key}"
        ))))
        .flex_none()
        .h(px(34.))
        .px_3()
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(theme.border.opacity(0.6))
        .child(
            Icon::empty()
                .path("icons/git-branch.svg")
                .size(px(13.))
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(crumb_label),
        )
        .child(mode_switch)
        .child(
            Button::new(ElementId::Name(SharedString::from(format!(
                "diff-close-btn-{block_key}"
            ))))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close).xsmall())
            .tooltip(t(L10nKey::Close))
            .on_click(move |_, w, cx| on_close_btn(w, cx)),
        );

    let multi_file_strip = (entries.len() > 1).then(|| {
        let mut bar = h_flex()
            .id("diff-multi-file-strip")
            .flex_none()
            .h(px(30.))
            .px_2()
            .gap_1()
            .items_center()
            .overflow_x_scroll()
            .bg(theme.secondary.opacity(0.35))
            .border_b_1()
            .border_color(theme.border.opacity(0.45));
        for (ix, f) in entries.iter().enumerate() {
            let is_active = ix == active_ix;
            let active_slot = diff.active_file_index.clone();
            let short_name = Path::new(&f.file_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&f.file_path)
                .to_owned();
            let badge_c = match f.status_badge {
                'A' | 'U' => theme.success,
                'D' => theme.danger,
                _ => theme.warning,
            };
            bar = bar.child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "diff-file-pill-{ix}"
                    ))))
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .gap_1()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_xs()
                    .when(is_active, |d| {
                        d.bg(theme.background)
                            .border_1()
                            .border_color(theme.border)
                            .text_color(theme.foreground)
                    })
                    .when(!is_active, |d| {
                        d.text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.list_hover))
                    })
                    .on_mouse_down(MouseButton::Left, move |_, w, _cx| {
                        if let Ok(mut g) = active_slot.lock() {
                            *g = ix;
                        }
                        w.refresh();
                    })
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_c)
                            .child(f.status_badge.to_string()),
                    )
                    .child(short_name),
            );
        }
        bar
    });

    let add_bg = theme.success.opacity(0.13);
    let del_bg = theme.danger.opacity(0.13);
    let add_word_bg = theme.success.opacity(0.30);
    let del_word_bg = theme.danger.opacity(0.30);
    let empty_bg = theme.muted.opacity(0.42);
    let hunk_bg = theme.muted.opacity(0.5);
    let code_px = font_size.clamp(11.0, 18.0);
    let row_h = (code_px * 1.55).round();
    let theme_cache_key = format!("{:?}-{}", theme.mode, syntax_highlight);

    let mut content = v_flex()
        .id("diff-overlay-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .font_family(theme.mono_font_family.clone())
        .text_size(px(code_px));

    // When multi-file strip is present, show the selected file (or all files when commit snapshot <= 8 files).
    let visible_indices: Vec<usize> = if entries.len() > 1 && entries.len() > 8 {
        vec![active_ix]
    } else if entries.len() > 1 {
        let mut order = vec![active_ix];
        for i in 0..entries.len() {
            if i != active_ix {
                order.push(i);
            }
        }
        order
    } else {
        vec![0]
    };

    for file_ix in visible_indices {
        let entry = &entries[file_ix];
        let entry_collapsed = if entries.len() == 1 {
            diff.collapsed || entry.collapsed.lock().map(|g| *g).unwrap_or(false)
        } else {
            entry.collapsed.lock().map(|g| *g).unwrap_or(false)
        };
        let badge_color = match entry.status_badge {
            'A' | 'U' => theme.success,
            'D' => theme.danger,
            _ => theme.warning,
        };
        let collapse_cell = entry.collapsed.clone();
        let on_open = callbacks.on_open_file.clone();
        let on_stage = callbacks.on_stage_toggle.clone();
        let on_discard = callbacks.on_discard_file.clone();
        let stage_path = entry.file_path.clone();
        let discard_path = entry.file_path.clone();
        let copy_path = entry.file_path.clone();
        let is_staged = entry.staged;
        let abs_path = diff.repo_root.join(&entry.file_path);
        let svg_toggle_cell = entry.svg_show_markup.clone();
        let is_svg = matches!(
            entry.payload,
            RichDiffPayload::Svg {
                visual: Some(_),
                ..
            }
        );
        let svg_markup_on = entry.svg_show_markup.lock().map(|g| *g).unwrap_or(false);

        let file_header = h_flex()
            .id(ElementId::Name(SharedString::from(format!(
                "diff-file-card-header-{file_ix}"
            ))))
            .flex_none()
            .h(px(32.))
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border.opacity(0.45))
            .bg(theme.background)
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "diff-collapse-btn-{file_ix}"
                    ))))
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .on_mouse_down(MouseButton::Left, move |_, w, _cx| {
                        if let Ok(mut g) = collapse_cell.lock() {
                            *g = !*g;
                        }
                        w.refresh();
                    })
                    .child(
                        Icon::new(if entry_collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .xsmall(),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(badge_color)
                    .child(entry.status_badge.to_string()),
            )
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "diff-open-in-editor-{file_ix}"
                    ))))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.foreground)
                    .hover(|s| s.text_color(theme.primary))
                    .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                        on_open(abs_path.clone(), w, cx)
                    })
                    .child(if let Some(orig) = &entry.orig_path {
                        format!("{orig} → {}", entry.file_path)
                    } else {
                        entry.file_path.clone()
                    }),
            )
            .when(is_svg, |d| {
                d.child(
                    Button::new(ElementId::Name(SharedString::from(format!(
                        "diff-svg-toggle-{file_ix}"
                    ))))
                    .ghost()
                    .xsmall()
                    .label(if svg_markup_on {
                        if is_zh { "预览图像" } else { "Visual" }
                    } else if is_zh {
                        "查看源码"
                    } else {
                        "Markup"
                    })
                    .on_click(move |_, w, _cx| {
                        if let Ok(mut g) = svg_toggle_cell.lock() {
                            *g = !*g;
                        }
                        w.refresh();
                    }),
                )
            })
            .when(
                view_mode == DiffViewMode::Content && entry.structural_changes > 0,
                |d| {
                    let label = match &entry.magnitude_label {
                        Some(mag) => format!("{mag} · {}", entry.structural_changes),
                        None => format!("{} ops", entry.structural_changes),
                    };
                    d.child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(theme.primary.opacity(0.12))
                            .text_color(theme.primary)
                            .text_size(rems(0.6875))
                            .child(label),
                    )
                },
            )
            .when(entry.added > 0, |d| {
                d.child(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.success)
                        .child(format!("+{}", entry.added)),
                )
            })
            .when(entry.removed > 0, |d| {
                d.child(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.danger)
                        .child(format!("−{}", entry.removed)),
                )
            })
            .child(
                Button::new(ElementId::Name(SharedString::from(format!(
                    "diff-copy-path-{file_ix}"
                ))))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Copy).xsmall())
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                }),
            )
            .when(!is_commit_snapshot, |d| {
                d.child(
                    Button::new(ElementId::Name(SharedString::from(format!(
                        "diff-stage-toggle-{file_ix}"
                    ))))
                    .ghost()
                    .xsmall()
                    .label(if is_staged {
                        t(L10nKey::ScmUnstage)
                    } else {
                        t(L10nKey::ScmStage)
                    })
                    .on_click(move |_, w, cx| on_stage(stage_path.clone(), is_staged, w, cx)),
                )
                .when(!is_staged, |d2| {
                    d2.child(
                        Button::new(ElementId::Name(SharedString::from(format!(
                            "diff-discard-file-{file_ix}"
                        ))))
                        .ghost()
                        .xsmall()
                        .label(t(L10nKey::ScmDiscard))
                        .on_click(move |_, w, cx| on_discard(discard_path.clone(), w, cx)),
                    )
                })
            });

        content = content.child(file_header);
        if entry_collapsed {
            continue;
        }

        match &entry.payload {
            RichDiffPayload::Picture(pic) => {
                content = content.child(render_picture_card(file_ix, pic, &entry.picture_mode, cx));
                continue;
            }
            RichDiffPayload::Svg {
                visual: Some(pic), ..
            } if !svg_markup_on => {
                content = content.child(render_picture_card(file_ix, pic, &entry.picture_mode, cx));
                continue;
            }
            RichDiffPayload::Container(container) => {
                content = content.child(render_container_card(container, cx));
                continue;
            }
            RichDiffPayload::Binary {
                before_bytes,
                after_bytes,
            } => {
                let desc = format!(
                    "{}: {} → {}",
                    if is_zh {
                        "二进制文件"
                    } else {
                        "Binary file"
                    },
                    before_bytes
                        .map(|b| format!("{b} B"))
                        .unwrap_or_else(|| "none".into()),
                    after_bytes
                        .map(|b| format!("{b} B"))
                        .unwrap_or_else(|| "none".into()),
                );
                content = content.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_4()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(desc),
                );
                continue;
            }
            RichDiffPayload::Notice(notice) => {
                content = content.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_4()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Content notice: {notice:?}")),
                );
                continue;
            }
            RichDiffPayload::Text | RichDiffPayload::Svg { .. } => {}
        }

        let (old_highlights, new_highlights) = {
            if let Ok(mut cache) = entry.highlight_cache.lock() {
                let needs_recompute = cache
                    .as_ref()
                    .is_none_or(|(key, _, _)| key != &theme_cache_key);
                if needs_recompute {
                    let hl_theme: HighlightTheme = theme.highlight_theme.as_ref().clone();
                    let old_hl = if syntax_highlight {
                        entry.language.map(|lang| {
                            lyrel_workbench_editor::highlighter::highlight_code_lines(
                                lang,
                                &entry.original_text,
                                &hl_theme,
                            )
                        })
                    } else {
                        None
                    };
                    let new_hl = if syntax_highlight {
                        entry.language.map(|lang| {
                            lyrel_workbench_editor::highlighter::highlight_code_lines(
                                lang,
                                &entry.modified_text,
                                &hl_theme,
                            )
                        })
                    } else {
                        None
                    };
                    *cache = Some((theme_cache_key.clone(), old_hl, new_hl));
                }
                let (_, old_hl, new_hl) = cache.as_ref().unwrap();
                (old_hl.clone(), new_hl.clone())
            } else {
                (None, None)
            }
        };

        if view_mode == DiffViewMode::Content && !entry.structured_ops.is_empty() {
            for (idx, op) in entry.structured_ops.iter().enumerate() {
                let (tag, tag_color, tag_bg) = match (op.kind, is_zh) {
                    (StructuredOpKind::Insert, true) => {
                        ("新增", theme.success, theme.success.opacity(0.14))
                    }
                    (StructuredOpKind::Insert, false) => {
                        ("Added", theme.success, theme.success.opacity(0.14))
                    }
                    (StructuredOpKind::Delete, true) => {
                        ("删除", theme.danger, theme.danger.opacity(0.14))
                    }
                    (StructuredOpKind::Delete, false) => {
                        ("Deleted", theme.danger, theme.danger.opacity(0.14))
                    }
                    (StructuredOpKind::Update, true) => {
                        ("修改", theme.warning, theme.warning.opacity(0.16))
                    }
                    (StructuredOpKind::Update, false) => {
                        ("Updated", theme.warning, theme.warning.opacity(0.16))
                    }
                    (StructuredOpKind::Move, true) => {
                        ("移动", theme.primary, theme.primary.opacity(0.14))
                    }
                    (StructuredOpKind::Move, false) => {
                        ("Moved", theme.primary, theme.primary.opacity(0.14))
                    }
                };
                let loc = match (op.old_line, op.new_line) {
                    (Some(o), Some(n)) => format!("L{o} → L{n}"),
                    (Some(o), None) => format!("L{o}"),
                    (None, Some(n)) => format!("L{n}"),
                    (None, None) => String::new(),
                };
                let mut card = v_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "diff-struct-card-{file_ix}-{idx}"
                    ))))
                    .flex_none()
                    .mx_3()
                    .my_1p5()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border.opacity(0.65))
                    .child(
                        h_flex()
                            .px_2p5()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .bg(theme.secondary.opacity(0.5))
                            .border_b_1()
                            .border_color(theme.border.opacity(0.45))
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(tag_bg)
                                    .text_color(tag_color)
                                    .text_size(rems(0.6875))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(tag),
                            )
                            .when_some(
                                op.declaration.as_ref().filter(|s| !s.is_empty()),
                                |r, decl| {
                                    r.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(decl.clone()),
                                    )
                                },
                            )
                            .when(!loc.is_empty(), |r| {
                                r.child(
                                    div()
                                        .ml_auto()
                                        .text_size(rems(0.6875))
                                        .text_color(theme.muted_foreground)
                                        .child(loc),
                                )
                            }),
                    );
                if let Some(old_snip) = op.old_snippet.as_ref().filter(|s| !s.is_empty()) {
                    let start_l = op.old_line.unwrap_or(1);
                    let mut block = v_flex().flex_none().w_full().bg(del_bg).px_2().py_1();
                    for (li, line) in old_snip.lines().enumerate() {
                        let spans = old_highlights
                            .as_ref()
                            .and_then(|hl| hl.get((start_l + li).saturating_sub(1)));
                        block =
                            block.child(
                                h_flex()
                                    .gap_2()
                                    .whitespace_nowrap()
                                    .child(div().text_color(theme.danger).child("-"))
                                    .child(div().text_color(theme.foreground).child(
                                        styled_code_line_with_words(line, spans, &[], None),
                                    )),
                            );
                    }
                    card = card.child(block);
                }
                if let Some(new_snip) = op.new_snippet.as_ref().filter(|s| !s.is_empty()) {
                    let start_l = op.new_line.unwrap_or(1);
                    let mut block = v_flex().flex_none().w_full().bg(add_bg).px_2().py_1();
                    for (li, line) in new_snip.lines().enumerate() {
                        let spans = new_highlights
                            .as_ref()
                            .and_then(|hl| hl.get((start_l + li).saturating_sub(1)));
                        block =
                            block.child(
                                h_flex()
                                    .gap_2()
                                    .whitespace_nowrap()
                                    .child(div().text_color(theme.success).child("+"))
                                    .child(div().text_color(theme.foreground).child(
                                        styled_code_line_with_words(line, spans, &[], None),
                                    )),
                            );
                    }
                    card = card.child(block);
                }
                content = content.child(card);
            }
        } else if entry.hunks.is_empty() {
            content = content.child(
                div()
                    .flex_none()
                    .px_4()
                    .py_6()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t(L10nKey::DiffWorkingTreeClean)),
            );
        } else {
            for (hunk_idx, hunk) in entry.hunks.iter().enumerate() {
                let mut hunk_bar = h_flex()
                    .flex_none()
                    .w_full()
                    .px_3()
                    .py(px(3.))
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .bg(hunk_bg)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px((code_px - 1.0).max(10.0)))
                            .text_color(theme.muted_foreground)
                            .child(hunk.header.clone()),
                    );
                if !is_commit_snapshot {
                    let mut actions = h_flex().flex_none().gap_1().items_center();
                    if let Some(on_stage_hunk) = callbacks.on_stage_hunk.clone() {
                        let fpath = entry.file_path.clone();
                        let patch = hunk.to_unified_patch(&entry.file_path);
                        let lbl = if is_staged {
                            if is_zh {
                                "取消暂存块"
                            } else {
                                "Unstage Hunk"
                            }
                        } else if is_zh {
                            "暂存块"
                        } else {
                            "Stage Hunk"
                        };
                        actions = actions.child(
                            Button::new(ElementId::Name(SharedString::from(format!(
                                "diff-hunk-stage-{block_key}-{file_ix}-{hunk_idx}"
                            ))))
                            .ghost()
                            .xsmall()
                            .label(lbl)
                            .on_click(move |_, w, cx| {
                                on_stage_hunk(fpath.clone(), is_staged, patch.clone(), w, cx);
                            }),
                        );
                    }
                    if !is_staged && let Some(on_discard_hunk) = callbacks.on_discard_hunk.clone() {
                        let fpath = entry.file_path.clone();
                        actions = actions.child(
                            Button::new(ElementId::Name(SharedString::from(format!(
                                "diff-hunk-discard-{block_key}-{file_ix}-{hunk_idx}"
                            ))))
                            .ghost()
                            .xsmall()
                            .label(if is_zh { "放弃块" } else { "Discard Hunk" })
                            .on_click(move |_, w, cx| {
                                on_discard_hunk(fpath.clone(), hunk_idx, w, cx);
                            }),
                        );
                    }
                    if let Some(on_approve_hunk) = callbacks.on_approve_hunk.clone() {
                        let fpath = entry.file_path.clone();
                        let body = hunk.to_hunk_diff_body();
                        actions = actions.child(
                            Button::new(ElementId::Name(SharedString::from(format!(
                                "diff-hunk-approve-{block_key}-{file_ix}-{hunk_idx}"
                            ))))
                            .ghost()
                            .xsmall()
                            .label(if is_zh { "应用补丁" } else { "Apply Patch" })
                            .on_click(move |_, w, cx| {
                                on_approve_hunk(fpath.clone(), body.clone(), w, cx);
                            }),
                        );
                    }
                    hunk_bar = hunk_bar.child(actions);
                }
                content = content.child(hunk_bar);

                match view_mode {
                    DiffViewMode::Split | DiffViewMode::Content => {
                        for (row_idx, row) in hunk.split_rows.iter().enumerate().take(1200) {
                            let old_spans = row
                                .old_line
                                .and_then(|n| old_highlights.as_ref()?.get(n.saturating_sub(1)));
                            let new_spans = row
                                .new_line
                                .and_then(|n| new_highlights.as_ref()?.get(n.saturating_sub(1)));

                            let left_bg = if row.old_changed {
                                del_bg
                            } else if row.old_line.is_none() {
                                empty_bg
                            } else {
                                theme.background
                            };
                            let right_bg = if row.new_changed {
                                add_bg
                            } else if row.new_line.is_none() {
                                empty_bg
                            } else {
                                theme.background
                            };
                            let copy_old = row.old_text.clone();
                            let copy_new = row.new_text.clone();

                            content = content.child(
                                h_flex()
                                    .flex_none()
                                    .w_full()
                                    .min_h(px(row_h))
                                    .items_stretch()
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .bg(left_bg)
                                            .items_center()
                                            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                                if !copy_old.is_empty() {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                                        copy_old.clone(),
                                                    ));
                                                }
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(40.))
                                                    .pr(px(6.))
                                                    .text_right()
                                                    .text_size(px((code_px - 1.0).max(10.0)))
                                                    .text_color(theme.muted_foreground.opacity(0.75))
                                                    .child(
                                                        row.old_line
                                                            .map(|n| n.to_string())
                                                            .unwrap_or_default(),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(14.))
                                                    .text_color(theme.danger)
                                                    .child(if row.old_changed { "-" } else { " " }),
                                            )
                                            .child(
                                                div()
                                                    .id(ElementId::Name(SharedString::from(format!(
                                                        "diff-s-l-{file_ix}-{hunk_idx}-{row_idx}"
                                                    ))))
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_x_scroll()
                                                    .whitespace_nowrap()
                                                    .text_color(theme.foreground)
                                                    .child(styled_code_line_with_words(
                                                        &row.old_text,
                                                        old_spans,
                                                        &row.old_word_ranges,
                                                        row.old_changed.then_some(del_word_bg),
                                                    )),
                                            ),
                                    )
                                    .child(div().flex_none().w(px(1.)).bg(theme.border.opacity(0.35)))
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .bg(right_bg)
                                            .items_center()
                                            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                                if !copy_new.is_empty() {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                                        copy_new.clone(),
                                                    ));
                                                }
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(40.))
                                                    .pr(px(6.))
                                                    .text_right()
                                                    .text_size(px((code_px - 1.0).max(10.0)))
                                                    .text_color(theme.muted_foreground.opacity(0.75))
                                                    .child(
                                                        row.new_line
                                                            .map(|n| n.to_string())
                                                            .unwrap_or_default(),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(14.))
                                                    .text_color(theme.success)
                                                    .child(if row.new_changed { "+" } else { " " }),
                                            )
                                            .child(
                                                div()
                                                    .id(ElementId::Name(SharedString::from(format!(
                                                        "diff-s-r-{file_ix}-{hunk_idx}-{row_idx}"
                                                    ))))
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_x_scroll()
                                                    .whitespace_nowrap()
                                                    .text_color(theme.foreground)
                                                    .child(styled_code_line_with_words(
                                                        &row.new_text,
                                                        new_spans,
                                                        &row.new_word_ranges,
                                                        row.new_changed.then_some(add_word_bg),
                                                    )),
                                            ),
                                    ),
                            );
                        }
                    }
                    DiffViewMode::Unified => {
                        for (row_idx, row) in hunk.unified_rows.iter().enumerate().take(1600) {
                            let (bg, word_bg, sign, sign_color, spans) = match row.kind {
                                UnifiedKind::Added => (
                                    add_bg,
                                    Some(add_word_bg),
                                    "+",
                                    theme.success,
                                    row.new_line.and_then(|n| {
                                        new_highlights.as_ref()?.get(n.saturating_sub(1))
                                    }),
                                ),
                                UnifiedKind::Removed => (
                                    del_bg,
                                    Some(del_word_bg),
                                    "-",
                                    theme.danger,
                                    row.old_line.and_then(|n| {
                                        old_highlights.as_ref()?.get(n.saturating_sub(1))
                                    }),
                                ),
                                UnifiedKind::Context => (
                                    theme.background,
                                    None,
                                    " ",
                                    theme.muted_foreground,
                                    row.new_line.and_then(|n| {
                                        new_highlights.as_ref()?.get(n.saturating_sub(1))
                                    }),
                                ),
                            };
                            let copy_line = row.text.clone();
                            content = content.child(
                                h_flex()
                                    .flex_none()
                                    .w_full()
                                    .min_h(px(row_h))
                                    .bg(bg)
                                    .items_center()
                                    .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                                        if !copy_line.is_empty() {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_line.clone(),
                                            ));
                                        }
                                    })
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(38.))
                                            .pr(px(4.))
                                            .text_right()
                                            .text_size(px((code_px - 1.0).max(10.0)))
                                            .text_color(theme.muted_foreground.opacity(0.7))
                                            .child(
                                                row.old_line
                                                    .map(|n| n.to_string())
                                                    .unwrap_or_default(),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(38.))
                                            .pr(px(6.))
                                            .text_right()
                                            .text_size(px((code_px - 1.0).max(10.0)))
                                            .text_color(theme.muted_foreground.opacity(0.7))
                                            .child(
                                                row.new_line
                                                    .map(|n| n.to_string())
                                                    .unwrap_or_default(),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(14.))
                                            .text_color(sign_color)
                                            .child(sign),
                                    )
                                    .child(
                                        div()
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "diff-u-{file_ix}-{hunk_idx}-{row_idx}"
                                            ))))
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_x_scroll()
                                            .whitespace_nowrap()
                                            .text_color(theme.foreground)
                                            .child(styled_code_line_with_words(
                                                &row.text,
                                                spans,
                                                &row.word_ranges,
                                                word_bg,
                                            )),
                                    ),
                            );
                        }
                    }
                }
            }
        }
    }

    v_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "diff-block-{block_key}"
        ))))
        .size_full()
        .min_w_0()
        .min_h_0()
        .bg(theme.background)
        .child(header)
        .children(multi_file_strip)
        .child(content)
        .into_any_element()
}
