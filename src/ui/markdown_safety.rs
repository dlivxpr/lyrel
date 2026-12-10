//! Shared Markdown AST safety filter for GitHub Insights and TSP `md` surfaces.
//!
//! Pairs `lyrel_insights::github::markdown`'s source sanitizer with a second-pass
//! mdast check wired into `TextView::markdown`: any block whose parsed AST still
//! carries unsafe HTML, remote images, or dangerous link schemes is replaced by
//! its literal Markdown source text.

use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::{MarkdownNode, TextView, markdown_ast};
use gpui_kit::{ParentElement as _, Styled as _, div};
use lyrel_insights::github::markdown;

pub(crate) const UNSAFE_MARKDOWN_BLOCK: &str = "lyrel-unsafe-markdown-block";

/// Controls whether GitHub-hosted attachment images may load remotely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownImagePolicy {
    /// Allow GitHub's own attachment hosts (the reader already contacted GitHub).
    GitHubHostedOnly,
    /// Block every remote image fetch (untrusted terminal TSP surfaces).
    BlockRemote,
}

pub(crate) fn sanitize_markdown(source: &str, image_label: &str) -> String {
    markdown::sanitize(source, image_label)
}

pub(crate) fn is_safe_link_target(url: &str) -> bool {
    markdown::is_safe_target(url)
}

pub(crate) fn markdown_ast_is_safe(node: &markdown_ast::Node, images: MarkdownImagePolicy) -> bool {
    use markdown_ast::Node;
    let safe_here = match node {
        Node::Image(img) => match images {
            MarkdownImagePolicy::GitHubHostedOnly => markdown::is_github_hosted(&img.url),
            MarkdownImagePolicy::BlockRemote => false,
        },
        Node::ImageReference(_) => false,
        Node::Link(link) => markdown::is_safe_target(&link.url),
        Node::Definition(def) => markdown::is_safe_target(&def.url),
        Node::Html(html) => html_fragment_is_safe(&html.value),
        _ => true,
    };
    safe_here
        && node.children().is_none_or(|children| {
            children
                .iter()
                .all(|child| markdown_ast_is_safe(child, images))
        })
}

/// Extends `lyrel_insights::github::markdown::html_is_safe` to reject active
/// content, embedded documents, form controls, remote-loading attributes, and
/// inline event handlers. Safe formatting tags (`<b>`, `<details>`, `<a href>`,
/// tables, headings) remain allowed.
pub(crate) fn html_fragment_is_safe(html: &str) -> bool {
    if !markdown::html_is_safe(html) {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    const FORBIDDEN_TAGS: &[&str] = &[
        "script",
        "style",
        "iframe",
        "frame",
        "frameset",
        "object",
        "embed",
        "applet",
        "form",
        "input",
        "textarea",
        "select",
        "option",
        "button",
        "video",
        "audio",
        "source",
        "track",
        "svg",
        "math",
        "link",
        "meta",
        "base",
        "template",
        "noscript",
        "canvas",
        "portal",
        "fencedframe",
    ];
    if FORBIDDEN_TAGS
        .iter()
        .any(|tag| lower.contains(&format!("<{tag}")) || lower.contains(&format!("</{tag}")))
    {
        return false;
    }
    if lower.contains("srcdoc")
        || lower.contains("srcset")
        || lower.contains("poster")
        || lower.contains("background")
    {
        return false;
    }
    !has_event_handler_attribute(html)
}

fn has_event_handler_attribute(html: &str) -> bool {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        i += 1;
        if i < bytes.len() && bytes[i] == b'/' {
            i += 1;
        }
        if i >= bytes.len() || !bytes[i].is_ascii_alphabetic() {
            continue;
        }
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        while i < bytes.len() && bytes[i] != b'>' {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b'>' {
                break;
            }
            let start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            if start == i {
                i += 1;
                continue;
            }
            let name = &html[start..i];
            if name.len() > 2 && name[..2].eq_ignore_ascii_case("on") {
                return true;
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    while i < bytes.len() && bytes[i] != quote {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                } else {
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                }
            }
        }
    }
    false
}

