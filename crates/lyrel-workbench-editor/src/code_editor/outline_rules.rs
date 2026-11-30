//! Lightweight line-, indentation-, and structure-based document symbol
//! extractors for TextMate-backed languages and structured configuration
//! formats (Ticket #488).
//!
//! Tree-sitter languages remain handled by [`super::outline::outline_from_tree`].
//! Every parser here produces [`SymbolNode`] trees with accurate block/section
//! ranges so [`Outline::chain_at`] resolves breadcrumbs anywhere inside a
//! section, and is guaranteed panic-free on arbitrary or incomplete input.

use gpui_kit::component::input::Position;

use super::outline::{Outline, SymbolKind, SymbolNode, collapse};
use super::text::TextSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RuleLanguage {
    Yaml,
    Toml,
    Json,
    Xml,
    Dockerfile,
    CssLike,
    PowerShell,
    Vue,
    Hcl,
    Nix,
    Ini,
    Kotlin,
    Swift,
    CSharp,
    Php,
    Zig,
    Lua,
    Elixir,
    Sql,
    Make,
    Html,
}

impl RuleLanguage {
    pub(super) fn from_language(language: &str) -> Option<Self> {
        Some(match language {
            "yaml" => Self::Yaml,
            "toml" => Self::Toml,
            "json" | "jsonc" => Self::Json,
            "xml" | "svg" => Self::Xml,
            "dockerfile" => Self::Dockerfile,
            "scss" | "sass" | "less" | "css" => Self::CssLike,
            "powershell" => Self::PowerShell,
            "vue" => Self::Vue,
            "hcl" => Self::Hcl,
            "nix" => Self::Nix,
            "ini" => Self::Ini,
            "kotlin" => Self::Kotlin,
            "swift" => Self::Swift,
            "csharp" => Self::CSharp,
            "php" => Self::Php,
            "zig" => Self::Zig,
            "lua" => Self::Lua,
            "elixir" => Self::Elixir,
            "sql" => Self::Sql,
            "make" => Self::Make,
            "html" | "svelte" | "astro" => Self::Html,
            _ => return None,
        })
    }
}

pub(super) fn parse_outline(lang: RuleLanguage, text: &TextSnapshot) -> Outline {
    let owned;
    let src: &str = match text {
        TextSnapshot::Shared(s) => s.as_str(),
        TextSnapshot::Code(_) => {
            owned = text.to_string();
            owned.as_str()
        }
    };
    let nodes = match lang {
        RuleLanguage::Yaml => parse_yaml(src),
        RuleLanguage::Toml => parse_toml(src),
        RuleLanguage::Json => parse_json(src),
        RuleLanguage::Xml => parse_xml(src),
        RuleLanguage::Dockerfile => parse_dockerfile(src),
        RuleLanguage::CssLike => parse_css_like(src),
        RuleLanguage::PowerShell => parse_powershell(src),
        RuleLanguage::Vue => parse_vue(src),
        RuleLanguage::Hcl => parse_hcl(src),
        RuleLanguage::Nix => parse_nix(src),
        RuleLanguage::Ini => parse_ini(src),
        RuleLanguage::Kotlin => parse_brace_lang(src, false, match_kotlin),
        RuleLanguage::Swift => parse_brace_lang(src, false, match_swift),
        RuleLanguage::CSharp => parse_brace_lang(src, false, match_csharp),
        RuleLanguage::Php => parse_brace_lang(src, true, match_php),
        RuleLanguage::Zig => parse_brace_lang(src, false, match_zig),
        RuleLanguage::Lua => parse_lua(src),
        RuleLanguage::Elixir => parse_elixir(src),
        RuleLanguage::Sql => parse_sql(src),
        RuleLanguage::Make => parse_make(src),
        RuleLanguage::Html => parse_html(src),
    };
    Outline::from_nodes(nodes)
}

// ---- Line table helpers ----

struct Lines<'a> {
    lines: Vec<&'a str>,
}

impl<'a> Lines<'a> {
    fn new(src: &'a str) -> Self {
        let lines = src
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        Self { lines }
    }

    fn len(&self) -> usize {
        self.lines.len()
    }

    fn get(&self, line: usize) -> &'a str {
        self.lines.get(line).copied().unwrap_or("")
    }

    fn pos(&self, line: usize, byte_col: usize) -> Position {
        let s = self.get(line);
        let col = byte_col.min(s.len());
        let col = floor_char_boundary(s, col);
        Position::new(line as u32, s[..col].encode_utf16().count() as u32)
    }

    fn line_end(&self, line: usize) -> Position {
        let s = self.get(line);
        Position::new(line as u32, s.encode_utf16().count() as u32)
    }

    fn prev_content_end(&self, before_line: usize, min_line: usize) -> Position {
        if before_line == 0 {
            return self.line_end(min_line);
        }
        let mut l = before_line - 1;
        while l > min_line {
            if !self.get(l).trim().is_empty() {
                break;
            }
            l -= 1;
        }
        self.line_end(l)
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn indent_width(line: &str) -> (usize, usize) {
    let mut width = 0usize;
    let mut bytes = 0usize;
    for b in line.bytes() {
        match b {
            b' ' => {
                width += 1;
                bytes += 1;
            }
            b'\t' => {
                width += 2;
                bytes += 1;
            }
            _ => break,
        }
    }
    (width, bytes)
}

fn unquote(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

// ---- YAML ----

fn parse_yaml(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();
    let mut block_scalar_indent: Option<usize> = None;

    let close_all = |stack: &mut Vec<(usize, SymbolNode)>,
                     roots: &mut Vec<SymbolNode>,
                     before_line: usize| {
        while let Some((_, mut node)) = stack.pop() {
            node.range.end = lines.prev_content_end(before_line, node.range.start.line as usize);
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(node),
                None => roots.push(node),
            }
        }
    };

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (indent, indent_bytes) = indent_width(raw);

        if let Some(bs_indent) = block_scalar_indent {
            if indent > bs_indent {
                continue;
            }
            block_scalar_indent = None;
        }

        if indent == 0 && (trimmed == "---" || trimmed == "...") {
            close_all(&mut stack, &mut roots, line_idx);
            continue;
        }

        let Some((key_name, key_indent, key_byte_col, opens_block_scalar)) =
            extract_yaml_key(raw, indent, indent_bytes)
        else {
            continue;
        };

        while stack
            .last()
            .is_some_and(|(parent_indent, _)| key_indent <= *parent_indent)
        {
            let (_, mut node) = stack.pop().unwrap();
            node.range.end = lines.prev_content_end(line_idx, node.range.start.line as usize);
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(node),
                None => roots.push(node),
            }
        }

        let start = lines.pos(line_idx, key_byte_col);
        let end = lines.line_end(line_idx);
        stack.push((
            key_indent,
            SymbolNode {
                name: collapse(&key_name),
                kind: SymbolKind::Field,
                range: start..end,
                selection: start,
                children: Vec::new(),
            },
        ));

        if opens_block_scalar {
            block_scalar_indent = Some(key_indent);
        }
    }

    close_all(&mut stack, &mut roots, lines.len());
    roots
}

