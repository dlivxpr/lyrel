use std::collections::HashMap;

use resvg::tiny_skia::Transform;
use resvg::usvg::{self, roxmltree};

use super::{MAX_XML_NODES, SvgVisualFailure, svg_element};

const MAX_DEPTH: u32 = 64;
const MAX_INTERMEDIATE_PIXELS: f32 = 16_000_000.;
/// usvg shapes every character into glyph paths inside `Tree::from_xmltree`,
/// before the tree budget can run. Character data is the glyph count, so it
/// is capped at the XML stage, well below a pathological million-glyph text.
const MAX_TEXT_CHARS: usize = 64 * 1024;
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

pub(super) fn check_source(xml: &roxmltree::Document<'_>) -> Result<(), SvgVisualFailure> {
    let mut includes = false;
    let mut text_chars = 0usize;
    for node in xml.descendants() {
        if node.is_text() {
            text_chars += node.text().map_or(0, str::len);
            if text_chars > MAX_TEXT_CHARS {
                return Err(SvgVisualFailure::SafetyLimit);
            }
            continue;
        }
        if !node.is_element() {
            continue;
        }
        // usvg calls its data resolver after decoding the data URL.
        if (svg_element(node, "image") || svg_element(node, "feImage"))
            && node.attributes().any(|attr| {
                attr.name() == "href"
                    && matches!(attr.namespace(), None | Some(XLINK_NS))
                    && !attr.value().trim().starts_with('#')
            })
        {
            return Err(SvgVisualFailure::ExternalReference);
        }
        includes |= svg_element(node, "use");
    }
    let mut ids = HashMap::new();
    if includes {
        for node in xml.descendants() {
            if let Some(id) = node.attribute("id") {
                ids.entry(id).or_insert(node);
            }
        }
    }
    let mut remaining = MAX_XML_NODES;
    check_expansion(xml.root_element(), &ids, 0, &mut remaining)
}

fn check_expansion<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    ids: &HashMap<&str, roxmltree::Node<'a, 'input>>,
    depth: u32,
    remaining: &mut u32,
) -> Result<(), SvgVisualFailure> {
    if depth > MAX_DEPTH || *remaining == 0 {
        return Err(SvgVisualFailure::SafetyLimit);
    }
    *remaining -= 1;
    for child in node.children().filter(roxmltree::Node::is_element) {
        check_expansion(child, ids, depth + 1, remaining)?;
    }
    if svg_element(node, "use")
        && let Some(id) = node
            .attribute("href")
            .or_else(|| node.attribute((XLINK_NS, "href")))
            .and_then(|href| href.trim().strip_prefix('#'))
        && let Some(&target) = ids.get(id)
    {
        check_expansion(target, ids, depth + 1, remaining)?;
    }
    Ok(())
}

pub(super) fn check_tree(tree: &usvg::Tree) -> Result<(), SvgVisualFailure> {
    RenderBudget {
        nodes: MAX_XML_NODES,
        pixels: MAX_INTERMEDIATE_PIXELS,
    }
    .group(tree.root(), Transform::identity(), 0)
}

struct RenderBudget {
    nodes: u32,
    pixels: f32,
}

impl RenderBudget {
    fn charge(&mut self, width: f32, height: f32, planes: usize) -> Result<(), SvgVisualFailure> {
        let pixels = (width.ceil() + 4.) * (height.ceil() + 4.) * planes as f32;
        if !pixels.is_finite() || pixels > self.pixels {
            return Err(SvgVisualFailure::SafetyLimit);
        }
        self.pixels -= pixels;
        Ok(())
    }

    fn group(
        &mut self,
        group: &usvg::Group,
        transform: Transform,
        depth: u32,
    ) -> Result<(), SvgVisualFailure> {
        if depth > MAX_DEPTH {
            return Err(SvgVisualFailure::SafetyLimit);
        }
        let transform = transform.pre_concat(group.transform());
        if group.should_isolate()
            && let Some(bounds) = group.layer_bounding_box()
        {
            let (sx, sy) = transform.get_scale();
            let primitives: usize = group.filters().iter().map(|f| f.primitives().len()).sum();
            // Reserve scratch planes for layer compositing, clip/mask and filters.
            self.charge(
                bounds.width() * sx,
                bounds.height() * sy,
                4 + 4 * primitives,
            )?;
        }
        for node in group.children() {
            self.nodes = self
                .nodes
                .checked_sub(1)
                .ok_or(SvgVisualFailure::SafetyLimit)?;
            match node {
                usvg::Node::Group(group) => {
                    self.group(group, transform, depth + 1)?;
                    let mut result = Ok(());
                    node.subroots(|root| {
                        result = result.and_then(|()| self.group(root, transform, depth + 1));
                    });
                    result?;
                }
                usvg::Node::Text(text) => self.group(text.flattened(), transform, depth + 1)?,
                usvg::Node::Path(path) => {
                    let paints = [
                        path.fill().map(usvg::Fill::paint),
                        path.stroke().map(usvg::Stroke::paint),
                    ];
                    for paint in paints.into_iter().flatten() {
                        if let usvg::Paint::Pattern(pattern) = paint {
                            // The tile itself is not clipped to the destination canvas.
                            let (sx, sy) = transform.pre_concat(pattern.transform()).get_scale();
                            let rect = pattern.rect();
                            self.charge(rect.width() * sx, rect.height() * sy, 1)?;
                            self.group(pattern.root(), Transform::from_scale(sx, sy), depth + 1)?;
                        }
                    }
                }
                usvg::Node::Image(_) => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_beyond_the_glyph_budget_is_refused_before_layout() {
        let text = "glyph".repeat(20_000);
        let source = format!("<svg xmlns='http://www.w3.org/2000/svg'><text>{text}</text></svg>");
        let xml = roxmltree::Document::parse(&source).unwrap();
        assert_eq!(check_source(&xml), Err(SvgVisualFailure::SafetyLimit));

        let source = format!(
            "<svg xmlns='http://www.w3.org/2000/svg'><text>{}</text></svg>",
            "ok".repeat(100)
        );
        let xml = roxmltree::Document::parse(&source).unwrap();
        assert!(check_source(&xml).is_ok());
    }
}
