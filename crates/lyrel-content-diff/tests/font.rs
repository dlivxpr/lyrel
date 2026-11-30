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
        (fixture::opentype(&old, 240), fixture::opentype(&new, 400)),
        (fixture::woff1(&old), fixture::woff1(&new)),
        (fixture::woff2(&old, 240, 600), fixture::woff2(&new, 400, 750)),
        (fixture::woff1(&old), fixture::woff2(&new, 400, 750)),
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
    let same = compare(&old, &fixture::woff2(&old, 240, 600));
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
    let mut huge = fixture::woff1(&font);
    huge[16..20].copy_from_slice(&0x0200_0001u32.to_be_bytes());
    assert_eq!(compare(&font, &huge).notices, [ContentNotice::OverBudget]);

    // Understate the WOFF2 header's SFNT size while claiming a huge table
    // in the directory. The independent directory bound must still reject it.
    let mut huge = fixture::woff2(&font, 300, 600);
    huge.splice(53..54, fixture::base128(0x0200_0001));
    let len = huge.len() as u32;
    huge[8..12].copy_from_slice(&len.to_be_bytes());
    assert_eq!(compare(&font, &huge).notices, [ContentNotice::OverBudget]);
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
        let tables = fixture::tables(&font)
            .map(|(tag, data)| (tag, data.to_vec()))
            .collect::<Vec<_>>();
        let flavored = fixture::sfnt(flavor, &tables);
        assert!(
            compare_non_text(&flavored, &flavored).is_some(),
            "{flavor:?} with a real directory must route to fonts"
        );
    }
}