/// Installs the AST second-pass check and literal-source fallback renderer on a `TextView`.
pub(crate) fn with_markdown_safety(view: TextView, images: MarkdownImagePolicy) -> TextView {
    view.markdown_block_parser(move |node, parse| {
        (!markdown_ast_is_safe(node, images)).then(|| {
            let text = parse.node_source(node).unwrap_or_default().to_string();
            MarkdownNode::new(UNSAFE_MARKDOWN_BLOCK, text.clone()).text(text)
        })
    })
    .markdown_block_renderer(UNSAFE_MARKDOWN_BLOCK, |node, _window, cx| {
        let text = node.data::<String>().cloned().unwrap_or_default();
        div()
            .text_color(cx.theme().muted_foreground)
            .whitespace_normal()
            .child(text.clone())
            .test_text(text)
    })
}

/// Blocks all remote image resolution for untrusted Markdown surfaces.
pub(crate) fn block_remote_images(_: &gpui_kit::SharedUri) -> gpui_kit::ImageSource {
    gpui_kit::ImageSource::Custom(std::sync::Arc::new(|_, _| None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support;
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Render, TestAppContext, VisualTestContext, Window,
    };

    fn html_node(value: &str) -> markdown_ast::Node {
        markdown_ast::Node::Html(markdown_ast::Html {
            value: value.to_owned(),
            position: None,
        })
    }

    fn image_node(url: &str) -> markdown_ast::Node {
        markdown_ast::Node::Image(markdown_ast::Image {
            url: url.to_owned(),
            alt: "alt".to_owned(),
            title: None,
            position: None,
        })
    }

    #[test]
    fn html_fragment_safety_blocks_active_content_and_handlers() {
        for safe in [
            "<b>bold</b>",
            "<details><summary>More</summary>body</details>",
            r#"<a href="https://example.com">link</a>"#,
            "<table><tr><td>cell</td></tr></table>",
            "plain text",
        ] {
            assert!(html_fragment_is_safe(safe), "expected safe: {safe}");
        }
        for unsafe_html in [
            "<script>alert(1)</script>",
            "<style>body{display:none}</style>",
            r#"<iframe src="https://evil.example"></iframe>"#,
            r#"<img src="https://evil.example/x.png">"#,
            r#"<div onclick="alert(1)">click</div>"#,
            r#"<img src=x onerror=alert(1)>"#,
            r#"<video poster="https://evil.example/p.jpg"></video>"#,
            r#"<div srcdoc="<script>alert(1)</script>"></div>"#,
            r#"<a href="javascript:alert(1)">x</a>"#,
            r#"<a href="file:///etc/passwd">x</a>"#,
        ] {
            assert!(
                !html_fragment_is_safe(unsafe_html),
                "expected unsafe: {unsafe_html}"
            );
        }
    }

    #[test]
    fn ast_filter_applies_image_policy_recursively() {
        let pasted = "https://github.com/user-attachments/assets/352d14e0-d11c";
        let paragraph = |child| {
            markdown_ast::Node::Paragraph(markdown_ast::Paragraph {
                children: vec![child],
                position: None,
            })
        };
        assert!(markdown_ast_is_safe(
            &paragraph(image_node(pasted)),
            MarkdownImagePolicy::GitHubHostedOnly
        ));
        assert!(!markdown_ast_is_safe(
            &paragraph(image_node(pasted)),
            MarkdownImagePolicy::BlockRemote
        ));
        assert!(!markdown_ast_is_safe(
            &paragraph(html_node("<a\nhref=\"javascript:alert(1)\">x</a>")),
            MarkdownImagePolicy::BlockRemote
        ));
    }

    struct MarkdownHarness(String);

    impl Render for MarkdownHarness {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let safe = sanitize_markdown(&self.0, "image");
            let view = TextView::markdown("test-md", safe)
                .scrollable(false)
                .image_source(block_remote_images);
            with_markdown_safety(view, MarkdownImagePolicy::BlockRemote)
        }
    }

    #[gpui_kit::test]
    fn text_view_renders_unsafe_html_literally_and_blocks_images(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|_| {
                MarkdownHarness(
                    "Hello <script>alert(1)</script> world\n\n![x](https://evil.example/x.png)"
                        .to_owned(),
                )
            });
            Root::new(view, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        let texts = vcx.update(|window, cx| {
            window.render_frame(cx);
            test_support::texts(window)
                .into_iter()
                .map(|t| (t.text().to_owned(), t.is_alternative()))
                .collect::<Vec<_>>()
        });
        let joined = texts
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("<script>alert(1)</script>"), "{joined}");
        assert!(texts.iter().all(|(_, alt)| !alt));
    }
}
