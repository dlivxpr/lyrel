//! Strict URI-scheme routing for TSP `actions.open` and Markdown links, plus
//! native `actions.copy` affordances.
//!
//! Security boundary (ADR-0010 / ADR-0017):
//! - `http://` and `https://` open in the **System Browser** on explicit click
//!   (with the full target URL in the hover tooltip).
//! - Local/workspace paths (bare `path` or local `file://` URIs) open inside
//!   Lyrel's workbench as a Block via [`OpenPathSink`]. Untrusted TSP paths
//!   NEVER reach `crate::ui::open_external_path` (no OS shell/`explorer`).
//! - Every other scheme (`javascript:`, `data:`, `mailto:`, `vbscript:`,
//!   `blob:`, remote `file://` hosts, …) is silently and safely rejected.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::{Sizable as _, clipboard::Clipboard, tooltip::Tooltip};
use gpui_kit::{
    App, ClickEvent, CursorStyle, ElementId, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, rems,
};
use lyrel_foundation::core::web::{WebRoute, classify};
use lyrel_ui_base::external_link::{ExternalLinkSource, extract_scheme, open_external_link};
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_ui_base::notification_history::{Notification, NotificationWindowExt as _};
use serde_json::Value;

use super::RenderCtx;
use super::interactions::extract_node_action;
use super::menu::raw_node_source;
use super::store::{OpenPathSink, RenderedNode};

/// Pure routing decision for an untrusted TSP link or path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TspLinkTarget {
    /// Valid `http://` or `https://` URL with an authority → System Browser.
    Web(String),
    /// Local/workspace path (`path` or local `file://`) → workbench Block.
    WorkspacePath(PathBuf),
    /// Unsupported or dangerous scheme / malformed target → reject silently.
    Rejected,
}

/// Classifies `raw` strictly by URI scheme, resolving relative workspace
/// paths against `cwd` and refusing remote `file://` hosts (SMB/NTLM risk).
pub(crate) fn classify_tsp_link(raw: &str, cwd: Option<&Path>) -> TspLinkTarget {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return TspLinkTarget::Rejected;
    }
    match extract_scheme(trimmed).as_deref() {
        Some("http" | "https") => {
            if classify(trimmed) == WebRoute::Load {
                TspLinkTarget::Web(trimmed.to_owned())
            } else {
                TspLinkTarget::Rejected
            }
        }
        Some("file") => {
            let Ok(url) = url::Url::parse(trimmed) else {
                return TspLinkTarget::Rejected;
            };
            if !matches!(url.host_str(), None | Some("") | Some("localhost")) {
                return TspLinkTarget::Rejected;
            }
            match url.to_file_path() {
                Ok(path) if !path.as_os_str().is_empty() => TspLinkTarget::WorkspacePath(path),
                _ => {
                    let decoded = percent_encoding::percent_decode_str(url.path())
                        .decode_utf8()
                        .ok();
                    let Some(decoded) = decoded.filter(|p| !p.contains('\0')) else {
                        return TspLinkTarget::Rejected;
                    };
                    let path = PathBuf::from(decoded.as_ref());
                    if path.as_os_str().is_empty() {
                        TspLinkTarget::Rejected
                    } else {
                        TspLinkTarget::WorkspacePath(path)
                    }
                }
            }
        }
        Some(_) => TspLinkTarget::Rejected,
        None => {
            if trimmed.contains("://") {
                return TspLinkTarget::Rejected;
            }
            // Reject UNC network shares (`\\server\share`, `\\?\UNC\...`,
            // `//server/share`) so untrusted TSP nodes cannot trigger SMB
            // authentication; allow only local extended-length drive paths.
            if trimmed.starts_with("//") {
                return TspLinkTarget::Rejected;
            }
            if let Some(rest) = trimmed.strip_prefix(r"\\") {
                let bytes = rest.as_bytes();
                let is_local_drive = rest.len() >= 6
                    && rest.starts_with(r"?\")
                    && bytes[2].is_ascii_alphabetic()
                    && bytes[3] == b':'
                    && (bytes[4] == b'\\' || bytes[4] == b'/');
                if !is_local_drive {
                    return TspLinkTarget::Rejected;
                }
            }
            let path = PathBuf::from(trimmed);
            let resolved = match cwd {
                Some(dir) if path.is_relative() => dir.join(path),
                _ => path,
            };
            if resolved.as_os_str().is_empty() {
                TspLinkTarget::Rejected
            } else {
                TspLinkTarget::WorkspacePath(resolved)
            }
        }
    }
}

