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
use std::sync::LazyLock;
use std::time::Duration;

use gpui_kit::component::Rope;
use gpui_kit::component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit as BaseInputEdit, InputHighlighter,
    InputHighlighterFactory,
};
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

/// Deserialized once on first TextMate highlight and shared across all buffers.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(|| {
    let mut builder = two_face::syntax::extra_newlines().into_builder();
    if let Ok(ps) = SyntaxDefinition::load_from_str(POWERSHELL_SYNTAX, true, None) {
        builder.add(ps);
    }
    builder.build()
});

const TS_SYNC_PARSE_TIMEOUT: Duration = Duration::from_millis(2);
const TS_SYNC_PARSE_MAX_BYTES: usize = 256 * 1024;
const SYNTECT_SYNC_PARSE_MAX_BYTES: usize = 64 * 1024;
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
    Rc::new(|language| {
        let canonical = canonical_language_name(language);
        if canonical == "text" {
            return None;
        }
        if has_tree_sitter_grammar(&canonical) {
            return Some(
                Box::new(TreeSitterInputHighlighter::new(&canonical)) as Box<dyn InputHighlighter>
            );
        }
        find_syntect_syntax(&canonical).map(|syntax| {
            Box::new(SyntectInputHighlighter::new(&canonical, syntax)) as Box<dyn InputHighlighter>
        })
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
    let syntaxes = &*SYNTAXES;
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

// ---------------------------------------------------------------------------
// Tier 1: Tree-sitter InputHighlighter
// ---------------------------------------------------------------------------

struct TreeSitterInputHighlighter {
    inner: Rc<RefCell<SyntaxHighlighter>>,
    parse_task: Rc<RefCell<Option<Task<()>>>>,
}

impl TreeSitterInputHighlighter {
    fn new(language: &str) -> Self {
        Self {
            inner: Rc::new(RefCell::new(SyntaxHighlighter::new(language))),
            parse_task: Rc::new(RefCell::new(None)),
        }
    }

    fn finish_update(
        &mut self,
        completed: bool,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        if completed {
            self.parse_task.borrow_mut().take();
            return;
        }

        let highlighter = self.inner.clone();
        let parse_task = self.parse_task.clone();
        let language = highlighter.borrow().language().clone();
        let text = text.clone();

        let task = cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(PARSE_DEBOUNCE).await;
            let (bg, folds) = cx
                .background_executor()
                .spawn(async move {
                    let mut bg = SyntaxHighlighter::new(&language);
                    bg.update(None, &text, None);
                    let folds = if folding {
                        bg.tree().map(extract_fold_ranges).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    (bg, folds)
                })
                .await;
            *highlighter.borrow_mut() = bg;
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
        let completed = {
            let mut highlighter = self.inner.borrow_mut();
            if text.len() > TS_SYNC_PARSE_MAX_BYTES {
                highlighter.edit_tree(edit, text);
                false
            } else {
                highlighter.update(edit, text, Some(TS_SYNC_PARSE_TIMEOUT))
            }
        };
        self.finish_update(completed, text, folding, window, cx);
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
        let completed = {
            let mut highlighter = self.inner.borrow_mut();
            if text.len() > TS_SYNC_PARSE_MAX_BYTES {
                for (edit, _) in edits {
                    highlighter.edit_tree(Some(to_tree_sitter_edit(*edit)), text);
                }
                false
            } else {
                // Apply all edits to the tree, then perform one incremental reparse.
                for (edit, _) in edits.iter().take(edits.len().saturating_sub(1)) {
                    highlighter.edit_tree(Some(to_tree_sitter_edit(*edit)), text);
                }
                let last_edit = edits.last().map(|(e, _)| to_tree_sitter_edit(*e));
                highlighter.update(last_edit, text, Some(TS_SYNC_PARSE_TIMEOUT))
            }
        };
        self.finish_update(completed, text, folding, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.inner
            .borrow()
            .tree()
            .map(extract_fold_ranges)
            .unwrap_or_default()
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        self.inner
            .borrow()
            .tree()
            .map(|tree| extract_fold_ranges_in_range(tree, range))
            .unwrap_or_default()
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

struct SyntectInputHighlighter {
    language: SharedString,
    syntax: &'static SyntaxReference,
    highlights: Rc<RefCell<Highlights>>,
    folds: Rc<RefCell<Vec<FoldRange>>>,
    parse_task: Option<Task<()>>,
}

impl SyntectInputHighlighter {
    fn new(language: &str, syntax: &'static SyntaxReference) -> Self {
        Self {
            language: language.to_owned().into(),
            syntax,
            highlights: Rc::default(),
            folds: Rc::default(),
            parse_task: None,
        }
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
        if let Some(edit) = edit {
            shift_highlights(&mut self.highlights.borrow_mut(), &edit);
        }

        if text.len() <= SYNTECT_SYNC_PARSE_MAX_BYTES {
            self.parse_task = None;
            let text = text.to_string();
            *self.highlights.borrow_mut() = parse_syntect(self.syntax, &text);
            *self.folds.borrow_mut() = if folding {
                brace_fold_ranges(&text)
            } else {
                Vec::new()
            };
            return;
        }

        let syntax = self.syntax;
        let highlights = self.highlights.clone();
        let folds = self.folds.clone();
        let text = text.clone();
        self.parse_task = Some(cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(PARSE_DEBOUNCE).await;
            let (parsed, folded) = cx
                .background_executor()
                .spawn(async move {
                    let text = text.to_string();
                    let folded = if folding {
                        brace_fold_ranges(&text)
                    } else {
                        Vec::new()
                    };
                    (parse_syntect(syntax, &text), folded)
                })
                .await;
            *highlights.borrow_mut() = parsed;
            *folds.borrow_mut() = folded.clone();
            let _ = entity.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(folded, cx);
            });
        }));
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        resolve_styles(&self.highlights.borrow(), range, resolver)
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.folds.borrow().clone()
    }
}

/// Runs syntect over `text` and collects merged `(byte_range, capture_name)` runs.
fn parse_syntect(syntax: &SyntaxReference, text: &str) -> Highlights {
    let syntaxes = &*SYNTAXES;
    let mut parser = ParseState::new(syntax);
    let mut scopes = ScopeStack::new();
    let mut names = HashMap::<Scope, Option<&'static str>>::new();
    let mut highlights = Highlights::new();
    let mut offset = 0;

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

    for line in LinesWithEndings::from(text) {
        if let Ok(operations) = parser.parse_line(line, syntaxes) {
            let mut cursor = 0;
            for (index, operation) in operations {
                push(offset + cursor..offset + index, &scopes, &mut highlights);
                let _ = scopes.apply(&operation);
                cursor = index;
            }
            push(
                offset + cursor..offset + line.len(),
                &scopes,
                &mut highlights,
            );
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

/// Shifts highlight byte ranges after an edit and drops spans overlapping the edit.
fn shift_highlights(highlights: &mut Highlights, edit: &BaseInputEdit) {
    let delta = edit.new_end_byte as isize - edit.old_end_byte as isize;
    highlights.retain_mut(|(range, _)| {
        if range.end <= edit.start_byte {
            true
        } else if range.start >= edit.old_end_byte {
            range.start = range.start.saturating_add_signed(delta);
            range.end = range.end.saturating_add_signed(delta);
            true
        } else {
            false
        }
    });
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

    #[test]
    fn shift_highlights_moves_following_and_drops_overlapping() {
        let mut highlights: Highlights =
            vec![(0..2, "keyword"), (4..6, "string"), (8..10, "number")];
        shift_highlights(
            &mut highlights,
            &BaseInputEdit {
                start_byte: 5,
                old_end_byte: 5,
                new_end_byte: 8,
                start_position: gpui_kit::component::input::Point::new(0, 0),
                old_end_position: gpui_kit::component::input::Point::new(0, 0),
                new_end_position: gpui_kit::component::input::Point::new(0, 0),
            },
        );
        assert_eq!(highlights, vec![(0..2, "keyword"), (11..13, "number")]);
    }
}
