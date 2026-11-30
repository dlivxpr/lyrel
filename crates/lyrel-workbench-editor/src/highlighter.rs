//! Unified two-tier syntax highlighting engine: Tree-sitter primary + TextMate/Syntect fallback.
//!
//! - **Tier 1 (Tree-sitter)**: Mainstream languages with a compiled grammar in
//!   `gpui-kit`'s [`LanguageRegistry`] use [`SyntaxHighlighter`] for fast
//!   incremental parsing, language injections, and AST-based code folding.
//! - **Tier 2 (TextMate / Syntect)**: 200+ long-tail languages (Dockerfile,
//!   Vue, SCSS/Less, PowerShell, Fish, Nix, HCL/Terraform, INI, WGSL, etc.)
//!   fall back to a pure-Rust `syntect` + `two-face` (`fancy-regex`) backend.
//!   TextMate scope stacks are mapped onto `gpui-kit`'s 41 semantic capture
//!   names (`keyword`, `string`, `comment`, `function`, `type`, …) and resolved
//!   through the active [`HighlightStyleResolver`] (= Lyrel's theme-derived
//!   [`HighlightTheme`]), never a separate TextMate color theme.
//!
//! Also exposes reusable standalone helpers ([`highlight_code_spans`],
//! [`highlight_code_with_resolver`], [`highlight_code_lines`]) so Markdown
//! code blocks and Git/content-aware Diff views share the exact same hybrid
//! highlighting engine and theme colors.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use gpui_kit::component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit as BaseInputEdit, InputHighlighter,
    InputHighlighterFactory,
};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{Context, HighlightStyle, SharedString, Task, Window};
use syntect::parsing::{
    ParseState, Scope, ScopeStack, SyntaxDefinition, SyntaxReference, SyntaxSet,
};
use syntect::util::LinesWithEndings;
use tree_sitter::{InputEdit, Point};

/// Minimal `fancy-regex`-compatible Sublime syntax for PowerShell.
///
/// `two-face`'s `syntect-fancy` bundle omits bat's upstream PowerShell grammar
/// because it relies on Oniguruma-only regex features; registering this
/// lightweight grammar keeps PowerShell first-class on Windows/macOS without
/// introducing any C/Oniguruma dependency.
const POWERSHELL_SYNTAX: &str = r#"%YAML 1.2
---
name: PowerShell
file_extensions: [ps1, psm1, psd1]
scope: source.powershell
contexts:
  main:
    - match: '<#'
      scope: punctuation.definition.comment.powershell
      push: block_comment
    - match: '#.*$'
      scope: comment.line.number-sign.powershell
    - match: '@"'
      scope: punctuation.definition.string.begin.powershell
      push: double_here_string
    - match: "@'"
      scope: punctuation.definition.string.begin.powershell
      push: single_here_string
    - match: '"'
      scope: punctuation.definition.string.begin.powershell
      push: double_string
    - match: "'"
      scope: punctuation.definition.string.begin.powershell
      push: single_string
    - match: '(?i)\b(begin|break|catch|class|continue|data|do|dynamicparam|else|elseif|end|enum|exit|filter|finally|for|foreach|from|function|if|in|param|process|return|switch|throw|trap|try|until|using|var|while|workflow)\b'
      scope: keyword.control.powershell
    - match: '(?i)\$(true|false|null)\b'
      scope: constant.language.boolean.powershell
    - match: '\$(?:[a-zA-Z0-9_]+:)?[a-zA-Z0-9_]+'
      scope: variable.other.powershell
    - match: '\b0x[0-9a-fA-F]+\b|\b\d+(?:\.\d+)?\b'
      scope: constant.numeric.powershell
    - match: '(?i)-(?:eq|ne|gt|ge|lt|le|like|notlike|match|notmatch|contains|notcontains|in|notin|replace|split|join|and|or|xor|not|is|isnot|as|band|bor|bxor|bnot|shl|shr)\b'
      scope: keyword.operator.powershell
    - match: '\[[a-zA-Z_][a-zA-Z0-9_.\[\]]*\]'
      scope: entity.name.type.powershell
    - match: '\b[A-Z][a-zA-Z0-9]*-[A-Z][a-zA-Z0-9]*\b'
      scope: support.function.powershell
    - match: '[{}()\[\]]'
      scope: punctuation.section.powershell
    - match: '[=+|&<>!*/%-]'
      scope: keyword.operator.powershell
  block_comment:
    - meta_scope: comment.block.powershell
    - match: '#>'
      scope: punctuation.definition.comment.powershell
      pop: true
  double_string:
    - meta_scope: string.quoted.double.powershell
    - match: '`.'
      scope: constant.character.escape.powershell
    - match: '\$[a-zA-Z_][a-zA-Z0-9_]*'
      scope: variable.other.powershell
    - match: '"'
      scope: punctuation.definition.string.end.powershell
      pop: true
  single_string:
    - meta_scope: string.quoted.single.powershell
    - match: "''"
      scope: constant.character.escape.powershell
    - match: "'"
      scope: punctuation.definition.string.end.powershell
      pop: true
  double_here_string:
    - meta_scope: string.quoted.double.heredoc.powershell
    - match: '^"@'
      scope: punctuation.definition.string.end.powershell
      pop: true
  single_here_string:
    - meta_scope: string.quoted.single.heredoc.powershell
    - match: "^'@"
      scope: punctuation.definition.string.end.powershell
      pop: true
"#;

fn build_syntax_set() -> SyntaxSet {
    let mut builder = two_face::syntax::extra_newlines().into_builder();
    if let Ok(ps) = SyntaxDefinition::load_from_str(POWERSHELL_SYNTAX, true, None) {
        builder.add(ps);
    }
    builder.build()
}

struct SyntectBundle {
    syntaxes: OnceLock<SyntaxSet>,
    warmup_started: AtomicBool,
    waiters: parking_lot::Mutex<Vec<smol::channel::Sender<()>>>,
}

impl SyntectBundle {
    fn new() -> Self {
        Self {
            syntaxes: OnceLock::new(),
            warmup_started: AtomicBool::new(false),
            waiters: parking_lot::Mutex::new(Vec::new()),
        }
    }

    fn try_get(&self) -> Option<&SyntaxSet> {
        self.syntaxes.get()
    }

    fn get_or_init(&self) -> &SyntaxSet {
        let syntaxes = self.syntaxes.get_or_init(build_syntax_set);
        self.notify_waiters();
        syntaxes
    }

    fn notify_waiters(&self) {
        let waiters = std::mem::take(&mut *self.waiters.lock());
        for tx in waiters {
            let _ = tx.try_send(());
        }
    }

    fn subscribe_ready(&self) -> Option<smol::channel::Receiver<()>> {
        if self.syntaxes.get().is_some() {
            return None;
        }
        let mut waiters = self.waiters.lock();
        if self.syntaxes.get().is_some() {
            return None;
        }
        let (tx, rx) = smol::channel::bounded(1);
        waiters.push(tx);
        Some(rx)
    }

    fn warmup(self: &Arc<Self>) {
        if self.syntaxes.get().is_some() {
            return;
        }
        if self
            .warmup_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let bundle = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("lyrel-syntect-warmup".to_string())
            .spawn(move || {
                let _ = bundle.get_or_init();
            });
    }
}

/// Shared TextMate syntax bundle warmed up asynchronously off the UI thread.
static GLOBAL_SYNTECT_BUNDLE: LazyLock<Arc<SyntectBundle>> =
    LazyLock::new(|| Arc::new(SyntectBundle::new()));

/// Starts deserializing the TextMate/Syntect syntax bundle on a background
/// thread if it has not been warmed up yet. Safe to call multiple times.
pub fn warmup_syntect_bundle() {
    GLOBAL_SYNTECT_BUNDLE.warmup();
}

/// Returns `true` if the TextMate/Syntect syntax bundle has finished warming up.
pub fn is_syntect_bundle_ready() -> bool {
    GLOBAL_SYNTECT_BUNDLE.try_get().is_some()
}

const TS_SYNC_PARSE_TIMEOUT: Duration = Duration::from_millis(2);
const TS_SYNC_PARSE_MAX_BYTES: usize = 256 * 1024;
const TS_FOLD_MAX_BYTES: usize = 512 * 1024;
const TS_FOLD_MAX_LINES: usize = 10_000;
const TS_MAX_BG_EDIT_LOG: usize = 512;
const SYNTECT_FRAME_LINE_BUDGET: usize = 256;
const SYNTECT_VIEWPORT_LOOKBACK_LINES: usize = 128;
const SYNTECT_MAX_LINE_BYTES: usize = 4096;
const SYNTECT_FOLD_MAX_BYTES: usize = 256 * 1024;
const SYNTECT_FOLD_MAX_LINES: usize = 5_000;
const PARSE_DEBOUNCE: Duration = Duration::from_millis(150);

/// Ordered, non-overlapping semantic capture spans.
type Highlights = Vec<(Range<usize>, &'static str)>;

/// An entry shown in the status-bar language picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageOption {
    /// Canonical language identifier (e.g. `"rust"`, `"dockerfile"`, `"text"`).
    pub id: &'static str,
    /// Human-readable display label (e.g. `"Rust"`, `"Dockerfile"`, `"Plain Text"`).
    pub label: &'static str,
}

/// Curated list of supported languages for the status-bar language picker.
///
/// Plain Text comes first, followed by Tree-sitter primary languages and
/// common TextMate fallback languages sorted alphabetically by label.
const SUPPORTED_LANGUAGES: &[LanguageOption] = &[
    LanguageOption {
        id: "text",
        label: "Plain Text",
    },
    LanguageOption {
        id: "astro",
        label: "Astro",
    },
    LanguageOption {
        id: "awk",
        label: "AWK",
    },
    LanguageOption {
        id: "bat",
        label: "Batch",
    },
    LanguageOption {
        id: "bibtex",
        label: "BibTeX",
    },
    LanguageOption {
        id: "c",
        label: "C",
    },
    LanguageOption {
        id: "csharp",
        label: "C#",
    },
    LanguageOption {
        id: "cpp",
        label: "C++",
    },
    LanguageOption {
        id: "clojure",
        label: "Clojure",
    },
    LanguageOption {
        id: "cmake",
        label: "CMake",
    },
    LanguageOption {
        id: "css",
        label: "CSS",
    },
    LanguageOption {
        id: "csv",
        label: "CSV",
    },
    LanguageOption {
        id: "dart",
        label: "Dart",
    },
    LanguageOption {
        id: "diff",
        label: "Diff",
    },
    LanguageOption {
        id: "dockerfile",
        label: "Dockerfile",
    },
    LanguageOption {
        id: "ejs",
        label: "EJS",
    },
    LanguageOption {
        id: "elixir",
        label: "Elixir",
    },
    LanguageOption {
        id: "erb",
        label: "ERB",
    },
    LanguageOption {
        id: "erlang",
        label: "Erlang",
    },
    LanguageOption {
        id: "fish",
        label: "Fish",
    },
    LanguageOption {
        id: "fsharp",
        label: "F#",
    },
    LanguageOption {
        id: "go",
        label: "Go",
    },
    LanguageOption {
        id: "graphql",
        label: "GraphQL",
    },
    LanguageOption {
        id: "groovy",
        label: "Groovy",
    },
    LanguageOption {
        id: "haskell",
        label: "Haskell",
    },
    LanguageOption {
        id: "hcl",
        label: "HCL / Terraform",
    },
    LanguageOption {
        id: "html",
        label: "HTML",
    },
    LanguageOption {
        id: "ini",
        label: "INI",
    },
    LanguageOption {
        id: "java",
        label: "Java",
    },
    LanguageOption {
        id: "javascript",
        label: "JavaScript",
    },
    LanguageOption {
        id: "json",
        label: "JSON",
    },
    LanguageOption {
        id: "jsonc",
        label: "JSONC",
    },
    LanguageOption {
        id: "jsonl",
        label: "JSONL",
    },
    LanguageOption {
        id: "julia",
        label: "Julia",
    },
    LanguageOption {
        id: "kotlin",
        label: "Kotlin",
    },
    LanguageOption {
        id: "latex",
        label: "LaTeX",
    },
    LanguageOption {
        id: "less",
        label: "Less",
    },
    LanguageOption {
        id: "lua",
        label: "Lua",
    },
    LanguageOption {
        id: "make",
        label: "Makefile",
    },
    LanguageOption {
        id: "markdown",
        label: "Markdown",
    },
    LanguageOption {
        id: "nix",
        label: "Nix",
    },
    LanguageOption {
        id: "objc",
        label: "Objective-C",
    },
    LanguageOption {
        id: "ocaml",
        label: "OCaml",
    },
    LanguageOption {
        id: "perl",
        label: "Perl",
    },
    LanguageOption {
        id: "php",
        label: "PHP",
    },
    LanguageOption {
        id: "powershell",
        label: "PowerShell",
    },
    LanguageOption {
        id: "proto",
        label: "Protocol Buffers",
    },
    LanguageOption {
        id: "python",
        label: "Python",
    },
    LanguageOption {
        id: "r",
        label: "R",
    },
    LanguageOption {
        id: "ruby",
        label: "Ruby",
    },
    LanguageOption {
        id: "rust",
        label: "Rust",
    },
    LanguageOption {
        id: "sass",
        label: "Sass",
    },
    LanguageOption {
        id: "scala",
        label: "Scala",
    },
    LanguageOption {
        id: "scss",
        label: "SCSS",
    },
    LanguageOption {
        id: "bash",
        label: "Shell",
    },
    LanguageOption {
        id: "sql",
        label: "SQL",
    },
    LanguageOption {
        id: "svelte",
        label: "Svelte",
    },
    LanguageOption {
        id: "svg",
        label: "SVG",
    },
    LanguageOption {
        id: "swift",
        label: "Swift",
    },
    LanguageOption {
        id: "toml",
        label: "TOML",
    },
    LanguageOption {
        id: "tsv",
        label: "TSV",
    },
    LanguageOption {
        id: "typescript",
        label: "TypeScript",
    },
    LanguageOption {
        id: "tsx",
        label: "TypeScript JSX",
    },
    LanguageOption {
        id: "vim",
        label: "Vim Script",
    },
    LanguageOption {
        id: "vue",
        label: "Vue",
    },
    LanguageOption {
        id: "wgsl",
        label: "WGSL",
    },
    LanguageOption {
        id: "xml",
        label: "XML",
    },
    LanguageOption {
        id: "yaml",
        label: "YAML",
    },
    LanguageOption {
        id: "zig",
        label: "Zig",
    },
];