fn extract_yaml_key(
    raw: &str,
    indent: usize,
    indent_bytes: usize,
) -> Option<(String, usize, usize, bool)> {
    let mut rest = &raw[indent_bytes..];
    let mut key_indent = indent;
    let mut key_byte_col = indent_bytes;

    // Sequence item with inline mapping: `- key: value`
    if let Some(after_dash) = rest.strip_prefix("- ") {
        let extra_ws = after_dash.len() - after_dash.trim_start_matches(' ').len();
        key_indent += 2 + extra_ws;
        key_byte_col += 2 + extra_ws;
        rest = &after_dash[extra_ws..];
    }

    if rest.is_empty() || rest.starts_with('#') || rest.starts_with('-') {
        return None;
    }

    let (key_slice, after_colon) = split_yaml_mapping_colon(rest)?;
    let name = unquote(key_slice);
    if name.is_empty() {
        return None;
    }
    let val = after_colon.trim();
    let opens_block_scalar = val.starts_with('|') || val.starts_with('>');
    Some((name, key_indent, key_byte_col, opens_block_scalar))
}

fn split_yaml_mapping_colon(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' if i == 0 => quote = Some(b),
                b':' => {
                    let next = bytes.get(i + 1).copied();
                    if matches!(next, None | Some(b' ') | Some(b'\t')) {
                        return Some((&s[..i], &s[i + 1..]));
                    }
                }
                b'#' => return None,
                _ => {}
            }
        }
        i += 1;
    }
    None
}

// ---- TOML ----

fn parse_toml(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut current_section: Option<SymbolNode> = None;
    let mut in_multiline: Option<&'static str> = None;

    let close_section =
        |current: &mut Option<SymbolNode>, roots: &mut Vec<SymbolNode>, before_line: usize| {
            if let Some(mut sec) = current.take() {
                sec.range.end = lines.prev_content_end(before_line, sec.range.start.line as usize);
                roots.push(sec);
            }
        };

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        if let Some(delim) = in_multiline {
            if raw.contains(delim) {
                in_multiline = None;
            }
            continue;
        }
        let (_, indent_bytes) = indent_width(raw);
        let rest = &raw[indent_bytes..];
        let trimmed = rest.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Table header: `[table]` or `[[array.of.tables]]`
        if trimmed.starts_with('[') {
            let code_part = strip_hash_comment(trimmed).trim();
            let (is_array, inner) = if code_part.starts_with("[[") && code_part.ends_with("]]") {
                (true, &code_part[2..code_part.len() - 2])
            } else if code_part.starts_with('[') && code_part.ends_with(']') {
                (false, &code_part[1..code_part.len() - 1])
            } else {
                continue;
            };
            let name = collapse(inner.trim());
            if name.is_empty() {
                continue;
            }
            close_section(&mut current_section, &mut roots, line_idx);
            let bracket_len = if is_array { 2 } else { 1 };
            let start = lines.pos(line_idx, indent_bytes);
            let sel = lines.pos(line_idx, indent_bytes + bracket_len);
            let end = lines.line_end(line_idx);
            current_section = Some(SymbolNode {
                name,
                kind: SymbolKind::Module,
                range: start..end,
                selection: sel,
                children: Vec::new(),
            });
            continue;
        }

        // Key = Value
        if let Some((key_part, val_part)) = split_key_eq(rest) {
            let name = collapse(&unquote(key_part));
            if name.is_empty() {
                continue;
            }
            let start = lines.pos(line_idx, indent_bytes);
            let end = lines.line_end(line_idx);
            let node = SymbolNode {
                name,
                kind: SymbolKind::Field,
                range: start..end,
                selection: start,
                children: Vec::new(),
            };
            match current_section.as_mut() {
                Some(sec) => sec.children.push(node),
                None => roots.push(node),
            }
            // Track multiline triple-quoted strings so inner lines are ignored.
            let val_trim = val_part.trim();
            for delim in ["\"\"\"", "'''"] {
                if let Some(after) = val_trim.strip_prefix(delim)
                    && !after.contains(delim)
                {
                    in_multiline = Some(delim);
                    break;
                }
            }
        }
    }

    close_section(&mut current_section, &mut roots, lines.len());
    roots
}

fn strip_hash_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'#' => return &s[..i],
                _ => {}
            }
        }
        i += 1;
    }
    s
}

fn split_key_eq(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'=' => return Some((&s[..i], &s[i + 1..])),
                b'#' => return None,
                _ => {}
            }
        }
        i += 1;
    }
    None
}

// ---- JSON / JSONC ----

struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    idx: usize,
    line: u32,
    col_utf16: u32,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            idx: 0,
            line: 0,
            col_utf16: 0,
        }
    }

    fn pos(&self) -> Position {
        Position::new(self.line, self.col_utf16)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.idx).copied()
    }

    fn peek2(&self) -> Option<u8> {
        self.bytes.get(self.idx + 1).copied()
    }

    fn bump_char(&mut self) -> Option<char> {
        let ch = self.src[self.idx..].chars().next()?;
        self.idx += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col_utf16 = 0;
        } else if ch != '\r' {
            self.col_utf16 += ch.len_utf16() as u32;
        }
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.bump_char();
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'/') && self.peek2() == Some(b'/') {
                while let Some(ch) = self.bump_char() {
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            if self.peek() == Some(b'/') && self.peek2() == Some(b'*') {
                self.bump_char();
                self.bump_char();
                while let Some(ch) = self.bump_char() {
                    if ch == '*' && self.peek() == Some(b'/') {
                        self.bump_char();
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn read_json_string(&mut self) -> Option<(String, Position, Position)> {
        if self.peek() != Some(b'"') {
            return None;
        }
        let start = self.pos();
        self.bump_char(); // opening '"'
        let mut out = String::new();
        while let Some(ch) = self.bump_char() {
            if ch == '\\' {
                if let Some(esc) = self.bump_char() {
                    out.push(esc);
                }
            } else if ch == '"' {
                return Some((out, start, self.pos()));
            } else {
                out.push(ch);
            }
        }
        Some((out, start, self.pos()))
    }
}

fn parse_json(src: &str) -> Vec<SymbolNode> {
    let mut cur = Cursor::new(src);
    cur.skip_ws_and_comments();
    let mut roots = Vec::new();
    match cur.peek() {
        Some(b'{') => parse_json_object(&mut cur, &mut roots),
        Some(b'[') => parse_json_array(&mut cur, &mut roots),
        _ => {}
    }
    roots
}

fn parse_json_object(cur: &mut Cursor<'_>, out: &mut Vec<SymbolNode>) {
    if cur.peek() != Some(b'{') {
        return;
    }
    cur.bump_char(); // '{'
    loop {
        cur.skip_ws_and_comments();
        match cur.peek() {
            None => break,
            Some(b'}') => {
                cur.bump_char();
                break;
            }
            Some(b',') => {
                cur.bump_char();
                continue;
            }
            Some(b'"') => {
                let Some((key_name, key_start, key_end)) = cur.read_json_string() else {
                    break;
                };
                cur.skip_ws_and_comments();
                if cur.peek() != Some(b':') {
                    continue;
                }
                cur.bump_char(); // ':'
                cur.skip_ws_and_comments();
                let mut children = Vec::new();
                let val_end = parse_json_value(cur, &mut children).unwrap_or(key_end);
                let name = collapse(&key_name);
                if !name.is_empty() {
                    out.push(SymbolNode {
                        name,
                        kind: SymbolKind::Field,
                        range: key_start..val_end,
                        selection: key_start,
                        children,
                    });
                }
            }
            _ => {
                cur.bump_char();
            }
        }
    }
}

fn parse_json_array(cur: &mut Cursor<'_>, out: &mut Vec<SymbolNode>) {
    if cur.peek() != Some(b'[') {
        return;
    }
    cur.bump_char(); // '['
    loop {
        cur.skip_ws_and_comments();
        match cur.peek() {
            None => break,
            Some(b']') => {
                cur.bump_char();
                break;
            }
            Some(b',') => {
                cur.bump_char();
                continue;
            }
            _ => {
                if parse_json_value(cur, out).is_none() {
                    cur.bump_char();
                }
            }
        }
    }
}

fn parse_json_value(cur: &mut Cursor<'_>, children: &mut Vec<SymbolNode>) -> Option<Position> {
    cur.skip_ws_and_comments();
    match cur.peek()? {
        b'{' => {
            parse_json_object(cur, children);
            Some(cur.pos())
        }
        b'[' => {
            parse_json_array(cur, children);
            Some(cur.pos())
        }
        b'"' => {
            let (_, _, end) = cur.read_json_string()?;
            Some(end)
        }
        _ => {
            let mut progressed = false;
            while let Some(b) = cur.peek() {
                if b.is_ascii_whitespace() || matches!(b, b',' | b'}' | b']' | b'/') {
                    break;
                }
                cur.bump_char();
                progressed = true;
            }
            progressed.then(|| cur.pos())
        }
    }
}

// ---- XML / SVG ----

fn parse_xml(src: &str) -> Vec<SymbolNode> {
    let mut cur = Cursor::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(String, SymbolNode)> = Vec::new();

    while cur.peek().is_some() {
        if cur.peek() != Some(b'<') {
            cur.bump_char();
            continue;
        }
        let tag_start = cur.pos();
        cur.bump_char(); // '<'

        match cur.peek() {
            Some(b'?') => {
                // Processing instruction: <? ... ?>
                while let Some(ch) = cur.bump_char() {
                    if ch == '?' && cur.peek() == Some(b'>') {
                        cur.bump_char();
                        break;
                    }
                }
                continue;
            }
            Some(b'!') => {
                cur.bump_char();
                if cur.src[cur.idx..].starts_with("--") {
                    cur.bump_char();
                    cur.bump_char();
                    while cur.peek().is_some() {
                        if cur.src[cur.idx..].starts_with("-->") {
                            cur.bump_char();
                            cur.bump_char();
                            cur.bump_char();
                            break;
                        }
                        cur.bump_char();
                    }
                } else if cur.src[cur.idx..].starts_with("[CDATA[") {
                    while cur.peek().is_some() {
                        if cur.src[cur.idx..].starts_with("]]>") {
                            cur.bump_char();
                            cur.bump_char();
                            cur.bump_char();
                            break;
                        }
                        cur.bump_char();
                    }
                } else {
                    while let Some(ch) = cur.bump_char() {
                        if ch == '>' {
                            break;
                        }
                    }
                }
                continue;
            }
            Some(b'/') => {
                // Closing tag: </name>
                cur.bump_char();
                let mut close_name = String::new();
                while let Some(b) = cur.peek() {
                    if b == b'>' || b.is_ascii_whitespace() {
                        break;
                    }
                    if let Some(ch) = cur.bump_char() {
                        close_name.push(ch);
                    }
                }
                while let Some(ch) = cur.bump_char() {
                    if ch == '>' {
                        break;
                    }
                }
                let close_end = cur.pos();
                if let Some(pos) = stack.iter().rposition(|(tag, _)| *tag == close_name) {
                    while stack.len() > pos {
                        let (_, mut node) = stack.pop().unwrap();
                        node.range.end = close_end;
                        match stack.last_mut() {
                            Some((_, parent)) => parent.children.push(node),
                            None => roots.push(node),
                        }
                    }
                }
                continue;
            }
            _ => {}
        }

        // Opening or self-closing tag
        let name_start = cur.pos();
        let mut tag_name = String::new();
        while let Some(b) = cur.peek() {
            if b.is_ascii_whitespace() || b == b'>' || b == b'/' {
                break;
            }
            if let Some(ch) = cur.bump_char() {
                tag_name.push(ch);
            }
        }
        if tag_name.is_empty() {
            continue;
        }

        // Read attributes until `>` or `/>`
        let attr_start_idx = cur.idx;
        let mut quote: Option<u8> = None;
        let mut self_closing = false;
        let mut attr_end_idx = cur.idx;
        while let Some(b) = cur.peek() {
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
                cur.bump_char();
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
                cur.bump_char();
            } else if b == b'/' && cur.peek2() == Some(b'>') {
                attr_end_idx = cur.idx;
                self_closing = true;
                cur.bump_char();
                cur.bump_char();
                break;
            } else if b == b'>' {
                attr_end_idx = cur.idx;
                cur.bump_char();
                break;
            } else {
                cur.bump_char();
            }
        }
        let tag_end = cur.pos();
        let attrs = &cur.src[attr_start_idx..attr_end_idx];
        let display_name =
            match extract_xml_attr(attrs, "id").or_else(|| extract_xml_attr(attrs, "name")) {
                Some(id) => collapse(&format!("{tag_name}#{id}")),
                None => collapse(&tag_name),
            };

        if self_closing {
            let node = SymbolNode {
                name: display_name,
                kind: SymbolKind::Field,
                range: tag_start..tag_end,
                selection: name_start,
                children: Vec::new(),
            };
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(node),
                None => roots.push(node),
            }
        } else {
            let node = SymbolNode {
                name: display_name,
                kind: SymbolKind::Module,
                range: tag_start..tag_end,
                selection: name_start,
                children: Vec::new(),
            };
            stack.push((tag_name, node));
        }
    }

    let eof = cur.pos();
    while let Some((_, mut node)) = stack.pop() {
        node.range.end = eof;
        match stack.last_mut() {
            Some((_, parent)) => parent.children.push(node),
            None => roots.push(node),
        }
    }
    roots
}

fn extract_xml_attr(attrs: &str, attr_name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = &attrs[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                if key == attr_name && !val.trim().is_empty() {
                    return Some(val.trim().to_string());
                }
            }
        } else if i == key_start {
            i += 1;
        }
    }
    None
}

// ---- Shared brace-tracking helper ----

/// Counts net `{` / `}` outside strings and line comments, and updates block comment state.
fn strip_c_comments_and_count_braces(
    line: &str,
    in_block_comment: &mut bool,
    hash_comments: bool,
) -> (String, Vec<usize>, Vec<usize>) {
    let bytes = line.as_bytes();
    let mut code = String::with_capacity(line.len());
    let mut opens = Vec::new();
    let mut closes = Vec::new();
    let mut quote: Option<u8> = None;
    let mut i = 0;

    while i < bytes.len() {
        if *in_block_comment {
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                *in_block_comment = false;
                code.push_str("  ");
                i += 2;
            } else {
                code.push(' ');
                i += 1;
            }
            continue;
        }
        if let Some(q) = quote {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                code.push(' ');
                code.push(' ');
                i += 2;
                continue;
            }
            if bytes[i] == q {
                quote = None;
            }
            code.push(bytes[i] as char);
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            break;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            *in_block_comment = true;
            code.push_str("  ");
            i += 2;
            continue;
        }
        if hash_comments && bytes[i] == b'#' {
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            quote = Some(bytes[i]);
            code.push(bytes[i] as char);
            i += 1;
            continue;
        }
        if bytes[i] == b'{' {
            opens.push(i);
        } else if bytes[i] == b'}' {
            closes.push(i);
        }
        if let Some(ch) = line[i..].chars().next() {
            code.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    (code, opens, closes)
}

