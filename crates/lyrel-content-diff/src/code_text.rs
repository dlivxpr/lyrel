use lyrel_document::text::decode_source;

use crate::{
    ContentError, MAX_FILE_BYTES, StructuredDiff, language_for_path, structured_diff_presets,
};

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const UTF32_LE_BOM: &[u8] = b"\xff\xfe\x00\x00";
const UTF32_BE_BOM: &[u8] = b"\x00\x00\xfe\xff";

/// Text as UTF-8, with the original line terminators and encoding label.
#[derive(Debug)]
pub struct DecodedCodeText {
    text: String,
    encoding: &'static str,
}

impl DecodedCodeText {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn encoding(&self) -> &'static str {
        self.encoding
    }
}

/// Decode one side without normalizing its line endings. Ordinary UTF-8
/// reuses the host's buffer. UTF-32 BOMs must be tested before the document
/// codec sees the overlapping UTF-16 LE prefix.
pub fn decode_code_text(mut bytes: Vec<u8>) -> Result<DecodedCodeText, ContentError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ContentError::OverBudget("2 MiB"));
    }
    if let Some(body) = bytes.strip_prefix(UTF32_LE_BOM) {
        return decode_utf32(body, u32::from_le_bytes, "UTF-32 LE");
    }
    if let Some(body) = bytes.strip_prefix(UTF32_BE_BOM) {
        return decode_utf32(body, u32::from_be_bytes, "UTF-32 BE");
    }
    let encoding = if bytes.starts_with(UTF8_BOM) {
        bytes.drain(..UTF8_BOM.len());
        "UTF-8 BOM"
    } else {
        "UTF-8"
    };
    let decoded = match String::from_utf8(bytes) {
        Ok(text) => DecodedCodeText { text, encoding },
        Err(error) if encoding == "UTF-8" => {
            let source = decode_source(error.as_bytes())
                .ok()
                .flatten()
                .ok_or(ContentError::Binary)?;
            DecodedCodeText {
                encoding: source.format.encoding_label(),
                text: source.text,
            }
        }
        Err(_) => return Err(ContentError::Binary),
    };
    if decoded.text.as_bytes().contains(&0) {
        return Err(ContentError::Binary);
    }
    Ok(decoded)
}

fn decode_utf32(
    body: &[u8],
    decode: fn([u8; 4]) -> u32,
    encoding: &'static str,
) -> Result<DecodedCodeText, ContentError> {
    let (units, remainder) = body.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(ContentError::Binary);
    }
    let mut text = String::with_capacity(units.len());
    for &unit in units {
        let ch = char::from_u32(decode(unit))
            .filter(|&ch| ch != '\0')
            .ok_or(ContentError::Binary)?;
        text.push(ch);
    }
    Ok(DecodedCodeText { text, encoding })
}

/// Both decoded sides (old, new) and their minimal/full painting presets.
/// Byte ranges address the returned UTF-8 text, including its preserved CRLF.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct DecodedCodeDiff {
    text: [String; 2],
    presets: [StructuredDiff; 2],
}

impl DecodedCodeDiff {
    pub fn into_parts(self) -> ([String; 2], [StructuredDiff; 2]) {
        (self.text, self.presets)
    }
}

/// Compare complete byte blobs from a Host, SVG or container member.
/// Recognized paths take priority over an extensionless interpreter hint.
pub fn structured_diff_bytes(
    old_path: &str,
    new_path: &str,
    old: Vec<u8>,
    new: Vec<u8>,
) -> Result<DecodedCodeDiff, ContentError> {
    let old = decode_code_text(old)?;
    let new = decode_code_text(new)?;
    diff_decoded(
        language_for_path(new_path).or_else(|| language_for_path(old_path)),
        old_path,
        new_path,
        old,
        new,
    )
}

pub(crate) fn diff_decoded(
    language: Option<&str>,
    old_path: &str,
    new_path: &str,
    old: DecodedCodeText,
    new: DecodedCodeText,
) -> Result<DecodedCodeDiff, ContentError> {
    let language = language
        .or_else(|| crate::languages::shebang(new_path, new.text()))
        .or_else(|| crate::languages::shebang(old_path, old.text()))
        .unwrap_or("text");
    let mut presets = structured_diff_presets(language, old.text(), new.text())?;
    for diff in &mut presets {
        diff.encoding = Some([old.encoding().to_owned(), new.encoding().to_owned()]);
    }
    Ok(DecodedCodeDiff {
        text: [old.text, new.text],
        presets,
    })
}
