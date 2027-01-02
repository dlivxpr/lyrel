//! Lightweight line-level syntax highlighter producing UTF-16 code-unit run lengths.

use lyrel_protocol::binary::diff::{DiffHighlightStyle, DiffRun};

/// Generates syntax highlight runs for `line` whose lengths are measured strictly in
/// **UTF-16 code units** (matching `lyrel_protocol::binary::diff` validation).
///
/// Guarantees:
/// - Every run has `length >= 1`.
/// - The sum of all run lengths equals `line.encode_utf16().count() as u64`.
/// - Empty lines return an empty `Vec`.
pub fn highlight_line_utf16(line: &str, ext: &str) -> Vec<DiffRun> {
    if line.is_empty() {
        return Vec::new();
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with("@@ ") {
        return vec![DiffRun {
            style: DiffHighlightStyle::Meta,
            length: line.encode_utf16().count() as u64,
        }];
    }
    if matches!(ext, "md" | "markdown") && trimmed.starts_with('#') {
        return vec![DiffRun {
            style: DiffHighlightStyle::Heading,
            length: line.encode_utf16().count() as u64,
        }];
    }

    let bytes = line.as_bytes();
    let mut runs: Vec<DiffRun> = Vec::new();
    let mut idx = 0usize;

    let hash_comments = matches!(
        ext,
        "py" | "sh" | "bash" | "zsh" | "yml" | "yaml" | "toml" | "rb" | "conf"
    );
    let slash_comments = matches!(
        ext,
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "go"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "java"
            | "kt"
            | "swift"
            | "css"
            | "jsonc"
    );

    while idx < bytes.len() {
        let b = bytes[idx];

        // Line comments consume the remainder of the line.
        if slash_comments && b == b'/' && bytes.get(idx + 1) == Some(&b'/') {
            push_run(&mut runs, DiffHighlightStyle::Comment, &line[idx..]);
            break;
        }
        if hash_comments && b == b'#' {
            push_run(&mut runs, DiffHighlightStyle::Comment, &line[idx..]);
            break;
        }

        // Quoted strings (respect backslash escapes and UTF-8 char boundaries).
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let start = idx;
            idx += 1;
            while idx < bytes.len() {
                if bytes[idx] == b'\\' {
                    idx += 1;
                    if idx < bytes.len()
                        && let Some(ch) = line[idx..].chars().next()
                    {
                        idx += ch.len_utf8();
                    }
                    continue;
                }
                if bytes[idx] == quote {
                    idx += 1;
                    break;
                }
                if let Some(ch) = line[idx..].chars().next() {
                    idx += ch.len_utf8();
                } else {
                    break;
                }
            }
            push_run(&mut runs, DiffHighlightStyle::String, &line[start..idx]);
            continue;
        }

        // Numeric literals.
        if b.is_ascii_digit() {
            let start = idx;
            while idx < bytes.len()
                && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_' || bytes[idx] == b'.')
            {
                idx += 1;
            }
            push_run(&mut runs, DiffHighlightStyle::Number, &line[start..idx]);
            continue;
        }

        // ASCII identifiers / keywords / literals / types / functions.
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = idx;
            while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
                idx += 1;
            }
            let word = &line[start..idx];
            let next_non_ws = line[idx..].bytes().find(|c| !c.is_ascii_whitespace());
            let style = if is_literal_word(word) {
                DiffHighlightStyle::Literal
            } else if is_keyword_word(word, ext) {
                DiffHighlightStyle::Keyword
            } else if next_non_ws == Some(b'(') {
                DiffHighlightStyle::Function
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                DiffHighlightStyle::Type
            } else {
                DiffHighlightStyle::Variable
            };
            push_run(&mut runs, style, word);
            continue;
        }

        // Operators and punctuation (single-byte ASCII).
        if b.is_ascii_punctuation() {
            let style = if matches!(
                b,
                b'=' | b'+'
                    | b'-'
                    | b'*'
                    | b'/'
                    | b'%'
                    | b'<'
                    | b'>'
                    | b'!'
                    | b'&'
                    | b'|'
                    | b'^'
                    | b'~'
                    | b'?'
            ) {
                DiffHighlightStyle::Operator
            } else {
                DiffHighlightStyle::Punctuation
            };
            push_run(&mut runs, style, &line[idx..idx + 1]);
            idx += 1;
            continue;
        }

        // Whitespace and ANY non-ASCII UTF-8 scalar (CJK, accented letters, BOM, emoji/surrogate pairs).
        let start = idx;
        while idx < bytes.len() {
            let cur = bytes[idx];
            if cur.is_ascii_alphanumeric() || cur == b'_' || cur.is_ascii_punctuation() {
                break;
            }
            if let Some(ch) = line[idx..].chars().next() {
                idx += ch.len_utf8();
            } else {
                idx = bytes.len();
                break;
            }
        }
        push_run(&mut runs, DiffHighlightStyle::None, &line[start..idx]);
    }

    runs
}

fn push_run(runs: &mut Vec<DiffRun>, style: DiffHighlightStyle, slice: &str) {
    let utf16_len = slice.encode_utf16().count() as u64;
    if utf16_len == 0 {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.style == style
    {
        last.length = last.length.saturating_add(utf16_len);
    } else {
        runs.push(DiffRun {
            style,
            length: utf16_len,
        });
    }
}

fn is_literal_word(word: &str) -> bool {
    matches!(
        word,
        "true"
            | "false"
            | "null"
            | "None"
            | "Some"
            | "True"
            | "False"
            | "undefined"
            | "nil"
            | "self"
            | "Self"
    )
}

fn is_keyword_word(word: &str, ext: &str) -> bool {
    match ext {
        "rs" => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "use"
                | "mod"
                | "async"
                | "await"
                | "return"
                | "if"
                | "else"
                | "match"
                | "for"
                | "while"
                | "loop"
                | "break"
                | "continue"
                | "where"
                | "const"
                | "static"
                | "type"
                | "ref"
                | "move"
                | "crate"
                | "super"
                | "as"
                | "in"
                | "unsafe"
                | "dyn"
                | "extern"
        ),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "import"
                | "export"
                | "from"
                | "default"
                | "async"
                | "await"
                | "class"
                | "extends"
                | "interface"
                | "type"
                | "new"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "typeof"
                | "void"
        ),
        "py" => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "while"
                | "break"
                | "continue"
                | "import"
                | "from"
                | "as"
                | "async"
                | "await"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "with"
                | "pass"
                | "lambda"
                | "and"
                | "or"
                | "not"
                | "in"
        ),
        "go" => matches!(
            word,
            "func"
                | "package"
                | "import"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "default"
                | "go"
                | "defer"
                | "chan"
                | "select"
                | "map"
                | "break"
                | "continue"
        ),
        _ => matches!(
            word,
            "fn" | "func"
                | "function"
                | "def"
                | "let"
                | "const"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "import"
                | "export"
                | "struct"
                | "class"
                | "pub"
        ),
    }
}