fn close_brace_stack(
    stack: &mut Vec<(usize, SymbolNode)>,
    roots: &mut Vec<SymbolNode>,
    target_depth: usize,
    end_pos: Position,
) {
    while stack.last().is_some_and(|(d, _)| *d >= target_depth) {
        let (_, mut node) = stack.pop().unwrap();
        node.range.end = end_pos;
        match stack.last_mut() {
            Some((_, parent)) => parent.children.push(node),
            None => roots.push(node),
        }
    }
}

fn push_into_brace_stack(
    stack: &mut Vec<(usize, SymbolNode)>,
    roots: &mut Vec<SymbolNode>,
    node: SymbolNode,
) {
    match stack.last_mut() {
        Some((_, parent)) => parent.children.push(node),
        None => roots.push(node),
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn read_ident(s: &str) -> &str {
    let end = s.bytes().position(|b| !is_ident_char(b)).unwrap_or(s.len());
    &s[..end]
}

// ---- Dockerfile ----

fn parse_dockerfile(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut current_stage: Option<SymbolNode> = None;
    let mut continuing = false;

    let close_stage = |current: &mut Option<SymbolNode>,
                       roots: &mut Vec<SymbolNode>,
                       before_line: usize| {
        if let Some(mut stage) = current.take() {
            stage.range.end = lines.prev_content_end(before_line, stage.range.start.line as usize);
            roots.push(stage);
        }
    };

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if continuing {
            continuing = trimmed.ends_with('\\');
            continue;
        }
        continuing = trimmed.ends_with('\\');

        let (_, indent_bytes) = indent_width(raw);
        let rest = &raw[indent_bytes..];
        let mut parts = rest.split_whitespace();
        let Some(instr) = parts.next() else {
            continue;
        };
        let upper = instr.to_ascii_uppercase();
        match upper.as_str() {
            "FROM" => {
                let tokens: Vec<&str> = parts.filter(|t| !t.starts_with("--")).collect();
                let mut stage_name = tokens.first().copied().unwrap_or("").to_string();
                let mut sel_col = indent_bytes;
                for w in tokens.windows(2) {
                    if w[0].eq_ignore_ascii_case("AS") {
                        stage_name = w[1].to_string();
                        if let Some(off) = raw.rfind(w[1]) {
                            sel_col = off;
                        }
                        break;
                    }
                }
                if stage_name.is_empty() {
                    continue;
                }
                close_stage(&mut current_stage, &mut roots, line_idx);
                let start = lines.pos(line_idx, indent_bytes);
                let end = lines.line_end(line_idx);
                current_stage = Some(SymbolNode {
                    name: collapse(&stage_name),
                    kind: SymbolKind::Module,
                    range: start..end,
                    selection: lines.pos(line_idx, sel_col),
                    children: Vec::new(),
                });
            }
            "ARG" | "ENV" => {
                let Some(first) = parts.next() else {
                    continue;
                };
                let name = first.split('=').next().unwrap_or("").trim();
                if name.is_empty() {
                    continue;
                }
                let sel_col = raw.find(name).unwrap_or(indent_bytes);
                let node = SymbolNode {
                    name: collapse(name),
                    kind: SymbolKind::Variable,
                    range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                    selection: lines.pos(line_idx, sel_col),
                    children: Vec::new(),
                };
                match current_stage.as_mut() {
                    Some(stage) => stage.children.push(node),
                    None => roots.push(node),
                }
            }
            _ => {}
        }
    }

    close_stage(&mut current_stage, &mut roots, lines.len());
    roots
}

// ---- SCSS / SASS / LESS / CSS ----

fn parse_css_like(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();
    let mut depth: usize = 0;
    let mut in_block_comment = false;

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let (code, opens, closes) =
            strip_c_comments_and_count_braces(raw, &mut in_block_comment, false);
        let trimmed = code.trim();
        let (_, indent_bytes) = indent_width(&code);

        let mut pushed_on_line = false;
        if !trimmed.is_empty() {
            // SCSS `$var:` or CSS `--var:`
            if (trimmed.starts_with('$') || trimmed.starts_with("--"))
                && let Some(colon) = trimmed.find(':')
                && !trimmed.contains('{')
            {
                let var_name = trimmed[..colon].trim();
                if !var_name.is_empty() && !var_name.contains(' ') {
                    let start = lines.pos(line_idx, indent_bytes);
                    let end = lines.line_end(line_idx);
                    push_into_brace_stack(
                        &mut stack,
                        &mut roots,
                        SymbolNode {
                            name: collapse(var_name),
                            kind: SymbolKind::Variable,
                            range: start..end,
                            selection: start,
                            children: Vec::new(),
                        },
                    );
                }
            } else if let Some(rest) = trimmed
                .strip_prefix("@mixin ")
                .or_else(|| trimmed.strip_prefix("@function "))
            {
                let name = read_ident(rest.trim_start());
                if !name.is_empty() {
                    let sel_col = raw.find(name).unwrap_or(indent_bytes);
                    let node = SymbolNode {
                        name: collapse(name),
                        kind: SymbolKind::Function,
                        range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                        selection: lines.pos(line_idx, sel_col),
                        children: Vec::new(),
                    };
                    if !opens.is_empty() {
                        stack.push((depth + 1, node));
                        pushed_on_line = true;
                    } else {
                        push_into_brace_stack(&mut stack, &mut roots, node);
                    }
                }
            } else if let Some(brace_pos) = trimmed.find('{') {
                let header = trimmed[..brace_pos].trim();
                if !header.is_empty() {
                    let kind = if header.starts_with('@') {
                        SymbolKind::Module
                    } else {
                        SymbolKind::Class
                    };
                    let node = SymbolNode {
                        name: collapse(header),
                        kind,
                        range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                        selection: lines.pos(line_idx, indent_bytes),
                        children: Vec::new(),
                    };
                    stack.push((depth + 1, node));
                    pushed_on_line = true;
                }
            }
        }

        depth += opens.len();
        for close_col in closes {
            if depth > 0 {
                let closing_depth = depth;
                depth -= 1;
                close_brace_stack(
                    &mut stack,
                    &mut roots,
                    closing_depth,
                    lines.pos(line_idx, close_col + 1),
                );
            }
        }
        let _ = pushed_on_line;
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

// ---- PowerShell ----

fn parse_powershell(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();
    let mut depth: usize = 0;
    let mut in_block_comment = false;

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        // Track PowerShell `<# ... #>` block comments
        if in_block_comment {
            if raw.contains("#>") {
                in_block_comment = false;
            }
            continue;
        }
        if raw.trim_start().starts_with("<#") {
            if !raw.contains("#>") {
                in_block_comment = true;
            }
            continue;
        }

        let mut dummy_c_block = false;
        let (code, opens, closes) =
            strip_c_comments_and_count_braces(raw, &mut dummy_c_block, true);
        let trimmed = code.trim();
        let (_, indent_bytes) = indent_width(&code);

        if !trimmed.is_empty() {
            let mut parts = trimmed.split_whitespace();
            let first = parts.next().unwrap_or("");
            let first_lower = first.to_ascii_lowercase();
            let in_class = stack
                .last()
                .is_some_and(|(_, n)| n.kind == SymbolKind::Class);

            let matched = match first_lower.as_str() {
                "function" | "filter" | "workflow" => parts.next().map(|n| {
                    let clean = n.trim_end_matches(|c: char| c == '(' || c == '{');
                    (SymbolKind::Function, clean)
                }),
                "class" => parts.next().map(|n| {
                    let clean = n.trim_end_matches(|c: char| c == ':' || c == '{');
                    (SymbolKind::Class, clean)
                }),
                "enum" => parts.next().map(|n| {
                    let clean = n.trim_end_matches('{');
                    (SymbolKind::Enum, clean)
                }),
                _ if in_class && trimmed.contains('(') && !opens.is_empty() => {
                    extract_ps_method_name(trimmed).map(|n| (SymbolKind::Method, n))
                }
                _ => None,
            };

            if let Some((kind, name)) = matched
                && !name.is_empty()
            {
                let sel_col = raw.find(name).unwrap_or(indent_bytes);
                let node = SymbolNode {
                    name: collapse(name),
                    kind,
                    range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                    selection: lines.pos(line_idx, sel_col),
                    children: Vec::new(),
                };
                if !opens.is_empty() {
                    stack.push((depth + 1, node));
                } else {
                    push_into_brace_stack(&mut stack, &mut roots, node);
                }
            }
        }

        depth += opens.len();
        for close_col in closes {
            if depth > 0 {
                let closing_depth = depth;
                depth -= 1;
                close_brace_stack(
                    &mut stack,
                    &mut roots,
                    closing_depth,
                    lines.pos(line_idx, close_col + 1),
                );
            }
        }
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

fn extract_ps_method_name(trimmed: &str) -> Option<&str> {
    let before_paren = trimmed.split('(').next()?.trim();
    let name = before_paren.split_whitespace().last()?;
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "if" | "elseif" | "for" | "foreach" | "while" | "switch" | "catch" | "param" | "return"
    ) || name.starts_with('$')
    {
        return None;
    }
    Some(name)
}

// ---- Vue SFC ----

fn parse_vue(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut active: Option<(&'static str, usize, usize, String)> = None; // (tag, start_line, open_end_line, lang)

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let trimmed = raw.trim();

        if let Some((tag, start_line, body_start_line, script_lang)) = &active {
            let close_pat = format!("</{tag}");
            if trimmed.starts_with(&close_pat) {
                let mut children = Vec::new();
                if *tag == "script" && line_idx > *body_start_line {
                    let body = lines.lines[*body_start_line..line_idx].join("\n");
                    let ts_lang = if script_lang.contains("ts") {
                        "typescript"
                    } else {
                        "javascript"
                    };
                    if let Some(mut parser) = super::outline::OutlineParser::new(ts_lang) {
                        let sub = parser.parse(&TextSnapshot::Shared(std::sync::Arc::new(body)));
                        children = outline_to_shifted_nodes(&sub, *body_start_line as u32);
                    }
                }
                roots.push(SymbolNode {
                    name: (*tag).to_string(),
                    kind: SymbolKind::Module,
                    range: lines.pos(*start_line, 0)..lines.line_end(line_idx),
                    selection: lines.pos(*start_line, 1),
                    children,
                });
                active = None;
            }
            continue;
        }

        for tag in ["template", "script", "style"] {
            let open_pat = format!("<{tag}");
            if let Some(after) = trimmed.strip_prefix(&open_pat)
                && matches!(after.as_bytes().first(), Some(b'>' | b' ' | b'\t') | None)
            {
                let script_lang = if tag == "script" {
                    extract_xml_attr(after, "lang").unwrap_or_default()
                } else {
                    String::new()
                };
                active = Some((tag, line_idx, line_idx + 1, script_lang));
                break;
            }
        }
    }

    if let Some((tag, start_line, _, _)) = active {
        roots.push(SymbolNode {
            name: tag.to_string(),
            kind: SymbolKind::Module,
            range: lines.pos(start_line, 0)..lines.line_end(lines.len().saturating_sub(1)),
            selection: lines.pos(start_line, 1),
            children: Vec::new(),
        });
    }

    roots
}

fn outline_to_shifted_nodes(outline: &Outline, line_offset: u32) -> Vec<SymbolNode> {
    fn build(
        symbols: &[super::outline::Symbol],
        parent: Option<usize>,
        line_offset: u32,
    ) -> Vec<SymbolNode> {
        let mut out = Vec::new();
        for (ix, s) in symbols.iter().enumerate() {
            if s.parent == parent {
                let shift = |p: Position| Position::new(p.line + line_offset, p.character);
                out.push(SymbolNode {
                    name: s.name.clone(),
                    kind: s.kind,
                    range: shift(s.range.start)..shift(s.range.end),
                    selection: shift(s.selection),
                    children: build(symbols, Some(ix), line_offset),
                });
            }
        }
        out
    }
    build(&outline.symbols, None, line_offset)
}

// ---- HCL / Terraform ----

fn parse_hcl(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();
    let mut depth: usize = 0;
    let mut in_block_comment = false;

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let (code, opens, closes) =
            strip_c_comments_and_count_braces(raw, &mut in_block_comment, true);
        let trimmed = code.trim();
        let (_, indent_bytes) = indent_width(&code);

        if depth == 0 && !trimmed.is_empty() && !opens.is_empty() {
            let header = trimmed.split('{').next().unwrap_or("").trim();
            let mut tokens = header.split_whitespace();
            if let Some(kw) = tokens.next() {
                let labels: Vec<String> = tokens.map(unquote).filter(|s| !s.is_empty()).collect();
                let parsed = match kw {
                    "resource" | "data" if labels.len() >= 2 => Some((
                        SymbolKind::Struct,
                        format!("{kw} {}.{}", labels[0], labels[1]),
                    )),
                    "module" | "provider" if !labels.is_empty() => {
                        Some((SymbolKind::Module, format!("{kw} {}", labels[0])))
                    }
                    "variable" if !labels.is_empty() => {
                        Some((SymbolKind::Variable, format!("variable {}", labels[0])))
                    }
                    "output" if !labels.is_empty() => {
                        Some((SymbolKind::Field, format!("output {}", labels[0])))
                    }
                    "locals" | "terraform" => Some((SymbolKind::Module, kw.to_string())),
                    _ => None,
                };
                if let Some((kind, name)) = parsed {
                    let start = lines.pos(line_idx, indent_bytes);
                    let node = SymbolNode {
                        name: collapse(&name),
                        kind,
                        range: start..lines.line_end(line_idx),
                        selection: start,
                        children: Vec::new(),
                    };
                    stack.push((depth + 1, node));
                }
            }
        }

        depth += opens.len();
        for close_col in closes {
            if depth > 0 {
                let closing_depth = depth;
                depth -= 1;
                close_brace_stack(
                    &mut stack,
                    &mut roots,
                    closing_depth,
                    lines.pos(line_idx, close_col + 1),
                );
            }
        }
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

// ---- Nix ----

fn parse_nix(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();
    let mut depth: usize = 0;
    let mut in_block_comment = false;
    let mut in_let = false;

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let (code, opens, closes) =
            strip_c_comments_and_count_braces(raw, &mut in_block_comment, true);
        let trimmed = code.trim();
        let (_, indent_bytes) = indent_width(&code);

        if trimmed == "let" || trimmed.starts_with("let ") {
            in_let = true;
        } else if trimmed == "in" || trimmed.starts_with("in ") || trimmed.starts_with("in{") {
            in_let = false;
        }

        if let Some((lhs, rhs)) = split_key_eq(trimmed) {
            let lhs = lhs.trim();
            // Skip `==`, `!=`, `<=`, `>=`
            let is_cmp = lhs.ends_with('!')
                || lhs.ends_with('<')
                || lhs.ends_with('>')
                || rhs.starts_with('=');
            if !is_cmp
                && !lhs.is_empty()
                && !lhs.starts_with("inherit")
                && lhs
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'"'))
            {
                let kind = if in_let {
                    SymbolKind::Variable
                } else {
                    SymbolKind::Field
                };
                let start = lines.pos(line_idx, indent_bytes);
                let node = SymbolNode {
                    name: collapse(lhs),
                    kind,
                    range: start..lines.line_end(line_idx),
                    selection: start,
                    children: Vec::new(),
                };
                if !opens.is_empty() && closes.len() < opens.len() {
                    stack.push((depth + 1, node));
                } else {
                    push_into_brace_stack(&mut stack, &mut roots, node);
                }
            }
        }

        depth += opens.len();
        for close_col in closes {
            if depth > 0 {
                let closing_depth = depth;
                depth -= 1;
                close_brace_stack(
                    &mut stack,
                    &mut roots,
                    closing_depth,
                    lines.pos(line_idx, close_col + 1),
                );
            }
        }
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

// ---- INI ----

fn parse_ini(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut current_section: Option<SymbolNode> = None;

    let close_section =
        |current: &mut Option<SymbolNode>, roots: &mut Vec<SymbolNode>, before_line: usize| {
            if let Some(mut sec) = current.take() {
                sec.range.end = lines.prev_content_end(before_line, sec.range.start.line as usize);
                roots.push(sec);
            }
        };

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let (_, indent_bytes) = indent_width(raw);
        let rest = &raw[indent_bytes..];
        let trimmed = rest.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[')
            && let Some(close) = trimmed.find(']')
        {
            let name = collapse(trimmed[1..close].trim());
            if !name.is_empty() {
                close_section(&mut current_section, &mut roots, line_idx);
                current_section = Some(SymbolNode {
                    name,
                    kind: SymbolKind::Module,
                    range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                    selection: lines.pos(line_idx, indent_bytes + 1),
                    children: Vec::new(),
                });
            }
            continue;
        }
        if let Some((key_part, _)) = split_key_eq(rest) {
            let name = collapse(key_part.trim());
            if !name.is_empty() {
                let start = lines.pos(line_idx, indent_bytes);
                let node = SymbolNode {
                    name,
                    kind: SymbolKind::Field,
                    range: start..lines.line_end(line_idx),
                    selection: start,
                    children: Vec::new(),
                };
                match current_section.as_mut() {
                    Some(sec) => sec.children.push(node),
                    None => roots.push(node),
                }
            }
        }
    }

    close_section(&mut current_section, &mut roots, lines.len());
    roots
}

// ---- Shared C-brace language driver (Kotlin, Swift, C#, PHP, Zig) ----

fn parse_brace_lang(
    src: &str,
    hash_comments: bool,
    matcher: fn(&str, Option<SymbolKind>) -> Option<(SymbolKind, String)>,
) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();
    let mut depth: usize = 0;
    let mut in_block_comment = false;

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let (code, opens, closes) =
            strip_c_comments_and_count_braces(raw, &mut in_block_comment, hash_comments);
        let trimmed = code.trim();
        let (_, indent_bytes) = indent_width(&code);

        if !trimmed.is_empty() {
            let parent_kind = stack.last().map(|(_, n)| n.kind);
            if let Some((mut kind, name)) = matcher(trimmed, parent_kind)
                && !name.is_empty()
            {
                if kind == SymbolKind::Function
                    && parent_kind.is_some_and(|pk| {
                        matches!(
                            pk,
                            SymbolKind::Class
                                | SymbolKind::Struct
                                | SymbolKind::Enum
                                | SymbolKind::Interface
                                | SymbolKind::Trait
                                | SymbolKind::Impl
                        )
                    })
                {
                    kind = SymbolKind::Method;
                }
                let sel_col = raw.find(&name).unwrap_or(indent_bytes);
                let node = SymbolNode {
                    name: collapse(&name),
                    kind,
                    range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                    selection: lines.pos(line_idx, sel_col),
                    children: Vec::new(),
                };
                if !opens.is_empty() && closes.len() < opens.len() {
                    stack.push((depth + 1, node));
                } else {
                    push_into_brace_stack(&mut stack, &mut roots, node);
                }
            }
        }

        depth += opens.len();
        for close_col in closes {
            if depth > 0 {
                let closing_depth = depth;
                depth -= 1;
                close_brace_stack(
                    &mut stack,
                    &mut roots,
                    closing_depth,
                    lines.pos(line_idx, close_col + 1),
                );
            }
        }
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

fn clean_decl_name(token: &str) -> String {
    let trimmed = token.trim_start_matches('&');
    let end = trimmed
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'\\')))
        .unwrap_or(trimmed.len());
    trimmed[..end].trim_end_matches(':').to_string()
}

