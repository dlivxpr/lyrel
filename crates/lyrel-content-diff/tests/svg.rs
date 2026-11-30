use lyrel_content_diff::picture::RasterFormat;
use lyrel_content_diff::svg::{SourceDiff, SvgVisualFailure, compare_source};

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8">
  <defs><linearGradient id="paint"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs>
  <rect x="1" y="1" width="8" height="6" fill="url(#paint)"/>
</svg>"##;

fn compare(path: &str, old: &[u8], new: &[u8]) -> SourceDiff {
    compare_source(path, path, old.to_vec(), new.to_vec()).unwrap()
}

#[test]
fn svg_dual_output_keeps_code_and_perceptual_regions() {
    let old = format!("\u{feff}<?xml version=\"1.0\"?>\r\n<!-- actual root follows -->\r\n{SVG}");
    let new = old.replace("stop-color=\"red\"", "stop-color=\"green\"");
    let SourceDiff::Svg(diff) = compare("graphic", old.as_bytes(), new.as_bytes()) else {
        panic!("a namespaced SVG root behind a declaration and comment is recognized");
    };
    let wire = serde_json::to_value(&diff).unwrap();
    let diff = serde_json::from_value::<lyrel_content_diff::svg::SvgDiff>(wire).unwrap();
    let (code, visual) = diff.into_parts();
    let picture = visual.unwrap();
    assert_eq!(picture.before().unwrap().format(), RasterFormat::Svg);
    assert_eq!(picture.dimensions(), (12, 8));
    assert!(picture.stats().changed > 0);
    assert!(!picture.regions().is_empty());
    let ([before, after], [minimal, full]) = code.into_parts();
    assert_eq!(before, &old['\u{feff}'.len_utf8()..]);
    assert_eq!(after, &new['\u{feff}'.len_utf8()..]);
    assert!(!minimal.operations.is_empty());
    assert_eq!(full.encoding.unwrap()[0], "UTF-8 BOM");
}

#[test]
fn svg_offline_policy_rejects_resource_hrefs_and_preserves_code() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("local.png");
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 255]))
        .save(&png)
        .unwrap();
    let local = png.to_str().unwrap();
    for href in [
        "https://images.invalid/never.png",
        "local.png",
        local,
        "data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'/%3E",
    ] {
        let new = SVG.replace(
            "</svg>",
            &format!(r#"<image href="{href}" width="4" height="4"/></svg>"#),
        );
        let SourceDiff::Svg(diff) = compare("image.svg", SVG.as_bytes(), new.as_bytes()) else {
            panic!("source remains an SVG comparison");
        };
        let (code, visual) = diff.into_parts();
        assert_eq!(
            visual.unwrap_err(),
            SvgVisualFailure::ExternalReference,
            "{href}"
        );
        assert_eq!(code.into_parts().0[1], new);
    }
}

#[test]
fn svg_root_detection_is_case_sensitive_and_document_level() {
    for text in [
        "<!-- <svg xmlns='http://www.w3.org/2000/svg'/> --> <xml/>",
        "<xml><svg xmlns='http://www.w3.org/2000/svg'/></xml>",
        "<SVG xmlns='http://www.w3.org/2000/svg'/>",
        "<svg xmlns='http://www.w3.org/2000/SVG'/>",
        "<svg-widget xmlns='http://www.w3.org/2000/svg'/>",
    ] {
        assert!(matches!(
            compare("name", b"", text.as_bytes()),
            SourceDiff::Code(_)
        ));
    }
    let prefixed = "<n:svg xmlns:n='http://www.w3.org/2000/svg' width='12' height='8'><n:rect width='8' height='4'/></n:svg>";
    let utf16 = [0xff, 0xfe]
        .into_iter()
        .chain(prefixed.encode_utf16().flat_map(u16::to_le_bytes))
        .collect::<Vec<_>>();
    let SourceDiff::Svg(diff) = compare("name", b"", &utf16) else {
        panic!("a prefixed, BOM-encoded SVG root is recognized");
    };
    let (code, picture) = diff.into_parts();
    let picture = picture.unwrap();
    assert!(picture.before().is_none());
    assert_eq!(picture.after().unwrap().format(), RasterFormat::Svg);
    assert_eq!(code.into_parts().0[1], prefixed);
}

#[test]
fn svg_named_source_falls_back_to_code_for_malformed_and_over_budget_visuals() {
    let huge = SVG.replace("width=\"12\"", "width=\"100000000\"");
    for (new, reason) in [
        ("<svg\tbroken=\"unfinished", SvgVisualFailure::DecodeFailed),
        (&huge, SvgVisualFailure::SafetyLimit),
    ] {
        let SourceDiff::Svg(diff) = compare("name.SVG", SVG.as_bytes(), new.as_bytes()) else {
            panic!("the filename keeps the markup review available");
        };
        let (code, visual) = diff.into_parts();
        assert_eq!(visual.unwrap_err(), reason);
        assert_eq!(code.into_parts().0[1], new);
    }
}

#[test]
fn svg_source_survives_when_a_pattern_tile_exceeds_the_intermediate_pixel_budget() {
    let large_tile = r##"<svg width="16" height="16">
      <pattern id="tile" width="20000" height="20000" patternUnits="userSpaceOnUse"><rect width="20" height="20"/></pattern>
      <rect width="16" height="16" fill="url(#tile)"/>
    </svg>"##;
    let SourceDiff::Svg(diff) = compare("graphic", b"", large_tile.as_bytes()) else {
        panic!("standalone SVG without an explicit namespace is recognized");
    };
    let (code, picture) = diff.into_parts();
    assert_eq!(picture.unwrap_err(), SvgVisualFailure::SafetyLimit);
    assert_eq!(code.into_parts().0[1], large_tile);
}

#[test]
fn svg_text_beyond_the_glyph_budget_keeps_the_code_review() {
    // A giant <text> becomes one glyph path per character inside
    // Tree::from_xmltree; the XML-stage cap refuses it before that work.
    let text = "glyph".repeat(20_000);
    let new = SVG.replace(
        "</svg>",
        &format!("<text x=\"0\" y=\"8\">{text}</text></svg>"),
    );
    let SourceDiff::Svg(diff) = compare("graphic.svg", SVG.as_bytes(), new.as_bytes()) else {
        panic!("the filename keeps the markup review available");
    };
    let (code, visual) = diff.into_parts();
    assert_eq!(visual.unwrap_err(), SvgVisualFailure::SafetyLimit);
    assert_eq!(code.into_parts().0[1], new);
}

#[test]
fn svg_proportional_resize_reports_the_intrinsic_sizes() {
    let large = SVG.replace(
        "width=\"12\" height=\"8\"",
        "width=\"24\" height=\"16\" viewBox=\"0 0 12 8\"",
    );
    let SourceDiff::Svg(diff) = compare("graphic.svg", SVG.as_bytes(), large.as_bytes()) else {
        panic!("expected SVG comparison");
    };
    let picture = diff.into_parts().1.unwrap();
    assert_eq!(picture.dimensions(), (12, 8));
    assert_eq!(picture.before().unwrap().original_dimensions(), (12, 8));
    assert_eq!(picture.after().unwrap().original_dimensions(), (24, 16));
}
