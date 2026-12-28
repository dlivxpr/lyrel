//! Strict overview Markdown sanitizer for uninstalled plugins and external Open Registries.
//!
//! Security guarantees:
//! - Strips ALL raw HTML comments, dangerous element blocks (`<script>`, `<style>`, `<iframe>`,
//!   `<object>`, `<embed>`, `<svg>`, `<math>`, `<template>`, `<noscript>`, `<form>`, etc.)
//!   including their inner contents, and all remaining raw HTML tags (removing `on*` event
//!   handlers, inline styles, raw `<img>` / `<a>` elements, etc.).
//! - Allows ONLY absolute `https://` URLs in Markdown links, images, autolinks, and reference
//!   link definitions.
//! - Hard-rejects relative URLs (`/path`, `./a`, `../b`, `doc.md`), protocol-relative URLs
//!   (`//evil.example`), `http://`, `javascript:`, `data:`, `file:`, `vbscript:`, `mailto:`,
//!   and entity-obfuscated schemes by stripping the URL (rendering plain text safely).

use url::Url;

/// Elements whose opening tag, inner content, and closing tag are stripped completely.
const DANGEROUS_CONTAINER_TAGS: &[&str] = &[
    "script", "style", "iframe", "object", "embed", "svg", "math", "template", "noscript", "head",
    "textarea", "title", "select", "form", "applet", "frame", "frameset", "base", "link", "meta",
];

/// Maximum input size accepted before truncation guard (256 KiB).
pub const MAX_OVERVIEW_MARKDOWN_BYTES: usize = 256 * 1024;

/// Sanitizes untrusted overview Markdown from local unverified directories or Open Registries.
pub fn sanitize_overview_markdown(raw: &str) -> String {
    let bounded = truncate_utf8_boundary(raw, MAX_OVERVIEW_MARKDOWN_BYTES);
    let normalized = bounded
        .replace('\0', "")
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let no_html = strip_raw_html(&normalized);
    let mut sanitized_lines = Vec::new();

    for line in no_html.split('\n') {
        if let Some(ref_def) = sanitize_reference_definition(line) {
            match ref_def {
                RefDefOutcome::Keep(clean) => sanitized_lines.push(clean),
                RefDefOutcome::Drop => continue,
            }
        } else {
            sanitized_lines.push(sanitize_inline_links(line));
        }
    }

    collapse_blank_lines(&sanitized_lines.join("\n"))
}

/// Returns a canonicalized `https://` URL string iff `raw` is a strict absolute HTTPS URL.
///
/// Rejects relative paths, protocol-relative URLs (`//...`), `http://`, `javascript:`, `data:`,
/// `file:`, `vbscript:`, control characters, embedded whitespace, backslashes, and entity tricks.
pub fn validate_overview_https_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    // Strict prefix check prevents entity-encoded schemes (`&#x6a;avascript:`), relative paths,
    // protocol-relative `//host`, `http://`, `javascript:`, `data:`, `file:`, `vbscript:`.
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    Some(parsed.to_string())
}

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

fn strip_raw_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // 1. HTML comment: <!-- ... -->
        if input[i..].starts_with("<!--") {
            if let Some(end_rel) = input[i + 4..].find("-->") {
                i += 4 + end_rel + 3;
            } else {
                // Unclosed comment: discard the remainder.
                break;
            }
            continue;
        }

        // 2. Autolink: <https://...> -> converted to safe Markdown link; other schemes stripped.
        if let Some((autolink, consumed)) = parse_angle_autolink(&input[i..]) {
            if let Some(safe_url) = validate_overview_https_url(autolink) {
                out.push('[');
                out.push_str(&safe_url);
                out.push_str("](");
                out.push_str(&safe_url);
                out.push(')');
            }
            i += consumed;
            continue;
        }

        // 3. Dangerous container element (strip opening tag, body, and closing tag).
        if let Some(tag_name) = match_opening_tag_name(&input[i..]) {
            let tag_lower = tag_name.to_ascii_lowercase();
            if DANGEROUS_CONTAINER_TAGS.contains(&tag_lower.as_str()) {
                let open_end = find_tag_end(&input[i..]);
                let Some(open_len) = open_end else {
                    // Unclosed dangerous opening tag: drop rest of input.
                    break;
                };
                let open_slice = &input[i..i + open_len];
                let self_closing = open_slice.trim_end().ends_with("/>");
                i += open_len;
                if !self_closing {
                    i = skip_until_closing_tag(input, i, &tag_lower);
                }
                continue;
            }
        }

        // 4. Any other raw HTML tag / declaration / processing instruction (`<tag>`, `</tag>`, `<!...>`, `<?...>`).
        if is_html_tag_start(&input[i..]) {
            if let Some(tag_len) = find_tag_end(&input[i..]) {
                i += tag_len;
            } else {
                // Unclosed tag-like fragment (e.g. `<img src=x onerror=alert(1)`): drop remainder of line.
                if let Some(nl) = input[i..].find('\n') {
                    i += nl;
                } else {
                    break;
                }
            }
            continue;
        }

        // 5. Benign prose `<` (e.g. `x < 5`).
        out.push('<');
        i += 1;
    }

    out
}