/// Returns the curated list of languages offered in the status-bar picker.
pub fn supported_languages() -> &'static [LanguageOption] {
    SUPPORTED_LANGUAGES
}

/// Normalizes a language identifier or common alias (case-insensitive) into
/// Lyrel's canonical lowercase language id.
pub fn canonical_language_name(language: &str) -> String {
    let lowered = language.trim().to_ascii_lowercase();
    match lowered.as_str() {
        "" | "plain" | "plaintext" | "plain text" | "txt" | "text" => "text".to_string(),
        "rs" => "rust".to_string(),
        "py" | "pyi" | "python3" | "python2" => "python".to_string(),
        "js" | "mjs" | "cjs" | "jsx" => "javascript".to_string(),
        "ts" | "mts" | "cts" => "typescript".to_string(),
        "sh" | "zsh" | "shell" | "shellscript" | "ksh" | "dash" | "ash" => "bash".to_string(),
        "yml" => "yaml".to_string(),
        "md" | "mdx" => "markdown".to_string(),
        "c++" | "cc" | "cxx" | "hpp" | "hh" => "cpp".to_string(),
        "c#" | "cs" => "csharp".to_string(),
        "kt" | "kts" => "kotlin".to_string(),
        "rb" => "ruby".to_string(),
        "makefile" | "gnumakefile" | "mk" => "make".to_string(),
        "ps1" | "psm1" | "psd1" | "pwsh" => "powershell".to_string(),
        "tf" | "tfvars" | "terraform" => "hcl".to_string(),
        "containerfile" => "dockerfile".to_string(),
        "cfg" | "conf" | "editorconfig" => "ini".to_string(),
        "cmd" | "batch" => "bat".to_string(),
        "pl" | "pm" => "perl".to_string(),
        "hs" => "haskell".to_string(),
        "erl" | "hrl" => "erlang".to_string(),
        "clj" | "cljs" | "cljc" | "edn" => "clojure".to_string(),
        "m" | "mm" | "objective-c" | "objectivec" => "objc".to_string(),
        "tex" | "sty" | "cls" => "latex".to_string(),
        "bib" => "bibtex".to_string(),
        "fs" | "fsx" => "fsharp".to_string(),
        "ml" | "mli" => "ocaml".to_string(),
        "jl" => "julia".to_string(),
        "gql" => "graphql".to_string(),
        "ex" | "exs" => "elixir".to_string(),
        "htm" => "html".to_string(),
        "patch" => "diff".to_string(),
        "protobuf" => "proto".to_string(),
        "viml" | "vimscript" => "vim".to_string(),
        _ => lowered,
    }
}

/// Returns a display label for any language id (curated table first, then
/// `two-face` syntax name if available). Returns `None` for plain text.
pub fn language_display_label(id: &str) -> Option<SharedString> {
    let canonical = canonical_language_name(id);
    if canonical == "text" {
        return None;
    }
    if let Some(opt) = SUPPORTED_LANGUAGES.iter().find(|o| o.id == canonical) {
        return Some(SharedString::new_static(opt.label));
    }
    find_syntect_syntax(&canonical).map(|syntax| SharedString::from(syntax.name.clone()))
}

/// Returns `true` if `language` is backed by a compiled Tree-sitter grammar.
pub fn is_tree_sitter_language(language: &str) -> bool {
    let canonical = canonical_language_name(language);
    has_tree_sitter_grammar(&canonical)
}

static CPP_HIGHLIGHTS: LazyLock<()> = LazyLock::new(|| {
    let registry = LanguageRegistry::singleton();
    let (Some(mut cpp), Some(c)) = (registry.language("cpp"), registry.language("c")) else {
        return;
    };
    // Tree-sitter ships C++ highlights as additions to C. Keep the C++
    // patterns first so their more specific captures take precedence in Kit.
    cpp.highlights = format!("{}\n{}", cpp.highlights, c.highlights).into();
    registry.register("cpp", &cpp);
});

fn has_tree_sitter_grammar(canonical: &str) -> bool {
    // `gpui-kit` aliases `"scss"` onto its plain CSS grammar, which lacks
    // SCSS variables/mixins/nesting; route SCSS to `two-face`'s dedicated
    // SCSS TextMate grammar instead.
    if canonical == "text" || canonical == "scss" {
        return false;
    }
    if canonical == "cpp" {
        LazyLock::force(&CPP_HIGHLIGHTS);
    }
    LanguageRegistry::singleton()
        .language(canonical)
        .is_some_and(|config| config.has_grammar())
}

/// Returns `true` if either Tier 1 (Tree-sitter) or Tier 2 (TextMate/Syntect)
/// can highlight `language`.
pub fn has_highlighter(language: &str) -> bool {
    let canonical = canonical_language_name(language);
    if canonical == "text" {
        return false;
    }
    has_tree_sitter_grammar(&canonical) || find_syntect_syntax(&canonical).is_some()
}

/// Creates the unified hybrid [`InputHighlighterFactory`] for `EditorState`.
///
/// Mainstream languages with a registered Tree-sitter grammar use incremental
/// Tree-sitter highlighting and AST folding; all other recognized languages
/// fall back to pure-Rust TextMate/Syntect highlighting mapped onto the active
/// [`HighlightStyleResolver`].
pub fn hybrid_highlighter_factory() -> InputHighlighterFactory {
    hybrid_highlighter_factory_with_bundle(GLOBAL_SYNTECT_BUNDLE.clone())
}

fn hybrid_highlighter_factory_with_bundle(bundle: Arc<SyntectBundle>) -> InputHighlighterFactory {
    Rc::new(move |language| {
        let canonical = canonical_language_name(language);
        if canonical == "text" {
            return None;
        }
        if has_tree_sitter_grammar(&canonical) {
            return Some(
                Box::new(TreeSitterInputHighlighter::new(&canonical)) as Box<dyn InputHighlighter>
            );
        }
        if let Some(syntaxes) = bundle.try_get() {
            return find_syntect_syntax_index(syntaxes, &canonical).map(|syntax_index| {
                Box::new(SyntectInputHighlighter::new(
                    &canonical,
                    bundle.clone(),
                    Some(syntax_index),
                    true,
                )) as Box<dyn InputHighlighter>
            });
        }
        // Bundle is still cold: kick off background warmup and return a
        // pending highlighter that attaches asynchronously without blocking
        // the UI thread.
        bundle.warmup();
        Some(Box::new(SyntectInputHighlighter::new(
            &canonical,
            bundle.clone(),
            None,
            false,
        )) as Box<dyn InputHighlighter>)
    })
}

/// Highlights `text` for `language` using the hybrid Tree-sitter + TextMate
/// engine and resolves styles against `theme` (Lyrel's active [`HighlightTheme`]).
///
/// Returns ordered, non-overlapping `(byte_range, HighlightStyle)` runs
/// covering `0..text.len()`, or an empty `Vec` if `language` is plain text or
/// unrecognized.
pub fn highlight_code_spans(
    language: &str,
    text: &str,
    theme: &HighlightTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    highlight_code_with_resolver(language, text, theme)
}

/// Same as [`highlight_code_spans`], accepting any [`HighlightStyleResolver`].
pub fn highlight_code_with_resolver(
    language: &str,
    text: &str,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if text.is_empty() {
        return Vec::new();
    }
    let canonical = canonical_language_name(language);
    if canonical == "text" {
        return Vec::new();
    }
    if has_tree_sitter_grammar(&canonical) {
        let rope = Rope::from(text);
        let mut highlighter = SyntaxHighlighter::new(&canonical);
        highlighter.update(None, &rope, None);
        return highlighter.styles(&(0..text.len()), resolver);
    }
    let Some(syntax) = find_syntect_syntax(&canonical) else {
        return Vec::new();
    };
    let highlights = parse_syntect(syntax, text);
    resolve_styles(&highlights, &(0..text.len()), resolver)
}

/// Highlights `text` as a whole (preserving multi-line comments and strings)
/// and slices the resulting runs into per-line byte ranges relative to each
/// line's start (excluding trailing `\r` / `\n`).
///
/// Designed for line-oriented consumers such as Git Diff and content-aware
/// Diff views.
pub fn highlight_code_lines(
    language: &str,
    text: &str,
    theme: &HighlightTheme,
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let spans = highlight_code_spans(language, text, theme);
    split_spans_by_line(text, &spans)
}

fn is_excluded_lexical_capture(name: &str) -> bool {
    name == "comment"
        || name.starts_with("comment.")
        || name == "string"
        || name.starts_with("string.")
}

struct ExcludedCaptureClassifier;

impl HighlightStyleResolver for ExcludedCaptureClassifier {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        is_excluded_lexical_capture(name).then(|| HighlightStyle {
            color: Some(gpui_kit::black()),
            ..Default::default()
        })
    }
}

