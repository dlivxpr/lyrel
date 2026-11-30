use std::fmt::Write as _;

use ttf_parser::{Face, Tag};

use crate::structured_diff_presets;

use super::super::{ContentCode, ContentDiff, ContentMember, ContentNotice, MemberStatus};

pub(super) fn compare(
    members: &mut Vec<ContentMember>,
    old: Option<&Face<'_>>,
    new: Option<&Face<'_>>,
) {
    match [old, new].map(|font| font.map_or_else(|| Ok(String::new()), names)) {
        [Ok(old), Ok(new)] => push(members, "name", old, new),
        _ => members.push(ContentMember::new(
            "name".into(),
            MemberStatus::Modified,
            ContentDiff::Notice(ContentNotice::OverBudget),
        )),
    }
    for (tag, fields) in [
        (b"head", HEAD),
        (b"hhea", HHEA),
        (b"vhea", VHEA),
        (b"OS/2", OS2),
        (b"post", POST),
        (b"maxp", MAXP),
    ] {
        let [old, new] = [old, new].map(|face| table_fields(face, tag, fields));
        push(members, std::str::from_utf8(tag).unwrap(), old, new);
    }
    let [old, new] = [old, new].map(|font| {
        let mut lines = String::new();
        for axis in font.into_iter().flat_map(Face::variation_axes) {
            writeln!(
                lines,
                "{} · min={} · default={} · max={}",
                axis.tag, axis.min_value, axis.def_value, axis.max_value
            )
            .unwrap();
        }
        lines
    });
    push(members, "fvar", old, new);
}

pub(super) fn push(members: &mut Vec<ContentMember>, table: &str, old: String, new: String) {
    if old == new {
        return;
    }
    let status = if old.is_empty() {
        MemberStatus::Added
    } else if new.is_empty() {
        MemberStatus::Deleted
    } else {
        MemberStatus::Modified
    };
    let content = match structured_diff_presets("text", &old, &new) {
        Ok([minimal, full]) => {
            ContentDiff::Code(Box::new(ContentCode::new(old, new, minimal, full)))
        }
        Err(_) => ContentDiff::Notice(ContentNotice::OverBudget),
    };
    members.push(ContentMember::new(table.to_owned(), status, content));
}

fn names(font: &Face<'_>) -> Result<String, ContentNotice> {
    let mut records = Vec::new();
    let mut size = 0;
    for name in font.names() {
        // The source table may point many records at the same bytes.
        size += name.name.len() * 4 + 64;
        if size > 512 * 1024 {
            return Err(ContentNotice::OverBudget);
        }
        let platform = match name.platform_id {
            ttf_parser::PlatformId::Unicode => "Unicode",
            ttf_parser::PlatformId::Macintosh => "Macintosh",
            ttf_parser::PlatformId::Iso => "ISO",
            ttf_parser::PlatformId::Windows => "Windows",
            ttf_parser::PlatformId::Custom => "Custom",
        };
        let mut line = format!("nameID={} = ", name.name_id);
        if let Some(text) = name.to_string() {
            write!(line, "{text:?}").unwrap();
        } else if name.name.is_ascii() {
            write!(line, "{:?}", str::from_utf8(name.name).unwrap()).unwrap();
        } else {
            for byte in name.name {
                write!(line, "{byte:02X}").unwrap();
            }
        }
        write!(
            line,
            " · {platform}/{}/0x{:04X}",
            name.encoding_id, name.language_id
        )
        .unwrap();
        records.push(line);
    }
    records.sort_unstable();
    Ok(records.join("\n"))
}

#[derive(Clone, Copy)]
enum Encoding {
    Unsigned,
    Signed,
    Fixed,
    Tag,
}

use Encoding::{Fixed, Signed, Tag as TextTag, Unsigned};

type Field = (&'static str, usize, Encoding);

const HEAD: &[Field] = &[
    ("fontRevision", 4, Fixed),
    ("unitsPerEm", 18, Unsigned),
    ("xMin", 36, Signed),
    ("yMin", 38, Signed),
    ("xMax", 40, Signed),
    ("yMax", 42, Signed),
    ("macStyle", 44, Unsigned),
];
const HHEA: &[Field] = &[
    ("ascender", 4, Signed),
    ("descender", 6, Signed),
    ("lineGap", 8, Signed),
    ("advanceWidthMax", 10, Unsigned),
    ("minLeftSideBearing", 12, Signed),
    ("minRightSideBearing", 14, Signed),
    ("xMaxExtent", 16, Signed),
    ("caretSlopeRise", 18, Signed),
    ("caretSlopeRun", 20, Signed),
    ("caretOffset", 22, Signed),
];
const VHEA: &[Field] = &[
    ("ascent", 4, Signed),
    ("descent", 6, Signed),
    ("lineGap", 8, Signed),
    ("advanceHeightMax", 10, Unsigned),
    ("minTopSideBearing", 12, Signed),
    ("minBottomSideBearing", 14, Signed),
    ("yMaxExtent", 16, Signed),
    ("caretSlopeRise", 18, Signed),
    ("caretSlopeRun", 20, Signed),
    ("caretOffset", 22, Signed),
];
const OS2: &[Field] = &[
    ("xAvgCharWidth", 2, Signed),
    ("usWeightClass", 4, Unsigned),
    ("usWidthClass", 6, Unsigned),
    ("fsType", 8, Unsigned),
    ("yStrikeoutSize", 26, Signed),
    ("yStrikeoutPosition", 28, Signed),
    ("achVendID", 58, TextTag),
    ("fsSelection", 62, Unsigned),
    ("sTypoAscender", 68, Signed),
    ("sTypoDescender", 70, Signed),
    ("sTypoLineGap", 72, Signed),
    ("usWinAscent", 74, Unsigned),
    ("usWinDescent", 76, Unsigned),
    ("sxHeight", 86, Signed),
    ("sCapHeight", 88, Signed),
];
const POST: &[Field] = &[
    ("italicAngle", 4, Fixed),
    ("underlinePosition", 8, Signed),
    ("underlineThickness", 10, Signed),
];
const MAXP: &[Field] = &[("numGlyphs", 4, Unsigned)];

fn table_fields(face: Option<&Face<'_>>, tag: &[u8; 4], fields: &[Field]) -> String {
    let mut lines = String::new();
    if let Some(table) = face.and_then(|face| face.raw_face().table(Tag::from_bytes(tag))) {
        for &(field, offset, encoding) in fields {
            let length = match encoding {
                Signed | Unsigned => 2,
                Fixed | TextTag => 4,
            };
            let Some(bytes) = table.get(offset..offset + length) else {
                continue;
            };
            write!(lines, "{field} = ").unwrap();
            match encoding {
                Unsigned => write!(lines, "{}", u16::from_be_bytes(bytes.try_into().unwrap())),
                Signed => write!(lines, "{}", i16::from_be_bytes(bytes.try_into().unwrap())),
                Fixed => write!(
                    lines,
                    "{}",
                    f64::from(i32::from_be_bytes(bytes.try_into().unwrap())) / 65536.0
                ),
                TextTag => write!(lines, "{:?}", String::from_utf8_lossy(bytes)),
            }
            .unwrap();
            lines.push('\n');
        }
    }
    lines
}