/// Resolves the explicit open target of a node from `actions.open` (or an
/// `actions.click: "open"` paired with `href`).
pub(crate) fn resolve_node_open(
    node: &RenderedNode,
    cwd: Option<&Path>,
) -> Option<(String, TspLinkTarget)> {
    let actions = node.p.get("actions").and_then(|a| a.as_object());
    let raw_open = actions
        .and_then(|a| a.get("open"))
        .and_then(Value::as_str)
        .or_else(|| {
            (actions.and_then(|a| a.get("click")).and_then(Value::as_str) == Some("open"))
                .then(|| node.p.get("href").and_then(Value::as_str))
                .flatten()
        })?;
    let target_str = if raw_open == "open" || raw_open == "href" {
        node.p
            .get("href")
            .or_else(|| node.p.get("url"))
            .or_else(|| node.p.get("path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    } else if let Some(rest) = raw_open.strip_prefix("open=") {
        rest
    } else {
        raw_open
    };
    if target_str.trim().is_empty() {
        return None;
    }
    let classified = classify_tsp_link(target_str, cwd);
    Some((target_str.to_owned(), classified))
}

/// Executes a classified TSP open action on explicit user click.
pub(crate) fn execute_tsp_open(
    target: &TspLinkTarget,
    on_open_path: Option<&OpenPathSink>,
    window: &mut Window,
    cx: &mut App,
) {
    match target {
        TspLinkTarget::Web(url) => {
            open_external_link(url, ExternalLinkSource::Terminal, window, cx);
        }
        TspLinkTarget::WorkspacePath(path) => {
            if let Some(sink) = on_open_path {
                sink(path.clone(), window, cx);
            }
        }
        TspLinkTarget::Rejected => {}
    }
}

pub(crate) fn open_tooltip(raw: &str, target: &TspLinkTarget) -> Option<String> {
    match target {
        TspLinkTarget::Web(url) => Some(format!("{}\n{url}", t(L10nKey::BrowserOpenExternal))),
        TspLinkTarget::WorkspacePath(path) => Some(path.to_string_lossy().into_owned()),
        TspLinkTarget::Rejected => {
            if raw.is_empty() {
                None
            } else {
                Some(raw.to_owned())
            }
        }
    }
}

/// Wires `actions.open` (and `href` + `actions.click: "open"`) onto a TSP
/// node's element. Only external web links receive a pointing-hand cursor.
pub(super) fn with_safe_open<E>(el: E, node: &RenderedNode, ctx: &RenderCtx<'_>) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    if !ctx.controlling {
        return el;
    }
    let Some((_, target)) = resolve_node_open(node, ctx.env.cwd.as_deref()) else {
        return el;
    };
    if matches!(target, TspLinkTarget::Rejected) {
        return el;
    }
    let on_open_path = ctx.env.on_open_path.clone();
    let mut el = apply_link_affordances(el, node, ctx);
    el = el.on_click(move |event: &ClickEvent, window, cx| {
        if event.click_count() >= 2 {
            return;
        }
        cx.stop_propagation();
        execute_tsp_open(&target, on_open_path.as_ref(), window, cx);
    });
    el
}

fn apply_link_affordances<E>(mut el: E, node: &RenderedNode, ctx: &RenderCtx<'_>) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    let Some((raw, target)) = resolve_node_open(node, ctx.env.cwd.as_deref()) else {
        return el;
    };
    if let Some(tip) = open_tooltip(&raw, &target) {
        el = el.tooltip(move |window, cx| build_link_tooltip(&tip, window, cx));
    }
    if matches!(target, TspLinkTarget::Web(_)) {
        el = el.cursor(CursorStyle::PointingHand);
    }
    el
}

