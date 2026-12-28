//! Untrusted SVG validation and sanitization for provider and plugin icons.
//!
//! Enforces all 8 checks from Paseo's `findSvgIconProblem` contract using a real
//! `wasm32`-clean XML parser (`roxmltree`, DTD disabled) instead of regexes alone,
//! closing bypasses such as `<script/>`, uppercase tags, XML character entities,
//! comments hiding markup, and DTD/entity expansion attacks.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

use nsh_core::prelude::*;
use roxmltree::{Document, Node, ParsingOptions};

use crate::plugin_bundle_cache::compute_sha256_hex;
use crate::slice8_dto::PluginSvgValidationResultDto;

/// Maximum allowed UTF-8 byte length for untrusted inline SVG icons (64 KiB).
pub const PLUGIN_SVG_ICON_MAX_BYTES: usize = 64 * 1024;

/// Maximum number of cached SVG validation outcomes kept in memory.
pub const MAX_SVG_CACHE_ENTRIES: usize = 256;

/// Safe generic placeholder SVG icon returned whenever untrusted markup is rejected.
pub const PLUGIN_SVG_FALLBACK_ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="3"/><circle cx="12" cy="12" r="3"/></svg>"#;

/// Maximum number of XML nodes allowed while parsing an untrusted SVG icon.
const MAX_SVG_NODES: u32 = 4096;

/// SVG XML namespace URI.
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// XLink XML namespace URI.
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// Stateless SVG validation and sanitization helpers exposed to TSX.
#[module]
pub struct SvgIcon;

#[module]
impl SvgIcon {
    /// Validates an untrusted inline SVG string against Lyrel's security rules.
    ///
    /// Rejects oversized documents, non-SVG roots, malformed XML, DTD/entity
    /// declarations, `<script>`, `<foreignObject>`, `<style>`, `on*` event-handler
    /// attributes, `javascript:` URLs, and external `href` / `xlink:href` / `url()`
    /// references.
    pub fn validate(raw: String) -> Result<(), String> {
        validate_svg_icon(&raw)
    }

    /// Validates and re-serializes an untrusted inline SVG string using an explicit
    /// element and attribute whitelist, stripping comments, processing instructions,
    /// and any non-whitelisted markup.
    pub fn sanitize(raw: String) -> Result<String, String> {
        sanitize_svg_icon(&raw)
    }
}

/// Bounded LRU cache keyed by raw content SHA-256 for plugin SVG icon validation.
pub struct PluginSvgCacheCore {
    max_entries: usize,
    entries: HashMap<String, PluginSvgValidationResultDto>,
    order: VecDeque<String>,
}

impl PluginSvgCacheCore {
    /// Creates a new bounded SVG validation cache with capacity `max_entries` (minimum `1`).
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Validates and sanitizes `raw`, returning a cached result on SHA-256 hit or falling
    /// back safely to [`PLUGIN_SVG_FALLBACK_ICON`] when rejected or oversized.
    pub fn validate_and_sanitize(&mut self, raw: &str) -> PluginSvgValidationResultDto {
        let sha256 = compute_sha256_hex(raw.as_bytes());
        if let Some(existing) = self.entries.get(&sha256).cloned() {
            self.touch(&sha256);
            return existing;
        }

        let result = match sanitize_svg_icon(raw) {
            Ok(sanitized_svg) => PluginSvgValidationResultDto {
                valid: true,
                sanitized_svg,
                sha256: sha256.clone(),
                reason: None,
                used_fallback: false,
            },
            Err(reason) => PluginSvgValidationResultDto {
                valid: false,
                sanitized_svg: PLUGIN_SVG_FALLBACK_ICON.to_owned(),
                sha256: sha256.clone(),
                reason: Some(reason),
                used_fallback: true,
            },
        };

        while self.entries.len() >= self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(sha256.clone());
        self.entries.insert(sha256, result.clone());
        result
    }

    /// Removes all cached SVG validation entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    /// Returns the number of cached SVG validation entries currently retained.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.to_owned());
        }
    }
}

fn shared_svg_cache() -> &'static Mutex<PluginSvgCacheCore> {
    static CACHE: OnceLock<Mutex<PluginSvgCacheCore>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(PluginSvgCacheCore::new(MAX_SVG_CACHE_ENTRIES)))
}

/// Content SHA-256 cached SVG icon validator & sanitizer exposed to TSX.
#[module]
pub struct PluginSvgCache;