fn match_kotlin(trimmed: &str, _parent: Option<SymbolKind>) -> Option<(SymbolKind, String)> {
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len()
        && matches!(
            tokens[i],
            "public"
                | "private"
                | "protected"
                | "internal"
                | "open"
                | "final"
                | "abstract"
                | "sealed"
                | "data"
                | "inner"
                | "value"
                | "inline"
                | "suspend"
                | "override"
                | "operator"
                | "infix"
                | "tailrec"
                | "external"
                | "companion"
        )
    {
        i += 1;
    }
    let kw = *tokens.get(i)?;
    let next = tokens.get(i + 1).copied()?;
    match kw {
        "enum" if next == "class" => Some((SymbolKind::Enum, clean_decl_name(tokens.get(i + 2)?))),
        "class" | "object" => Some((SymbolKind::Class, clean_decl_name(next))),
        "interface" => Some((SymbolKind::Interface, clean_decl_name(next))),
        "fun" => {
            let name_tok = if next.starts_with('<') {
                tokens.get(i + 2).copied()?
            } else {
                next
            };
            Some((SymbolKind::Function, clean_decl_name(name_tok)))
        }
        "typealias" => Some((SymbolKind::Type, clean_decl_name(next))),
        _ => None,
    }
}

fn match_swift(trimmed: &str, _parent: Option<SymbolKind>) -> Option<(SymbolKind, String)> {
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len()
        && (tokens[i].starts_with('@')
            || matches!(
                tokens[i],
                "public"
                    | "private"
                    | "fileprivate"
                    | "internal"
                    | "open"
                    | "final"
                    | "static"
                    | "override"
                    | "mutating"
                    | "nonmutating"
                    | "indirect"
                    | "async"
                    | "convenience"
                    | "required"
            ))
    {
        i += 1;
    }
    let kw = *tokens.get(i)?;
    match kw {
        "init" | "init?" | "init!" => Some((SymbolKind::Constructor, "init".to_string())),
        "class" | "actor" => Some((SymbolKind::Class, clean_decl_name(tokens.get(i + 1)?))),
        "struct" => Some((SymbolKind::Struct, clean_decl_name(tokens.get(i + 1)?))),
        "enum" => Some((SymbolKind::Enum, clean_decl_name(tokens.get(i + 1)?))),
        "protocol" => Some((SymbolKind::Interface, clean_decl_name(tokens.get(i + 1)?))),
        "extension" => Some((SymbolKind::Impl, clean_decl_name(tokens.get(i + 1)?))),
        "func" => Some((SymbolKind::Function, clean_decl_name(tokens.get(i + 1)?))),
        "typealias" => Some((SymbolKind::Type, clean_decl_name(tokens.get(i + 1)?))),
        _ => None,
    }
}

