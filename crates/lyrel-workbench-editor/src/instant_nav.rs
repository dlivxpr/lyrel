//! Instant Navigation: zero-cold-start symbol navigation backed by the active
//! buffer, open buffers, and `Host::search_content`.
//!
//! Used whenever no attached language server is ready and idle for the
//! requested capability (LSP off, unsupported, missing, starting, indexing, or
//! lacking the capability). Designed as a shared foundation for Go to
//! Definition (#486), Find Usages (#487), and Document Symbols (#488).

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::component::{Rope, RopeExt as _};
use lyrel_core::host::{ContentLimits, ContentQuery, SharedHost};

use crate::code_editor::language_for_path;
use crate::lsp::Found;

/// Maximum preview text length stored in a [`Found`] row.
const LINE_PREVIEW: usize = 160;

/// Resource guards for a single Instant Navigation request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstantNavLimits {
    /// Maximum number of locations returned to the caller.
    pub max_results: usize,
    /// Maximum matching lines requested from `Host::search_content`.
    pub max_workspace_hits: u64,
    /// Maximum matching lines per file requested from `Host::search_content`.
    pub max_workspace_hits_per_file: u64,
    /// Maximum files opened by `Host::search_content`.
    pub max_workspace_files: u64,
    /// Maximum file size in bytes scanned by `Host::search_content`.
    pub max_file_bytes: u64,
    /// Wall-clock deadline for the request.
    pub timeout: Duration,
}

impl Default for InstantNavLimits {
    fn default() -> Self {
        Self {
            max_results: 50,
            max_workspace_hits: 400,
            max_workspace_hits_per_file: 40,
            max_workspace_files: 10_000,
            max_file_bytes: 1024 * 1024,
            timeout: Duration::from_millis(1_500),
        }
    }
}

/// Outcome of an Instant Navigation lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstantNavResult {
    pub locations: Vec<Found>,
    /// True when a result cap, workspace search limit, or timeout cut the
    /// lookup short.
    pub truncated: bool,
}

/// Snapshot of an open editor buffer passed to background Instant Navigation
/// workers so no UI-thread entity reads occur off-thread.
#[derive(Clone)]
pub struct OpenBufferSnapshot {
    pub path: PathBuf,
    pub language: String,
    pub text: Rope,
}

/// Identifier resolved under the editor cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolAtCursor {
    pub name: String,
    /// 0-based line index.
    pub line: u32,
    /// 0-based column index (in chars) of the symbol start.
    pub column: u32,
    /// Start byte offset in the buffer.
    pub start_byte: usize,
    /// End byte offset in the buffer.
    pub end_byte: usize,
}

/// Scope of a matched definition line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefinitionScope {
    /// Function parameter or indented local binding/assignment — confined to
    /// the current file.
    Local,
    /// Top-level or type/member declaration — eligible for cross-file lookup.
    Global,
}

/// A definition match on a single line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefinitionMatch {
    /// 0-based character column of the symbol name within the analyzed line.
    pub column: u32,
    pub scope: DefinitionScope,
}

/// Related language groups that may reference each other across files during
/// workspace searches (e.g. TypeScript/TSX/JavaScript, C/C++ headers and sources).
pub fn related_languages(language: &str) -> &'static [&'static str] {
    match language {
        "typescript" | "tsx" | "javascript" => &["typescript", "tsx", "javascript"],
        "c" | "cpp" => &["c", "cpp"],
        "bash" | "sh" | "zsh" => &["bash", "sh", "zsh"],
        "css" | "scss" | "sass" | "less" => &["css", "scss", "sass", "less"],
        _ => &[],
    }
}

/// Whether `candidate` belongs to the same or a related language group as
/// `language`.
pub fn languages_related(language: &str, candidate: &str) -> bool {
    if language == candidate {
        return true;
    }
    let group = related_languages(language);
    !group.is_empty() && group.contains(&candidate)
}

/// Whether `path` has a file extension/name in the same or related language
/// group as `language`.
pub fn path_matches_language_group(path: &Path, language: &str) -> bool {
    let candidate = language_for_path(path);
    languages_related(language, candidate)
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_ident_start(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_'
}

fn is_keyword(word: &str, language: &str) -> bool {
    const COMMON: &[&str] = &[
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "break",
        "continue",
        "return",
        "true",
        "false",
        "null",
        "nil",
        "none",
        "None",
        "True",
        "False",
        "try",
        "catch",
        "finally",
        "throw",
        "import",
        "from",
        "export",
        "default",
        "class",
        "struct",
        "enum",
        "interface",
        "trait",
        "type",
        "const",
        "let",
        "var",
        "static",
        "pub",
        "public",
        "private",
        "protected",
        "fn",
        "func",
        "function",
        "def",
        "async",
        "await",
        "new",
        "this",
        "self",
        "Self",
        "super",
        "in",
        "as",
        "is",
        "not",
        "and",
        "or",
        "match",
        "where",
        "use",
        "mod",
        "impl",
        "mut",
        "ref",
        "move",
        "unsafe",
        "extern",
        "package",
        "void",
        "int",
        "bool",
        "string",
        "float",
        "double",
        "char",
        "auto",
        "extends",
        "implements",
        "yield",
        "pass",
        "lambda",
        "with",
        "raise",
        "except",
        "elif",
        "end",
        "then",
        "fi",
        "done",
        "esac",
        "local",
    ];
    if COMMON.contains(&word) {
        return true;
    }
    match language {
        "rust" => matches!(word, "crate" | "dyn" | "loop" | "macro_rules"),
        "go" => matches!(
            word,
            "defer" | "go" | "chan" | "select" | "range" | "fallthrough" | "goto" | "map"
        ),
        "python" => matches!(
            word,
            "global" | "nonlocal" | "assert" | "del" | "finally" | "print"
        ),
        "powershell" => matches!(
            word,
            "param" | "begin" | "process" | "foreach" | "elseif" | "filter"
        ),
        _ => false,
    }
}

/// Extract the symbol identifier under `byte_offset` in `text`.
pub fn symbol_at_cursor(text: &Rope, byte_offset: usize, language: &str) -> Option<SymbolAtCursor> {
    let len = text.len();
    if len == 0 {
        return None;
    }
    let clamped = byte_offset.min(len);
    let point = text.offset_to_point(clamped);
    let line_idx = point.row;
    let line_str = text.slice_line(line_idx).to_string();
    let mut line_start_point = point;
    line_start_point.column = 0;
    let line_start = text.point_to_offset(line_start_point);
    let rel_byte = clamped.saturating_sub(line_start).min(line_str.len());

    // Snap to a char boundary.
    let mut probe = rel_byte;
    while probe > 0 && !line_str.is_char_boundary(probe) {
        probe -= 1;
    }

    // If cursor is on a `$` prefix in shell/powershell/php, step into the identifier.
    if matches!(language, "powershell" | "bash" | "sh" | "zsh" | "php")
        && line_str[probe..].starts_with('$')
        && probe + 1 < line_str.len()
    {
        probe += 1;
    }

    // Check char at probe; if not an identifier char, try the char immediately before.
    let anchor = if let Some(ch) = line_str[probe..].chars().next()
        && is_ident_char(ch)
    {
        probe
    } else if let Some((prev_idx, ch)) = line_str[..probe].char_indices().next_back()
        && is_ident_char(ch)
    {
        prev_idx
    } else {
        return None;
    };

    let mut start = anchor;
    for (idx, ch) in line_str[..anchor].char_indices().rev() {
        if is_ident_char(ch) {
            start = idx;
        } else {
            break;
        }
    }

    let mut end = anchor;
    for (rel, ch) in line_str[anchor..].char_indices() {
        if is_ident_char(ch) {
            end = anchor + rel + ch.len_utf8();
        } else {
            break;
        }
    }

    let name = &line_str[start..end];
    let first_ch = name.chars().next()?;
    if !is_ident_start(first_ch) || is_keyword(name, language) {
        return None;
    }

    let column = line_str[..start].chars().count() as u32;
    Some(SymbolAtCursor {
        name: name.to_owned(),
        line: line_idx as u32,
        column,
        start_byte: line_start + start,
        end_byte: line_start + end,
    })
}

/// Whether a trimmed line is purely a comment in `language`.
pub fn is_comment_line(trimmed: &str, language: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
        return true;
    }
    match language {
        "python" | "ruby" | "bash" | "sh" | "zsh" | "powershell" | "yaml" | "toml" | "perl"
        | "r" | "elixir" | "nix" | "hcl" | "make" | "cmake" | "dockerfile" => {
            trimmed.starts_with('#')
        }
        "lua" | "sql" | "haskell" => trimmed.starts_with("--"),
        "ini" | "clojure" | "vim" => trimmed.starts_with(';') || trimmed.starts_with('#'),
        _ => false,
    }
}