#[module]
impl PluginSvgCache {
    /// Validates and sanitizes an untrusted plugin SVG icon with bounded SHA-256 caching.
    ///
    /// Never throws/panics: any invalid, DTD, scripted, external-ref, or oversized (`> 64 KiB`)
    /// markup returns `{ valid: false, usedFallback: true, sanitizedSvg: fallbackIcon, reason }`.
    pub fn validate_cached(raw: String) -> PluginSvgValidationResultDto {
        shared_svg_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .validate_and_sanitize(&raw)
    }

    /// Returns the safe generic placeholder SVG markup used on fallback.
    pub fn fallback_icon() -> String {
        PLUGIN_SVG_FALLBACK_ICON.to_owned()
    }

    /// Returns the current number of entries held in the bounded SVG validation cache.
    pub fn size() -> u32 {
        shared_svg_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len() as u32
    }

    /// Clears all entries from the bounded SVG validation cache.
    pub fn clear() {
        shared_svg_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

/// Validates raw untrusted SVG markup against all security rules.
pub fn validate_svg_icon(raw: &str) -> Result<(), String> {
    parse_and_validate(raw).map(|_| ())
}

/// Validates and sanitizes raw untrusted SVG markup into a clean self-contained SVG document.
pub fn sanitize_svg_icon(raw: &str) -> Result<String, String> {
    let doc = parse_and_validate(raw)?;
    let root = doc.root_element();
    let uses_xlink = doc.descendants().filter(|n| n.is_element()).any(|node| {
        node.attributes().any(|attr| {
            attr.name().eq_ignore_ascii_case("href") && attr.namespace() == Some(XLINK_NS)
        })
    });

    let mut out = String::with_capacity(raw.len().min(PLUGIN_SVG_ICON_MAX_BYTES));
    serialize_element(root, true, uses_xlink, &mut out);
    Ok(out)
}

fn parse_and_validate(raw: &str) -> Result<Document<'_>, String> {
    // 1. UTF-8 byte length <= 64 KiB.
    if raw.len() > PLUGIN_SVG_ICON_MAX_BYTES {
        return Err("exceeds 64 KiB".to_owned());
    }

    // Strip optional UTF-8 BOM for leading inspection without altering input offsets.
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim_start();
    if trimmed.is_empty() {
        return Err("not an SVG document".to_owned());
    }

    // 2. Parse with real XML parser (DTD/entity expansion forbidden).
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_SVG_NODES,
        ..ParsingOptions::default()
    };
    let doc = match Document::parse_with_options(raw, options) {
        Ok(doc) => doc,
        Err(err) => {
            if looks_like_non_svg(trimmed) {
                return Err("not an SVG document".to_owned());
            }
            return Err(format!("malformed SVG XML: {err}"));
        }
    };

    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("svg") {
        return Err("not an SVG document".to_owned());
    }

    // Enforce checks 3-8 in exact Paseo `findSvgIconProblem` priority order
    // across the entire parsed document tree.
    let nodes = doc
        .descendants()
        .filter(|n| n.is_element())
        .collect::<Vec<_>>();

    // 3. Reject any <script> element.
    for node in &nodes {
        if node.tag_name().name().eq_ignore_ascii_case("script") {
            return Err("script elements are not allowed".to_owned());
        }
    }

    // 4. Reject any <foreignObject> element.
    for node in &nodes {
        if node.tag_name().name().eq_ignore_ascii_case("foreignobject") {
            return Err("foreignObject elements are not allowed".to_owned());
        }
    }

    // 5. Reject any <style> element.
    for node in &nodes {
        if node.tag_name().name().eq_ignore_ascii_case("style") {
            return Err("style elements are not allowed".to_owned());
        }
    }

    // 6. Reject any event-handler attribute starting with `on` (case-insensitive).
    for node in &nodes {
        for attr in node.attributes() {
            let local = local_name(attr.name());
            if local
                .as_bytes()
                .get(..2)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"on"))
            {
                return Err("event-handler attributes are not allowed".to_owned());
            }
        }
    }

    // 7. Reject any `javascript:` URL in any attribute value (ignoring whitespace/control chars).
    for node in &nodes {
        for attr in node.attributes() {
            if contains_javascript_url(attr.value()) {
                return Err("javascript URLs are not allowed".to_owned());
            }
        }
    }

    // 8. Reject any `href` / `xlink:href` or CSS `url(...)` not referencing a local `#id` fragment.
    for node in &nodes {
        for attr in node.attributes() {
            let local = local_name(attr.name());
            if local.eq_ignore_ascii_case("href") {
                let value = attr.value().trim();
                if !value.starts_with('#') {
                    return Err("external href references are not allowed".to_owned());
                }
            } else if has_external_css_url(attr.value()) {
                return Err("external href references are not allowed".to_owned());
            }
        }
    }

    Ok(doc)
}

