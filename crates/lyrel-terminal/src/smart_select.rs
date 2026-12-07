//! Smart double-click word/token selection over `lyrel_wire::terminal::Row`
//! grids with dictionary-based CJK segmentation (`jieba-rs` on Windows,
//! `CFStringTokenizer` on macOS) and URL/email/path matching.

use std::sync::OnceLock;

use lyrel_wire::terminal::Row;
use regex::Regex;

/// Selected column range `[start_col, end_col]` (inclusive) on a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionSpan {
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// Extracts plain text and a column-to-byte-offset map from a `lyrel_wire::terminal::Row`.
pub fn row_text_with_columns(row: &Row) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut col_to_byte = Vec::new();
    for run in &row.runs {
        let mut col = usize::from(run.column);
        while col_to_byte.len() < col {
            col_to_byte.push(text.len());
            text.push(' ');
        }
        for cell in &run.cells {
            if col_to_byte.len() == col {
                col_to_byte.push(text.len());
            }
            if !cell.is_empty() {
                text.push_str(cell);
            }
            col += 1;
        }
    }
    (text, col_to_byte)
}

fn token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?x)
            https?://[^\s<>()\[\]{}']+
            | [A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}
            | (?:\./|\.\./|/|~/)[^\s:<>()\[\]{}']+
            ",
        )
        .expect("valid smart-select regex")
    })
}

pub fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
    )
}

pub fn pair_range(chars: &[char], idx: usize) -> Option<(usize, usize)> {
    let ch = *chars.get(idx)?;
    let (open, close, forward) = match ch {
        '(' => ('(', ')', true),
        ')' => ('(', ')', false),
        '[' => ('[', ']', true),
        ']' => ('[', ']', false),
        '{' => ('{', '}', true),
        '}' => ('{', '}', false),
        '<' => ('<', '>', true),
        '>' => ('<', '>', false),
        '"' | '\'' | '`' => {
            let mut depth = 0usize;
            for (i, &c) in chars.iter().enumerate() {
                if c == ch {
                    if i == idx {
                        if depth % 2 == 0 {
                            let end = chars[i + 1..].iter().position(|&x| x == ch)?;
                            return Some((i, i + 1 + end));
                        } else {
                            let start = chars[..i].iter().rposition(|&x| x == ch)?;
                            return Some((start, i));
                        }
                    }
                    depth += 1;
                }
            }
            return None;
        }
        _ => return None,
    };
    if forward {
        let mut depth = 0usize;
        for (i, &c) in chars.iter().enumerate().skip(idx) {
            if c == open {
                depth += 1;
            } else if c == close {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some((idx, i));
                }
            }
        }
    } else {
        let mut depth = 0usize;
        for i in (0..=idx).rev() {
            if chars[i] == close {
                depth += 1;
            } else if chars[i] == open {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some((i, idx));
                }
            }
        }
    }
    None
}

pub fn cjk_word_range(text: &str, char_idx: usize) -> Option<(usize, usize)> {
    let byte_offset = text.char_indices().nth(char_idx).map(|(b, _)| b)?;
    let (start_b, end_b) = cjk_word_bounds(text, byte_offset)?;
    let start_c = text[..start_b].chars().count();
    let end_c = text[..end_b].chars().count();
    (end_c > start_c).then_some((start_c, end_c - 1))
}

pub fn narrow_to_script(chars: &[char], idx: usize, start: usize, end: usize) -> (usize, usize) {
    let Some(&ch) = chars.get(idx) else {
        return (start, end);
    };
    let target = is_cjk(ch);
    let mut s = idx;
    while s > start && is_cjk(chars[s - 1]) == target {
        s -= 1;
    }
    let mut e = idx;
    while e < end && is_cjk(chars[e + 1]) == target {
        e += 1;
    }
    (s, e)
}