fn is_html_tag_start(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'<' {
        return false;
    }
    let second = bytes[1];
    second.is_ascii_alphabetic() || second == b'/' || second == b'!' || second == b'?'
}

fn match_opening_tag_name(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'<' || !bytes[1].is_ascii_alphabetic() {
        return None;
    }
    let mut end = 2;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-' || bytes[end] == b':')
    {
        end += 1;
    }
    // Must be followed by whitespace, `/`, or `>`.
    if end < bytes.len()
        && !(bytes[end].is_ascii_whitespace() || bytes[end] == b'/' || bytes[end] == b'>')
    {
        return None;
    }
    Some(&s[1..end])
}

fn find_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i + 1),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn skip_until_closing_tag(input: &str, start: usize, tag_lower: &str) -> usize {
    let bytes = input.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'/'
            && let Some(end_name_rel) = input[i + 2..].find(|c: char| !c.is_ascii_alphanumeric())
        {
            let name = &input[i + 2..i + 2 + end_name_rel];
            if name.eq_ignore_ascii_case(tag_lower)
                && let Some(close_len) = find_tag_end(&input[i..])
            {
                return i + close_len;
            }
        }
        i += 1;
    }
    input.len()
}

fn parse_angle_autolink(s: &str) -> Option<(&str, usize)> {
    let rest = s.strip_prefix('<')?;
    let end = rest.find('>')?;
    let inner = &rest[..end];
    if inner.contains('\n') || inner.contains(' ') || inner.contains('\t') {
        return None;
    }
    let colon = inner.find(':')?;
    let scheme = &inner[..colon];
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
    {
        return None;
    }
    Some((inner, end + 2))
}

enum RefDefOutcome {
    Keep(String),
    Drop,
}

/// Detects Markdown reference-style link definitions: `[id]: url` (with optional leading spaces).
fn sanitize_reference_definition(line: &str) -> Option<RefDefOutcome> {
    let leading_len = line.len() - line.trim_start_matches(' ').len();
    if leading_len > 3 {
        return None;
    }
    let rest = &line[leading_len..];
    if !rest.starts_with('[') {
        return None;
    }
    let close_idx = rest.find("]:")?;
    let label = &rest[1..close_idx];
    if label.is_empty() || label.contains('[') {
        return None;
    }
    let after_colon = rest[close_idx + 2..].trim();
    if after_colon.is_empty() {
        return Some(RefDefOutcome::Drop);
    }
    let raw_url = extract_destination_token(after_colon);
    match validate_overview_https_url(raw_url) {
        Some(safe_url) => Some(RefDefOutcome::Keep(format!(
            "{}[{}]: {}",
            &line[..leading_len],
            label,
            safe_url
        ))),
        None => Some(RefDefOutcome::Drop),
    }
}

fn extract_destination_token(s: &str) -> &str {
    let trimmed = s.trim_start();
    if let Some(after_lt) = trimmed.strip_prefix('<') {
        if let Some(gt) = after_lt.find('>') {
            return &after_lt[..gt];
        }
        return after_lt;
    }
    trimmed
        .split(|c: char| c.is_ascii_whitespace())
        .next()
        .unwrap_or("")
}