fn match_csharp(trimmed: &str, parent: Option<SymbolKind>) -> Option<(SymbolKind, String)> {
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len()
        && matches!(
            tokens[i],
            "public"
                | "private"
                | "protected"
                | "internal"
                | "static"
                | "sealed"
                | "abstract"
                | "partial"
                | "virtual"
                | "override"
                | "async"
                | "readonly"
                | "unsafe"
                | "new"
                | "extern"
        )
    {
        i += 1;
    }
    let kw = *tokens.get(i)?;
    match kw {
        "namespace" => Some((SymbolKind::Namespace, clean_decl_name(tokens.get(i + 1)?))),
        "class" | "record" => Some((SymbolKind::Class, clean_decl_name(tokens.get(i + 1)?))),
        "struct" => Some((SymbolKind::Struct, clean_decl_name(tokens.get(i + 1)?))),
        "interface" => Some((SymbolKind::Interface, clean_decl_name(tokens.get(i + 1)?))),
        "enum" => Some((SymbolKind::Enum, clean_decl_name(tokens.get(i + 1)?))),
        _ if parent.is_some_and(|p| {
            matches!(
                p,
                SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface
            )
        }) && trimmed.contains('(') =>
        {
            let before_paren = trimmed.split('(').next()?.trim();
            let name = clean_decl_name(before_paren.split_whitespace().last()?);
            if matches!(
                name.as_str(),
                "if" | "for"
                    | "foreach"
                    | "while"
                    | "switch"
                    | "catch"
                    | "using"
                    | "lock"
                    | "return"
                    | "new"
            ) || name.is_empty()
            {
                None
            } else {
                Some((SymbolKind::Method, name))
            }
        }
        _ => None,
    }
}

