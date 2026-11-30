//! Shared `gpui_kit::component::input::EditorState` construction, lossless
//! per-line terminator tracking, and atomic byte-range editing for non-Markdown
//! native views (JSON/JSONC/JSONL, YAML, TOML, XML, and later SVG/CSV).

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use gpui_kit::component::input::{EditorState, InputEdit, Rope};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityInputHandler as _, IntoElement as _, Window,
};
use lyrel_document::text::{EncodeError, Indent, LineEnding, TextFormat};

use super::tab_size;

/// Builds a standard code `EditorState` with syntax highlighting (`hybrid_highlighter_factory`),
/// code folding, line numbers, search/replace, and always-visible scrollbars.
pub(crate) fn build_code_editor<E: 'static>(
    language: &str,
    indent: Indent,
    wrap: bool,
    lf_text: String,
    window: &mut Window,
    cx: &mut Context<E>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(language)
            .tab_size(tab_size(indent))
            .line_number(true)
            .active_line_only_when_focused(true)
            .searchable(true)
            .replaceable(true)
            .folding(true)
            .soft_wrap(wrap)
            .context_menu(false)
            .default_value(lf_text);
        state.set_highlighter_factory(crate::highlighter::hybrid_highlighter_factory(), cx);
        // Base's default bar only appears while scrolling. A document keeps its
        // bars visible so a horizontally overflowing line — and the vertical
        // position — stay discoverable at rest.
        state.set_scrollbar_renderer(Some(std::rc::Rc::new(|context, _window, _cx| {
            gpui_kit::component::scroll::Scrollbar::new(&context)
                .mode(gpui_kit::component::scroll::ScrollbarMode::Always)
                .into_any_element()
        })));
        state
    })
}

/// Normalizes `\r\n` to `\n` while recording each line break's original
/// `LineEnding` so mixed CRLF/LF files round-trip losslessly.
pub(crate) fn normalize_line_endings(text: &str) -> (Cow<'_, str>, Vec<LineEnding>) {
    if !text.contains('\r') {
        let count = text.bytes().filter(|&b| b == b'\n').count();
        return (Cow::Borrowed(text), vec![LineEnding::Lf; count]);
    }
    let mut normalized = String::with_capacity(text.len());
    let mut endings = Vec::new();
    let bytes = text.as_bytes();
    let mut chunk_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            normalized.push_str(&text[chunk_start..i]);
            normalized.push('\n');
            endings.push(LineEnding::CrLf);
            i += 2;
            chunk_start = i;
        } else if bytes[i] == b'\n' {
            endings.push(LineEnding::Lf);
            i += 1;
        } else {
            i += 1;
        }
    }
    normalized.push_str(&text[chunk_start..]);
    (Cow::Owned(normalized), endings)
}

/// Tracks encoding, BOM, and per-line terminators alongside an LF-normalized
/// `EditorState` so untouched lines preserve mixed CRLF/LF endings on save.
#[derive(Clone, Debug)]
pub(crate) struct LineEndingTrack {
    format: TextFormat,
    endings: Vec<LineEnding>,
    /// Precomputed endings from a multi-range structured edit, consumed by the
    /// matching `InputEditsEvent` so untouched lines between ranges keep their
    /// original terminators.
    pending_endings: Option<Vec<LineEnding>>,
}

impl LineEndingTrack {
    pub(crate) fn new(raw_text: String, format: TextFormat) -> (String, Self) {
        let (normalized, endings) = normalize_line_endings(&raw_text);
        let lf_text = match normalized {
            Cow::Borrowed(_) => raw_text,
            Cow::Owned(owned) => owned,
        };
        (
            lf_text,
            Self {
                format,
                endings,
                pending_endings: None,
            },
        )
    }

    pub(crate) fn format(&self) -> TextFormat {
        self.format
    }

    pub(crate) fn set_format(&mut self, format: TextFormat) {
        if format.line_ending != self.format.line_ending {
            self.endings.fill(format.line_ending);
        }
        self.format = format;
    }

    pub(crate) fn reset(&mut self, raw_text: String, format: TextFormat) -> String {
        let (lf_text, next) = Self::new(raw_text, format);
        *self = next;
        lf_text
    }

    /// Updates per-line endings after `InputEditsEvent` from `EditorState`.
    pub(crate) fn apply_input_edits(&mut self, edits: &[(InputEdit, Rope)]) {
        if let Some(pending) = self.pending_endings.take() {
            self.endings = pending;
            return;
        }
        for (edit, _rope) in edits {
            let start_row = edit.start_position.row;
            let old_newlines = edit.old_end_position.row.saturating_sub(start_row);
            let new_newlines = edit.new_end_position.row.saturating_sub(start_row);
            if old_newlines != 0 || new_newlines != 0 {
                let from = start_row.min(self.endings.len());
                let to = (start_row + old_newlines).min(self.endings.len());
                self.endings.splice(
                    from..to,
                    std::iter::repeat_n(self.format.line_ending, new_newlines),
                );
            }
        }
    }