fn sanitize_inline_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let is_image = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        let is_link = bytes[i] == b'[';

        if !is_image && !is_link {
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        let bracket_start = if is_image { i + 1 } else { i };
        if let Some(bracket_end) = find_matching_bracket(line, bracket_start)
            && bracket_end + 1 < bytes.len()
            && bytes[bracket_end + 1] == b'('
            && let Some(paren_end) = find_matching_paren(line, bracket_end + 1)
        {
            let label = &line[bracket_start + 1..bracket_end];
            let target_raw = &line[bracket_end + 2..paren_end];
            let clean_label = sanitize_inline_links(label);
            let url_token = extract_destination_token(target_raw);

            if let Some(safe_url) = validate_overview_https_url(url_token) {
                if is_image {
                    out.push('!');
                }
                out.push('[');
                out.push_str(&clean_label);
                out.push_str("](");
                out.push_str(&safe_url);
                out.push(')');
            } else {
                // Hard-reject unsafe URLs: render plain label/alt text with link completely stripped.
                out.push_str(&clean_label);
            }
            i = paren_end + 1;
            continue;
        }

        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn find_matching_bracket(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_idx;
    let mut in_angle = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'<' if depth == 1 => in_angle = true,
            b'>' if in_angle => in_angle = false,
            b'(' if !in_angle => depth += 1,
            b')' if !in_angle => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = Vec::new();
    let mut blank_run = 0usize;
    for line in input.split('\n') {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                out.push("");
            }
        } else {
            blank_run = 0;
            out.push(line);
        }
    }
    out.join("\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_raw_html_comments_scripts_styles_iframes_and_event_handlers() {
        let input = "\
# Plugin Title

<!-- secret comment -->
<script>alert('xss')</script>
<style>body { display: none; }</style>
<iframe src=\"https://evil.example\">fallback</iframe>
<img src=\"x\" onerror=\"alert(1)\">
<div onclick=\"steal()\">Hello <b>World</b></div>
<svg onload=\"alert(2)\"><script>evil()</script></svg>
Safe paragraph with x < 5 comparison.
";
        let out = sanitize_overview_markdown(input);
        assert!(out.contains("# Plugin Title"));
        assert!(out.contains("Hello World"));
        assert!(out.contains("x < 5"));
        assert!(!out.contains("<!--"));
        assert!(!out.contains("<script"));
        assert!(!out.contains("alert("));
        assert!(!out.contains("<style"));
        assert!(!out.contains("<iframe"));
        assert!(!out.contains("<img"));
        assert!(!out.contains("onerror"));
        assert!(!out.contains("onclick"));
        assert!(!out.contains("onload"));
        assert!(!out.contains("<div"));
        assert!(!out.contains("<svg"));
        assert!(!out.contains("<b>"));
    }

    #[test]
    fn preserves_only_absolute_https_links_and_images() {
        let input = "\
[Safe Docs](https://docs.lyrel.dev/guide)
[Safe Img](https://cdn.lyrel.dev/icon.png)
![Banner](https://cdn.lyrel.dev/banner.png)
[HTTP](http://insecure.example/a)
[JS](javascript:alert(1))
[Data](data:text/html,<script>alert(1)</script>)
[File](file:///etc/passwd)
[VB](vbscript:msgbox(1))
[RelSlash](/docs/local)
[RelDot](./local.md)
[RelParent](../secret.md)
[RelBare](guide/intro.md)
[ProtoRel](//evil.example/payload)
[Entity](&#x6a;avascript:alert(1))
![BadImg](http://evil.example/x.png)
<https://auto.lyrel.dev/path>
<javascript:alert(9)>
<http://insecure-auto.example>
";
        let out = sanitize_overview_markdown(input);
        assert!(out.contains("[Safe Docs](https://docs.lyrel.dev/guide)"));
        assert!(out.contains("[Safe Img](https://cdn.lyrel.dev/icon.png)"));
        assert!(out.contains("![Banner](https://cdn.lyrel.dev/banner.png)"));
        assert!(out.contains("[https://auto.lyrel.dev/path](https://auto.lyrel.dev/path)"));

        // Plain labels kept, dangerous destinations completely stripped.
        assert!(out.contains("HTTP"));
        assert!(out.contains("JS"));
        assert!(out.contains("Data"));
        assert!(out.contains("File"));
        assert!(out.contains("VB"));
        assert!(out.contains("RelSlash"));
        assert!(out.contains("RelDot"));
        assert!(out.contains("RelParent"));
        assert!(out.contains("RelBare"));
        assert!(out.contains("ProtoRel"));
        assert!(out.contains("Entity"));
        assert!(out.contains("BadImg"));

        for forbidden in [
            "http://",
            "javascript:",
            "data:",
            "file:",
            "vbscript:",
            "/docs/local",
            "./local.md",
            "../secret.md",
            "guide/intro.md",
            "//evil.example",
            "&#x6a;",
        ] {
            assert!(
                !out.contains(forbidden),
                "sanitized output leaked forbidden token '{forbidden}':\n{out}"
            );
        }
    }

    #[test]
    fn filters_reference_link_definitions() {
        let input = "\
Read [docs][safe] or [trap][evil].

[safe]: https://example.com/docs
[evil]: javascript:alert(1)
[rel]: ./relative/file
[http]: http://example.com/insecure
";
        let out = sanitize_overview_markdown(input);
        assert!(out.contains("[safe]: https://example.com/docs"));
        assert!(!out.contains("[evil]:"));
        assert!(!out.contains("[rel]:"));
        assert!(!out.contains("[http]:"));
    }

    #[test]
    fn rejects_unclosed_script_and_img_tags() {
        let input = "Before\n<script>alert(1)";
        let out = sanitize_overview_markdown(input);
        assert_eq!(out, "Before");

        let input2 = "Safe\n<img src=x onerror=alert(1)\nAfter";
        let out2 = sanitize_overview_markdown(input2);
        assert!(out2.contains("Safe"));
        assert!(out2.contains("After"));
        assert!(!out2.contains("onerror"));
        assert!(!out2.contains("<img"));
    }
}