fn match_php(trimmed: &str, _parent: Option<SymbolKind>) -> Option<(SymbolKind, String)> {
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len()
        && matches!(
            tokens[i],
            "public" | "private" | "protected" | "static" | "final" | "abstract" | "readonly"
        )
    {
        i += 1;
    }
    let kw = *tokens.get(i)?;
    let next = tokens.get(i + 1).copied()?;
    match kw {
        "namespace" => Some((SymbolKind::Namespace, clean_decl_name(next))),
        "class" => Some((SymbolKind::Class, clean_decl_name(next))),
        "interface" => Some((SymbolKind::Interface, clean_decl_name(next))),
        "trait" => Some((SymbolKind::Trait, clean_decl_name(next))),
        "enum" => Some((SymbolKind::Enum, clean_decl_name(next))),
        "function" => Some((SymbolKind::Function, clean_decl_name(next))),
        _ => None,
    }
}

fn match_zig(trimmed: &str, _parent: Option<SymbolKind>) -> Option<(SymbolKind, String)> {
    let rest = trimmed.strip_prefix("pub ").unwrap_or(trimmed).trim_start();
    let rest = rest
        .strip_prefix("export ")
        .or_else(|| rest.strip_prefix("extern "))
        .or_else(|| rest.strip_prefix("inline "))
        .unwrap_or(rest)
        .trim_start();
    if let Some(after_fn) = rest.strip_prefix("fn ") {
        let name = clean_decl_name(after_fn.split_whitespace().next()?);
        return (!name.is_empty()).then_some((SymbolKind::Function, name));
    }
    if let Some(after_const) = rest.strip_prefix("const ")
        && let Some((lhs, rhs)) = split_key_eq(after_const)
    {
        let rhs_trim = rhs.trim_start();
        let kind = if rhs_trim.starts_with("struct")
            || rhs_trim.starts_with("packed struct")
            || rhs_trim.starts_with("extern struct")
        {
            Some(SymbolKind::Struct)
        } else if rhs_trim.starts_with("enum") {
            Some(SymbolKind::Enum)
        } else if rhs_trim.starts_with("union") {
            Some(SymbolKind::Struct)
        } else {
            None
        };
        if let Some(kind) = kind {
            let name = clean_decl_name(lhs.trim());
            return (!name.is_empty()).then_some((kind, name));
        }
    }
    None
}

// ---- Lua ----

fn parse_lua(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let code = raw.split("--").next().unwrap_or(raw);
        let trimmed = code.trim();
        let (indent, indent_bytes) = indent_width(raw);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "end" || trimmed.starts_with("end ") || trimmed.starts_with("end)") {
            if let Some((top_indent, _)) = stack.last()
                && indent <= *top_indent
            {
                let (_, mut node) = stack.pop().unwrap();
                node.range.end = lines.line_end(line_idx);
                push_into_brace_stack(&mut stack, &mut roots, node);
            }
            continue;
        }

        let name = if let Some(after) = trimmed
            .strip_prefix("local function ")
            .or_else(|| trimmed.strip_prefix("function "))
        {
            clean_decl_name(after.trim_start())
        } else if let Some((lhs, rhs)) = split_key_eq(trimmed)
            && rhs.trim_start().starts_with("function")
        {
            let lhs = lhs.trim().strip_prefix("local ").unwrap_or(lhs.trim());
            clean_decl_name(lhs)
        } else {
            continue;
        };

        if name.is_empty() {
            continue;
        }
        let sel_col = raw.find(&name).unwrap_or(indent_bytes);
        let node = SymbolNode {
            name: collapse(&name),
            kind: SymbolKind::Function,
            range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
            selection: lines.pos(line_idx, sel_col),
            children: Vec::new(),
        };
        if trimmed.ends_with(" end") {
            push_into_brace_stack(&mut stack, &mut roots, node);
        } else {
            stack.push((indent, node));
        }
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

// ---- Elixir ----

fn parse_elixir(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(usize, SymbolNode)> = Vec::new();

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let code = strip_hash_comment(raw);
        let trimmed = code.trim();
        let (indent, indent_bytes) = indent_width(raw);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "end" {
            if let Some((top_indent, _)) = stack.last()
                && indent <= *top_indent
            {
                let (_, mut node) = stack.pop().unwrap();
                node.range.end = lines.line_end(line_idx);
                push_into_brace_stack(&mut stack, &mut roots, node);
            }
            continue;
        }

        let mut parts = trimmed.split_whitespace();
        let Some(kw) = parts.next() else {
            continue;
        };
        let kind = match kw {
            "defmodule" => SymbolKind::Module,
            "defprotocol" => SymbolKind::Interface,
            "defimpl" => SymbolKind::Impl,
            "def" | "defp" => SymbolKind::Function,
            "defmacro" | "defmacrop" => SymbolKind::Macro,
            _ => continue,
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let name = clean_decl_name(raw_name);
        if name.is_empty() {
            continue;
        }
        let sel_col = raw.find(&name).unwrap_or(indent_bytes);
        let node = SymbolNode {
            name: collapse(&name),
            kind,
            range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
            selection: lines.pos(line_idx, sel_col),
            children: Vec::new(),
        };
        let is_oneliner = trimmed.contains(", do:");
        if is_oneliner || !trimmed.ends_with(" do") {
            push_into_brace_stack(&mut stack, &mut roots, node);
        } else {
            stack.push((indent, node));
        }
    }

    close_brace_stack(
        &mut stack,
        &mut roots,
        0,
        lines.line_end(lines.len().saturating_sub(1)),
    );
    roots
}

// ---- SQL ----

fn parse_sql(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let code = raw.split("--").next().unwrap_or(raw);
        let trimmed = code.trim();
        let (_, indent_bytes) = indent_width(raw);
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if !tokens
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case("CREATE"))
        {
            continue;
        }
        let mut i = 1;
        // Skip optional `OR REPLACE`, `TEMP`/`TEMPORARY`, `UNIQUE`, `MATERIALIZED`
        while i < tokens.len() {
            let u = tokens[i].to_ascii_uppercase();
            if matches!(
                u.as_str(),
                "OR" | "REPLACE" | "TEMP" | "TEMPORARY" | "UNIQUE" | "MATERIALIZED"
            ) {
                i += 1;
            } else {
                break;
            }
        }
        let Some(obj_kw) = tokens.get(i) else {
            continue;
        };
        let kind = match obj_kw.to_ascii_uppercase().as_str() {
            "TABLE" | "VIEW" => SymbolKind::Struct,
            "FUNCTION" | "PROCEDURE" | "TRIGGER" => SymbolKind::Function,
            "SCHEMA" => SymbolKind::Module,
            "TYPE" => SymbolKind::Type,
            "INDEX" => SymbolKind::Field,
            _ => continue,
        };
        i += 1;
        // Skip optional `IF NOT EXISTS`
        if tokens.get(i).is_some_and(|t| t.eq_ignore_ascii_case("IF"))
            && tokens
                .get(i + 1)
                .is_some_and(|t| t.eq_ignore_ascii_case("NOT"))
            && tokens
                .get(i + 2)
                .is_some_and(|t| t.eq_ignore_ascii_case("EXISTS"))
        {
            i += 3;
        }
        let Some(raw_name) = tokens.get(i) else {
            continue;
        };
        let name = clean_decl_name(
            raw_name.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']'),
        );
        if name.is_empty() {
            continue;
        }
        let sel_col = raw.find(&name).unwrap_or(indent_bytes);
        roots.push(SymbolNode {
            name: collapse(&name),
            kind,
            range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
            selection: lines.pos(line_idx, sel_col),
            children: Vec::new(),
        });
    }
    roots
}

