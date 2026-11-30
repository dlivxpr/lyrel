use lyrel_content_diff::non_text::{
    ContainerKind, ContentContainer, ContentDiff, ContentNotice, MemberStatus, compare_non_text,
};

mod fixture {
    include!("fixtures/font.rs");
}

fn compare(before: &[u8], after: &[u8]) -> ContentContainer {
    let Some(ContentDiff::Container(container)) = compare_non_text(before, after) else {
        panic!("font signature must dispatch to a container");
    };
    assert_eq!(container.kind, ContainerKind::Font);
    *container
}

#[test]
fn reports_font_names_and_metrics_and_only_changed_glyphs() {
    let before = fixture::truetype("Before", &[(65, 240, 600), (66, 300, 600), (68, 300, 600)]);
    let after = fixture::truetype("After", &[(65, 400, 600), (66, 300, 600), (67, 300, 750)]);
    let result = compare(&before, &after);
    assert_eq!(result.unchanged, 2); // .notdef and B
    assert!(result.notices.is_empty());
    let lookup = |id| result.members.iter().find(|entry| entry.id == id).unwrap();
    let ContentDiff::Code(names) = &lookup("name").content else {
        panic!("structured name comparison expected");
    };
    assert!(names.before.contains("Before") && names.after.contains("After"));
    let ContentDiff::Code(metrics) = &lookup("hmtx").content else {
        panic!("structured metric comparison expected");
    };
    assert!(metrics.after.contains("750"));
    assert!(!metrics.after.contains("U+0042"));
    assert!(result.members.iter().all(|entry| entry.id != "U+0042"));
    for (id, status) in [
        ("U+0041", MemberStatus::Modified),
        ("U+0043", MemberStatus::Added),
        ("U+0044", MemberStatus::Deleted),
    ] {
        let member = lookup(id);
        assert_eq!(member.status, status);
        let ContentDiff::Picture(picture) = &member.content else {
            panic!("visual glyph comparison expected");
        };
        assert!(picture.before().is_some() && picture.after().is_some());
        assert!(picture.stats().visible > 0 && !picture.regions().is_empty());
    }
}

#[test]
fn caps_rasterization_and_still_counts_unchanged_glyphs() {
    let before: Vec<_> = (0..506).map(|i| (0x1000 + i, 300, 600)).collect();
    let after: Vec<_> = (0..506)
        .map(|i| (0x1000 + i, if i < 503 { 400 } else { 300 }, 600))
        .collect();
    let result = compare(
        &fixture::truetype("Test", &before),
        &fixture::truetype("Test", &after),
    );
    assert_eq!(result.unchanged, 4);
    assert_eq!(result.notices, [ContentNotice::FontGlyphLimit]);
    assert_eq!(
        result
            .members
            .iter()
            .filter(|entry| matches!(entry.content, ContentDiff::Picture(_)))
            .count(),
        500,
    );
    assert!(result.members.iter().all(|entry| entry.id != "U+11F4"));
}

#[test]
fn compares_otf_cff_outlines_and_zlib_and_brotli_wrappers() {
    let old = fixture::truetype("Before", &[(65, 240, 600)]);
    let new = fixture::truetype("After", &[(65, 400, 750)]);
    for (before, after) in [
        (opentype(&old, 240), opentype(&new, 400)),
        (woff1(&old), woff1(&new)),
        (woff2(&old, 240, 600), woff2(&new, 400, 750)),
        (woff1(&old), woff2(&new, 400, 750)),
    ] {
        let result = compare(&before, &after);
        assert!(
            result.notices.is_empty(),
            "{:?} -> {:?}: {:?}",
            &before[..4],
            &after[..4],
            result.notices
        );
        assert_eq!(result.unchanged, 1);
        let glyph = result
            .members
            .iter()
            .find(|entry| entry.id == "U+0041")
            .unwrap();
        let ContentDiff::Picture(picture) = &glyph.content else {
            panic!("expected outline picture for magic {:?}", &before[..4]);
        };
        assert!(picture.stats().visible > 0);
    }
    let same = compare(&old, &woff2(&old, 240, 600));
    assert_eq!(same.unchanged, 2);
    assert!(same.members.is_empty());
}

