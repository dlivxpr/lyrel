use std::io::{Cursor, Read, Write};

use flate2::{Compression, write::GzEncoder};

use lyrel_content_diff::non_text::{ContainerKind, ContentContainer, ContentNotice};
use lyrel_content_diff::non_text::{ContentDiff, MemberStatus, compare_non_text};
use lyrel_document::pdf::fixtures::comparison_document;
use zip::write::SimpleFileOptions;

#[allow(dead_code)] // The shared fixture module serves several suites.
mod fixture {
    include!("../fixtures/font.rs");
    include!("../fixtures/font_compress.rs");
}

fn zip(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(path, contents) in members {
        writer
            .start_file(path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn zip_family_is_identified_without_a_filename_and_compared_by_member_path() {
    let before = zip(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("word/document.xml", b"<a>before</a>"),
        ("word/removed.txt", b"removed"),
    ]);
    let after = zip(&[
        ("word/document.xml", b"<a>after</a>"),
        ("word/added.txt", b"added"),
        ("[Content_Types].xml", b"<Types/>"),
    ]);
    let Some(ContentDiff::Container(container)) = compare_non_text(&before, &after) else {
        panic!("a ZIP package has an archive content comparison");
    };
    assert_eq!(container.unchanged, 1);
    assert!(container.notices.is_empty());
    assert_eq!(
        container
            .members
            .iter()
            .map(|member| (member.id.as_str(), member.status))
            .collect::<Vec<_>>(),
        [
            ("word/added.txt", MemberStatus::Added),
            ("word/document.xml", MemberStatus::Modified),
            ("word/removed.txt", MemberStatus::Deleted)
        ],
    );
    let document = &container.members[1];
    assert!(matches!(document.content, ContentDiff::Code(_)));
    assert!(document.magnitude.is_some());
}

fn compare(before: &[u8], after: &[u8]) -> Box<ContentContainer> {
    let Some(ContentDiff::Container(container)) = compare_non_text(before, after) else {
        panic!("archive signature recognized");
    };
    assert_eq!(container.kind, ContainerKind::Archive);
    container
}

fn tar(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = tar::Builder::new(Vec::new());
    for &(path, contents) in members {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        writer.append_data(&mut header, path, contents).unwrap();
    }
    writer.into_inner().unwrap()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap()
}

#[test]
fn tar_and_gzip_tar_match_zip_paths_across_formats() {
    let before = zip(&[("path.txt", b"before"), ("identical.txt", b"same")]);
    let after = tar(&[("./path.txt", b"after"), ("identical.txt", b"same")]);
    for new in [&after, &gzip(&after)] {
        let container = compare(&before, new);
        assert!(container.notices.is_empty());
        assert_eq!(container.unchanged, 1);
        assert_eq!(container.members[0].id, "path.txt");
        assert_eq!(container.members[0].status, MemberStatus::Modified);
    }
    assert!(compare_non_text(b"", &gzip(b"not a tar archive")).is_none());
}

#[test]
fn nested_members_keep_code_and_binary_details() {
    let before = zip(&[(
        "embedded",
        &tar(&[
            ("a.rs", b"fn f() {\n\tlet a = [1, 2];\n}\n"),
            ("blob", b"\0\xff"),
        ]),
    )]);
    let after = zip(&[(
        "embedded",
        &gzip(&tar(&[
            ("a.rs", b"fn f() {\n\tlet a = [1, 2,];\n}\n"),
            ("blob", b"\0\xff\x01"),
        ])),
    )]);
    let container = compare(&before, &after);
    let ContentDiff::Container(inner) = &container.members[0].content else {
        panic!("nested archive");
    };
    let ContentDiff::Code(code) = &inner.members[0].content else {
        panic!("code preview");
    };
    assert_eq!(code.before, "fn f() {\n\tlet a = [1, 2];\n}\n");
    assert_eq!(code.after, "fn f() {\n\tlet a = [1, 2,];\n}\n");
    assert!(code.minimal.operations.is_empty());
    assert_eq!(code.diff.operations.len(), 1);
    let ContentDiff::Binary(sizes) = inner.members[1].content else {
        panic!("opaque preview");
    };
    assert_eq!((sizes.before, sizes.after), (Some(2), Some(3)));
}

fn rejected(before: &[u8], after: &[u8], reason: ContentNotice) {
    let result = compare(before, after);
    assert_eq!(result.notices, [reason]);
    assert!(result.members.is_empty());
    assert_eq!(result.unchanged, 0);
}

#[test]
fn unsafe_entries_do_not_turn_the_other_archive_into_added_members() {
    let clean = zip(&[("text.txt", b"ok")]);
    for path in [
        "../example",
        "/absolute",
        "C:relative",
        "folder/../example",
        "folder\\example",
        "folder/NUL.txt",
        "LPT2/directory",
    ] {
        rejected(
            &zip(&[(path, b"inert")]),
            &clean,
            ContentNotice::ArchiveUnsafePath,
        );
    }
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink("example", "target", SimpleFileOptions::default())
        .unwrap();
    rejected(
        &writer.finish().unwrap().into_inner(),
        &clean,
        ContentNotice::ArchiveUnsupportedEntry,
    );
    let mut writer = tar::Builder::new(Vec::new());
    for ty in [tar::EntryType::Symlink, tar::EntryType::Link] {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(ty);
        header.set_size(0);
        writer
            .append_link(&mut header, "example", "target")
            .unwrap();
    }
    rejected(
        &gzip(&writer.into_inner().unwrap()),
        &clean,
        ContentNotice::ArchiveUnsupportedEntry,
    );
    rejected(
        &zip(&[("text.txt", b"a"), ("./text.txt", b"b")]),
        &clean,
        ContentNotice::ArchiveDuplicatePath,
    );
}

#[test]
fn tar_gzip_member_and_archive_budgets_and_depth_are_reported() {
    const MIB: usize = 1024 * 1024;
    let mut writer = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size((16 * MIB + 1) as u64);
    writer
        .append_data(
            &mut header,
            "large.raw",
            std::io::repeat(0).take((16 * MIB + 1) as u64),
        )
        .unwrap();
    let large = writer.into_inner().unwrap().finish().unwrap();
    rejected(b"", &large, ContentNotice::ArchiveMemberLimit);

    let mut writer = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for i in 0..5 {
        let mut header = tar::Header::new_gnu();
        header.set_size((14 * MIB) as u64);
        writer
            .append_data(
                &mut header,
                format!("part{i}"),
                std::io::repeat(0).take((14 * MIB) as u64),
            )
            .unwrap();
    }
    let large = writer.into_inner().unwrap().finish().unwrap();
    rejected(b"", &large, ContentNotice::ArchiveBytesLimit);

    let mut nested = zip(&[("leaf.txt", b"leaf")]);
    for _ in 0..4 {
        nested = zip(&[("inner", &nested)]);
    }
    let mut result = compare(b"", &nested);
    for _ in 0..4 {
        let ContentDiff::Container(next) = result.members.remove(0).content else {
            panic!("nested archive");
        };
        result = next;
    }
    assert_eq!(result.notices, [ContentNotice::ArchiveDepthLimit]);
}

#[test]
fn sibling_archives_share_the_member_bound() {
    let names = (0..1_000).map(|i| i.to_string()).collect::<Vec<_>>();
    let files = names
        .iter()
        .map(|name| (name.as_str(), &b""[..]))
        .collect::<Vec<_>>();
    let inner = zip(&files);
    let outer = zip(&[("first", &inner), ("second", &inner)]);
    let container = compare(b"", &outer);
    let ContentDiff::Container(first) = &container.members[0].content else {
        panic!("first archive");
    };
    assert_eq!(first.members.len(), 1_000);
    let ContentDiff::Container(second) = &container.members[1].content else {
        panic!("second archive");
    };
    assert_eq!(second.notices, [ContentNotice::ArchiveCountLimit]);
}

#[test]
fn embedded_pdf_and_font_members_dispatch_to_their_containers() {
    let old_pdf = comparison_document(&[[1, 0, 0], [1, 0, 0]], 96);
    let new_pdf = comparison_document(&[[1, 0, 0], [0, 0, 1]], 96);
    let old_font = fixture::truetype("Before", &[(65, 240, 600)]);
    let new_font = fixture::truetype("After", &[(65, 400, 600)]);
    let before = zip(&[
        ("doc/manual", &old_pdf),
        ("fonts/main", &fixture::woff2(&old_font, 240, 600)),
    ]);
    let after = zip(&[
        ("doc/manual", &new_pdf),
        ("fonts/main", &fixture::woff2(&new_font, 400, 600)),
    ]);
    let container = compare(&before, &after);
    assert!(container.notices.is_empty(), "{:?}", container.notices);
    assert_eq!(container.members.len(), 2);

    let manual = &container.members[0];
    assert_eq!(manual.id, "doc/manual");
    let ContentDiff::Container(pdf) = &manual.content else {
        panic!(
            "an embedded PDF compares page by page: {:?}",
            manual.content
        );
    };
    assert_eq!(pdf.kind, ContainerKind::Pdf);
    assert_eq!(pdf.unchanged, 1);
    assert!(
        pdf.members
            .iter()
            .all(|page| matches!(page.content, ContentDiff::Picture(_)))
    );

    let font = &container.members[1];
    assert_eq!(font.id, "fonts/main");
    let ContentDiff::Container(font) = &font.content else {
        panic!(
            "an embedded WOFF2 compares glyph by glyph: {:?}",
            font.content
        );
    };
    assert_eq!(font.kind, ContainerKind::Font);
    assert!(
        font.members
            .iter()
            .any(|glyph| matches!(glyph.content, ContentDiff::Picture(_)))
    );
}

#[test]
fn an_oversized_nested_svg_degrades_the_visual_but_keeps_the_code() {
    let svg = |color| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='4096' height='4096'><rect width='4096' height='4096' fill='{color}'/></svg>"
        )
    };
    let old = zip(&[("graphic", svg("red").as_bytes())]);
    let new = zip(&[("graphic", svg("blue").as_bytes())]);
    let result = compare(&old, &new);
    let ContentDiff::Code(code) = &result.members[0].content else {
        panic!(
            "the markup diff survives the visual budget: {:?}",
            result.members[0].content
        );
    };
    assert_eq!(
        code.svg_failure,
        Some(lyrel_content_diff::svg::SvgVisualFailure::SafetyLimit)
    );
    assert!(code.svg_visual.is_none());
    assert!(code.before.contains("red") && code.after.contains("blue"));
}