    /// Precomputes exact per-line endings for a multi-range structured mutation
    /// (sorted ascending, non-overlapping byte ranges against `pre_edit_text`).
    pub(crate) fn prepare_replacements(
        &mut self,
        pre_edit_text: &str,
        replacements: &[(Range<usize>, String)],
    ) {
        if replacements.len() <= 1 {
            return;
        }
        let mut next = self.endings.clone();
        // Apply from last to first so earlier line indices stay valid.
        for (range, replacement) in replacements.iter().rev() {
            let start_row = pre_edit_text[..range.start]
                .bytes()
                .filter(|&b| b == b'\n')
                .count();
            let old_newlines = pre_edit_text[range.clone()]
                .bytes()
                .filter(|&b| b == b'\n')
                .count();
            let new_newlines = replacement.bytes().filter(|&b| b == b'\n').count();
            if old_newlines != 0 || new_newlines != 0 {
                let from = start_row.min(next.len());
                let to = (start_row + old_newlines).min(next.len());
                next.splice(
                    from..to,
                    std::iter::repeat_n(self.format.line_ending, new_newlines),
                );
            }
        }
        self.pending_endings = Some(next);
    }

    pub(crate) fn representation_fingerprint(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        for ending in &self.endings {
            matches!(ending, LineEnding::CrLf).hash(&mut hash);
        }
        hash.finish()
    }

    pub(crate) fn encode(&self, lf_text: &str) -> Result<Vec<u8>, EncodeError> {
        let mut represented = String::with_capacity(lf_text.len() + self.endings.len());
        let mut endings = self.endings.iter();
        for part in lf_text.split_inclusive('\n') {
            if let Some(line) = part.strip_suffix('\n') {
                represented.push_str(line);
                if endings.next() == Some(&LineEnding::CrLf) {
                    represented.push('\r');
                }
                represented.push('\n');
            } else {
                represented.push_str(part);
            }
        }
        lyrel_document::text::encode(
            &represented,
            &TextFormat {
                line_ending: LineEnding::Lf,
                ..self.format
            },
        )
    }
}

/// Applies non-overlapping ascending UTF-8 byte replacements as ONE atomic
/// `EditorState` edit (so structured mutations share a single Undo/Redo entry).
pub(crate) fn apply_byte_replacements(
    editor: &Entity<EditorState>,
    replacements: &[(Range<usize>, String)],
    window: &mut Window,
    cx: &mut App,
) {
    if replacements.is_empty() {
        return;
    }
    let (span, merged) = if replacements.len() == 1 {
        (
            replacements[0].0.clone(),
            Cow::Borrowed(replacements[0].1.as_str()),
        )
    } else {
        let text = editor.read(cx).text().to_string();
        let start = replacements.first().expect("non-empty").0.start;
        let end = replacements.last().expect("non-empty").0.end;
        let mut out = String::with_capacity(end.saturating_sub(start));
        let mut cursor = start;
        for (range, replacement) in replacements {
            if range.start > cursor {
                out.push_str(&text[cursor..range.start]);
            }
            out.push_str(replacement);
            cursor = range.end;
        }
        (start..end, Cow::Owned(out))
    };
    let utf16_range = {
        let rope = editor.read(cx).text();
        rope.byte_to_utf16_idx(span.start)..rope.byte_to_utf16_idx(span.end)
    };
    editor.update(cx, |state, cx| {
        state.replace_text_in_range(Some(utf16_range), &merged, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_line_endings_and_bom_round_trip_losslessly() {
        let original = b"\xef\xbb\xbf{\r\n  \"a\": 1,\n  \"b\": 2\r\n}\n";
        let decoded = lyrel_document::text::decode_source(original)
            .unwrap()
            .unwrap();
        let (lf, track) = LineEndingTrack::new(decoded.text, decoded.format);
        assert!(!lf.contains('\r'));
        assert_eq!(track.encode(&lf).unwrap(), original);
    }

    #[test]
    fn prepare_replacements_preserves_untouched_middle_endings() {
        let raw = "a\r\nb\nc\r\nd\n";
        let format = TextFormat {
            line_ending: LineEnding::CrLf,
            ..TextFormat::default()
        };
        let (lf, mut track) = LineEndingTrack::new(raw.to_owned(), format);
        assert_eq!(lf, "a\nb\nc\nd\n");
        let replacements = vec![(0..1, "A".to_owned()), (6..7, "D".to_owned())];
        track.prepare_replacements(&lf, &replacements);
        track.apply_input_edits(&[]);
        assert_eq!(track.encode("A\nb\nc\nD\n").unwrap(), b"A\r\nb\nc\r\nD\n");
    }
}