#[test]
fn detects_advance_only_edits_even_when_ink_is_identical() {
    let old = fixture::truetype("Example", &[(65, 300, 600)]);
    let new = fixture::truetype("Example", &[(65, 300, 700)]);
    let result = compare(&old, &new);
    assert_eq!(result.unchanged, 1);
    assert_eq!(result.members.len(), 2);
    let metric = &result.members[0];
    assert_eq!(metric.id, "hmtx");
    let ContentDiff::Code(code) = &metric.content else {
        panic!("expected metrics")
    };
    assert!(code.before.contains("600") && code.after.contains("700"));
    let glyph = &result.members[1];
    assert_eq!(glyph.id, "U+0041");
    let ContentDiff::Picture(picture) = &glyph.content else {
        panic!("expected glyph picture")
    };
    assert_eq!(picture.stats().changed, 0);
}

#[test]
fn reports_invalid_incompatible_and_over_budget_fonts() {
    let font = fixture::truetype("Example", &[(65, 300, 600)]);
    // A side whose SFNT magic lacks a valid directory is not a font at all.
    assert_eq!(
        compare(&font, b"OTTO damaged").notices,
        [ContentNotice::IncompatibleSides]
    );
    assert_eq!(
        compare(&font, b"not a font").notices,
        [ContentNotice::IncompatibleSides]
    );
    let mut huge = woff1(&font);
    huge[16..20].copy_from_slice(&0x0200_0001u32.to_be_bytes());
    assert_eq!(compare(&font, &huge).notices, [ContentNotice::OverBudget]);

    // Understate the WOFF2 header's SFNT size while claiming a huge table
    // in the directory. The independent directory bound must still reject it.
    let mut huge = woff2(&font, 300, 600);
    huge.splice(53..54, base128(0x0200_0001));
    let len = huge.len() as u32;
    huge[8..12].copy_from_slice(&len.to_be_bytes());
    assert_eq!(compare(&font, &huge).notices, [ContentNotice::OverBudget]);
}

fn tables(sfnt: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let count = u16::from_be_bytes(sfnt[4..6].try_into().unwrap()) as usize;
    sfnt[12..12 + count * 16].chunks_exact(16).map(|entry| {
        let tag = entry[..4].try_into().unwrap();
        let start = u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(entry[12..16].try_into().unwrap()) as usize;
        (tag, &sfnt[start..start + length])
    })
}

#[test]
fn sfnt_magic_without_a_valid_directory_is_not_a_font() {
    // JSON literals, prose and damaged headers can open with these bytes;
    // only a real table directory admits them to the font container.
    for text in [
        &b"true"[..],
        b"true\n{\"enabled\":true}",
        b"OTTO",
        b"OTTO and other(sfnt) stories",
        b"\0\x01\0\0not really",
    ] {
        assert!(
            compare_non_text(text, b"plain text").is_none(),
            "{text:?} must keep text routing"
        );
    }
    let font = fixture::truetype("Example", &[(65, 300, 600)]);
    for flavor in [*b"\0\x01\0\0", *b"OTTO", *b"true"] {
        let tables = tables(&font)
            .map(|(tag, data)| (tag, data.to_vec()))
            .collect::<Vec<_>>();
        let flavored = fixture::sfnt(flavor, &tables);
        assert!(
            compare_non_text(&flavored, &flavored).is_some(),
            "{flavor:?} with a real directory must route to fonts"
        );
    }
}

fn opentype(ttf: &[u8], width: i16) -> Vec<u8> {
    let mut cff = vec![1, 0, 4, 4, 0, 1, 1, 1, 2, b'F']; // header and Name INDEX
    cff.extend([0, 1, 1, 1, 3, 139 + 21, 17]); // Top DICT: CharStrings at offset 21
    cff.extend([0, 0, 0, 0]); // empty String and Global Subr INDEXes
    let mut shape = vec![139, 139, 21]; // rmoveto (0, 0)
    for value in [width, 0, 0, 700, -width, 0] {
        shape.push(28); // Type 2 shortint
        shape.extend(value.to_be_bytes());
    }
    shape.extend([5, 14]); // rlineto and endchar
    cff.extend([0, 2, 1, 1, 2, shape.len() as u8 + 2, 14]); // .notdef, A
    cff.extend(shape);
    let tables = [(*b"CFF ", cff)]
        .into_iter()
        .chain(tables(ttf).filter_map(|(tag, data)| {
            if matches!(&tag, b"glyf" | b"loca") {
                None
            } else if &tag == b"maxp" {
                Some((tag, vec![0, 0, 0x50, 0, 0, 2]))
            } else {
                Some((tag, data.to_vec()))
            }
        }))
        .collect::<Vec<_>>();
    fixture::sfnt(*b"OTTO", &tables)
}