#[test]
fn an_oversized_nested_picture_is_refused_before_decoding() {
    let png = |color| {
        let image = image::RgbaImage::from_pixel(4096, 4096, image::Rgba(color));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    };
    let old = zip(&[("art.png", &png([200, 30, 30, 255]))]);
    let new = zip(&[("art.png", &png([30, 30, 200, 255]))]);
    let result = compare(&old, &new);
    assert_eq!(
        result.members[0].content,
        ContentDiff::Notice(ContentNotice::ArchivePreviewLimit)
    );
}

#[test]
fn nested_svg_keeps_code_and_offline_picture_and_falls_back_to_source() {
    let svg = |color| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='12' height='8'><rect width='12' height='8' fill='{color}'/></svg>"
        )
    };
    let old = zip(&[("graphic", svg("red").as_bytes())]);
    let new = zip(&[("graphic", svg("blue").as_bytes())]);
    let result = compare(&old, &new);
    let ContentDiff::Code(code) = &result.members[0].content else {
        panic!("a rendered SVG member keeps its markup diff");
    };
    assert_eq!(code.svg_failure, None);
    let picture = code.svg_visual.as_ref().expect("the rendered visual");
    assert_eq!(picture.dimensions(), (12, 8));
    assert_eq!(
        picture.after().unwrap().format(),
        lyrel_content_diff::picture::RasterFormat::Svg
    );
    assert_eq!(picture.stats().changed, 96);
    assert!(code.before.contains("red") && code.after.contains("blue"));

    let blocked = zip(&[(
        "graphic",
        b"<svg xmlns='http://www.w3.org/2000/svg'><image href='never-read.png'/></svg>",
    )]);
    let result = compare(&old, &blocked);
    let ContentDiff::Code(code) = &result.members[0].content else {
        panic!("source remains inspectable");
    };
    assert_eq!(
        code.svg_failure,
        Some(lyrel_content_diff::svg::SvgVisualFailure::ExternalReference)
    );
    assert!(code.svg_visual.is_none());
}