/// Returns ordered, non-overlapping byte ranges classified as comments or
/// string literals by the hybrid Tree-sitter + TextMate syntax highlighter.
///
/// Returns `None` when `language` is plain text or has no grammar, allowing
/// callers to distinguish "no grammar" from "valid grammar with zero
/// comments/strings".
pub fn lexical_excluded_ranges(language: &str, text: &str) -> Option<Vec<Range<usize>>> {
    let canonical = canonical_language_name(language);
    if canonical == "text" {
        return None;
    }
    if text.is_empty() {
        return (has_tree_sitter_grammar(&canonical) || find_syntect_syntax(&canonical).is_some())
            .then(Vec::new);
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut push_merged = |range: Range<usize>| {
        if range.is_empty() {
            return;
        }
        if let Some(last) = ranges.last_mut()
            && last.end >= range.start
        {
            last.end = last.end.max(range.end);
        } else {
            ranges.push(range);
        }
    };
    if has_tree_sitter_grammar(&canonical) {
        let rope = Rope::from(text);
        let mut highlighter = SyntaxHighlighter::new(&canonical);
        highlighter.update(None, &rope, None);
        for (range, style) in highlighter.styles(&(0..text.len()), &ExcludedCaptureClassifier) {
            if style.color.is_some() {
                push_merged(range);
            }
        }
        return Some(ranges);
    }
    let syntax = find_syntect_syntax(&canonical)?;
    for (range, name) in parse_syntect(syntax, text) {
        if is_excluded_lexical_capture(name) {
            push_merged(range);
        }
    }
    Some(ranges)
}

/// Slices document-level byte-range style runs into per-line local byte ranges.
fn split_spans_by_line(
    text: &str,
    spans: &[(Range<usize>, HighlightStyle)],
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let mut lines = Vec::new();
    let mut span_idx = 0usize;
    let mut offset = 0usize;

    for raw_line in LinesWithEndings::from(text) {
        let content_len = raw_line.trim_end_matches('\n').trim_end_matches('\r').len();
        let line_start = offset;
        let line_end = offset + content_len;
        offset += raw_line.len();

        let mut line_runs = Vec::new();
        while span_idx < spans.len() && spans[span_idx].0.end <= line_start {
            span_idx += 1;
        }
        let mut idx = span_idx;
        while idx < spans.len() {
            let (range, style) = &spans[idx];
            if range.start >= line_end {
                break;
            }
            let start = range.start.max(line_start);
            let end = range.end.min(line_end);
            if start < end {
                line_runs.push(((start - line_start)..(end - line_start), *style));
            }
            if range.end <= line_end {
                span_idx = idx + 1;
            }
            idx += 1;
        }
        lines.push(line_runs);
    }
    lines
}

/// Resolves a `two-face` / `syntect` syntax definition for `language`.
fn find_syntect_syntax(language: &str) -> Option<&'static SyntaxReference> {
    let syntaxes = GLOBAL_SYNTECT_BUNDLE.get_or_init();
    find_syntect_syntax_in(syntaxes, language)
}

fn find_syntect_syntax_in<'a>(
    syntaxes: &'a SyntaxSet,
    language: &str,
) -> Option<&'a SyntaxReference> {
    let canonical = canonical_language_name(language);
    if canonical == "text" {
        return None;
    }

    let extra_tokens: &[&str] = match canonical.as_str() {
        "csharp" => &["cs", "C#"],
        "make" => &["Makefile", "make", "mk"],
        "powershell" => &["ps1", "PowerShell"],
        "hcl" => &["tf", "hcl", "Terraform", "HCL"],
        "dockerfile" => &["Dockerfile", "dockerfile"],
        "scss" => &["scss", "SCSS"],
        "sass" => &["sass", "Sass"],
        "less" => &["less", "Less"],
        "vue" => &["vue", "Vue", "Vue Component"],
        "fish" => &["fish", "Fish"],
        "nix" => &["nix", "Nix"],
        "ini" => &["ini", "INI"],
        "wgsl" => &["wgsl", "WGSL"],
        "bat" => &["bat", "Batch File"],
        "objc" => &["m", "Objective-C"],
        "fsharp" => &["fs", "F#"],
        "ocaml" => &["ml", "OCaml"],
        "latex" => &["tex", "LaTeX"],
        "bibtex" => &["bib", "BibTeX"],
        "embedded_template" | "ejs" => &["erb"],
        "markdown_inline" => &["md"],
        "jsonl" => &["json"],
        "svg" => &["xml"],
        "vim" => &["vim", "VimL"],
        "awk" => &["awk", "AWK"],
        "r" => &["R", "r"],
        _ => &[],
    };

    std::iter::once(language)
        .chain(std::iter::once(canonical.as_str()))
        .chain(extra_tokens.iter().copied())
        .find_map(|token| {
            syntaxes
                .find_syntax_by_token(token)
                .or_else(|| syntaxes.find_syntax_by_extension(token))
        })
        .filter(|syntax| syntax.name != "Plain Text")
}

fn find_syntect_syntax_index(syntaxes: &SyntaxSet, language: &str) -> Option<usize> {
    let syntax = find_syntect_syntax_in(syntaxes, language)?;
    syntaxes
        .syntaxes()
        .iter()
        .position(|candidate| std::ptr::eq(candidate, syntax))
}

// ---------------------------------------------------------------------------
// Tier 1: Tree-sitter InputHighlighter
// ---------------------------------------------------------------------------

struct BackgroundTreeSitter {
    highlighter: SyntaxHighlighter,
    revision: u64,
    has_valid_tree: bool,
}

#[derive(Default)]
struct TreeSitterEditHistory {
    revision: u64,
    full_reset_rev: Option<u64>,
    edits: Vec<(u64, InputEdit)>,
}

impl TreeSitterEditHistory {
    fn record_full_reset(&mut self) -> u64 {
        self.revision += 1;
        self.full_reset_rev = Some(self.revision);
        self.edits.clear();
        self.revision
    }

    fn record_edit(&mut self, edit: InputEdit) -> u64 {
        self.revision += 1;
        if self.edits.len() >= TS_MAX_BG_EDIT_LOG {
            self.full_reset_rev = Some(self.revision);
            self.edits.clear();
        } else {
            self.edits.push((self.revision, edit));
        }
        self.revision
    }

    fn record_batch(&mut self, edits: &[InputEdit]) -> u64 {
        self.revision += 1;
        if edits.is_empty() {
            return self.revision;
        }
        if self.edits.len().saturating_add(edits.len()) > TS_MAX_BG_EDIT_LOG {
            self.full_reset_rev = Some(self.revision);
            self.edits.clear();
        } else {
            for &edit in edits {
                self.edits.push((self.revision, edit));
            }
        }
        self.revision
    }

    fn prune_up_to(&mut self, revision: u64) {
        self.edits.retain(|(rev, _)| *rev > revision);
        if self
            .full_reset_rev
            .is_some_and(|reset_rev| reset_rev <= revision)
        {
            self.full_reset_rev = None;
        }
    }
}

struct TreeSitterInputHighlighter {
    inner: Rc<RefCell<SyntaxHighlighter>>,
    inner_has_valid_tree: Rc<RefCell<bool>>,
    bg: Arc<Mutex<Option<BackgroundTreeSitter>>>,
    history: Rc<RefCell<TreeSitterEditHistory>>,
    parse_task: Rc<RefCell<Option<Task<()>>>>,
}

impl TreeSitterInputHighlighter {
    fn new(language: &str) -> Self {
        Self {
            inner: Rc::new(RefCell::new(SyntaxHighlighter::new(language))),
            inner_has_valid_tree: Rc::new(RefCell::new(false)),
            bg: Arc::new(Mutex::new(None)),
            history: Rc::new(RefCell::new(TreeSitterEditHistory::default())),
            parse_task: Rc::new(RefCell::new(None)),
        }
    }

    fn finish_update(
        &mut self,
        completed: bool,
        target_rev: u64,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        if completed {
            *self.inner_has_valid_tree.borrow_mut() = true;
            self.parse_task.borrow_mut().take();
            return;
        }

        let highlighter = self.inner.clone();
        let inner_has_valid_tree = self.inner_has_valid_tree.clone();
        let bg = self.bg.clone();
        let history = self.history.clone();
        let parse_task = self.parse_task.clone();
        let language = highlighter.borrow().language().clone();
        let compute_folds = folding && tree_sitter_folding_allowed(text);
        let (snapshot_full_reset, snapshot_edits) = {
            let h = history.borrow();
            (h.full_reset_rev, h.edits.clone())
        };
        let text = text.clone();

        let task = cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(PARSE_DEBOUNCE).await;
            let bg_for_parse = bg.clone();
            let folds = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = bg_for_parse.lock().unwrap_or_else(|e| e.into_inner());
                    let worker = guard.get_or_insert_with(|| BackgroundTreeSitter {
                        highlighter: SyntaxHighlighter::new(&language),
                        revision: 0,
                        has_valid_tree: false,
                    });

                    if worker.revision < target_rev {
                        let needs_full_reset = !worker.has_valid_tree
                            || worker.highlighter.tree().is_none()
                            || snapshot_full_reset
                                .is_some_and(|reset_rev| reset_rev > worker.revision);
                        if needs_full_reset {
                            if worker.highlighter.text() == &text {
                                worker.highlighter.edit_tree(None, &different_rope(&text));
                            }
                            worker.highlighter.update(None, &text, None);
                        } else {
                            let edits_to_apply: Vec<InputEdit> = snapshot_edits
                                .iter()
                                .filter(|(rev, _)| *rev > worker.revision && *rev <= target_rev)
                                .map(|(_, edit)| *edit)
                                .collect();
                            if let Some((&last_edit, earlier_edits)) = edits_to_apply.split_last() {
                                if !earlier_edits.is_empty() {
                                    let scratch = different_rope(&text);
                                    for &edit in earlier_edits {
                                        worker.highlighter.edit_tree(Some(edit), &scratch);
                                    }
                                }
                                worker.highlighter.update(Some(last_edit), &text, None);
                            } else if worker.highlighter.text() != &text {
                                worker.highlighter.update(None, &text, None);
                            }
                        }
                        worker.has_valid_tree = true;
                        worker.revision = target_rev;
                    }

                    if compute_folds {
                        worker
                            .highlighter
                            .tree()
                            .map(extract_fold_ranges)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                })
                .await;

            if history.borrow().revision != target_rev {
                return;
            }
            {
                let mut guard = bg.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(worker) = guard.as_mut()
                    && worker.revision == target_rev
                {
                    std::mem::swap(&mut *highlighter.borrow_mut(), &mut worker.highlighter);
                    std::mem::swap(
                        &mut *inner_has_valid_tree.borrow_mut(),
                        &mut worker.has_valid_tree,
                    );
                    history.borrow_mut().prune_up_to(target_rev);
                }
            }
            let _ = entity.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(folds, cx);
            });
        });
        parse_task.borrow_mut().replace(task);
    }
}

impl InputHighlighter for TreeSitterInputHighlighter {
    fn language(&self) -> SharedString {
        self.inner.borrow().language().clone()
    }

    fn update(
        &mut self,
        edit: Option<BaseInputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let edit = edit.map(to_tree_sitter_edit);
        let target_rev = match edit {
            Some(ts_edit) => self.history.borrow_mut().record_edit(ts_edit),
            None => {
                *self.inner_has_valid_tree.borrow_mut() = false;
                self.history.borrow_mut().record_full_reset()
            }
        };
        let completed = {
            let mut highlighter = self.inner.borrow_mut();
            if text.len() > TS_SYNC_PARSE_MAX_BYTES {
                highlighter.edit_tree(edit, text);
                false
            } else {
                highlighter.update(edit, text, Some(TS_SYNC_PARSE_TIMEOUT))
            }
        };
        self.finish_update(completed, target_rev, text, folding, window, cx);
    }

