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
#[allow(clippy::large_enum_variant)]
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
    compare_source_within(old_path, new_path, old, new, None)
}

/// As [`compare_source`], spending an external preview budget on the visual
/// half. The full retained cost is known from the parsed trees before any
/// pixel is rendered, so an over-budget visual degrades to `SafetyLimit`
/// (keeping the code review) instead of doing the work first.
pub(crate) fn compare_source_within(
    old_path: &str,
    new_path: &str,
    old: Vec<u8>,
    new: Vec<u8>,
    mut visual_budget: Option<&mut usize>,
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
        let before = old_xml?.as_ref().map(prepare).transpose()?;
        let after = new_xml?.as_ref().map(prepare).transpose()?;
        if let Some(budget) = &mut visual_budget {
            let estimate = estimate_picture_work(
                before.as_ref().map(|(_, size)| *size),
                after.as_ref().map(|(_, size)| *size),
            );
            if estimate > **budget {
                return Err(SvgVisualFailure::SafetyLimit);
            }
            **budget -= estimate;
        }
        let before = before.map(|(tree, size)| render(tree, size)).transpose()?;
        let after = after.map(|(tree, size)| render(tree, size)).transpose()?;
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

/// The retained cost of the rendered pair: the comparison canvas plus both
/// originals, exactly what the archive preview budget charges afterwards.
fn estimate_picture_work(before: Option<(u32, u32)>, after: Option<(u32, u32)>) -> usize {
    let canvas = match (before, after) {
        (Some(old), Some(new)) => crate::picture::comparison_dimensions(old, new),
        (Some(size), None) | (None, Some(size)) => crate::picture::single_dimensions(size),
        (None, None) => return 0,
    };
    let pixels = |size: Option<(u32, u32)>| size.map_or(0, |(w, h)| w as usize * h as usize);
    4usize.saturating_mul(
        (canvas.0 as usize * canvas.1 as usize)
            .saturating_add(pixels(before))
            .saturating_add(pixels(after)),
    )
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

/// Parse and admit one side: offline policy, structure budget and canvas
/// limits, all before any pixel is rendered.
fn prepare(xml: &roxmltree::Document<'_>) -> Result<(usvg::Tree, (u32, u32)), SvgVisualFailure> {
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
    Ok((tree, (width, height)))
}

fn render(tree: usvg::Tree, (width, height): (u32, u32)) -> Result<PictureInput, SvgVisualFailure> {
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