// ---- Makefile ----

fn parse_make(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut current_target: Option<SymbolNode> = None;

    let close_target =
        |current: &mut Option<SymbolNode>, roots: &mut Vec<SymbolNode>, before_line: usize| {
            if let Some(mut t) = current.take() {
                t.range.end = lines.prev_content_end(before_line, t.range.start.line as usize);
                roots.push(t);
            }
        };

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        // Recipe lines start with tab
        if raw.starts_with('\t') {
            continue;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let code = strip_hash_comment(raw);
        let trimmed_code = code.trim();

        // Variable assignment: `VAR := ...`, `VAR = ...`, `VAR ?= ...`, `VAR += ...`
        if let Some(eq_idx) = trimmed_code.find('=') {
            let lhs = trimmed_code[..eq_idx]
                .trim_end_matches(|c: char| matches!(c, ':' | '?' | '+'))
                .trim();
            if !lhs.is_empty()
                && !lhs.contains(' ')
                && !lhs.contains(':')
                && lhs
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                close_target(&mut current_target, &mut roots, line_idx);
                let start = lines.pos(line_idx, 0);
                roots.push(SymbolNode {
                    name: collapse(lhs),
                    kind: SymbolKind::Variable,
                    range: start..lines.line_end(line_idx),
                    selection: start,
                    children: Vec::new(),
                });
                continue;
            }
        }

        // Target rule: `target: deps`
        if !raw.starts_with(' ')
            && let Some(colon_idx) = trimmed_code.find(':')
            && !trimmed_code[colon_idx..].starts_with(":=")
        {
            let target = trimmed_code[..colon_idx].trim();
            if !target.is_empty() && !target.starts_with('.') {
                close_target(&mut current_target, &mut roots, line_idx);
                let start = lines.pos(line_idx, 0);
                current_target = Some(SymbolNode {
                    name: collapse(target),
                    kind: SymbolKind::Function,
                    range: start..lines.line_end(line_idx),
                    selection: start,
                    children: Vec::new(),
                });
            }
        }
    }

    close_target(&mut current_target, &mut roots, lines.len());
    roots
}

// ---- HTML / Svelte / Astro ----

fn parse_html(src: &str) -> Vec<SymbolNode> {
    let lines = Lines::new(src);
    let mut roots: Vec<SymbolNode> = Vec::new();
    let mut stack: Vec<(String, SymbolNode)> = Vec::new();

    for line_idx in 0..lines.len() {
        let raw = lines.get(line_idx);
        let trimmed = raw.trim();
        let (_, indent_bytes) = indent_width(raw);
        if trimmed.is_empty() || trimmed.starts_with("<!--") {
            continue;
        }

        // Closing structural tag `</tag>`
        if let Some(after_close) = trimmed.strip_prefix("</") {
            let tag = read_ident(after_close).to_ascii_lowercase();
            if let Some(pos) = stack.iter().rposition(|(t, _)| *t == tag) {
                while stack.len() > pos {
                    let (_, mut node) = stack.pop().unwrap();
                    node.range.end = lines.line_end(line_idx);
                    match stack.last_mut() {
                        Some((_, parent)) => parent.children.push(node),
                        None => roots.push(node),
                    }
                }
            }
            continue;
        }

        if let Some(after_lt) = trimmed.strip_prefix('<') {
            let tag = read_ident(after_lt).to_ascii_lowercase();
            if tag.is_empty() {
                continue;
            }
            // Heading `<h1>Text</h1>`
            if matches!(tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
                && let Some(gt) = trimmed.find('>')
            {
                let rest = &trimmed[gt + 1..];
                let inner = rest
                    .split(&format!("</{tag}"))
                    .next()
                    .unwrap_or(rest)
                    .trim();
                let name = if inner.is_empty() {
                    tag.clone()
                } else {
                    collapse(inner)
                };
                let node = SymbolNode {
                    name,
                    kind: SymbolKind::Heading,
                    range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                    selection: lines.pos(line_idx, indent_bytes),
                    children: Vec::new(),
                };
                match stack.last_mut() {
                    Some((_, parent)) => parent.children.push(node),
                    None => roots.push(node),
                }
                continue;
            }

            let id = extract_xml_attr(after_lt, "id");
            let is_landmark = matches!(
                tag.as_str(),
                "section"
                    | "article"
                    | "main"
                    | "header"
                    | "footer"
                    | "nav"
                    | "aside"
                    | "form"
                    | "script"
                    | "style"
            );
            if is_landmark || id.is_some() {
                let display = match id {
                    Some(id) => collapse(&format!("{tag}#{id}")),
                    None => tag.clone(),
                };
                let self_closed = trimmed.ends_with("/>") || trimmed.contains(&format!("</{tag}>"));
                let node = SymbolNode {
                    name: display,
                    kind: SymbolKind::Module,
                    range: lines.pos(line_idx, indent_bytes)..lines.line_end(line_idx),
                    selection: lines.pos(line_idx, indent_bytes + 1),
                    children: Vec::new(),
                };
                if self_closed {
                    match stack.last_mut() {
                        Some((_, parent)) => parent.children.push(node),
                        None => roots.push(node),
                    }
                } else {
                    stack.push((tag, node));
                }
            }
        }
    }

    let eof = lines.line_end(lines.len().saturating_sub(1));
    while let Some((_, mut node)) = stack.pop() {
        node.range.end = eof;
        match stack.last_mut() {
            Some((_, parent)) => parent.children.push(node),
            None => roots.push(node),
        }
    }
    roots
}