fn looks_like_non_svg(trimmed: &str) -> bool {
    let lower_prefix: String = trimmed
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    if lower_prefix.starts_with("<!doctype") || lower_prefix.starts_with("<!entity") {
        return false;
    }
    if lower_prefix.starts_with("<?xml") {
        return false;
    }
    if let Some(rest) = lower_prefix.strip_prefix("<svg")
        && (rest.is_empty()
            || rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/'))
    {
        return false;
    }
    true
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn contains_javascript_url(value: &str) -> bool {
    let compact: String = value
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    compact.contains("javascript:")
}

fn has_external_css_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(idx) = rest.find("url(") {
        let after = &rest[idx + 4..];
        let Some(end) = after.find(')') else {
            return true;
        };
        let target = after[..end]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim();
        if !target.starts_with('#') {
            return true;
        }
        rest = &after[end + 1..];
    }
    false
}

fn canonical_element_name(name: &str) -> Option<&'static str> {
    match local_name(name).to_ascii_lowercase().as_str() {
        "svg" => Some("svg"),
        "g" => Some("g"),
        "path" => Some("path"),
        "circle" => Some("circle"),
        "ellipse" => Some("ellipse"),
        "rect" => Some("rect"),
        "line" => Some("line"),
        "polyline" => Some("polyline"),
        "polygon" => Some("polygon"),
        "defs" => Some("defs"),
        "lineargradient" => Some("linearGradient"),
        "radialgradient" => Some("radialGradient"),
        "stop" => Some("stop"),
        "clippath" => Some("clipPath"),
        "mask" => Some("mask"),
        "use" => Some("use"),
        "symbol" => Some("symbol"),
        "title" => Some("title"),
        "desc" => Some("desc"),
        _ => None,
    }
}

fn canonical_attr_name(name: &str, namespace: Option<&str>) -> Option<&'static str> {
    let local = local_name(name).to_ascii_lowercase();
    match local.as_str() {
        "viewbox" => Some("viewBox"),
        "width" => Some("width"),
        "height" => Some("height"),
        "x" => Some("x"),
        "y" => Some("y"),
        "x1" => Some("x1"),
        "y1" => Some("y1"),
        "x2" => Some("x2"),
        "y2" => Some("y2"),
        "cx" => Some("cx"),
        "cy" => Some("cy"),
        "r" => Some("r"),
        "rx" => Some("rx"),
        "ry" => Some("ry"),
        "dx" => Some("dx"),
        "dy" => Some("dy"),
        "d" => Some("d"),
        "points" => Some("points"),
        "fill" => Some("fill"),
        "fill-rule" => Some("fill-rule"),
        "fill-opacity" => Some("fill-opacity"),
        "stroke" => Some("stroke"),
        "stroke-width" => Some("stroke-width"),
        "stroke-linecap" => Some("stroke-linecap"),
        "stroke-linejoin" => Some("stroke-linejoin"),
        "stroke-miterlimit" => Some("stroke-miterlimit"),
        "stroke-dasharray" => Some("stroke-dasharray"),
        "stroke-dashoffset" => Some("stroke-dashoffset"),
        "stroke-opacity" => Some("stroke-opacity"),
        "opacity" => Some("opacity"),
        "transform" => Some("transform"),
        "clip-rule" => Some("clip-rule"),
        "clip-path" => Some("clip-path"),
        "mask" => Some("mask"),
        "id" => Some("id"),
        "href" if namespace == Some(XLINK_NS) => Some("xlink:href"),
        "href" => Some("href"),
        "offset" => Some("offset"),
        "stop-color" => Some("stop-color"),
        "stop-opacity" => Some("stop-opacity"),
        "gradientunits" => Some("gradientUnits"),
        "gradienttransform" => Some("gradientTransform"),
        "spreadmethod" => Some("spreadMethod"),
        "fx" => Some("fx"),
        "fy" => Some("fy"),
        "preserveaspectratio" => Some("preserveAspectRatio"),
        "role" => Some("role"),
        "color" => Some("color"),
        "vector-effect" => Some("vector-effect"),
        "paint-order" => Some("paint-order"),
        "display" => Some("display"),
        "visibility" => Some("visibility"),
        _ => None,
    }
}