/// Strip trailing single-line comments outside quotes.
fn strip_line_comment<'a>(line: &'a str, language: &str) -> &'a str {
    let hash_comment = matches!(
        language,
        "python"
            | "ruby"
            | "bash"
            | "sh"
            | "zsh"
            | "powershell"
            | "yaml"
            | "toml"
            | "perl"
            | "r"
            | "elixir"
            | "nix"
            | "hcl"
            | "make"
            | "cmake"
            | "dockerfile"
    );
    let dash_comment = matches!(language, "lua" | "sql" | "haskell");
    let slash_comment = !hash_comment && !dash_comment;

    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' || b == b'`' {
            in_quote = Some(b);
            i += 1;
            continue;
        }
        if slash_comment && b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        if hash_comment && b == b'#' {
            return &line[..i];
        }
        if dash_comment && b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

/// Find the byte offset of `symbol` as a whole word starting at or after `from`
/// in `haystack`.
fn find_whole_word(haystack: &str, symbol: &str, from: usize) -> Option<usize> {
    let mut start = from;
    while start <= haystack.len() {
        let rel = haystack[start..].find(symbol)?;
        let pos = start + rel;
        let end = pos + symbol.len();
        let left_ok = haystack[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let right_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_ident_char(c));
        if left_ok && right_ok {
            return Some(pos);
        }
        start = pos + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    None
}

/// Return the byte offset of `symbol` if `rest` begins with `symbol` as a
/// complete identifier (optionally after whitespace).
fn starts_with_symbol(rest: &str, base_offset: usize, symbol: &str) -> Option<usize> {
    let trimmed = rest.trim_start();
    let ws = rest.len() - trimmed.len();
    if !trimmed.starts_with(symbol) {
        return None;
    }
    let after = &trimmed[symbol.len()..];
    if after.chars().next().is_some_and(is_ident_char) {
        return None;
    }
    Some(base_offset + ws)
}

/// Strip a leading keyword token if it is followed by whitespace or a delimiter.
fn strip_keyword<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(kw)?;
    match rest.chars().next() {
        None => Some(rest),
        Some(c) if !is_ident_char(c) => Some(rest),
        Some(_) => None,
    }
}

/// Strip leading visibility/modifier words and return `(remaining_slice, byte_offset)`.
fn strip_modifiers<'a>(s: &'a str, modifiers: &[&str]) -> (&'a str, usize) {
    let mut cur = s;
    let mut offset = 0usize;
    loop {
        let trimmed = cur.trim_start();
        offset += cur.len() - trimmed.len();
        cur = trimmed;

        // Handle Rust `pub(...)` visibility.
        if let Some(after_pub) = cur.strip_prefix("pub(")
            && let Some(close) = after_pub.find(')')
        {
            let advance = 4 + close + 1;
            offset += advance;
            cur = &cur[advance..];
            continue;
        }
        // Handle Rust `extern "C"`.
        if let Some(after_ext) = strip_keyword(cur, "extern") {
            let trimmed_ext = after_ext.trim_start();
            if let Some(after_q) = trimmed_ext.strip_prefix('"')
                && let Some(end_q) = after_q.find('"')
            {
                let advance = cur.len() - after_ext.len()
                    + (after_ext.len() - trimmed_ext.len())
                    + 1
                    + end_q
                    + 1;
                offset += advance;
                cur = &cur[advance..];
                continue;
            }
        }

        let mut matched = false;
        for &m in modifiers {
            if let Some(after) = strip_keyword(cur, m) {
                offset += cur.len() - after.len();
                cur = after;
                matched = true;
                break;
            }
        }
        if !matched {
            break;
        }
    }
    (cur, offset)
}

/// Check if `after_symbol` begins with a single `=` assignment (not `==`, `=>`).
fn is_assignment_after(after_symbol: &str) -> bool {
    let t = after_symbol.trim_start();
    if let Some(rest) = t.strip_prefix('=') {
        return !rest.starts_with('=') && !rest.starts_with('>');
    }
    // Python/TS typed assignment: `x: Type = ...`
    if let Some(rest) = t.strip_prefix(':') {
        if rest.starts_with('=') {
            // Go `:=`
            return true;
        }
        if !rest.starts_with(':')
            && let Some(eq_pos) = rest.find('=')
        {
            let after_eq = &rest[eq_pos + 1..];
            return !after_eq.starts_with('=') && !after_eq.starts_with('>');
        }
    }
    false
}

/// Analyze a single line to see if it defines `symbol`.
///
/// `indent_override` allows `Host::search_content` callers (whose `ContentHit::text`
/// has leading whitespace removed) to pass the true indentation depth of the
/// line in the source file.
pub fn is_definition_at_with_indent(
    line: &str,
    symbol: &str,
    language: &str,
    indent_override: Option<usize>,
) -> Option<DefinitionMatch> {
    if symbol.is_empty() {
        return None;
    }
    let trimmed = line.trim_start();
    if is_comment_line(trimmed, language) {
        return None;
    }
    let raw_indent = line.len() - trimmed.len();
    let indent = indent_override.unwrap_or(raw_indent);
    let code = strip_line_comment(line, language);
    let code_trimmed = code.trim_start();
    let code_offset = code.len() - code_trimmed.len();

    // Quick reject: symbol must appear as a whole word in the non-comment portion.
    find_whole_word(code, symbol, code_offset)?;

    let to_col = |byte_pos: usize| code[..byte_pos].chars().count() as u32;

    // 1. Check language-specific global/member declarations.
    if let Some(byte_pos) =
        match_global_declaration(code, code_trimmed, code_offset, indent, symbol, language)
    {
        return Some(DefinitionMatch {
            column: to_col(byte_pos),
            scope: DefinitionScope::Global,
        });
    }

    // 2. Check function parameters on this line (always Local).
    if let Some(byte_pos) =
        match_parameter_declaration(code, code_trimmed, code_offset, symbol, language)
    {
        return Some(DefinitionMatch {
            column: to_col(byte_pos),
            scope: DefinitionScope::Local,
        });
    }

    // 3. Check local bindings and indented assignments (always Local).
    if let Some(byte_pos) =
        match_local_binding(code, code_trimmed, code_offset, indent, symbol, language)
    {
        return Some(DefinitionMatch {
            column: to_col(byte_pos),
            scope: DefinitionScope::Local,
        });
    }

    None
}

/// Analyze a single line to see if it defines `symbol`.
pub fn is_definition_at(line: &str, symbol: &str, language: &str) -> Option<DefinitionMatch> {
    is_definition_at_with_indent(line, symbol, language, None)
}

/// Whether `symbol` sits directly on its own definition site in `text`.
pub fn is_cursor_on_definition(text: &Rope, symbol: &SymbolAtCursor, language: &str) -> bool {
    let line_idx = symbol.line as usize;
    if line_idx >= text.lines_len() {
        return false;
    }
    let line = text.slice_line(line_idx).to_string();
    is_definition_at(&line, &symbol.name, language).is_some_and(|m| m.column == symbol.column)
}

fn match_global_declaration(
    _code: &str,
    trimmed: &str,
    offset: usize,
    indent: usize,
    symbol: &str,
    language: &str,
) -> Option<usize> {
    match language {
        "rust" => {
            const MODS: &[&str] = &["pub", "default", "async", "unsafe", "const", "extern"];
            let (rest, mod_off) = strip_modifiers(trimmed, MODS);
            let base = offset + mod_off;
            for kw in [
                "fn", "struct", "enum", "trait", "type", "const", "mod", "union",
            ] {
                if let Some(after) = strip_keyword(rest, kw)
                    && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            if let Some(after) = strip_keyword(rest, "static") {
                let (after_mut, m_off) = strip_modifiers(after, &["mut"]);
                if let Some(pos) = starts_with_symbol(after_mut, base + 6 + m_off, symbol) {
                    return Some(pos);
                }
            }
            if let Some(after) = rest.strip_prefix("macro_rules!")
                && let Some(pos) = starts_with_symbol(after, base + "macro_rules!".len(), symbol)
            {
                return Some(pos);
            }
            None
        }
        "typescript" | "tsx" | "javascript" => {
            let has_export = strip_keyword(trimmed, "export").is_some();
            const MODS: &[&str] = &[
                "export",
                "default",
                "declare",
                "abstract",
                "async",
                "public",
                "private",
                "protected",
                "readonly",
                "static",
                "override",
                "get",
                "set",
            ];
            let (rest, mod_off) = strip_modifiers(trimmed, MODS);
            let base = offset + mod_off;
            if let Some(after) = strip_keyword(rest, "function") {
                let after_star = after.trim_start();
                let star_ws = after.len() - after_star.len();
                let (target, extra) = if let Some(s) = after_star.strip_prefix('*') {
                    (s, 1)
                } else {
                    (after_star, 0)
                };
                if let Some(pos) =
                    starts_with_symbol(target, base + "function".len() + star_ws + extra, symbol)
                {
                    return Some(pos);
                }
            }
            for kw in ["class", "interface", "type", "enum", "namespace"] {
                if let Some(after) = strip_keyword(rest, kw)
                    && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            // Top-level or exported const/let/var declarations.
            if indent == 0 || has_export {
                for kw in ["const", "let", "var"] {
                    if let Some(after) = strip_keyword(rest, kw)
                        && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                    {
                        return Some(pos);
                    }
                }
            }
            // Class method declaration: `[modifiers] symbol(` or `symbol<T>(` followed by `{` or `:`.
            if indent > 0
                && let Some(pos) = starts_with_symbol(rest, base, symbol)
            {
                let after = rest[pos - base + symbol.len()..].trim_start();
                if (after.starts_with('(') || after.starts_with('<'))
                    && (after.contains('{') || mod_off > 0)
                {
                    return Some(pos);
                }
            }
            None
        }
        "python" => {
            let (rest, mod_off) = strip_modifiers(trimmed, &["async"]);
            let base = offset + mod_off;
            for kw in ["def", "class"] {
                if let Some(after) = strip_keyword(rest, kw)
                    && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            if indent == 0
                && let Some(pos) = starts_with_symbol(trimmed, offset, symbol)
            {
                let after = &trimmed[pos - offset + symbol.len()..];
                if is_assignment_after(after) {
                    return Some(pos);
                }
            }
            None
        }
        "go" => {
            if let Some(after) = strip_keyword(trimmed, "func") {
                let after_ws = after.trim_start();
                let ws_len = after.len() - after_ws.len();
                let func_base = offset + 4 + ws_len;
                // Method receiver: `func (r *Recv) Name(`
                if after_ws.starts_with('(')
                    && let Some(close) = after_ws.find(')')
                {
                    let after_recv = &after_ws[close + 1..];
                    if let Some(pos) = starts_with_symbol(after_recv, func_base + close + 1, symbol)
                    {
                        return Some(pos);
                    }
                } else if let Some(pos) = starts_with_symbol(after_ws, func_base, symbol) {
                    return Some(pos);
                }
            }
            if let Some(after) = strip_keyword(trimmed, "type")
                && let Some(pos) = starts_with_symbol(after, offset + 4, symbol)
            {
                return Some(pos);
            }
            if indent == 0 {
                for kw in ["var", "const"] {
                    if let Some(after) = strip_keyword(trimmed, kw)
                        && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                    {
                        return Some(pos);
                    }
                }
            }
            None
        }
        "c" | "cpp" => {
            if let Some(after) = trimmed.strip_prefix("#define")
                && after.chars().next().is_some_and(char::is_whitespace)
                && let Some(pos) = starts_with_symbol(after, offset + "#define".len(), symbol)
            {
                return Some(pos);
            }
            const MODS: &[&str] = &[
                "static",
                "inline",
                "extern",
                "virtual",
                "constexpr",
                "const",
                "explicit",
                "friend",
                "typedef",
            ];
            let (rest, mod_off) = strip_modifiers(trimmed, MODS);
            let base = offset + mod_off;
            for kw in ["struct", "class", "union", "namespace", "using"] {
                if let Some(after) = strip_keyword(rest, kw)
                    && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            if let Some(after) = strip_keyword(rest, "enum") {
                let (after_cls, c_off) = strip_modifiers(after, &["class", "struct"]);
                if let Some(pos) = starts_with_symbol(after_cls, base + 4 + c_off, symbol) {
                    return Some(pos);
                }
            }
            // `typedef ... symbol;`
            if strip_keyword(trimmed, "typedef").is_some()
                && let Some(semi) = trimmed.rfind(';')
            {
                let before_semi = trimmed[..semi].trim_end();
                if before_semi.ends_with(symbol) {
                    let pos = before_semi.len() - symbol.len();
                    let left_ok = before_semi[..pos]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !is_ident_char(c));
                    if left_ok {
                        return Some(offset + pos);
                    }
                }
            }
            // Top-level function definition/declaration: `RetType [*&] symbol(`
            if indent == 0
                && let Some(sym_rel) = find_whole_word(trimmed, symbol, 0)
            {
                let before = trimmed[..sym_rel].trim();
                let after = trimmed[sym_rel + symbol.len()..].trim_start();
                if !before.is_empty()
                    && after.starts_with('(')
                    && !before.ends_with('=')
                    && !before.starts_with("return")
                    && !before.starts_with('#')
                {
                    return Some(offset + sym_rel);
                }
            }
            None
        }
        "java" | "kotlin" | "csharp" | "swift" | "scala" => {
            const MODS: &[&str] = &[
                "public",
                "private",
                "protected",
                "internal",
                "static",
                "final",
                "abstract",
                "sealed",
                "open",
                "override",
                "data",
                "suspend",
                "async",
                "virtual",
                "readonly",
                "extern",
                "inline",
                "synchronized",
            ];
            let (rest, mod_off) = strip_modifiers(trimmed, MODS);
            let base = offset + mod_off;
            for kw in [
                "class",
                "interface",
                "enum",
                "record",
                "struct",
                "protocol",
                "object",
                "trait",
                "fun",
                "func",
                "def",
            ] {
                if let Some(after) = strip_keyword(rest, kw)
                    && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            // Java/C# method: `[mods] RetType symbol(`
            if let Some(sym_rel) = find_whole_word(rest, symbol, 0) {
                let before = rest[..sym_rel].trim();
                let after = rest[sym_rel + symbol.len()..].trim_start();
                if !before.is_empty()
                    && after.starts_with('(')
                    && !before.ends_with('=')
                    && !before.contains('.')
                    && !before.starts_with("return")
                    && !before.starts_with("new ")
                {
                    return Some(base + sym_rel);
                }
            }
            None
        }
        "ruby" => {
            if let Some(after) = strip_keyword(trimmed, "def") {
                let after_ws = after.trim_start();
                let ws_len = after.len() - after_ws.len();
                let (target, extra) = if let Some(s) = after_ws.strip_prefix("self.") {
                    (s, 5)
                } else {
                    (after_ws, 0)
                };
                if let Some(pos) = starts_with_symbol(target, offset + 3 + ws_len + extra, symbol) {
                    return Some(pos);
                }
            }
            for kw in ["class", "module"] {
                if let Some(after) = strip_keyword(trimmed, kw)
                    && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            if indent == 0
                && let Some(pos) = starts_with_symbol(trimmed, offset, symbol)
            {
                let after = &trimmed[pos - offset + symbol.len()..];
                if is_assignment_after(after) {
                    return Some(pos);
                }
            }
            None
        }
        "bash" | "sh" | "zsh" => {
            if let Some(after) = strip_keyword(trimmed, "function")
                && let Some(pos) = starts_with_symbol(after, offset + "function".len(), symbol)
            {
                return Some(pos);
            }
            if let Some(pos) = starts_with_symbol(trimmed, offset, symbol) {
                let after = trimmed[pos - offset + symbol.len()..].trim_start();
                if after.starts_with("()") {
                    return Some(pos);
                }
            }
            if indent == 0 {
                let (rest, mod_off) = strip_modifiers(trimmed, &["export", "readonly", "declare"]);
                if let Some(pos) = starts_with_symbol(rest, offset + mod_off, symbol) {
                    let after = &rest[pos - (offset + mod_off) + symbol.len()..];
                    if after.starts_with('=') {
                        return Some(pos);
                    }
                }
            }
            None
        }
        "powershell" => {
            for kw in ["function", "filter", "class", "enum"] {
                if let Some(after) = strip_keyword(trimmed, kw)
                    && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            if indent == 0
                && let Some(after_dollar) = trimmed.strip_prefix('$')
                && let Some(pos) = starts_with_symbol(after_dollar, offset + 1, symbol)
            {
                let after = &after_dollar[pos - (offset + 1) + symbol.len()..];
                if is_assignment_after(after) {
                    return Some(pos);
                }
            }
            None
        }
        _ => {
            for kw in [
                "fn",
                "func",
                "function",
                "def",
                "class",
                "struct",
                "enum",
                "trait",
                "interface",
                "type",
                "module",
                "mod",
                "const",
                "static",
            ] {
                if let Some(after) = strip_keyword(trimmed, kw)
                    && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                {
                    return Some(pos);
                }
            }
            None
        }
    }
}

/// Detect whether `symbol` is declared as a parameter in a function/method/param
/// header on this line.
fn match_parameter_declaration(
    code: &str,
    trimmed: &str,
    offset: usize,
    symbol: &str,
    language: &str,
) -> Option<usize> {
    let is_param_header = match language {
        "rust" => find_whole_word(trimmed, "fn", 0).is_some() && trimmed.contains('('),
        "python" => find_whole_word(trimmed, "def", 0).is_some() && trimmed.contains('('),
        "go" => strip_keyword(trimmed, "func").is_some() && trimmed.contains('('),
        "typescript" | "tsx" | "javascript" => {
            (find_whole_word(trimmed, "function", 0).is_some()
                || trimmed.contains("=>")
                || (trimmed.contains('(')
                    && trimmed.contains('{')
                    && !trimmed.starts_with("if")
                    && !trimmed.starts_with("for")
                    && !trimmed.starts_with("while")
                    && !trimmed.starts_with("switch")))
                && trimmed.contains('(')
        }
        "ruby" => strip_keyword(trimmed, "def").is_some() && trimmed.contains('('),
        "powershell" => {
            (strip_keyword(trimmed, "param").is_some()
                || strip_keyword(trimmed, "function").is_some())
                && trimmed.contains('(')
        }
        "c" | "cpp" | "java" | "kotlin" | "csharp" | "swift" | "scala" => {
            trimmed.contains('(')
                && !trimmed.starts_with("if")
                && !trimmed.starts_with("for")
                && !trimmed.starts_with("while")
                && !trimmed.starts_with("switch")
                && !trimmed.starts_with("return")
                && (trimmed.contains('{')
                    || find_whole_word(trimmed, "fun", 0).is_some()
                    || find_whole_word(trimmed, "func", 0).is_some()
                    || find_whole_word(trimmed, "def", 0).is_some())
        }
        _ => false,
    };

    if !is_param_header {
        return None;
    }

    // Locate the parameter list `(...)` — for Go method receivers `func (r *T) Foo(a int)`,
    // skip the receiver parens and inspect the second `(`.
    let paren_open_rel = if language == "go" {
        let after_func = trimmed.strip_prefix("func").unwrap_or(trimmed).trim_start();
        let func_delta = trimmed.len() - after_func.len();
        if after_func.starts_with('(') {
            let close_recv = after_func.find(')')?;
            let second_open = after_func[close_recv + 1..].find('(')?;
            func_delta + close_recv + 1 + second_open
        } else {
            trimmed.find('(')?
        }
    } else {
        trimmed.find('(')?
    };

    let param_start = offset + paren_open_rel + 1;
    let param_end = code[param_start..]
        .find(')')
        .map(|i| param_start + i)
        .unwrap_or(code.len());
    let params_slice = &code[param_start..param_end];

    let sym_rel = find_whole_word(params_slice, symbol, 0)?;
    let before = params_slice[..sym_rel].trim_end();
    let after = params_slice[sym_rel + symbol.len()..].trim_start();

    // Verify it is in parameter-name position (not a type annotation after `:`).
    let is_param_name = match language {
        "rust" => {
            // `name: Type` or `mut name: Type`
            after.starts_with(':')
                && (before.is_empty() || before.ends_with(',') || before.ends_with("mut"))
        }
        "python" => {
            before.is_empty()
                || before.ends_with(',')
                || before.ends_with('*')
                || before.ends_with('/')
        }
        "typescript" | "tsx" | "javascript" => {
            before.is_empty()
                || before.ends_with(',')
                || before.ends_with("...")
                || before.ends_with("readonly")
                || before.ends_with("public")
                || before.ends_with("private")
                || before.ends_with("protected")
        }
        "go" => {
            (before.is_empty() || before.ends_with(','))
                && (!after.is_empty() && !after.starts_with('='))
        }
        "powershell" => before.ends_with('$'),
        "ruby" => {
            before.is_empty()
                || before.ends_with(',')
                || before.ends_with('*')
                || before.ends_with('&')
        }
        "c" | "cpp" | "java" | "csharp" => {
            // `Type name`, `Type *name`, `Type &name`
            !before.is_empty()
                && (after.is_empty()
                    || after.starts_with(',')
                    || after.starts_with('=')
                    || after.starts_with('['))
        }
        "kotlin" | "swift" | "scala" => {
            after.starts_with(':')
                && (before.is_empty()
                    || before.ends_with(',')
                    || before.ends_with("val")
                    || before.ends_with("var"))
        }
        _ => false,
    };

    is_param_name.then_some(param_start + sym_rel)
}

/// Detect local variable bindings and indented assignments.
fn match_local_binding(
    _code: &str,
    trimmed: &str,
    offset: usize,
    indent: usize,
    symbol: &str,
    language: &str,
) -> Option<usize> {
    match language {
        "rust" => {
            if let Some(after) = strip_keyword(trimmed, "let") {
                let (after_mut, m_off) = strip_modifiers(after, &["mut"]);
                if let Some(pos) = starts_with_symbol(after_mut, offset + 3 + m_off, symbol) {
                    return Some(pos);
                }
            }
            if let Some(after) = strip_keyword(trimmed, "for")
                && let Some(pos) = starts_with_symbol(after, offset + 3, symbol)
            {
                return Some(pos);
            }
            None
        }
        "typescript" | "tsx" | "javascript" => {
            if indent > 0 {
                for kw in ["const", "let", "var"] {
                    if let Some(after) = strip_keyword(trimmed, kw)
                        && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                    {
                        return Some(pos);
                    }
                }
            }
            if let Some(after_for) = strip_keyword(trimmed, "for") {
                let t = after_for.trim_start();
                if let Some(in_paren) = t.strip_prefix('(') {
                    let base = offset + (trimmed.len() - in_paren.len());
                    for kw in ["const", "let", "var"] {
                        if let Some(after) = strip_keyword(in_paren, kw)
                            && let Some(pos) = starts_with_symbol(after, base + kw.len(), symbol)
                        {
                            return Some(pos);
                        }
                    }
                }
            }
            if let Some(after_catch) = strip_keyword(trimmed, "catch") {
                let t = after_catch.trim_start();
                if let Some(in_paren) = t.strip_prefix('(') {
                    let base = offset + (trimmed.len() - in_paren.len());
                    if let Some(pos) = starts_with_symbol(in_paren, base, symbol) {
                        return Some(pos);
                    }
                }
            }
            None
        }
        "python" => {
            if indent > 0
                && let Some(pos) = starts_with_symbol(trimmed, offset, symbol)
            {
                let after = &trimmed[pos - offset + symbol.len()..];
                if is_assignment_after(after) {
                    return Some(pos);
                }
            }
            if let Some(after) = strip_keyword(trimmed, "for")
                && let Some(pos) = starts_with_symbol(after, offset + 3, symbol)
            {
                return Some(pos);
            }
            if (strip_keyword(trimmed, "with").is_some()
                || strip_keyword(trimmed, "except").is_some())
                && let Some(as_rel) = find_whole_word(trimmed, "as", 0)
                && let Some(pos) =
                    starts_with_symbol(&trimmed[as_rel + 2..], offset + as_rel + 2, symbol)
            {
                return Some(pos);
            }
            None
        }
        "go" => {
            if indent > 0 {
                for kw in ["var", "const"] {
                    if let Some(after) = strip_keyword(trimmed, kw)
                        && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                    {
                        return Some(pos);
                    }
                }
                if let Some(colon_eq) = trimmed.find(":=") {
                    let lhs = &trimmed[..colon_eq];
                    if let Some(sym_rel) = find_whole_word(lhs, symbol, 0) {
                        return Some(offset + sym_rel);
                    }
                }
            }
            None
        }
        "ruby" => {
            if indent > 0
                && let Some(pos) = starts_with_symbol(trimmed, offset, symbol)
            {
                let after = &trimmed[pos - offset + symbol.len()..];
                if is_assignment_after(after) {
                    return Some(pos);
                }
            }
            None
        }
        "bash" | "sh" | "zsh" => {
            if let Some(after) = strip_keyword(trimmed, "local")
                && let Some(pos) = starts_with_symbol(after, offset + 5, symbol)
            {
                return Some(pos);
            }
            if indent > 0
                && let Some(pos) = starts_with_symbol(trimmed, offset, symbol)
            {
                let after = &trimmed[pos - offset + symbol.len()..];
                if after.starts_with('=') {
                    return Some(pos);
                }
            }
            None
        }
        "powershell" => {
            if indent > 0
                && let Some(after_dollar) = trimmed.strip_prefix('$')
                && let Some(pos) = starts_with_symbol(after_dollar, offset + 1, symbol)
            {
                let after = &after_dollar[pos - (offset + 1) + symbol.len()..];
                if is_assignment_after(after) {
                    return Some(pos);
                }
            }
            None
        }
        "c" | "cpp" | "java" | "kotlin" | "csharp" | "swift" | "scala" => {
            if indent > 0 {
                for kw in ["val", "var", "let", "final", "auto", "const"] {
                    if let Some(after) = strip_keyword(trimmed, kw)
                        && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                    {
                        return Some(pos);
                    }
                }
                // `Type name = ...` or `Type *name = ...`
                if let Some(sym_rel) = find_whole_word(trimmed, symbol, 0) {
                    let before = trimmed[..sym_rel].trim();
                    let after = &trimmed[sym_rel + symbol.len()..];
                    if !before.is_empty()
                        && !before.starts_with("return")
                        && !before.starts_with("if")
                        && !before.contains('=')
                        && (is_assignment_after(after) || after.trim_start().starts_with(';'))
                    {
                        return Some(offset + sym_rel);
                    }
                }
            }
            None
        }
        _ => {
            if indent > 0 {
                for kw in ["let", "var", "const", "local"] {
                    if let Some(after) = strip_keyword(trimmed, kw)
                        && let Some(pos) = starts_with_symbol(after, offset + kw.len(), symbol)
                    {
                        return Some(pos);
                    }
                }
            }
            None
        }
    }
}

/// Whether `line` looks like the header of a function/method block enclosing
/// subsequent indented lines.
fn is_function_header(line: &str, language: &str) -> bool {
    let trimmed = line.trim_start();
    if is_comment_line(trimmed, language) {
        return false;
    }
    match language {
        "rust" => {
            let (rest, _) = strip_modifiers(
                trimmed,
                &["pub", "default", "async", "unsafe", "const", "extern"],
            );
            strip_keyword(rest, "fn").is_some()
        }
        "python" => {
            let (rest, _) = strip_modifiers(trimmed, &["async"]);
            strip_keyword(rest, "def").is_some()
        }
        "go" => strip_keyword(trimmed, "func").is_some(),
        "typescript" | "tsx" | "javascript" => {
            let (rest, _) = strip_modifiers(
                trimmed,
                &[
                    "export",
                    "default",
                    "async",
                    "public",
                    "private",
                    "protected",
                    "static",
                    "override",
                    "get",
                    "set",
                ],
            );
            strip_keyword(rest, "function").is_some()
                || (trimmed.contains("=>") && trimmed.contains('{'))
                || (trimmed.contains('(')
                    && trimmed.contains('{')
                    && !trimmed.starts_with("if")
                    && !trimmed.starts_with("for")
                    && !trimmed.starts_with("while")
                    && !trimmed.starts_with("switch")
                    && !trimmed.starts_with("catch"))
        }
        "ruby" => strip_keyword(trimmed, "def").is_some(),
        "bash" | "sh" | "zsh" => {
            strip_keyword(trimmed, "function").is_some() || trimmed.contains("()")
        }
        "powershell" => {
            strip_keyword(trimmed, "function").is_some()
                || strip_keyword(trimmed, "filter").is_some()
        }
        _ => {
            trimmed.contains('(')
                && trimmed.contains('{')
                && !trimmed.starts_with("if")
                && !trimmed.starts_with("for")
                && !trimmed.starts_with("while")
                && !trimmed.starts_with("switch")
        }
    }
}

fn make_found(path: &Path, line_idx: u32, column: u32, line_text: &str) -> Found {
    let text: String = line_text.trim().chars().take(LINE_PREVIEW).collect();
    Found {
        path: path.to_path_buf(),
        line: line_idx,
        column,
        text,
    }
}

/// Find the enclosing function start line for `cursor_line` (0-based).
fn enclosing_scope_start(lines: &[String], cursor_line: usize, language: &str) -> usize {
    let cursor_indent = lines
        .get(cursor_line)
        .map(|l| l.len() - l.trim_start().len())
        .unwrap_or(0);
    for idx in (0..=cursor_line).rev() {
        let line = &lines[idx];
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if is_function_header(line, language) && (indent < cursor_indent || idx == cursor_line) {
            return idx;
        }
        // Hit a top-level closing brace before cursor: stop walking into a
        // previous top-level item.
        if idx < cursor_line && indent == 0 && trimmed.starts_with('}') {
            return idx + 1;
        }
    }
    0
}

/// Scan `text` for global definitions of `symbol`.
fn find_global_definitions_in_rope(
    path: &Path,
    text: &Rope,
    symbol: &str,
    language: &str,
    max_results: usize,
    out: &mut Vec<Found>,
    truncated: &mut bool,
) {
    let total_lines = text.lines_len();
    for line_idx in 0..total_lines {
        let line = text.slice_line(line_idx).to_string();
        if let Some(m) = is_definition_at(&line, symbol, language)
            && m.scope == DefinitionScope::Global
        {
            if out.len() >= max_results {
                *truncated = true;
                return;
            }
            out.push(make_found(path, line_idx as u32, m.column, &line));
        }
    }
}

/// Layered Instant Navigation Go to Definition:
/// 1. Local variable/parameter declarations in the enclosing scope of the
///    current file (strictly confined to the current file).
/// 2. Tier 1: global/member declarations in the current file.
/// 3. Tier 2: global/member declarations in other open buffers of same/related
///    languages.
/// 4. Tier 3: workspace content search via `Host::search_content` filtered to
///    same/related languages, guarded by `limits`.
pub fn find_definitions(
    host: &SharedHost,
    roots: &[PathBuf],
    current: &OpenBufferSnapshot,
    open_buffers: &[OpenBufferSnapshot],
    symbol: &SymbolAtCursor,
    limits: &InstantNavLimits,
) -> InstantNavResult {
    let deadline = Instant::now() + limits.timeout;
    let max_results = limits.max_results.max(1);

    // Collect current file lines for local-scope + Tier 1 analysis.
    let total_lines = current.text.lines_len();
    let lines: Vec<String> = (0..total_lines)
        .map(|i| current.text.slice_line(i).to_string())
        .collect();
    let cursor_line = (symbol.line as usize).min(lines.len().saturating_sub(1));

    // Step 1: Local variable / parameter scoping (strictly confined to current file).
    let scope_start = enclosing_scope_start(&lines, cursor_line, &current.language);
    let mut local_hits = Vec::new();
    for (idx, line) in lines
        .iter()
        .enumerate()
        .take(cursor_line + 1)
        .skip(scope_start)
    {
        if let Some(m) = is_definition_at(line, &symbol.name, &current.language)
            && m.scope == DefinitionScope::Local
        {
            local_hits.push(make_found(&current.path, idx as u32, m.column, line));
        }
    }
    if let Some(nearest) = local_hits.pop() {
        return InstantNavResult {
            locations: vec![nearest],
            truncated: false,
        };
    }

    // Step 2 (Tier 1): Global/member declarations in the current file.
    let mut out = Vec::new();
    let mut truncated = false;
    for (idx, line) in lines.iter().enumerate() {
        if let Some(m) = is_definition_at(line, &symbol.name, &current.language)
            && m.scope == DefinitionScope::Global
        {
            if out.len() >= max_results {
                truncated = true;
                break;
            }
            out.push(make_found(&current.path, idx as u32, m.column, line));
        }
    }
    if !out.is_empty() || truncated {
        return InstantNavResult {
            locations: out,
            truncated,
        };
    }

    // Step 3 (Tier 2): Other open buffers of same/related languages.
    let mut searched_paths: HashSet<PathBuf> = HashSet::new();
    searched_paths.insert(current.path.clone());
    for buf in open_buffers {
        if buf.path == current.path {
            continue;
        }
        searched_paths.insert(buf.path.clone());
        if !languages_related(&current.language, &buf.language) {
            continue;
        }
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        find_global_definitions_in_rope(
            &buf.path,
            &buf.text,
            &symbol.name,
            &buf.language,
            max_results,
            &mut out,
            &mut truncated,
        );
        if truncated {
            break;
        }
    }
    if !out.is_empty() || truncated {
        return InstantNavResult {
            locations: out,
            truncated,
        };
    }

    // Step 4 (Tier 3): Workspace content search via Host::search_content.
    if roots.is_empty() {
        return InstantNavResult::default();
    }
    let now = Instant::now();
    if now >= deadline {
        return InstantNavResult {
            locations: out,
            truncated: true,
        };
    }
    let remaining_ms = deadline.saturating_duration_since(now).as_millis() as u64;
    let query = ContentQuery {
        pattern: symbol.name.clone(),
        case_sensitive: true,
        whole_word: true,
        regex: false,
        show_hidden: false,
    };
    let content_limits = ContentLimits {
        max_hits: limits.max_workspace_hits,
        max_hits_per_file: limits.max_workspace_hits_per_file,
        max_files: limits.max_workspace_files,
        max_file_bytes: limits.max_file_bytes,
        max_millis: remaining_ms.max(1),
    };
    let results = match host.search_content(roots, &query, &content_limits) {
        Ok(r) => r,
        Err(e) => {
            log::debug!("instant_nav: search_content failed: {e}");
            return InstantNavResult::default();
        }
    };
    if results.truncated {
        truncated = true;
    }

    for hit in results.hits {
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        if searched_paths.contains(&hit.path) {
            continue;
        }
        if !path_matches_language_group(&hit.path, &current.language) {
            continue;
        }
        let hit_lang = language_for_path(&hit.path);
        // Reconstruct original leading indentation from ContentHit::column & first range.
        let original_indent = if hit.text.starts_with('…') {
            1usize
        } else if let Some(first_range) = hit.ranges.first() {
            let start_byte = (first_range.start as usize).min(hit.text.len());
            let chars_before = hit.text[..start_byte].chars().count();
            (hit.column.saturating_sub(1) as usize).saturating_sub(chars_before)
        } else {
            0usize
        };
        if let Some(m) =
            is_definition_at_with_indent(&hit.text, &symbol.name, hit_lang, Some(original_indent))
            && m.scope == DefinitionScope::Global
        {
            if out.len() >= max_results {
                truncated = true;
                break;
            }
            let column = if hit.text.starts_with('…') {
                hit.column.saturating_sub(1)
            } else {
                original_indent as u32 + m.column
            };
            out.push(make_found(
                &hit.path,
                hit.line.saturating_sub(1),
                column,
                &hit.text,
            ));
        }
    }

    InstantNavResult {
        locations: out,
        truncated,
    }
}

/// Whether `start..end` overlaps any sorted, non-overlapping excluded range.
fn range_overlaps_excluded(excluded: &[Range<usize>], start: usize, end: usize) -> bool {
    let idx = excluded.partition_point(|r| r.end <= start);
    excluded.get(idx).is_some_and(|r| r.start < end)
}

/// Whether `symbol` is a local variable, parameter, or indented local binding
/// in the enclosing scope of `lines`.
fn is_symbol_local_in_lines(
    lines: &[String],
    cursor_line: usize,
    symbol: &SymbolAtCursor,
    language: &str,
) -> bool {
    if let Some(line) = lines.get(cursor_line)
        && let Some(m) = is_definition_at(line, &symbol.name, language)
        && m.scope == DefinitionScope::Local
        && m.column == symbol.column
    {
        return true;
    }
    let scope_start = enclosing_scope_start(lines, cursor_line, language);
    for line in lines.iter().take(cursor_line + 1).skip(scope_start) {
        if let Some(m) = is_definition_at(line, &symbol.name, language)
            && m.scope == DefinitionScope::Local
        {
            return true;
        }
    }
    false
}

/// Scan `text` for whole-word usages of `symbol`, filtering out comment and
/// string-literal regions classified by the hybrid syntax highlighter as well
/// as definition/re-declaration sites.
#[allow(clippy::too_many_arguments)]
fn collect_usages_in_text(
    path: &Path,
    text: &str,
    language: &str,
    symbol: &str,
    max_results: usize,
    deadline: Instant,
    out: &mut Vec<Found>,
    truncated: &mut bool,
) {
    if Instant::now() >= deadline {
        *truncated = true;
        return;
    }
    let excluded = crate::highlighter::lexical_excluded_ranges(language, text);
    let mut line_start = 0usize;

    for (line_idx, raw_line) in text.split('\n').enumerate() {
        if line_idx % 256 == 0 && Instant::now() >= deadline {
            *truncated = true;
            return;
        }
        let line_content = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let cur_line_start = line_start;
        line_start += raw_line.len() + 1;

        let searchable = if excluded.is_none() {
            if is_comment_line(line_content.trim_start(), language) {
                continue;
            }
            strip_line_comment(line_content, language)
        } else {
            line_content
        };

        let def_col = is_definition_at(line_content, symbol, language).map(|m| m.column);
        let mut search_from = 0usize;
        while let Some(match_pos) = find_whole_word(searchable, symbol, search_from) {
            search_from = match_pos + symbol.len();
            let doc_start = cur_line_start + match_pos;
            let doc_end = doc_start + symbol.len();
            if let Some(ref ranges) = excluded
                && range_overlaps_excluded(ranges, doc_start, doc_end)
            {
                continue;
            }
            let column = line_content[..match_pos].chars().count() as u32;
            if def_col == Some(column) {
                continue;
            }
            if out.len() >= max_results {
                *truncated = true;
                return;
            }
            out.push(make_found(path, line_idx as u32, column, line_content));
        }
    }
}

/// Instant Navigation Find Usages with hybrid-highlighter lexical filtering:
/// - Confined to the current file when `symbol` is a local variable, parameter,
///   or indented binding.
/// - Otherwise searches current file, open buffers of same/related languages,
///   and workspace files via `Host::search_content` (working identically over
///   local and remote `SharedHost`s) with result caps and timeout guards.
/// - Filters out matches inside comments, string literals, unrelated languages,
///   and definition/re-declaration sites.
pub fn find_usages(
    host: &SharedHost,
    roots: &[PathBuf],
    current: &OpenBufferSnapshot,
    open_buffers: &[OpenBufferSnapshot],
    symbol: &SymbolAtCursor,
    limits: &InstantNavLimits,
) -> InstantNavResult {
    let deadline = Instant::now() + limits.timeout;
    if Instant::now() >= deadline {
        return InstantNavResult {
            locations: Vec::new(),
            truncated: true,
        };
    }
    let max_results = limits.max_results.max(1);

    let total_lines = current.text.lines_len();
    let lines: Vec<String> = (0..total_lines)
        .map(|i| current.text.slice_line(i).to_string())
        .collect();
    let cursor_line = (symbol.line as usize).min(lines.len().saturating_sub(1));
    let is_local = is_symbol_local_in_lines(&lines, cursor_line, symbol, &current.language);

    let mut out = Vec::new();
    let mut truncated = false;

    // Tier 1: Current file.
    let current_text = current.text.to_string();
    collect_usages_in_text(
        &current.path,
        &current_text,
        &current.language,
        &symbol.name,
        max_results,
        deadline,
        &mut out,
        &mut truncated,
    );
    if is_local || truncated {
        return InstantNavResult {
            locations: out,
            truncated,
        };
    }

    // Tier 2: Other open buffers of same/related languages.
    let mut searched_paths: HashSet<PathBuf> = HashSet::new();
    searched_paths.insert(current.path.clone());
    for buf in open_buffers {
        if buf.path == current.path {
            continue;
        }
        searched_paths.insert(buf.path.clone());
        if !languages_related(&current.language, &buf.language) {
            continue;
        }
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let buf_text = buf.text.to_string();
        collect_usages_in_text(
            &buf.path,
            &buf_text,
            &buf.language,
            &symbol.name,
            max_results,
            deadline,
            &mut out,
            &mut truncated,
        );
        if truncated {
            break;
        }
    }
    if truncated || roots.is_empty() {
        return InstantNavResult {
            locations: out,
            truncated,
        };
    }

    // Tier 3: Workspace content search via Host::search_content.
    let now = Instant::now();
    if now >= deadline {
        return InstantNavResult {
            locations: out,
            truncated: true,
        };
    }
    let remaining_ms = deadline.saturating_duration_since(now).as_millis() as u64;
    let query = ContentQuery {
        pattern: symbol.name.clone(),
        case_sensitive: true,
        whole_word: true,
        regex: false,
        show_hidden: false,
    };
    let content_limits = ContentLimits {
        max_hits: limits.max_workspace_hits,
        max_hits_per_file: limits.max_workspace_hits_per_file,
        max_files: limits.max_workspace_files,
        max_file_bytes: limits.max_file_bytes,
        max_millis: remaining_ms.max(1),
    };
    let results = match host.search_content(roots, &query, &content_limits) {
        Ok(r) => r,
        Err(e) => {
            log::debug!("instant_nav: search_content (usages) failed: {e}");
            return InstantNavResult {
                locations: out,
                truncated,
            };
        }
    };
    if results.truncated {
        truncated = true;
    }

    // Deduplicate candidate file paths while preserving search order so each
    // workspace file is read and lexed once (preserving multi-line comments and
    // string literals).
    let mut candidate_paths: Vec<PathBuf> = Vec::new();
    let mut seen_candidates: HashSet<PathBuf> = HashSet::new();
    for hit in results.hits {
        if searched_paths.contains(&hit.path) || !seen_candidates.insert(hit.path.clone()) {
            continue;
        }
        if !path_matches_language_group(&hit.path, &current.language) {
            continue;
        }
        candidate_paths.push(hit.path);
    }

    for path in candidate_paths {
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let Ok(bytes) = host.read_file(&path, limits.max_file_bytes) else {
            continue;
        };
        let Ok(file_text) = String::from_utf8(bytes) else {
            continue;
        };
        let hit_lang = language_for_path(&path);
        collect_usages_in_text(
            &path,
            &file_text,
            hit_lang,
            &symbol.name,
            max_results,
            deadline,
            &mut out,
            &mut truncated,
        );
        if truncated {
            break;
        }
    }

    InstantNavResult {
        locations: out,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_at_cursor_resolves_identifiers_and_skips_keywords() {
        let rope = Rope::from("fn greet(user_name: &str) { let x = user_name; }\n");
        let pos = "fn greet(user_name: &str) { let x = ".len() + 2;
        let sym = symbol_at_cursor(&rope, pos, "rust").unwrap();
        assert_eq!(sym.name, "user_name");
        assert_eq!(sym.line, 0);

        // Keyword `let` is skipped.
        let kw_pos = "fn greet(user_name: &str) { ".len() + 1;
        assert!(symbol_at_cursor(&rope, kw_pos, "rust").is_none());

        // PowerShell `$myVar` normalizes to `myVar`.
        let ps = Rope::from("Write-Host $myVar\n");
        let ps_pos = "Write-Host ".len();
        let ps_sym = symbol_at_cursor(&ps, ps_pos, "powershell").unwrap();
        assert_eq!(ps_sym.name, "myVar");
    }

    #[test]
    fn definition_matcher_handles_multi_language_global_and_local_forms() {
        // Rust
        assert_eq!(
            is_definition_at("pub async fn compute(val: i32) -> i32 {", "compute", "rust")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("pub async fn compute(val: i32) -> i32 {", "val", "rust")
                .map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
        assert_eq!(
            is_definition_at("    let mut counter = 0;", "counter", "rust").map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
        assert_eq!(
            is_definition_at("// pub fn compute() {}", "compute", "rust"),
            None
        );

        // TypeScript / JavaScript
        assert_eq!(
            is_definition_at(
                "export const fetchUser = async (id: string) => {",
                "fetchUser",
                "typescript"
            )
            .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("export interface UserRecord {", "UserRecord", "typescript")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("    const localItem = 42;", "localItem", "typescript")
                .map(|m| m.scope),
            Some(DefinitionScope::Local)
        );

        // Python
        assert_eq!(
            is_definition_at("async def load_config(path: str):", "load_config", "python")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("async def load_config(path: str):", "path", "python")
                .map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
        assert_eq!(
            is_definition_at("    result = path.strip()", "result", "python").map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
        assert_eq!(
            is_definition_at("    if result == 0:", "result", "python"),
            None
        );

        // Go
        assert_eq!(
            is_definition_at("func (s *Store) Lookup(key string) error {", "Lookup", "go")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("func (s *Store) Lookup(key string) error {", "key", "go")
                .map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
        assert_eq!(
            is_definition_at("\titem := s.get(key)", "item", "go").map(|m| m.scope),
            Some(DefinitionScope::Local)
        );

        // C/C++
        assert_eq!(
            is_definition_at("#define MAX_ITEMS 64", "MAX_ITEMS", "c").map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("int parse_header(const char *buf) {", "parse_header", "c")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );

        // Java
        assert_eq!(
            is_definition_at("public final class OrderService {", "OrderService", "java")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );

        // Ruby
        assert_eq!(
            is_definition_at("  def self.build(opts)", "build", "ruby").map(|m| m.scope),
            Some(DefinitionScope::Global)
        );

        // Shell & PowerShell
        assert_eq!(
            is_definition_at("deploy_release() {", "deploy_release", "bash").map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("    local tmp_dir=/tmp", "tmp_dir", "bash").map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
        assert_eq!(
            is_definition_at("function Invoke-Build {", "Invoke-Build", "powershell")
                .map(|m| m.scope),
            Some(DefinitionScope::Global)
        );
        assert_eq!(
            is_definition_at("    $stage = 'prod'", "stage", "powershell").map(|m| m.scope),
            Some(DefinitionScope::Local)
        );
    }
}
