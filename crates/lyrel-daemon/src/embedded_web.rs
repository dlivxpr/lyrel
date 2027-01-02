//! Compile-time embedded self-hosted Web assets and shared static path validation helpers.
//!
//! When built with `LYREL_EMBED_WEB_DIR=<dir>`, all files under that directory are embedded into
//! the daemon binary. Otherwise a minimal valid SPA shell fallback is embedded so `lyrel daemon`
//! serves HTTP `200` out of the box with zero runtime Node.js requirement. Runtime `--web-dir`
//! overrides the embedded bundle.

use std::path::{Component, Path};

use axum::Json;
use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

include!(concat!(env!("OUT_DIR"), "/embedded_web_assets.rs"));

/// Returns `true` if `rel` (raw or percent-decoded) attempts traversal, backslashes, NUL bytes,
/// or absolute/drive-prefixed paths. Benign names containing consecutive dots (`foo..bar.js`)
/// are allowed.
pub fn is_forbidden_static_rel_path(rel: &str) -> bool {
    if is_single_rel_forbidden(rel) {
        return true;
    }
    let decoded = percent_decode_lossy(rel);
    if decoded != rel && is_single_rel_forbidden(&decoded) {
        return true;
    }
    // Check a second decode pass to defeat double-encoded `%252e%252e` tricks.
    let decoded_twice = percent_decode_lossy(&decoded);
    decoded_twice != decoded && is_single_rel_forbidden(&decoded_twice)
}

fn is_single_rel_forbidden(rel: &str) -> bool {
    if rel.contains('\\') || rel.contains('\0') {
        return true;
    }
    Path::new(rel).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Looks up an exact embedded asset by normalized forward-slash relative path.
pub fn lookup_embedded_asset(rel: &str) -> Option<&'static [u8]> {
    EMBEDDED_WEB_FILES
        .iter()
        .find_map(|(path, bytes)| (*path == rel).then_some(*bytes))
}

/// Injects `<base href="/">` into SPA HTML when missing so deep-linked routes (e.g.
/// `/settings/hosts`) resolve relative NSH asset URLs from the site root.
fn ensure_spa_base_href(html_bytes: &[u8]) -> Vec<u8> {
    let Ok(html) = std::str::from_utf8(html_bytes) else {
        return html_bytes.to_vec();
    };
    if html.contains("<base ") {
        return html_bytes.to_vec();
    }
    if let Some(pos) = html.find("<head>") {
        let insert_at = pos + "<head>".len();
        let mut out = String::with_capacity(html.len() + 18);
        out.push_str(&html[..insert_at]);
        out.push_str("\n<base href=\"/\">");
        out.push_str(&html[insert_at..]);
        return out.into_bytes();
    }
    html_bytes.to_vec()
}

/// Serves an embedded self-hosted Web asset or falls back to `index.html` for SPA client routes.
pub fn serve_embedded_or_spa(request_path: &str) -> Response {
    let rel = request_path.trim_start_matches('/');
    if is_forbidden_static_rel_path(rel) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "forbidden",
                "message": "Invalid path",
            })),
        )
            .into_response();
    }

    let (resolved_rel, bytes) = if rel.is_empty() {
        match lookup_embedded_asset("index.html") {
            Some(b) => ("index.html", b),
            None => return not_found_response(),
        }
    } else if let Some(b) = lookup_embedded_asset(rel) {
        (rel, b)
    } else {
        match lookup_embedded_asset("index.html") {
            Some(b) => ("index.html", b),
            None => return not_found_response(),
        }
    };

    let body = if resolved_rel == "index.html" {
        Body::from(ensure_spa_base_href(bytes))
    } else {
        Body::from(bytes)
    };
    build_static_response(Path::new(resolved_rel), body)
}

/// Attaches accurate `Content-Type`, safe `Cache-Control`, and `X-Content-Type-Options: nosniff`.
pub(crate) fn build_static_response(path: &Path, body: Body) -> Response {
    let content_type = guess_content_type(path);
    let cache_control = if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("index.html"))
    {
        "no-cache"
    } else {
        "public, max-age=300"
    };
    let mut resp = Response::new(body);
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
    resp.headers_mut()
        .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp
}

pub(crate) fn guess_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn not_found_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": "not_found",
            "message": "Static asset not found",
        })),
    )
        .into_response()
}