    fn update_batch(
        &mut self,
        edits: &[(BaseInputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else {
            return;
        };
        let ts_edits: Vec<InputEdit> = edits
            .iter()
            .map(|(edit, _)| to_tree_sitter_edit(*edit))
            .collect();
        let target_rev = self.history.borrow_mut().record_batch(&ts_edits);
        let completed = {
            let mut highlighter = self.inner.borrow_mut();
            if text.len() > TS_SYNC_PARSE_MAX_BYTES {
                for &edit in &ts_edits {
                    highlighter.edit_tree(Some(edit), text);
                }
                false
            } else if let Some((&last_edit, earlier_edits)) = ts_edits.split_last() {
                // Apply earlier edits using a distinct scratch rope so `update`
                // does not short-circuit on `self.text == text` before parsing.
                if !earlier_edits.is_empty() {
                    let scratch = different_rope(text);
                    for &edit in earlier_edits {
                        highlighter.edit_tree(Some(edit), &scratch);
                    }
                }
                highlighter.update(Some(last_edit), text, Some(TS_SYNC_PARSE_TIMEOUT))
            } else {
                true
            }
        };
        self.finish_update(completed, target_rev, text, folding, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        if !tree_sitter_folding_allowed(text) {
            return Vec::new();
        }
        self.inner
            .borrow()
            .tree()
            .map(extract_fold_ranges)
            .unwrap_or_default()
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        if !tree_sitter_folding_allowed(text) {
            return Vec::new();
        }
        self.inner
            .borrow()
            .tree()
            .map(|tree| extract_fold_ranges_in_range(tree, range))
            .unwrap_or_default()
    }
}

fn tree_sitter_folding_allowed(text: &Rope) -> bool {
    text.len() <= TS_FOLD_MAX_BYTES && text.lines_len() <= TS_FOLD_MAX_LINES
}

/// Returns a tiny `Rope` guaranteed not to equal `target`, used when applying
/// intermediate `edit_tree` calls before a final incremental `update`.
fn different_rope(target: &Rope) -> Rope {
    if target.len() == 0 {
        Rope::from(" ")
    } else {
        Rope::new()
    }
}

fn to_tree_sitter_edit(edit: BaseInputEdit) -> InputEdit {
    InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: Point::new(edit.start_position.row, edit.start_position.column),
        old_end_position: Point::new(edit.old_end_position.row, edit.old_end_position.column),
        new_end_position: Point::new(edit.new_end_position.row, edit.new_end_position.column),
    }
}

fn extract_fold_ranges(tree: &tree_sitter::Tree) -> Vec<FoldRange> {
    extract_fold_ranges_in_range(tree, 0..usize::MAX)
}

fn extract_fold_ranges_in_range(
    tree: &tree_sitter::Tree,
    byte_range: Range<usize>,
) -> Vec<FoldRange> {
    fn collect(node: tree_sitter::Node, bytes: &Range<usize>, ranges: &mut Vec<FoldRange>) {
        if node.end_byte() <= bytes.start || node.start_byte() >= bytes.end {
            return;
        }
        let start = node.start_position().row;
        let end = node.end_position().row;
        if end.saturating_sub(start) < 2 {
            return;
        }
        ranges.push(FoldRange::new(start, end));
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            collect(child, bytes, ranges);
        }
    }

    let root = tree.root_node();
    let mut ranges = Vec::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        collect(child, &byte_range, &mut ranges);
    }
    ranges.sort_by_key(|range| range.start_line);
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

// ---------------------------------------------------------------------------
// Tier 2: TextMate / Syntect InputHighlighter
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LineParseState {
    parse_state: ParseState,
    scope_stack: ScopeStack,
}

impl LineParseState {
    fn initial(syntax: &SyntaxReference) -> Self {
        Self {
            parse_state: ParseState::new(syntax),
            scope_stack: ScopeStack::new(),
        }
    }
}

#[derive(Clone)]
struct CachedLine {
    /// Line-relative semantic capture spans `(start..end, capture_name)`.
    spans: Highlights,
    /// Lexical state after parsing this line (input state for `line + 1`).
    end_state: LineParseState,
}

struct ViewportLookbackCache {
    generation: u64,
    base_line: usize,
    lines: Vec<CachedLine>,
}

struct SyntectCache {
    text: Rope,
    syntax_index: Option<usize>,
    syntax_resolved: bool,
    lines: Vec<CachedLine>,
    lookback: Option<ViewportLookbackCache>,
    scope_names: HashMap<Scope, Option<&'static str>>,
    generation: u64,
}

impl SyntectCache {
    fn new(syntax_index: Option<usize>, syntax_resolved: bool) -> Self {
        Self {
            text: Rope::new(),
            syntax_index,
            syntax_resolved,
            lines: Vec::new(),
            lookback: None,
            scope_names: HashMap::new(),
            generation: 0,
        }
    }
}

fn should_compute_syntect_folds(folding: bool, text: &Rope) -> bool {
    folding && text.len() <= SYNTECT_FOLD_MAX_BYTES && text.lines_len() <= SYNTECT_FOLD_MAX_LINES
}

struct SyntectInputHighlighter {
    language: SharedString,
    bundle: Arc<SyntectBundle>,
    max_line_bytes: usize,
    cache: Rc<RefCell<SyntectCache>>,
    folds: Rc<RefCell<Vec<FoldRange>>>,
    parse_task: Option<Task<()>>,
}

impl SyntectInputHighlighter {
    fn new(
        language: &str,
        bundle: Arc<SyntectBundle>,
        syntax_index: Option<usize>,
        syntax_resolved: bool,
    ) -> Self {
        Self {
            language: language.to_owned().into(),
            bundle,
            max_line_bytes: SYNTECT_MAX_LINE_BYTES,
            cache: Rc::new(RefCell::new(SyntectCache::new(
                syntax_index,
                syntax_resolved,
            ))),
            folds: Rc::default(),
            parse_task: None,
        }
    }

    fn apply_invalidation(
        &mut self,
        earliest_line: usize,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let compute_folds = should_compute_syntect_folds(folding, text);
        let max_line_bytes = self.max_line_bytes;

        if !compute_folds {
            self.folds.borrow_mut().clear();
        }

        // If the syntax bundle is still warming up off the UI thread, record
        // the latest buffer snapshot and attach asynchronously once ready.
        let Some(syntaxes) = self.bundle.try_get() else {
            let generation = {
                let mut cache = self.cache.borrow_mut();
                cache.generation = cache.generation.wrapping_add(1);
                cache.text = text.clone();
                cache.lines.clear();
                cache.lookback = None;
                cache.generation
            };
            let ready_rx = self.bundle.subscribe_ready();
            self.bundle.warmup();

            let bundle = self.bundle.clone();
            let language = self.language.clone();
            let cache_rc = self.cache.clone();
            let folds_rc = self.folds.clone();
            let text = text.clone();
            self.parse_task = Some(cx.spawn_in(window, async move |entity, cx| {
                if let Some(rx) = ready_rx {
                    let _ = rx.recv().await;
                }
                let (syntax_index, parsed, folded) = cx
                    .background_executor()
                    .spawn(async move {
                        let syntaxes = bundle.get_or_init();
                        let Some(syntax_index) =
                            find_syntect_syntax_index(syntaxes, language.as_ref())
                        else {
                            return (None, Vec::new(), Vec::new());
                        };
                        let syntax = &syntaxes.syntaxes()[syntax_index];
                        let total_lines = text.lines_len();
                        let mut state = LineParseState::initial(syntax);
                        let mut names = HashMap::new();
                        let mut lines = Vec::with_capacity(total_lines);
                        for line_idx in 0..total_lines {
                            let line = rope_line_str(&text, line_idx);
                            let spans = parse_syntect_line(
                                &line,
                                &mut state,
                                syntaxes,
                                &mut names,
                                max_line_bytes,
                            );
                            lines.push(CachedLine {
                                spans,
                                end_state: state.clone(),
                            });
                        }
                        let folded = if compute_folds {
                            brace_fold_ranges(&text.to_string())
                        } else {
                            Vec::new()
                        };
                        (Some(syntax_index), lines, folded)
                    })
                    .await;

                let applied = {
                    let mut cache = cache_rc.borrow_mut();
                    cache.syntax_index = syntax_index;
                    cache.syntax_resolved = true;
                    if cache.generation == generation {
                        cache.lines = parsed;
                        cache.lookback = None;
                        true
                    } else {
                        false
                    }
                };
                if applied {
                    *folds_rc.borrow_mut() = folded.clone();
                    let _ = entity.update(cx, |state, cx| {
                        state.apply_highlighter_fold_candidates(folded, cx);
                    });
                }
            }));
            return;
        };

        let syntax_index = {
            let mut cache = self.cache.borrow_mut();
            if !cache.syntax_resolved {
                cache.syntax_index = find_syntect_syntax_index(syntaxes, self.language.as_ref());
                cache.syntax_resolved = true;
            }
            cache.syntax_index
        };

        let Some(syntax_index) = syntax_index else {
            self.parse_task = None;
            let mut cache = self.cache.borrow_mut();
            cache.generation = cache.generation.wrapping_add(1);
            cache.text = text.clone();
            cache.lines.clear();
            cache.lookback = None;
            self.folds.borrow_mut().clear();
            return;
        };

        let syntax = &syntaxes.syntaxes()[syntax_index];
        let (generation, start_line, start_state, total_lines) = {
            let mut cache = self.cache.borrow_mut();
            cache.generation = cache.generation.wrapping_add(1);
            cache.text = text.clone();
            cache.lines.truncate(earliest_line);
            cache.lookback = None;
            step_syntect_lines(
                &mut cache,
                syntax,
                syntaxes,
                SYNTECT_FRAME_LINE_BUDGET,
                max_line_bytes,
            );
            let total_lines = cache.text.lines_len();
            let start_line = cache.lines.len();
            let start_state = cache
                .lines
                .last()
                .map(|line| line.end_state.clone())
                .unwrap_or_else(|| LineParseState::initial(syntax));
            (cache.generation, start_line, start_state, total_lines)
        };

        if start_line >= total_lines {
            self.parse_task = None;
            *self.folds.borrow_mut() = if compute_folds {
                brace_fold_ranges(&text.to_string())
            } else {
                Vec::new()
            };
            return;
        }

        let bundle = self.bundle.clone();
        let cache_rc = self.cache.clone();
        let folds_rc = self.folds.clone();
        let text = text.clone();
        self.parse_task = Some(cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(PARSE_DEBOUNCE).await;
            let (parsed_tail, folded) = cx
                .background_executor()
                .spawn(async move {
                    let syntaxes = bundle.get_or_init();
                    let mut state = start_state;
                    let mut names = HashMap::new();
                    let mut tail = Vec::with_capacity(total_lines.saturating_sub(start_line));
                    for line_idx in start_line..total_lines {
                        let line = rope_line_str(&text, line_idx);
                        let spans = parse_syntect_line(
                            &line,
                            &mut state,
                            syntaxes,
                            &mut names,
                            max_line_bytes,
                        );
                        tail.push(CachedLine {
                            spans,
                            end_state: state.clone(),
                        });
                    }
                    let folded = if compute_folds {
                        brace_fold_ranges(&text.to_string())
                    } else {
                        Vec::new()
                    };
                    (tail, folded)
                })
                .await;

            let applied = {
                let mut cache = cache_rc.borrow_mut();
                if cache.generation == generation {
                    if cache.lines.len() <= start_line {
                        let skip = start_line.saturating_sub(cache.lines.len());
                        if skip == 0 {
                            cache.lines.extend(parsed_tail);
                        }
                    } else {
                        let already = cache.lines.len() - start_line;
                        if already < parsed_tail.len() {
                            cache.lines.extend(parsed_tail.into_iter().skip(already));
                        }
                    }
                    cache.lookback = None;
                    true
                } else {
                    false
                }
            };

            if applied {
                *folds_rc.borrow_mut() = folded.clone();
                let _ = entity.update(cx, |state, cx| {
                    state.apply_highlighter_fold_candidates(folded, cx);
                });
            }
        }));
    }
}