/// Builds an accessible native `Tooltip` whose full target text is exposed
/// both visually and to assistive technology (`aria_label`).
pub(super) fn build_link_tooltip(
    tip: &str,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyView {
    let label = tip.to_owned();
    Tooltip::element(move |_, _| {
        div()
            .id("tsp-link-tooltip-text")
            .aria_label(label.clone())
            .child(label.clone())
    })
    .build(window, cx)
}

/// Returns `(tooltip, is_external_web)` for a native `Button` with a safe
/// `actions.open` target, so the button can use its own managed tooltip and
/// `on_click` handler.
pub(super) fn button_open_affordances(
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> Option<(Option<String>, bool)> {
    if !ctx.controlling {
        return None;
    }
    let (raw, target) = resolve_node_open(node, ctx.env.cwd.as_deref())?;
    if matches!(target, TspLinkTarget::Rejected) {
        return None;
    }
    let is_web = matches!(target, TspLinkTarget::Web(_));
    Some((open_tooltip(&raw, &target), is_web))
}

/// Attaches a native `gpui-kit` `Clipboard` copy button (with an inline
/// "Copied" confirmation badge) to nodes declaring `actions.copy`.
pub(super) fn with_copy_affordance<E>(
    mut el: E,
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> E
where
    E: InteractiveElement + ParentElement + Styled + IntoElement + 'static,
{
    if !ctx.controlling || extract_node_action(node, "copy").is_none() {
        return el;
    }
    let source = raw_node_source(node);
    if source.is_empty() {
        return el;
    }
    let key = (surface_id.to_owned(), node.id.clone());
    let copied = ctx.store.ui.borrow().last_copied.as_ref() == Some(&key);
    let copy_id = ElementId::Name(SharedString::from(format!(
        "tsp-copy-{surface_id}-{}",
        node.id
    )));
    let mut clipboard = Clipboard::new(copy_id)
        .xsmall()
        .label(if copied {
            t(L10nKey::SettingsCopied)
        } else {
            t(L10nKey::AppMenuCopy)
        })
        .tooltip(t(L10nKey::AppMenuCopy))
        .value(source);
    let ui = ctx.store.ui.clone();
    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    clipboard = clipboard.on_copied(move |_, window, cx| {
        record_copy_confirmation(&ui, &sf, &nid, window, cx);
    });
    let theme = ctx.theme;
    el = el
        .relative()
        .child(div().absolute().top_1().right_1().child(clipboard));
    if copied {
        let label = t(L10nKey::SettingsCopied);
        el = el.child(
            div()
                .absolute()
                .top_1()
                .right(rems(4.75))
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(theme.success.opacity(0.15))
                .text_xs()
                .text_color(theme.success)
                .child(label)
                .test_text(label.to_owned()),
        );
    }
    el
}

/// Records a copy confirmation, shows a toast, and clears the inline badge
/// after 2 seconds (unless a newer copy superseded it).
pub(crate) fn record_copy_confirmation(
    ui: &std::rc::Rc<std::cell::RefCell<super::interactions::TspUiState>>,
    surface_id: &str,
    node_id: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let seq = {
        let mut guard = ui.borrow_mut();
        guard.copy_seq = guard.copy_seq.wrapping_add(1);
        guard.last_copied = Some((surface_id.to_owned(), node_id.to_owned()));
        guard.copy_seq
    };
    window.notify_app(Notification::info(t(L10nKey::SettingsCopied)), cx);
    window.refresh();
    let ui_timer = ui.clone();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        cx.update(|cx| {
            let mut guard = ui_timer.borrow_mut();
            if guard.copy_seq == seq {
                guard.last_copied = None;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// Wraps a Markdown `TextView` link click so only `http`/`https` reach the
/// System Browser, local paths reach the workbench Block opener, and every
/// other scheme is rejected.
pub(super) fn handle_markdown_link(
    url: &str,
    cwd: Option<&Path>,
    on_open_path: Option<&OpenPathSink>,
    window: &mut Window,
    cx: &mut App,
) {
    let target = classify_tsp_link(url, cwd);
    execute_tsp_open(&target, on_open_path, window, cx);
}
