//! A source comparison with an additional offline picture for SVG documents.

mod budget;

use lyrel_document::svg::OfflineSvg;
use resvg::usvg::{self, roxmltree};
use serde::{Deserialize, Serialize};

use crate::code_text::diff_decoded;
use crate::picture::{MAX_COMPARISON_EDGE, Picture, PictureInput, RasterFormat, compare_picture};
use crate::{ContentError, DecodedCodeDiff, decode_code_text, language_for_path};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MAX_XML_NODES: u32 = 20_000;

#[derive(Debug)]
pub enum SourceDiff {
    Code(DecodedCodeDiff),
    Svg(Box<SvgDiff>),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum SvgVisualFailure {
    DecodeFailed,
    ExternalReference,
    SafetyLimit,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SvgDiff {
    code: DecodedCodeDiff,
    visual: Result<Picture, SvgVisualFailure>,
}

impl SvgDiff {
    pub fn into_parts(self) -> (DecodedCodeDiff, Result<Picture, SvgVisualFailure>) {
        (self.code, self.visual)
    }
}

/// Decode once for both views. A filename can recover the code review for a
/// broken SVG, but only an actual SVG root is admitted to the renderer.
pub fn compare_source(
    old_path: &str,
    new_path: &str,
    old: Vec<u8>,
    new: Vec<u8>,
) -> Result<SourceDiff, ContentError> {
    let old = decode_code_text(old)?;
    let new = decode_code_text(new)?;
    if old.text().len().max(new.text().len()) > crate::MAX_FILE_BYTES {
        return Err(ContentError::OverBudget("2 MiB"));
    }
    let old_xml = svg_document(old.text());
    let new_xml = svg_document(new.text());
    let svg = old_xml.as_ref().is_ok_and(Option::is_some)
        || new_xml.as_ref().is_ok_and(Option::is_some)
        || [old_path, new_path].into_iter().any(svg_path);
    let visual = svg.then(|| {
        let before = old_xml?.as_ref().map(rasterize).transpose()?;
        let after = new_xml?.as_ref().map(rasterize).transpose()?;
        compare_picture(before, after).map_err(|error| match error {
            crate::picture::PictureError::OverBudget => SvgVisualFailure::SafetyLimit,
            _ => SvgVisualFailure::DecodeFailed,
        })
    });
    let language = if svg {
        Some("html")
    } else {
        language_for_path(new_path).or_else(|| language_for_path(old_path))
    };
    let code = diff_decoded(language, old_path, new_path, old, new)?;
    Ok(match visual {
        Some(visual) => SourceDiff::Svg(Box::new(SvgDiff { code, visual })),
        None => SourceDiff::Code(code),
    })
}

fn svg_path(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("svg"))
}

fn svg_document(source: &str) -> Result<Option<roxmltree::Document<'_>>, SvgVisualFailure> {
    if source.is_empty() {
        return Ok(None);
    }
    if !source.trim_start().starts_with('<') {
        return Err(SvgVisualFailure::DecodeFailed);
    }
    let xml = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .map_err(|error| match error {
        roxmltree::Error::NodesLimitReached => SvgVisualFailure::SafetyLimit,
        _ => SvgVisualFailure::DecodeFailed,
    })?;
    if !svg_element(xml.root_element(), "svg") {
        return Err(SvgVisualFailure::DecodeFailed);
    }
    Ok(Some(xml))
}

fn svg_element(node: roxmltree::Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name(name) && matches!(node.tag_name().namespace(), None | Some(SVG_NS))
}

fn rasterize(xml: &roxmltree::Document<'_>) -> Result<PictureInput, SvgVisualFailure> {
    budget::check_source(xml)?;
    let offline = OfflineSvg::new(300., 150.);
    let tree = usvg::Tree::from_xmltree(xml, offline.options());
    if offline.references_blocked() {
        return Err(SvgVisualFailure::ExternalReference);
    }
    let tree = tree.map_err(|_| SvgVisualFailure::DecodeFailed)?;
    let size = tree.size().to_int_size();
    let (width, height) = (size.width(), size.height());
    if width > MAX_COMPARISON_EDGE || height > MAX_COMPARISON_EDGE {
        return Err(SvgVisualFailure::SafetyLimit);
    }
    budget::check_tree(&tree)?;
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(width, height).ok_or(SvgVisualFailure::SafetyLimit)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.take();
    for [red, green, blue, alpha] in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(*alpha);
        if alpha != 0 && alpha != 255 {
            for channel in [red, green, blue] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let pixels = image::RgbaImage::from_raw(width, height, rgba).expect("RGBA pixmap size");
    Ok(PictureInput::new(RasterFormat::Svg, pixels))
}