impl InputHighlighter for SyntectInputHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        edit: Option<BaseInputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let earliest_line = edit.map_or(0, |e| e.start_position.row);
        self.apply_invalidation(earliest_line, text, folding, window, cx);
    }

    fn update_batch(
        &mut self,
        edits: &[(BaseInputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else {
            return;
        };
        let earliest_line = edits
            .iter()
            .map(|(edit, _)| edit.start_position.row)
            .min()
            .unwrap_or(0);
        self.apply_invalidation(earliest_line, text, folding, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut cache_guard = self.cache.borrow_mut();
        let cache = &mut *cache_guard;
        let doc_len = cache.text.len();
        let clamped_start = range.start.min(doc_len);
        let clamped_end = range.end.min(doc_len);
        if clamped_start >= clamped_end {
            return resolve_cached_line_styles(&cache.text, &cache.lines, 0, range, resolver);
        }

        let Some(syntaxes) = self.bundle.try_get() else {
            return resolve_cached_line_styles(&cache.text, &[], 0, range, resolver);
        };
        if !cache.syntax_resolved {
            cache.syntax_index = find_syntect_syntax_index(syntaxes, self.language.as_ref());
            cache.syntax_resolved = true;
        }
        let Some(syntax_index) = cache.syntax_index else {
            return resolve_cached_line_styles(&cache.text, &[], 0, range, resolver);
        };
        let syntax = &syntaxes.syntaxes()[syntax_index];

        let start_line = cache.text.offset_to_point(clamped_start).row;
        let end_line = cache.text.offset_to_point(clamped_end - 1).row;
        let cached_len = cache.lines.len();

        if end_line < cached_len {
            return resolve_cached_line_styles(&cache.text, &cache.lines, 0, range, resolver);
        }

        if end_line < cached_len + SYNTECT_FRAME_LINE_BUDGET {
            let needed = (end_line + 1).saturating_sub(cached_len);
            step_syntect_lines(cache, syntax, syntaxes, needed, self.max_line_bytes);
            return resolve_cached_line_styles(&cache.text, &cache.lines, 0, range, resolver);
        }

        let cache_hit = cache.lookback.as_ref().is_some_and(|lb| {
            lb.generation == cache.generation
                && lb.base_line <= start_line
                && end_line < lb.base_line + lb.lines.len()
        });
        if !cache_hit {
            let lookback_start = start_line.saturating_sub(SYNTECT_VIEWPORT_LOOKBACK_LINES);
            let mut state = if lookback_start > 0 && lookback_start <= cache.lines.len() {
                cache.lines[lookback_start - 1].end_state.clone()
            } else {
                LineParseState::initial(syntax)
            };
            let mut lookback_lines = Vec::with_capacity(end_line - lookback_start + 1);
            for line_idx in lookback_start..=end_line {
                let line = rope_line_str(&cache.text, line_idx);
                let spans = parse_syntect_line(
                    &line,
                    &mut state,
                    syntaxes,
                    &mut cache.scope_names,
                    self.max_line_bytes,
                );
                lookback_lines.push(CachedLine {
                    spans,
                    end_state: state.clone(),
                });
            }
            cache.lookback = Some(ViewportLookbackCache {
                generation: cache.generation,
                base_line: lookback_start,
                lines: lookback_lines,
            });
        }

        if let Some(lb) = cache.lookback.as_ref() {
            return resolve_cached_line_styles(
                &cache.text,
                &lb.lines,
                lb.base_line,
                range,
                resolver,
            );
        }
        resolve_cached_line_styles(&cache.text, &cache.lines, 0, range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        if !should_compute_syntect_folds(true, text) {
            return Vec::new();
        }
        self.folds.borrow().clone()
    }
}

fn rope_line_str(rope: &Rope, line_idx: usize) -> std::borrow::Cow<'_, str> {
    let start = rope.line_start_offset(line_idx);
    let end = if line_idx + 1 < rope.lines_len() {
        rope.line_start_offset(line_idx + 1)
    } else {
        rope.len()
    };
    let slice = rope.slice(start..end);
    match slice.as_str() {
        Some(s) => std::borrow::Cow::Borrowed(s),
        None => std::borrow::Cow::Owned(slice.to_string()),
    }
}

fn parse_syntect_line(
    line: &str,
    state: &mut LineParseState,
    syntaxes: &SyntaxSet,
    names: &mut HashMap<Scope, Option<&'static str>>,
    max_line_bytes: usize,
) -> Highlights {
    if line.len() > max_line_bytes {
        // Skip tokenizing over-long lines (e.g. minified bundles) while
        // carrying `(ParseState, ScopeStack)` forward unchanged so enclosing
        // multi-line comments or strings do not corrupt subsequent lines.
        return Highlights::new();
    }

    let mut highlights = Highlights::new();
    let mut push = |range: Range<usize>, scopes: &ScopeStack, highlights: &mut Highlights| {
        if range.is_empty() {
            return;
        }
        // Innermost semantic scope wins, while delimiter/container scopes yield
        // `None` so quotes stay colored as `string` and comment markers as `comment`.
        let name = scopes
            .scopes
            .iter()
            .rev()
            .find_map(|scope| *names.entry(*scope).or_insert_with(|| semantic_name(*scope)));
        if let Some(name) = name {
            match highlights.last_mut() {
                Some((last, last_name)) if last.end == range.start && *last_name == name => {
                    last.end = range.end;
                }
                _ => highlights.push((range, name)),
            }
        }
    };

    if let Ok(operations) = state.parse_state.parse_line(line, syntaxes) {
        let mut cursor = 0;
        for (index, operation) in operations {
            push(cursor..index, &state.scope_stack, &mut highlights);
            let _ = state.scope_stack.apply(&operation);
            cursor = index;
        }
        push(cursor..line.len(), &state.scope_stack, &mut highlights);
    }
    highlights
}

fn step_syntect_lines(
    cache: &mut SyntectCache,
    syntax: &SyntaxReference,
    syntaxes: &SyntaxSet,
    max_lines: usize,
    max_line_bytes: usize,
) {
    let total_lines = cache.text.lines_len();
    let target = (cache.lines.len() + max_lines).min(total_lines);
    if cache.lines.len() >= target {
        return;
    }
    let mut state = cache
        .lines
        .last()
        .map(|line| line.end_state.clone())
        .unwrap_or_else(|| LineParseState::initial(syntax));
    for line_idx in cache.lines.len()..target {
        let line = rope_line_str(&cache.text, line_idx);
        let spans = parse_syntect_line(
            &line,
            &mut state,
            syntaxes,
            &mut cache.scope_names,
            max_line_bytes,
        );
        cache.lines.push(CachedLine {
            spans,
            end_state: state.clone(),
        });
    }
}

fn resolve_cached_line_styles(
    rope: &Rope,
    lines: &[CachedLine],
    base_line: usize,
    range: &Range<usize>,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if range.is_empty() {
        return Vec::new();
    }
    let doc_len = rope.len();
    let clamped_start = range.start.min(doc_len);
    let clamped_end = range.end.min(doc_len);
    let mut runs = Vec::new();
    let mut cursor = range.start;

    if clamped_start < clamped_end {
        let start_line = rope.offset_to_point(clamped_start).row;
        let end_line = rope.offset_to_point(clamped_end - 1).row;

        for line_idx in start_line..=end_line {
            let Some(rel_idx) = line_idx.checked_sub(base_line) else {
                continue;
            };
            let Some(cached) = lines.get(rel_idx) else {
                break;
            };
            let line_offset = rope.line_start_offset(line_idx);
            for (local_span, name) in &cached.spans {
                let start = (line_offset + local_span.start).max(range.start);
                let end = (line_offset + local_span.end).min(range.end);
                if start >= end || end <= cursor {
                    continue;
                }
                if cursor < start {
                    runs.push((cursor..start, HighlightStyle::default()));
                }
                let style = resolver.style(name).unwrap_or_default();
                match runs.last_mut() {
                    Some((last_range, last_style))
                        if last_range.end == start && *last_style == style =>
                    {
                        last_range.end = end;
                    }
                    _ => runs.push((start..end, style)),
                }
                cursor = end;
            }
        }
    }

    if cursor < range.end {
        match runs.last_mut() {
            Some((last_range, last_style))
                if last_range.end == cursor && *last_style == HighlightStyle::default() =>
            {
                last_range.end = range.end;
            }
            _ => runs.push((cursor..range.end, HighlightStyle::default())),
        }
    }
    runs
}

/// Runs syntect over `text` and collects merged `(byte_range, capture_name)` runs.
fn parse_syntect(syntax: &SyntaxReference, text: &str) -> Highlights {
    let syntaxes = GLOBAL_SYNTECT_BUNDLE.get_or_init();
    let mut state = LineParseState::initial(syntax);
    let mut names = HashMap::<Scope, Option<&'static str>>::new();
    let mut highlights = Highlights::new();
    let mut offset = 0;

    for line in LinesWithEndings::from(text) {
        for (span, name) in parse_syntect_line(
            line,
            &mut state,
            syntaxes,
            &mut names,
            SYNTECT_MAX_LINE_BYTES,
        ) {
            let range = (offset + span.start)..(offset + span.end);
            match highlights.last_mut() {
                Some((last, last_name)) if last.end == range.start && *last_name == name => {
                    last.end = range.end;
                }
                _ => highlights.push((range, name)),
            }
        }
        offset += line.len();
    }
    highlights
}

/// Maps a TextMate scope onto one of `gpui-kit`'s 41 semantic capture names,
/// or `None` to defer to an enclosing scope.
fn semantic_name(scope: Scope) -> Option<&'static str> {
    let scope = scope.build_string();
    let is = |prefix: &str| {
        scope == prefix
            || scope
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    };

    let name = if is("punctuation.definition.string")
        || is("punctuation.definition.comment")
        || is("invalid")
        || is("meta")
        || is("source")
        || is("text")
    {
        return None;
    } else if is("comment.block.documentation") || is("comment.line.documentation") {
        "comment.doc"
    } else if is("comment") {
        "comment"
    } else if is("constant.character.escape") {
        "string.escape"
    } else if is("string.regexp") {
        "string.regex"
    } else if is("string") {
        "string"
    } else if is("constant.numeric") {
        "number"
    } else if is("constant.language.boolean") {
        "boolean"
    } else if is("constant") || is("support.constant") || is("entity.name.constant") {
        "constant"
    } else if is("keyword.operator") {
        "operator"
    } else if is("keyword.control.import") || is("meta.preprocessor") {
        "preproc"
    } else if is("keyword") || is("storage.modifier") {
        "keyword"
    } else if is("storage.type") {
        if [
            "class",
            "enum",
            "function",
            "impl",
            "interface",
            "module",
            "namespace",
            "struct",
            "trait",
            "type",
            "let",
            "var",
            "const",
        ]
        .iter()
        .any(|word| scope.contains(word))
        {
            "keyword"
        } else {
            "type"
        }
    } else if is("entity.name.function")
        || is("support.function")
        || is("variable.function")
        || is("meta.function-call")
    {
        "function"
    } else if is("entity.name.type")
        || is("entity.name.class")
        || is("entity.name.struct")
        || is("entity.name.enum")
        || is("entity.name.trait")
        || is("entity.name.interface")
        || is("entity.other.inherited-class")
        || is("support.type")
        || is("support.class")
    {
        "type"
    } else if is("entity.name.tag") {
        "tag"
    } else if is("entity.other.attribute-name") {
        "attribute"
    } else if is("entity.name.label") {
        "label"
    } else if is("entity.name.section") || is("markup.heading") {
        "title"
    } else if is("variable.language") {
        "variable.special"
    } else if is("variable.other.member")
        || is("variable.other.property")
        || is("support.variable.property")
        || is("meta.mapping.key")
    {
        "property"
    } else if is("variable") {
        "variable"
    } else if is("markup.bold") {
        "emphasis.strong"
    } else if is("markup.italic") {
        "emphasis"
    } else if is("markup.underline.link") {
        "link_uri"
    } else if is("markup.raw") {
        "text.literal"
    } else if is("markup.list") {
        "punctuation.list_marker"
    } else if is("punctuation.section") || is("punctuation.definition.block") {
        "punctuation.bracket"
    } else if is("punctuation.separator") || is("punctuation.terminator") {
        "punctuation.delimiter"
    } else if is("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

/// Converts ordered, non-overlapping highlights into gap-free style runs over `range`.
fn resolve_styles(
    highlights: &[(Range<usize>, &'static str)],
    range: &Range<usize>,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let first = highlights.partition_point(|(highlight, _)| highlight.end <= range.start);
    let mut runs = Vec::new();
    let mut cursor = range.start;

    for (highlight, name) in &highlights[first..] {
        if highlight.start >= range.end {
            break;
        }
        let start = highlight.start.max(range.start);
        let end = highlight.end.min(range.end);
        if start >= end || end <= cursor {
            continue;
        }
        if cursor < start {
            runs.push((cursor..start, HighlightStyle::default()));
        }
        runs.push((start..end, resolver.style(name).unwrap_or_default()));
        cursor = end;
    }

    if cursor < range.end {
        runs.push((cursor..range.end, HighlightStyle::default()));
    }
    runs
}

/// Heuristic brace-based fold candidates for TextMate-highlighted buffers.
fn brace_fold_ranges(text: &str) -> Vec<FoldRange> {
    let mut starts = Vec::new();
    let mut ranges = Vec::new();

    for (line_number, line) in text.lines().enumerate() {
        let mut chars = line.chars().peekable();
        let mut quote = None;
        let mut escaped = false;
        while let Some(character) = chars.next() {
            match quote {
                Some(open) => {
                    if escaped {
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == open {
                        quote = None;
                    }
                }
                None => match character {
                    '/' if chars.peek() == Some(&'/') => break,
                    '#' => break,
                    '"' | '\'' | '`' => quote = Some(character),
                    '{' => starts.push(line_number),
                    '}' => {
                        if let Some(start) = starts.pop()
                            && line_number.saturating_sub(start) >= 2
                        {
                            ranges.push(FoldRange::new(start, line_number));
                        }
                    }
                    _ => {}
                },
            }
        }
    }
    ranges.sort_by_key(|range| range.start_line);
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AppContext as _;
    use lyrel_ui_base::presentation::build_highlight_theme;
    use lyrel_ui_base::presets;

    fn test_theme() -> HighlightTheme {
        let preset = presets::builtins()
            .into_iter()
            .next()
            .expect("at least one builtin theme");
        build_highlight_theme(&preset)
    }

    #[test]
    fn tree_sitter_primary_highlights_rust_and_typescript() {
        let theme = test_theme();

        assert!(is_tree_sitter_language("rust"));
        assert!(is_tree_sitter_language("typescript"));

        let rust_code = "fn main() {\n    let msg = \"hello\";\n}\n";
        let rust_spans = highlight_code_spans("rust", rust_code, &theme);
        assert!(
            rust_spans.iter().any(|(_, style)| style.color.is_some()),
            "expected styled spans for Rust via Tree-sitter"
        );
        // Keyword `fn` should resolve to the active theme's keyword color.
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        assert!(
            rust_spans
                .iter()
                .any(|(r, s)| &rust_code[r.clone()] == "fn" && s.color == keyword_color),
            "expected `fn` to use theme keyword color"
        );

        let ts_code = "export function greet(name: string): number { return 42; }\n";
        let ts_spans = highlight_code_spans("typescript", ts_code, &theme);
        assert!(
            ts_spans.iter().any(|(_, style)| style.color.is_some()),
            "expected styled spans for TypeScript via Tree-sitter"
        );
    }

    #[test]
    fn cpp_highlighting_uses_shared_c_syntax_without_a_language_server() {
        let theme = test_theme();
        let source = "// note\nint demo() { if (42) return puts(\"hello\"); /* tail */ }\n";
        let spans = highlight_code_spans("cpp", source, &theme);
        for (token, slot) in [
            ("// note", "comment"),
            ("int", "type"),
            ("if", "keyword"),
            ("42", "number"),
            ("return", "keyword"),
            ("\"hello\"", "string"),
            ("/* tail */", "comment"),
        ] {
            let expected = theme.style(slot).unwrap();
            assert!(
                spans.iter().any(|(range, style)| {
                    &source[range.clone()] == token && *style == expected
                }),
                "expected {token:?} to use the {slot} style"
            );
        }
    }

    #[test]
    fn textmate_fallback_highlights_long_tail_languages_with_lyrel_theme() {
        let theme = test_theme();

        let cases: &[(&str, &str)] = &[
            (
                "dockerfile",
                "FROM rust:1.85 AS builder\nWORKDIR /app\nRUN cargo build\n",
            ),
            (
                "powershell",
                "function Get-Greeting {\n    $msg = \"hello\"\n    Write-Host $msg\n}\n",
            ),
            ("ini", "[section]\nkey = value\n# a comment\n"),
            (
                "scss",
                "$primary: #336699;\n.btn {\n  color: $primary;\n}\n",
            ),
            (
                "less",
                "@primary: #336699;\n.btn {\n  color: @primary;\n}\n",
            ),
            (
                "nix",
                "{ pkgs ? import <nixpkgs> {} }:\npkgs.mkShell { buildInputs = [ pkgs.rustc ]; }\n",
            ),
            (
                "hcl",
                "resource \"aws_s3_bucket\" \"example\" {\n  bucket = \"my-bucket\"\n}\n",
            ),
            ("fish", "function greet\n    echo \"hi\"\nend\n"),
            (
                "vue",
                "<template><div class=\"hi\">Hello</div></template>\n<script>export default {}</script>\n",
            ),
            (
                "wgsl",
                "@fragment\nfn fs_main() -> @location(0) vec4<f32> {\n    return vec4<f32>(1.0);\n}\n",
            ),
        ];

        for &(lang, code) in cases {
            assert!(
                !is_tree_sitter_language(lang),
                "`{lang}` is expected to use the TextMate fallback tier"
            );
            assert!(
                has_highlighter(lang),
                "`{lang}` should be supported by TextMate fallback"
            );
            let spans = highlight_code_spans(lang, code, &theme);
            assert!(
                spans.iter().any(|(_, style)| style.color.is_some()),
                "expected styled spans for `{lang}` via TextMate fallback"
            );
        }

        // SCSS is also highlighted cleanly (via gpui-kit's CSS grammar or TextMate).
        let scss_spans = highlight_code_spans(
            "scss",
            "$primary: #336699;\n.btn {\n  color: $primary;\n}\n",
            &theme,
        );
        assert!(
            scss_spans.iter().any(|(_, style)| style.color.is_some()),
            "expected styled spans for `scss`"
        );
    }

    #[test]
    fn all_supported_non_plain_languages_have_highlighters() {
        for opt in supported_languages() {
            if opt.id == "text" || opt.id == "tsv" {
                continue;
            }
            assert!(
                has_highlighter(opt.id),
                "supported language `{}` ({}) has no highlighter",
                opt.id,
                opt.label
            );
        }
    }

    #[test]
    fn plain_text_and_unknown_languages_return_empty_spans() {
        let theme = test_theme();
        assert!(!has_highlighter("text"));
        assert!(highlight_code_spans("text", "hello world\n", &theme).is_empty());
        assert!(highlight_code_spans("no-such-language-xyz", "hello\n", &theme).is_empty());
    }

    #[test]
    fn lexical_excluded_ranges_covers_comments_and_strings_across_tiers() {
        let overlaps = |ranges: &[Range<usize>], start: usize, end: usize| {
            ranges.iter().any(|r| r.start < end && start < r.end)
        };

        // Tier 1 (Tree-sitter): Rust line comment, multiline block comment, string literal, and code.
        let rust = concat!(
            "// target in line comment\n",
            "/* multiline\n",
            "   target in block comment */\n",
            "let s = \"target in string\";\n",
            "let x = target();\n",
        );
        let excluded = lexical_excluded_ranges("rust", rust).expect("rust grammar");
        let positions: Vec<usize> = rust.match_indices("target").map(|(i, _)| i).collect();
        assert_eq!(positions.len(), 4);
        assert!(overlaps(
            &excluded,
            positions[0],
            positions[0] + "target".len()
        ));
        assert!(overlaps(
            &excluded,
            positions[1],
            positions[1] + "target".len()
        ));
        assert!(overlaps(
            &excluded,
            positions[2],
            positions[2] + "target".len()
        ));
        assert!(
            !overlaps(&excluded, positions[3], positions[3] + "target".len()),
            "real code usage must not be excluded: {excluded:?}"
        );

        // Tier 2 (TextMate / Syntect): PowerShell comment, block comment, string literal, and code.
        let ps = concat!(
            "# target in comment\n",
            "<#\n",
            "target in block comment\n",
            "#>\n",
            "$msg = 'target in string'\n",
            "target\n",
        );
        let ps_excluded = lexical_excluded_ranges("powershell", ps).expect("powershell grammar");
        let ps_positions: Vec<usize> = ps.match_indices("target").map(|(i, _)| i).collect();
        assert_eq!(ps_positions.len(), 4);
        assert!(overlaps(
            &ps_excluded,
            ps_positions[0],
            ps_positions[0] + "target".len()
        ));
        assert!(overlaps(
            &ps_excluded,
            ps_positions[1],
            ps_positions[1] + "target".len()
        ));
        assert!(overlaps(
            &ps_excluded,
            ps_positions[2],
            ps_positions[2] + "target".len()
        ));
        assert!(
            !overlaps(
                &ps_excluded,
                ps_positions[3],
                ps_positions[3] + "target".len()
            ),
            "PowerShell code usage must not be excluded: {ps_excluded:?}"
        );

        assert!(lexical_excluded_ranges("text", "hello").is_none());
    }

    #[test]
    fn highlight_code_lines_preserves_multiline_comments_and_local_offsets() {
        let theme = test_theme();
        let code = "/* line one\nline two */\nlet x = 1;\n";
        let lines = highlight_code_lines("rust", code, &theme);
        assert_eq!(lines.len(), 3);
        let comment_color = theme.style("comment").and_then(|s| s.color);
        assert!(
            lines[1]
                .iter()
                .any(
                    |(r, s)| &code["/* line one\n".len()..][r.clone()] == "line two */"
                        && s.color == comment_color
                ),
            "expected second line of block comment to retain comment color: {:?}",
            lines[1]
        );
    }

    #[test]
    fn hybrid_factory_returns_highlighters_for_both_tiers() {
        let factory = hybrid_highlighter_factory();
        let ts = factory("rust").expect("rust highlighter");
        assert_eq!(ts.language().as_ref(), "rust");
        let tm = factory("dockerfile").expect("dockerfile highlighter");
        assert_eq!(tm.language().as_ref(), "dockerfile");
        assert!(factory("text").is_none());
    }

    struct TestEditorHost {
        editor: gpui_kit::Entity<EditorState>,
    }

    impl gpui_kit::Render for TestEditorHost {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }

    fn test_editor_window(
        cx: &mut gpui_kit::TestAppContext,
    ) -> gpui_kit::WindowHandle<TestEditorHost> {
        use gpui_kit::AppContext as _;
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
        });
        cx.add_window(|window, cx| TestEditorHost {
            editor: cx.new(|cx| EditorState::new(window, cx)),
        })
    }

    fn span_has_color(
        text: &str,
        spans: &[(Range<usize>, HighlightStyle)],
        needle: &str,
        expected: Option<gpui_kit::Hsla>,
    ) -> bool {
        spans.iter().any(|(range, style)| {
            range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
                && text[range.clone()].contains(needle)
                && style.color == expected
        })
    }

    #[gpui_kit::test]
    async fn syntect_incremental_line_state_updates_across_edits_and_batch(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        assert!(has_highlighter("powershell"));
        let theme = test_theme();
        let window = test_editor_window(cx);
        let factory = hybrid_highlighter_factory();
        let mut highlighter = factory("powershell").expect("powershell highlighter");

        // Pad the tail past 64 KiB so the legacy full-file path would defer
        // everything to a debounced background task instead of highlighting
        // the edited prefix incrementally.
        let header = "function Get-First { return 1 }\n$x = 42\n$y = 99\n";
        let tail = "# filler line for large textmate file padding 0123456789\n".repeat(1300);
        let initial = format!("{header}{tail}");
        let initial_rope = Rope::from(initial.as_str());

        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let comment_color = theme.style("comment").and_then(|s| s.color);
        let number_color = theme.style("number").and_then(|s| s.color);

        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update(None, &initial_rope, false, window, cx);
                });
            })
            .unwrap();

        let header_spans = highlighter.styles(&(0..header.len()), &theme);
        assert!(
            span_has_color(&initial, &header_spans, "function", keyword_color),
            "expected `function` on line 0 to be highlighted immediately: {header_spans:?}"
        );
        assert!(
            span_has_color(&initial, &header_spans, "42", number_color),
            "expected `42` on line 1 to be highlighted immediately"
        );

        // Open a block comment on line 1 (`<# $x = 42`), which should turn line 2
        // (`$y = 99`) into a block comment while preserving line 0.
        let line1_start = "function Get-First { return 1 }\n".len();
        let edited_header = "function Get-First { return 1 }\n<# $x = 42\n$y = 99\n";
        let edited = format!("{edited_header}{tail}");
        let edited_rope = Rope::from(edited.as_str());
        let open_comment_edit = BaseInputEdit {
            start_byte: line1_start,
            old_end_byte: line1_start,
            new_end_byte: line1_start + 3,
            start_position: gpui_kit::component::input::Point::new(1, 0),
            old_end_position: gpui_kit::component::input::Point::new(1, 0),
            new_end_position: gpui_kit::component::input::Point::new(1, 3),
        };

        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update(Some(open_comment_edit), &edited_rope, false, window, cx);
                });
            })
            .unwrap();

        let edited_spans = highlighter.styles(&(0..edited_header.len()), &theme);
        assert!(
            span_has_color(&edited, &edited_spans, "function", keyword_color),
            "line 0 before edit should stay keyword-highlighted"
        );
        let line2_start = "function Get-First { return 1 }\n<# $x = 42\n".len();
        let line2_spans = highlighter.styles(&(line2_start..edited_header.len()), &theme);
        assert!(
            span_has_color(&edited, &line2_spans, "99", comment_color),
            "line 2 should inherit block comment state after line 1 edit: {line2_spans:?}"
        );

        // Apply a multi-edit batch: close the block comment on line 1 and change
        // line 2 back to normal code.
        let batch_header = "function Get-First { return 1 }\n<# $x = 42 #>\n$y = 77\n";
        let batch_text = format!("{batch_header}{tail}");
        let batch_rope = Rope::from(batch_text.as_str());
        let batch_edits = vec![
            (
                BaseInputEdit {
                    start_byte: line1_start + "<# $x = 42".len(),
                    old_end_byte: line1_start + "<# $x = 42".len(),
                    new_end_byte: line1_start + "<# $x = 42 #>".len(),
                    start_position: gpui_kit::component::input::Point::new(1, 10),
                    old_end_position: gpui_kit::component::input::Point::new(1, 10),
                    new_end_position: gpui_kit::component::input::Point::new(1, 13),
                },
                batch_rope.clone(),
            ),
            (
                BaseInputEdit {
                    start_byte: "function Get-First { return 1 }\n<# $x = 42 #>\n$y = ".len(),
                    old_end_byte: "function Get-First { return 1 }\n<# $x = 42 #>\n$y = 99".len(),
                    new_end_byte: "function Get-First { return 1 }\n<# $x = 42 #>\n$y = 77".len(),
                    start_position: gpui_kit::component::input::Point::new(2, 5),
                    old_end_position: gpui_kit::component::input::Point::new(2, 7),
                    new_end_position: gpui_kit::component::input::Point::new(2, 7),
                },
                batch_rope.clone(),
            ),
        ];

        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update_batch(&batch_edits, false, window, cx);
                });
            })
            .unwrap();

        let batch_line2_start = "function Get-First { return 1 }\n<# $x = 42 #>\n".len();
        let batch_line2_spans =
            highlighter.styles(&(batch_line2_start..batch_header.len()), &theme);
        assert!(
            span_has_color(&batch_text, &batch_line2_spans, "77", number_color),
            "line 2 should return to normal code highlighting after batch edit: {batch_line2_spans:?}"
        );
    }

    #[gpui_kit::test]
    async fn syntect_deep_viewport_lookback_and_large_file_fold_guard(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        assert!(has_highlighter("powershell"));
        let theme = test_theme();
        let window = test_editor_window(cx);
        let factory = hybrid_highlighter_factory();
        let mut highlighter = factory("powershell").expect("powershell highlighter");

        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let comment_color = theme.style("comment").and_then(|s| s.color);
        let number_color = theme.style("number").and_then(|s| s.color);

        // Small buffer: folding stays enabled.
        let small = "function Get-Small {\n    $a = 1\n    return $a\n}\n";
        let small_rope = Rope::from(small);
        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update(None, &small_rope, true, window, cx);
                });
            })
            .unwrap();
        assert!(
            !highlighter.fold_ranges(&small_rope).is_empty(),
            "small TextMate buffer should still compute brace fold ranges"
        );

        // Large buffer (> 5,000 lines with brace blocks): jump straight to line ~4,000
        // before background stepping finishes.
        let mut large = String::with_capacity(280_000);
        for i in 0..3990 {
            if i % 4 == 0 {
                large.push_str("function Get-Pad {\n");
            } else if i % 4 == 3 {
                large.push_str("}\n");
            } else {
                large.push_str("    $pad = 1\n");
            }
        }
        // Start a multi-line block comment 10 lines before the visible viewport
        // so viewport-local lookback must pick it up.
        large.push_str("<# deep block comment start\n");
        for _ in 0..9 {
            large.push_str("comment body line\n");
        }
        let viewport_start = large.len();
        large.push_str("still inside deep comment #>\n");
        large.push_str("function Get-Deep { return 123 }\n");
        let viewport_end = large.len();
        for _ in 0..1200 {
            large.push_str("$tail = 0\n");
        }
        let large_rope = Rope::from(large.as_str());

        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update(None, &large_rope, true, window, cx);
                });
            })
            .unwrap();

        // Immediately query the deep viewport (well past the initial frame budget).
        let deep_spans = highlighter.styles(&(viewport_start..viewport_end), &theme);
        assert!(
            span_has_color(
                &large,
                &deep_spans,
                "still inside deep comment",
                comment_color
            ),
            "deep viewport lookback should preserve enclosing multi-line comment: {deep_spans:?}"
        );
        assert!(
            span_has_color(&large, &deep_spans, "function", keyword_color),
            "deep viewport should highlight `function` immediately: {deep_spans:?}"
        );
        assert!(
            span_has_color(&large, &deep_spans, "123", number_color),
            "deep viewport should highlight `123` immediately: {deep_spans:?}"
        );

        // Large-file fold guard must suppress expensive brace_fold_ranges.
        cx.run_until_parked();
        assert!(
            highlighter.fold_ranges(&large_rope).is_empty(),
            "large TextMate buffer should disable brace_fold_ranges"
        );
    }

    #[gpui_kit::test]
    async fn syntect_overlong_line_guard_skips_line_and_carries_multiline_state(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        assert!(has_highlighter("powershell"));
        let theme = test_theme();
        let window = test_editor_window(cx);
        let factory = hybrid_highlighter_factory();
        let mut highlighter = factory("powershell").expect("powershell highlighter");

        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let comment_color = theme.style("comment").and_then(|s| s.color);
        let string_color = theme.style("string").and_then(|s| s.color);
        let number_color = theme.style("number").and_then(|s| s.color);

        let line0 = "<# open block comment\n";
        let overlong_comment_body = format!(
            "{} #> function Get-Ignored {{ return 99 }}\n",
            "x".repeat(5000)
        );
        let line2 = "still inside comment #>\n";
        let line3 = "function Get-After { return 42 }\n";
        let line4 = "@\"\n";
        let overlong_string_body = format!("{}\"@\n", "y".repeat(5000));
        let line6 = "still inside here-string\n";
        let line7 = "\"@\n";
        let line8 = "$after = 7\n";

        let doc = format!(
            "{line0}{overlong_comment_body}{line2}{line3}{line4}{overlong_string_body}{line6}{line7}{line8}"
        );
        let rope = Rope::from(doc.as_str());

        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update(None, &rope, false, window, cx);
                });
            })
            .unwrap();

        let l1_start = line0.len();
        let l1_end = l1_start + overlong_comment_body.len();
        let l1_spans = highlighter.styles(&(l1_start..l1_end), &theme);
        assert!(
            l1_spans
                .iter()
                .all(|(_, style)| *style == HighlightStyle::default()),
            "over-long line should be skipped without tokenizing: {l1_spans:?}"
        );

        let l2_start = l1_end;
        let l2_end = l2_start + line2.len();
        let l2_spans = highlighter.styles(&(l2_start..l2_end), &theme);
        assert!(
            span_has_color(&doc, &l2_spans, "still inside comment", comment_color),
            "line after skipped over-long line must retain enclosing block comment state: {l2_spans:?}"
        );

        let l3_start = l2_end;
        let l3_end = l3_start + line3.len();
        let l3_spans = highlighter.styles(&(l3_start..l3_end), &theme);
        assert!(
            span_has_color(&doc, &l3_spans, "function", keyword_color)
                && span_has_color(&doc, &l3_spans, "42", number_color),
            "line after closing comment must resume normal code highlighting: {l3_spans:?}"
        );

        let l6_start = l3_end + line4.len() + overlong_string_body.len();
        let l6_end = l6_start + line6.len();
        let l6_spans = highlighter.styles(&(l6_start..l6_end), &theme);
        assert!(
            span_has_color(&doc, &l6_spans, "still inside here-string", string_color),
            "line after skipped over-long line must retain enclosing multi-line string state: {l6_spans:?}"
        );

        let l8_start = l6_end + line7.len();
        let l8_end = doc.len();
        let l8_spans = highlighter.styles(&(l8_start..l8_end), &theme);
        assert!(
            span_has_color(&doc, &l8_spans, "7", number_color),
            "line after closing here-string must resume normal code highlighting: {l8_spans:?}"
        );
    }

    #[gpui_kit::test]
    async fn syntect_background_warmup_is_non_blocking_and_attaches_when_ready(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let theme = test_theme();
        let window = test_editor_window(cx);

        // Exercise the public global warmup helper.
        warmup_syntect_bundle();

        // Use a fresh cold bundle to deterministically verify the cold-start
        // path even when other tests in this process already warmed the global
        // syntax bundle.
        let cold_bundle = Arc::new(SyntectBundle::new());
        assert!(cold_bundle.try_get().is_none());

        let factory = hybrid_highlighter_factory_with_bundle(cold_bundle.clone());
        let mut highlighter = factory("dockerfile").expect("pending dockerfile highlighter");
        assert_eq!(highlighter.language().as_ref(), "dockerfile");

        let source = "FROM rust:1.85 AS builder\nRUN cargo build\n";
        let rope = Rope::from(source);

        // Before warmup finishes, update + styles must not block or panic.
        window
            .update(cx, |host, window, cx| {
                host.editor.update(cx, |_, cx| {
                    highlighter.update(None, &rope, false, window, cx);
                });
            })
            .unwrap();
        let _initial_spans = highlighter.styles(&(0..source.len()), &theme);

        // Wait for the background warmup thread and async attachment task.
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while cold_bundle.try_get().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            cold_bundle.try_get().is_some(),
            "background warmup thread should populate syntax bundle"
        );
        cx.run_until_parked();

        let attached_spans = highlighter.styles(&(0..source.len()), &theme);
        assert!(
            attached_spans
                .iter()
                .any(|(_, style)| style.color.is_some()),
            "expected Dockerfile spans to be highlighted once warmup completes: {attached_spans:?}"
        );

        // Global bundle should also be ready after warmup_syntect_bundle().
        while !is_syntect_bundle_ready() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(is_syntect_bundle_ready());
    }

    fn make_test_editor(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (
        gpui_kit::WindowHandle<gpui_kit::EmptyView>,
        gpui_kit::Entity<EditorState>,
    ) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
        });
        let mut editor = None;
        let window = cx.add_window(|window, cx| {
            editor = Some(cx.new(|cx| EditorState::new(window, cx)));
            gpui_kit::EmptyView
        });
        (window, editor.expect("editor state created"))
    }

    fn run_background_parse(cx: &mut gpui_kit::TestAppContext) {
        cx.background_executor
            .advance_clock(PARSE_DEBOUNCE + Duration::from_millis(50));
        cx.run_until_parked();
    }

    fn has_token_color(
        source: &str,
        spans: &[(Range<usize>, HighlightStyle)],
        token: &str,
        expected: Option<gpui_kit::Hsla>,
    ) -> bool {
        spans
            .iter()
            .any(|(r, s)| source.get(r.clone()) == Some(token) && s.color == expected)
    }

    #[gpui_kit::test]
    fn tree_sitter_suppresses_ast_folds_on_large_files_while_keeping_highlights(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let theme = test_theme();
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let (window, editor) = make_test_editor(cx);
        let factory = hybrid_highlighter_factory();
        let mut hl = factory("rust").expect("rust highlighter");

        // Small buffer: AST folding is active.
        let small = "fn small_demo() {\n    let x = 1;\n    x + 2\n}\n";
        let small_rope = Rope::from(small);
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(None, &small_rope, true, window, cx);
            });
        })
        .unwrap();
        assert!(
            !hl.fold_ranges(&small_rope).is_empty(),
            "expected AST fold ranges on small Rust buffer"
        );
        assert!(
            !hl.fold_ranges_for_edit(0..small.len(), &small_rope)
                .is_empty(),
            "expected edit-scoped AST fold ranges on small Rust buffer"
        );

        // Large-byte buffer (> 512 KiB): AST folding suppressed, highlighting stays active.
        let func_block = "fn large_demo() {\n    let msg = \"hello_world\";\n    let n = 42;\n}\n";
        let large_text = func_block.repeat((600 * 1024) / func_block.len() + 1);
        let large_rope = Rope::from(large_text.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(None, &large_rope, true, window, cx);
            });
        })
        .unwrap();
        run_background_parse(cx);

        assert!(
            hl.fold_ranges(&large_rope).is_empty(),
            "expected AST folds to be suppressed above byte threshold"
        );
        assert!(
            hl.fold_ranges_for_edit(0..func_block.len(), &large_rope)
                .is_empty(),
            "expected edit-scoped AST folds to be suppressed above byte threshold"
        );
        let large_spans = hl.styles(&(0..func_block.len()), &theme);
        assert!(
            has_token_color(&large_text, &large_spans, "fn", keyword_color),
            "expected syntax highlighting to remain active on large-byte buffer"
        );

        // Many-line buffer (> 10,000 lines, < 512 KiB): AST folding also suppressed.
        let short_block = "fn f() {\n    1\n}\n";
        let many_lines_text = short_block.repeat(3_500); // 10,500 lines, ~59.5 KiB
        let many_lines_rope = Rope::from(many_lines_text.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(None, &many_lines_rope, true, window, cx);
            });
        })
        .unwrap();
        run_background_parse(cx);

        assert!(
            hl.fold_ranges(&many_lines_rope).is_empty(),
            "expected AST folds to be suppressed above line-count threshold"
        );
        assert!(
            hl.fold_ranges_for_edit(0..short_block.len(), &many_lines_rope)
                .is_empty(),
            "expected edit-scoped AST folds to be suppressed above line-count threshold"
        );
        let many_lines_spans = hl.styles(&(0..short_block.len()), &theme);
        assert!(
            has_token_color(&many_lines_text, &many_lines_spans, "fn", keyword_color),
            "expected syntax highlighting to remain active on many-line buffer"
        );
    }

    fn point_at_byte(text: &str, byte_offset: usize) -> gpui_kit::component::input::Point {
        let prefix = &text[..byte_offset];
        let row = prefix.bytes().filter(|&b| b == b'\n').count();
        let col = prefix
            .rfind('\n')
            .map_or(prefix.len(), |idx| prefix.len() - idx - 1);
        gpui_kit::component::input::Point::new(row, col)
    }

    fn apply_text_edit(text: &mut String, range: Range<usize>, replacement: &str) -> BaseInputEdit {
        let start_position = point_at_byte(text, range.start);
        let old_end_position = point_at_byte(text, range.end);
        text.replace_range(range.clone(), replacement);
        let new_end_byte = range.start + replacement.len();
        let new_end_position = point_at_byte(text, new_end_byte);
        BaseInputEdit {
            start_byte: range.start,
            old_end_byte: range.end,
            new_end_byte,
            start_position,
            old_end_position,
            new_end_position,
        }
    }

    #[gpui_kit::test]
    fn tree_sitter_background_reparses_stay_styled_and_accurate_across_multiline_edits(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let theme = test_theme();
        let keyword_color = theme.style("keyword").and_then(|s| s.color);
        let string_color = theme.style("string").and_then(|s| s.color);
        let comment_color = theme.style("comment").and_then(|s| s.color);

        let (window, editor) = make_test_editor(cx);
        let factory = hybrid_highlighter_factory();
        let mut hl = factory("rust").expect("rust highlighter");

        let header = "fn header_fn() {\n    let greet = \"hello\";\n}\n";
        let filler = "fn filler_fn() {\n    let count = 12345;\n}\n";
        let tail = "fn tail_fn() {\n    let done = \"tail_ok\";\n}\n";
        let mut source = String::with_capacity(TS_SYNC_PARSE_MAX_BYTES + 16 * 1024);
        source.push_str(header);
        while source.len() <= TS_SYNC_PARSE_MAX_BYTES + 8 * 1024 {
            source.push_str(filler);
        }
        source.push_str(tail);

        // Initial background parse of > 256 KiB buffer.
        let rope_v1 = Rope::from(source.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(None, &rope_v1, true, window, cx);
            });
        })
        .unwrap();
        run_background_parse(cx);

        let initial_header_spans = hl.styles(&(0..header.len()), &theme);
        assert!(
            has_token_color(&source, &initial_header_spans, "fn", keyword_color),
            "expected initial header `fn` to be styled"
        );
        let tail_start = source.len() - tail.len();
        let initial_tail_spans = hl.styles(&(tail_start..source.len()), &theme);
        assert!(
            has_token_color(&source, &initial_tail_spans, "\"tail_ok\"", string_color),
            "expected initial tail string to be styled"
        );

        // Edit 1: Insert a multi-line block comment at byte 0.
        let comment = "/* block line 1\nblock line 2 */\n";
        let edit1 = apply_text_edit(&mut source, 0..0, comment);
        let rope_v2 = Rope::from(source.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(Some(edit1), &rope_v2, true, window, cx);
            });
        })
        .unwrap();

        // Before background parse completes, shifted regions must NOT flash unstyled.
        let shifted_header_range = comment.len()..(comment.len() + header.len());
        let pre_bg_spans = hl.styles(&shifted_header_range, &theme);
        assert!(
            has_token_color(&source, &pre_bg_spans, "fn", keyword_color),
            "expected shifted header to stay styled before background reparse completes"
        );
        assert!(
            has_token_color(&source, &pre_bg_spans, "\"hello\"", string_color),
            "expected shifted header string to stay styled before background reparse completes"
        );

        run_background_parse(cx);
        let comment_spans = hl.styles(&(0..comment.len()), &theme);
        assert!(
            comment_spans.iter().any(|(_, s)| s.color == comment_color),
            "expected inserted multi-line block comment to be styled after background reparse"
        );

        // Edit 2: Insert a multi-line function after the comment (exercises persistent bg tree).
        let inserted_fn = "fn added_in_bg() {\n    let label = \"fresh\";\n}\n";
        let insert_at = comment.len();
        let edit2 = apply_text_edit(&mut source, insert_at..insert_at, inserted_fn);
        let rope_v3 = Rope::from(source.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(Some(edit2), &rope_v3, true, window, cx);
            });
        })
        .unwrap();

        // Still no unstyled flash on untouched tail before background reparse completes.
        let tail_start = source.len() - tail.len();
        let pre_bg_tail = hl.styles(&(tail_start..source.len()), &theme);
        assert!(
            has_token_color(&source, &pre_bg_tail, "\"tail_ok\"", string_color),
            "expected tail to stay styled during second background reparse"
        );

        run_background_parse(cx);
        let added_range = insert_at..(insert_at + inserted_fn.len());
        let added_spans = hl.styles(&added_range, &theme);
        assert!(
            has_token_color(&source, &added_spans, "fn", keyword_color),
            "expected newly inserted `fn` to be styled after incremental background reparse"
        );
        assert!(
            has_token_color(&source, &added_spans, "\"fresh\"", string_color),
            "expected newly inserted string to be styled after incremental background reparse"
        );

        // Edit 3: Two rapid edits before debounce fires — latest edit must win.
        let rapid_at = insert_at + inserted_fn.len();
        let rapid_line = "let rapid = 1;\n";
        let edit3a = apply_text_edit(&mut source, rapid_at..rapid_at, rapid_line);
        let rope_v4a = Rope::from(source.as_str());
        let num_pos = rapid_at + "let rapid = ".len();
        let edit3b = apply_text_edit(&mut source, num_pos..(num_pos + 1), "\"final\"");
        let rope_v4b = Rope::from(source.as_str());

        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(Some(edit3a), &rope_v4a, true, window, cx);
                hl.update(Some(edit3b), &rope_v4b, true, window, cx);
            });
        })
        .unwrap();
        run_background_parse(cx);

        let rapid_range = rapid_at..(rapid_at + "let rapid = \"final\";\n".len());
        let rapid_spans = hl.styles(&rapid_range, &theme);
        assert!(
            has_token_color(&source, &rapid_spans, "\"final\"", string_color),
            "expected latest rapid edit string to be styled after debounced background reparse"
        );
    }

    #[gpui_kit::test]
    fn tree_sitter_update_batch_highlights_multiple_edits_accurately(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let theme = test_theme();
        let string_color = theme.style("string").and_then(|s| s.color);
        let keyword_color = theme.style("keyword").and_then(|s| s.color);

        let (window, editor) = make_test_editor(cx);
        let factory = hybrid_highlighter_factory();
        let mut hl = factory("rust").expect("rust highlighter");

        // Small buffer sync batch with 2 edits: both edits must be parsed.
        let mut small = "fn a() {\n    let x = 1;\n}\nfn b() {\n    let y = 2;\n}\n".to_string();
        let rope0 = Rope::from(small.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(None, &rope0, true, window, cx);
            });
        })
        .unwrap();

        let pos1 = small.find('1').unwrap();
        let edit1 = apply_text_edit(&mut small, pos1..(pos1 + 1), "\"one\"");
        let rope1 = Rope::from(small.as_str());
        let pos2 = small.find('2').unwrap();
        let edit2 = apply_text_edit(&mut small, pos2..(pos2 + 1), "\"two\"");
        let rope2 = Rope::from(small.as_str());

        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update_batch(&[(edit1, rope1), (edit2, rope2)], true, window, cx);
            });
        })
        .unwrap();

        let spans = hl.styles(&(0..small.len()), &theme);
        assert!(
            has_token_color(&small, &spans, "\"one\"", string_color),
            "expected first batch edit to be styled"
        );
        assert!(
            has_token_color(&small, &spans, "\"two\"", string_color),
            "expected second batch edit to be styled"
        );

        // Large buffer background batch with 2 edits: untouched code stays styled, then both edits style accurately.
        let filler = "fn pad() {\n    let v = 0;\n}\n";
        let mut large = String::with_capacity(TS_SYNC_PARSE_MAX_BYTES + 16 * 1024);
        large.push_str("fn top() {\n    let a = 1;\n}\n");
        while large.len() <= TS_SYNC_PARSE_MAX_BYTES + 8 * 1024 {
            large.push_str(filler);
        }
        large.push_str("fn bottom() {\n    let b = 2;\n}\n");
        let large_rope0 = Rope::from(large.as_str());
        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update(None, &large_rope0, true, window, cx);
            });
        })
        .unwrap();
        run_background_parse(cx);

        let top_pos = large.find("1;").unwrap();
        let bg_edit1 = apply_text_edit(&mut large, top_pos..(top_pos + 1), "\"alpha\"");
        let large_rope1 = Rope::from(large.as_str());
        let bot_pos = large.rfind("2;").unwrap();
        let bg_edit2 = apply_text_edit(&mut large, bot_pos..(bot_pos + 1), "\"beta\"");
        let large_rope2 = Rope::from(large.as_str());

        cx.update_window(window.into(), |_, window, cx| {
            editor.update(cx, |_, cx| {
                hl.update_batch(
                    &[(bg_edit1, large_rope1), (bg_edit2, large_rope2)],
                    true,
                    window,
                    cx,
                );
            });
        })
        .unwrap();

        let pre_top = hl.styles(&(0..40), &theme);
        assert!(
            has_token_color(&large, &pre_top, "fn", keyword_color),
            "expected untouched keyword to stay styled before background batch reparse"
        );

        run_background_parse(cx);
        let post_top = hl.styles(&(0..60), &theme);
        let post_bot = hl.styles(&((large.len() - 60)..large.len()), &theme);
        assert!(
            has_token_color(&large, &post_top, "\"alpha\"", string_color),
            "expected first background batch edit to be styled"
        );
        assert!(
            has_token_color(&large, &post_bot, "\"beta\"", string_color),
            "expected second background batch edit to be styled"
        );
    }
}
