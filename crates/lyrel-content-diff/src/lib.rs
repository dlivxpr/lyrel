//! GUI-free structured code and visual diffs for the desktop workbench.

mod code_text;
mod languages;
pub mod non_text;
pub mod picture;
mod structured;
pub mod svg;

pub use code_text::{DecodedCodeDiff, DecodedCodeText, decode_code_text, structured_diff_bytes};
pub use structured::{
    ByteRange, ChangeMagnitude, DiffOperation, DiffSide, PaintingPreset, STRUCTURED_DIFF_VERSION,
    StructuredDiff, aligned_lines, patch_word_changes, structured_diff, structured_diff_presets,
};

/// One side of the comparison exceeded a budget.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ContentError {
    /// The language has no structural grammar in this build.
    Unsupported,
    /// The bytes are not reviewable text.
    Binary,
    /// A named budget was exceeded; the string names the limit for the
    /// fallback explanation.
    OverBudget(&'static str),
}

impl std::fmt::Display for ContentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContentError::Unsupported => write!(f, "unsupported language"),
            ContentError::Binary => write!(f, "binary content"),
            ContentError::OverBudget(limit) => write!(f, "over the {limit} budget"),
        }
    }
}

/// Per-side byte budget for code diff. Files above this use the line-view fallback.
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Per-side line budget, mirroring the patch panel's whole-tree budget.
pub const MAX_LINES: u32 = 20_000;

/// The grammar name for a reviewable path, if this build supports one.
///
/// `path` is a Git path: `/`-separated on every platform, with no drive
/// letters and no `\` separators. The extension therefore comes off the
/// final `/`-separated component directly — never through the native
/// `Path` parser, which would read a remote Linux path by the desktop's
/// rules (a `\` in a file name is a separator on Windows, an ordinary
/// character on the Linux host that named it) and disagree with the Host
/// that produced the path.
pub fn language_for_path(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or_default();
    for (filename, language) in [
        ("CMakeLists.txt", "cmake"),
        ("Makefile", "make"),
        ("GNUmakefile", "make"),
        ("BSDmakefile", "make"),
        ("Rakefile", "ruby"),
        ("Gemfile", "ruby"),
    ] {
        if name.eq_ignore_ascii_case(filename) {
            return Some(language);
        }
    }
    languages::extension(name)
        .and_then(languages::spec_for_extension)
        .map(|s| s.name)
}