fn serialize_element(node: Node<'_, '_>, is_root: bool, uses_xlink: bool, out: &mut String) {
    let Some(tag) = canonical_element_name(node.tag_name().name()) else {
        // Non-whitelisted wrapper element: drop the wrapper itself and keep safe descendants.
        for child in node.children() {
            if child.is_element() {
                serialize_element(child, false, uses_xlink, out);
            }
        }
        return;
    };

    out.push('<');
    out.push_str(tag);

    if is_root {
        let _ = write!(out, r#" xmlns="{SVG_NS}""#);
        if uses_xlink {
            let _ = write!(out, r#" xmlns:xlink="{XLINK_NS}""#);
        }
    }

    for attr in node.attributes() {
        let Some(name) = canonical_attr_name(attr.name(), attr.namespace()) else {
            continue;
        };
        out.push(' ');
        out.push_str(name);
        out.push_str(r#"=""#);
        push_escaped_xml(attr.value(), out);
        out.push('"');
    }

    let keeps_text = matches!(tag, "title" | "desc");
    let has_child_elements = node.children().any(|c| c.is_element());
    let has_text = keeps_text && node.children().any(|c| c.is_text() && c.text().is_some());

    if !is_root && !has_child_elements && !has_text {
        out.push_str("/>");
        return;
    }

    out.push('>');
    for child in node.children() {
        if child.is_element() {
            serialize_element(child, false, uses_xlink, out);
        } else if keeps_text
            && child.is_text()
            && let Some(text) = child.text()
        {
            push_escaped_xml(text, out);
        }
    }
    let _ = write!(out, "</{tag}>");
}

fn push_escaped_xml(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_svgs() {
        let cases = [
            r#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z" /></svg>"#,
            "\n  <svg viewBox=\"0 0 24 24\"></svg>",
            r##"<svg><defs><path id="mark" d="M0 0h1v1z" /></defs><use href="#mark" /></svg>"##,
            r#"<svg fill="currentColor"><circle cx="12" cy="12" r="4" /></svg>"#,
            r##"<svg viewBox="0 0 24 24" xmlns:xlink="http://www.w3.org/1999/xlink"><defs><linearGradient id="g"><stop offset="0%" stop-color="#000"/><stop offset="100%" stop-color="#fff"/></linearGradient></defs><rect width="24" height="24" fill="url(#g)"/></svg>"##,
        ];

        for svg in cases {
            assert_eq!(validate_svg_icon(svg), Ok(()), "expected valid: {svg}");
            let sanitized = sanitize_svg_icon(svg).expect("expected sanitize ok");
            assert!(sanitized.starts_with("<svg "), "got: {sanitized}");
            assert!(sanitized.ends_with("</svg>"), "got: {sanitized}");
            assert!(
                sanitized.contains(r#"xmlns="http://www.w3.org/2000/svg""#),
                "missing xmlns: {sanitized}"
            );
        }
    }

    #[test]
    fn rejects_non_svg_documents() {
        assert_eq!(
            validate_svg_icon("hello"),
            Err("not an SVG document".to_owned())
        );
        assert_eq!(validate_svg_icon(""), Err("not an SVG document".to_owned()));
        assert_eq!(
            validate_svg_icon("<svgx></svgx>"),
            Err("not an SVG document".to_owned())
        );
        assert_eq!(
            validate_svg_icon("<html><body/></html>"),
            Err("not an SVG document".to_owned())
        );
    }

    #[test]
    fn rejects_script_elements_including_self_closing_and_uppercase() {
        let cases = [
            "<svg><script /></svg>",
            "<svg><script/></svg>",
            "<svg><script>alert(1)</script></svg>",
            "<svg><SCRIPT>alert(1)</SCRIPT></svg>",
            r#"<svg xmlns:s="http://www.w3.org/2000/svg"><s:script/></svg>"#,
        ];

        for svg in cases {
            assert_eq!(
                validate_svg_icon(svg),
                Err("script elements are not allowed".to_owned()),
                "failed for: {svg}"
            );
        }
    }

    #[test]
    fn rejects_foreign_object_and_style_elements() {
        assert_eq!(
            validate_svg_icon("<svg><foreignObject /></svg>"),
            Err("foreignObject elements are not allowed".to_owned())
        );
        assert_eq!(
            validate_svg_icon("<svg><FOREIGNOBJECT/></svg>"),
            Err("foreignObject elements are not allowed".to_owned())
        );
        assert_eq!(
            validate_svg_icon("<svg><style /></svg>"),
            Err("style elements are not allowed".to_owned())
        );
        assert_eq!(
            validate_svg_icon("<svg><STYLE>path{fill:red}</STYLE></svg>"),
            Err("style elements are not allowed".to_owned())
        );
    }

    #[test]
    fn rejects_event_handler_attributes() {
        let cases = [
            r#"<svg><path onclick="run()" /></svg>"#,
            r#"<svg onload="alert(1)"><circle r="4"/></svg>"#,
            r#"<svg><path ONERROR="run()" /></svg>"#,
            r#"<svg><g onpointerenter="x()"/></svg>"#,
        ];

        for svg in cases {
            assert_eq!(
                validate_svg_icon(svg),
                Err("event-handler attributes are not allowed".to_owned()),
                "failed for: {svg}"
            );
        }
    }

    #[test]
    fn rejects_javascript_urls_including_encoded_whitespace() {
        let cases = [
            r#"<svg><a href="javascript:run()" /></svg>"#,
            r#"<svg><a href="JAVASCRIPT:alert(1)" /></svg>"#,
            r#"<svg><a href="java&#x09;script:alert(1)" /></svg>"#,
            r#"<svg><a href="  java&#x0a;script:alert(1)" /></svg>"#,
        ];

        for svg in cases {
            assert_eq!(
                validate_svg_icon(svg),
                Err("javascript URLs are not allowed".to_owned()),
                "failed for: {svg}"
            );
        }
    }

    #[test]
    fn rejects_external_href_and_url_references() {
        let cases = [
            r#"<svg><use href="https://example.com/icon.svg" /></svg>"#,
            r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="icon.png" /></svg>"#,
            r#"<svg><use href="data:image/svg+xml,&lt;svg/&gt;" /></svg>"#,
            r#"<svg><rect width="10" height="10" fill="url(https://evil.com/p.svg#x)" /></svg>"#,
        ];

        for svg in cases {
            assert_eq!(
                validate_svg_icon(svg),
                Err("external href references are not allowed".to_owned()),
                "failed for: {svg}"
            );
        }
    }

    #[test]
    fn rejects_oversized_payload_by_utf8_bytes() {
        let ascii_over = format!("<svg>{}</svg>", " ".repeat(PLUGIN_SVG_ICON_MAX_BYTES));
        assert_eq!(
            validate_svg_icon(&ascii_over),
            Err("exceeds 64 KiB".to_owned())
        );

        let multibyte_over = format!("<svg>{}</svg>", "é".repeat(32 * 1024));
        assert_eq!(
            validate_svg_icon(&multibyte_over),
            Err("exceeds 64 KiB".to_owned())
        );
    }

    #[test]
    fn rejects_malformed_xml_and_dtd_entity_bombs() {
        let cases = [
            "<svg><path",
            "<svg><image xlink:href=icon.png /></svg>",
            r#"<!DOCTYPE svg [<!ENTITY lol "lol"><!ENTITY lol2 "&lol;&lol;">]><svg>&lol2;</svg>"#,
            r#"<!DOCTYPE svg SYSTEM "https://evil.example/evil.dtd"><svg/>"#,
            "<svg></g></svg>",
            r#"<svg><use href="data:image/svg+xml,<svg/>" /></svg>"#,
        ];

        for svg in cases {
            let err = validate_svg_icon(svg).expect_err(&format!("expected error for: {svg}"));
            assert!(
                err.starts_with("malformed SVG XML"),
                "expected malformed SVG XML for {svg}, got: {err}"
            );
        }
    }

    #[test]
    fn sanitize_strips_comments_processing_instructions_and_unsafe_attributes() {
        let raw = r#"<?xml version="1.0" encoding="UTF-8"?>
<svg viewBox="0 0 24 24" data-evil="1">
  <!-- <script>alert(1)</script> -->
  <?target evil?>
  <path d="M1 2h20v20H1z" fill="currentColor" stroke-width="2" />
  <unknownTag foo="bar"><circle cx="12" cy="12" r="3" /></unknownTag>
</svg>"#;

        let sanitized = sanitize_svg_icon(raw).expect("expected clean sanitize");
        assert!(!sanitized.contains("<!--"), "comment leaked: {sanitized}");
        assert!(
            !sanitized.contains("script"),
            "comment payload leaked: {sanitized}"
        );
        assert!(!sanitized.contains("<?"), "pi leaked: {sanitized}");
        assert!(
            !sanitized.contains("data-evil"),
            "non-whitelisted attr leaked: {sanitized}"
        );
        assert!(
            !sanitized.contains("unknownTag"),
            "non-whitelisted tag leaked: {sanitized}"
        );
        assert!(
            sanitized.contains(r#"viewBox="0 0 24 24""#),
            "viewBox lost: {sanitized}"
        );
        assert!(
            sanitized.contains(r#"d="M1 2h20v20H1z""#),
            "path lost: {sanitized}"
        );
        assert!(
            sanitized.contains(r#"stroke-width="2""#),
            "stroke-width lost: {sanitized}"
        );
        assert!(
            sanitized.contains(r#"<circle cx="12" cy="12" r="3"/>"#),
            "safe child lost: {sanitized}"
        );
    }

    #[test]
    fn sanitize_preserves_fragment_xlink_href_with_namespace() {
        let raw = r##"<svg xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 24 24"><defs><path id="p" d="M0 0h10v10z"/></defs><use xlink:href="#p"/></svg>"##;
        let sanitized = sanitize_svg_icon(raw).expect("expected ok");
        assert!(sanitized.contains(r#"xmlns:xlink="http://www.w3.org/1999/xlink""#));
        assert!(sanitized.contains(r##"xlink:href="#p""##));
    }

    #[test]
    fn sanitize_rejects_malicious_svg_with_same_reason_as_validate() {
        let malicious = "<svg><script/></svg>";
        assert_eq!(
            sanitize_svg_icon(malicious),
            validate_svg_icon(malicious).map(|()| String::new())
        );
    }

    #[test]
    fn handles_non_ascii_attribute_names_without_panicking() {
        assert_eq!(validate_svg_icon(r#"<svg 一="x"/>"#), Ok(()));
        let sanitized = sanitize_svg_icon(r#"<svg 一="x"><path d="M0 0h1v1z"/></svg>"#)
            .expect("expected non-ASCII attribute to be stripped safely");
        assert!(
            !sanitized.contains('一'),
            "non-whitelisted non-ASCII attr leaked: {sanitized}"
        );
        assert!(
            sanitized.contains(r#"<path d="M0 0h1v1z"/>"#),
            "safe path child lost: {sanitized}"
        );
    }

    #[test]
    fn svg_cache_caches_by_sha256_falls_back_safely_and_enforces_lru_bound() {
        let mut cache = PluginSvgCacheCore::new(2);
        let valid_a = r#"<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="4"/></svg>"#;
        let bad_script = "<svg><script>alert(1)</script></svg>";
        let valid_b = r#"<svg viewBox="0 0 24 24"><rect width="8" height="8"/></svg>"#;

        let res_a1 = cache.validate_and_sanitize(valid_a);
        assert!(res_a1.valid);
        assert!(!res_a1.used_fallback);
        assert_eq!(res_a1.reason, None);
        assert_eq!(res_a1.sha256, compute_sha256_hex(valid_a.as_bytes()));

        let res_a2 = cache.validate_and_sanitize(valid_a);
        assert_eq!(res_a1, res_a2);
        assert_eq!(cache.len(), 1);

        let res_bad = cache.validate_and_sanitize(bad_script);
        assert!(!res_bad.valid);
        assert!(res_bad.used_fallback);
        assert_eq!(res_bad.sanitized_svg, PLUGIN_SVG_FALLBACK_ICON);
        assert_eq!(
            res_bad.reason.as_deref(),
            Some("script elements are not allowed")
        );
        assert_eq!(cache.len(), 2);

        // Touch valid_a so bad_script becomes least-recently-used and is evicted when valid_b arrives.
        let _ = cache.validate_and_sanitize(valid_a);
        let res_b = cache.validate_and_sanitize(valid_b);
        assert!(res_b.valid);
        assert_eq!(cache.len(), 2);
        assert!(cache.entries.contains_key(&res_a1.sha256));
        assert!(cache.entries.contains_key(&res_b.sha256));
        assert!(!cache.entries.contains_key(&res_bad.sha256));

        // Oversized payload falls back safely without panicking.
        let oversized = format!("<svg>{}</svg>", " ".repeat(PLUGIN_SVG_ICON_MAX_BYTES));
        let res_big = cache.validate_and_sanitize(&oversized);
        assert!(!res_big.valid);
        assert!(res_big.used_fallback);
        assert_eq!(res_big.sanitized_svg, PLUGIN_SVG_FALLBACK_ICON);
        assert_eq!(res_big.reason.as_deref(), Some("exceeds 64 KiB"));
    }
}