fn woff1(sfnt: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let count = u16::from_be_bytes(sfnt[4..6].try_into().unwrap());
    let mut bytes = vec![0; 44 + usize::from(count) * 20];
    bytes[..4].copy_from_slice(b"wOFF");
    bytes[4..8].copy_from_slice(&sfnt[..4]);
    bytes[12..14].copy_from_slice(&count.to_be_bytes());
    bytes[16..20].copy_from_slice(&(sfnt.len() as u32).to_be_bytes());
    for (ix, (tag, table)) in tables(sfnt).enumerate() {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(table).unwrap();
        let compressed = encoder.finish().unwrap();
        let stored = if compressed.len() < table.len() {
            &compressed
        } else {
            table
        };
        let entry = 44 + ix * 20;
        let offset = bytes.len() as u32;
        bytes[entry..entry + 4].copy_from_slice(&tag);
        bytes[entry + 4..entry + 8].copy_from_slice(&offset.to_be_bytes());
        bytes[entry + 8..entry + 12].copy_from_slice(&(stored.len() as u32).to_be_bytes());
        bytes[entry + 12..entry + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
        bytes.extend(stored);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
    }
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_be_bytes());
    bytes
}

fn woff2(sfnt: &[u8], width: u16, advance: u16) -> Vec<u8> {
    use std::io::Write as _;
    let mut glyf = vec![0, 0, 0, 0, 0, 2, 0, 1]; // version, flags, glyphs, long loca
    let [hi, lo] = width.to_be_bytes();
    let streams: [&[u8]; 7] = [
        &[0, 0, 0, 1],         // empty .notdef and one contour
        &[4],                  // four points
        &[127, 127, 127, 126], // flags including direction bits
        &[0, 0, 0, 0, hi, lo, 0, 0, 0, 0, 2, 188, hi, lo, 0, 0, 0], // deltas and instruction size
        &[],                   // composite stream
        &[0; 4],               // automatic bounding boxes
        &[],                   // instruction stream
    ];
    for stream in streams {
        glyf.extend((stream.len() as u32).to_be_bytes());
    }
    for stream in streams {
        glyf.extend(stream);
    }
    let [hi, lo] = advance.to_be_bytes();
    let hmtx = [3, 2, 88, hi, lo]; // transformed horizontal metrics, xMin-derived bearings
    let mut directory = Vec::new();
    let mut payload = Vec::new();
    for (tag, table) in tables(sfnt) {
        let (flags, transformed) = match &tag {
            b"glyf" => (10, Some(glyf.as_slice())),
            b"loca" => (11, Some(&[][..])),
            b"hmtx" => (0x40 | 3, Some(hmtx.as_slice())),
            _ => (63, None),
        };
        directory.push(flags);
        if flags == 63 {
            directory.extend(tag);
        }
        directory.extend(base128(table.len() as u32));
        if let Some(transformed) = transformed {
            directory.extend(base128(transformed.len() as u32));
        }
        payload.extend(transformed.unwrap_or(table));
    }
    let mut compressed = Vec::new();
    brotli::CompressorWriter::new(&mut compressed, 4096, 4, 20)
        .write_all(&payload)
        .unwrap();
    let mut bytes = vec![0; 48];
    bytes[..4].copy_from_slice(b"wOF2");
    bytes[4..8].copy_from_slice(&sfnt[..4]);
    bytes[12..14].copy_from_slice(&sfnt[4..6]);
    bytes[16..20].copy_from_slice(&(sfnt.len() as u32).to_be_bytes());
    bytes[20..24].copy_from_slice(&(compressed.len() as u32).to_be_bytes());
    bytes.extend(directory);
    bytes.extend(compressed);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_be_bytes());
    bytes
}

fn base128(mut value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7f) as u8];
    value >>= 7;
    while value != 0 {
        bytes.push(0x80 | (value & 0x7f) as u8);
        value >>= 7;
    }
    bytes.reverse();
    bytes
}