#[test]
fn opaque_member_over_the_code_limit_still_has_sizes() {
    let bytes = vec![0xff; 2 * 1024 * 1024 + 1];
    let result = compare(b"", &zip(&[("opaque.dat", &bytes)]));
    let ContentDiff::Binary(sizes) = result.members[0].content else {
        panic!("opaque size summary");
    };
    assert_eq!((sizes.before, sizes.after), (None, Some(bytes.len())));
}

#[test]
fn embedded_gif_reuses_the_animation_comparison() {
    fn gif(colors: [[u8; 4]; 2]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for color in colors {
            let pixels = image::RgbaImage::from_pixel(4, 4, image::Rgba(color));
            encoder
                .encode_frame(image::Frame::from_parts(
                    pixels,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
        }
        drop(encoder);
        bytes
    }
    let common = [220, 10, 20, 255];
    let before = zip(&[("sequence", &gif([common, [10, 220, 30, 255]]))]);
    let after = zip(&[("sequence", &gif([common, [50, 10, 220, 255]]))]);
    let result = compare(&before, &after);
    let ContentDiff::Animation(animation) = &result.members[0].content else {
        panic!("animated member");
    };
    assert_eq!(animation.steps().len(), 2);
    assert_eq!(animation.steps()[1].picture().stats().changed, 16);
}

#[test]
fn incompatible_or_damaged_archives_do_not_claim_member_changes() {
    let valid = zip(&[("text.txt", b"safe")]);
    rejected(&valid, b"unrelated text", ContentNotice::IncompatibleSides);
    rejected(&valid, b"PK\x03\x04", ContentNotice::ArchiveInvalid);
    let mut tar_gzip = gzip(&tar(&[("text.txt", b"safe")]));
    let last = tar_gzip.len() - 8;
    tar_gzip[last] ^= 1;
    rejected(&valid, &tar_gzip, ContentNotice::ArchiveInvalid);
}