#[cfg(target_os = "windows")]
fn cjk_word_bounds(text: &str, byte_offset: usize) -> Option<(usize, usize)> {
    static JIEBA: OnceLock<jieba_rs::Jieba> = OnceLock::new();
    let jieba = JIEBA.get_or_init(jieba_rs::Jieba::new);
    let mut cursor = 0usize;
    for token in jieba.cut(text, false) {
        let start = cursor;
        let end = start + token.word.len();
        cursor = end;
        if byte_offset >= start && byte_offset < end {
            return Some((start, end));
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn cjk_word_bounds(text: &str, byte_offset: usize) -> Option<(usize, usize)> {
    use core_foundation::base::{CFRange, TCFType};
    use core_foundation::string::CFString;
    use std::ptr;

    // SAFETY: CoreFoundation tokenizer operates on an immutable CFString slice.
    unsafe {
        #[repr(C)]
        struct __CFStringTokenizer(std::ffi::c_void);
        type CFStringTokenizerRef = *mut __CFStringTokenizer;
        const K_CF_STRING_TOKENIZER_UNIT_WORD: usize = 0;

        unsafe extern "C" {
            fn CFStringTokenizerCreate(
                alloc: *const std::ffi::c_void,
                string: core_foundation::string::CFStringRef,
                range: CFRange,
                options: usize,
                locale: *const std::ffi::c_void,
            ) -> CFStringTokenizerRef;
            fn CFStringTokenizerAdvanceToNextToken(tokenizer: CFStringTokenizerRef) -> usize;
            fn CFStringTokenizerGetCurrentTokenRange(tokenizer: CFStringTokenizerRef) -> CFRange;
            fn CFRelease(cf: *const std::ffi::c_void);
        }

        let cf_str = CFString::new(text);
        let utf16_len = text.encode_utf16().count() as isize;
        let tokenizer = CFStringTokenizerCreate(
            ptr::null(),
            cf_str.as_concrete_TypeRef(),
            CFRange::init(0, utf16_len),
            K_CF_STRING_TOKENIZER_UNIT_WORD,
            ptr::null(),
        );
        if tokenizer.is_null() {
            return None;
        }
        let target_utf16 = text[..byte_offset.min(text.len())].encode_utf16().count() as isize;
        let mut found = None;
        while CFStringTokenizerAdvanceToNextToken(tokenizer) != 0 {
            let range = CFStringTokenizerGetCurrentTokenRange(tokenizer);
            if target_utf16 >= range.location && target_utf16 < range.location + range.length {
                let start_byte = utf16_offset_to_byte(text, range.location as usize);
                let end_byte = utf16_offset_to_byte(text, (range.location + range.length) as usize);
                found = Some((start_byte, end_byte));
                break;
            }
        }
        CFRelease(tokenizer.cast());
        found
    }
}

#[cfg(target_os = "macos")]
fn utf16_offset_to_byte(text: &str, utf16_offset: usize) -> usize {
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos >= utf16_offset {
            return byte_idx;
        }
        u16_pos += ch.len_utf16();
    }
    text.len()
}

/// Computes the smart-selection byte range `(start, end)` within a line at `byte_offset`.
pub fn smart_word_range(line: &str, byte_offset: usize) -> Option<(usize, usize)> {
    if line.is_empty() || byte_offset >= line.len() {
        return None;
    }
    let byte_offset = if line.is_char_boundary(byte_offset) {
        byte_offset
    } else {
        (0..byte_offset)
            .rev()
            .find(|&i| line.is_char_boundary(i))
            .unwrap_or(0)
    };

    // 1. Prefer structured tokens (URL, email, path).
    for mat in token_regex().find_iter(line) {
        if byte_offset >= mat.start() && byte_offset < mat.end() {
            return Some((mat.start(), mat.end()));
        }
    }

    let ch = line[byte_offset..].chars().next()?;
    if ch.is_whitespace() {
        let start = line[..byte_offset]
            .rfind(|c: char| !c.is_whitespace())
            .map_or(0, |i| {
                i + line[i..].chars().next().map_or(1, char::len_utf8)
            });
        let end = line[byte_offset..]
            .find(|c: char| !c.is_whitespace())
            .map_or(line.len(), |rel| byte_offset + rel);
        return Some((start, end));
    }

    // 2. Dictionary-based CJK segmentation.
    if is_cjk(ch) {
        if let Some(bounds) = cjk_word_bounds(line, byte_offset) {
            return Some(bounds);
        }
    }

    // 3. Standard identifier/word boundaries.
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if is_word(ch) {
        let start = line[..byte_offset]
            .rfind(|c: char| !is_word(c))
            .map_or(0, |i| {
                i + line[i..].chars().next().map_or(1, char::len_utf8)
            });
        let end = line[byte_offset..]
            .find(|c: char| !is_word(c))
            .map_or(line.len(), |rel| byte_offset + rel);
        return Some((start, end));
    }

    Some((byte_offset, byte_offset + ch.len_utf8()))
}

/// Computes a smart double-click selection span directly on a `lyrel_wire::terminal::Row`.
pub fn select_word_in_row(rows: &[Row], row_idx: usize, col: usize) -> Option<SelectionSpan> {
    let row = rows.get(row_idx)?;
    let (text, col_to_byte) = row_text_with_columns(row);
    let byte_offset = *col_to_byte.get(col)?;
    let (start_b, end_b) = smart_word_range(&text, byte_offset)?;
    let start_col = col_to_byte
        .iter()
        .position(|&b| b >= start_b)
        .unwrap_or(col);
    let end_col = col_to_byte
        .iter()
        .rposition(|&b| b < end_b)
        .unwrap_or(start_col);
    Some(SelectionSpan {
        row: row_idx,
        start_col,
        end_col,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_cjk_words_and_urls() {
        let cjk = "我们在终端里测试智能分词功能";
        let pos = cjk.find("终端").unwrap();
        let (s, e) = smart_word_range(cjk, pos).unwrap();
        assert_eq!(&cjk[s..e], "终端");

        let url_line = "open https://github.com/dlivxpr/lyrel now";
        let u_pos = url_line.find("github").unwrap();
        let (us, ue) = smart_word_range(url_line, u_pos).unwrap();
        assert_eq!(&url_line[us..ue], "https://github.com/dlivxpr/lyrel");
    }
}
