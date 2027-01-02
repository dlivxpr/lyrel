//! Bearer-authenticated, CORS-aware static asset and SPA fallback handler.

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, HOST,
    ORIGIN,
};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;

use crate::embedded_web::{
    build_static_response, is_forbidden_static_rel_path, serve_embedded_or_spa,
};

use super::security_middleware::{
    constant_time_eq, extract_bearer_token, is_origin_allowed_with_scheme,
};
use super::{AppContext, json_error};

const RESERVED_NO_SPA_PREFIXES: [&str; 4] = ["/api/", "/mcp/", "/_internal/", "/public/"];
const RESERVED_NO_SPA_EXACT: [&str; 4] = ["/api", "/mcp", "/_internal", "/public"];

pub(crate) async fn authenticated_static_or_spa_fallback_handler(
    State(ctx): State<AppContext>,
    req: Request,
) -> Response {
    let path = req.uri().path().to_owned();
    let headers = req.headers().clone();
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    let origin = headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    // Check Bearer authentication when configured.
    if let Some(expected) = ctx.config.bearer_token.as_deref() {
        let valid = extract_bearer_token(&headers)
            .is_some_and(|supplied| constant_time_eq(expected.as_bytes(), supplied.as_bytes()));
        if !valid {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Bearer token required",
            );
        }
    }

    let mut resp = if is_reserved_no_spa_path(&path) {
        json_error(StatusCode::NOT_FOUND, "not_found", "Endpoint not found")
    } else if let Some(static_dir) = &ctx.config.static_dir {
        serve_static_or_spa(static_dir.clone(), path).await
    } else {
        serve_embedded_or_spa(&path)
    };

    if let Some(orig) = origin
        && is_origin_allowed_with_scheme(&orig, host, forwarded_proto, &ctx.config.allowed_origins)
        && let Ok(val) = HeaderValue::from_str(&orig)
    {
        resp.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, val);
        resp.headers_mut().insert(
            ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("authorization, content-type"),
        );
        resp.headers_mut().insert(
            ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
        );
    }

    resp
}

async fn serve_static_or_spa(static_dir: PathBuf, request_path: String) -> Response {
    let rel = request_path.trim_start_matches('/').to_owned();
    // Reject traversal components (raw or percent-encoded), absolute prefixes, backslashes,
    // and NUL bytes before touching the filesystem, while still allowing benign filenames like
    // `foo..bar.js`.
    if is_forbidden_static_rel_path(&rel) {
        return json_error(StatusCode::FORBIDDEN, "forbidden", "Invalid path");
    }

    let read_result = tokio::task::spawn_blocking(move || {
        let canon_dir = match std::fs::canonicalize(&static_dir) {
            Ok(p) => p,
            Err(_) => return Err((StatusCode::NOT_FOUND, "not_found", "Static asset not found")),
        };

        let candidate = if rel.is_empty() {
            static_dir.join("index.html")
        } else {
            let joined = static_dir.join(&rel);
            if !joined.starts_with(&static_dir) {
                return Err((StatusCode::FORBIDDEN, "forbidden", "Invalid path"));
            }
            if joined.is_file() {
                joined
            } else {
                static_dir.join("index.html")
            }
        };

        // Canonicalize the resolved target so symlinks cannot escape static_dir.
        let canon_target = match std::fs::canonicalize(&candidate) {
            Ok(p) => p,
            Err(_) => return Err((StatusCode::NOT_FOUND, "not_found", "Static asset not found")),
        };
        if !canon_target.starts_with(&canon_dir) {
            return Err((StatusCode::FORBIDDEN, "forbidden", "Invalid path"));
        }

        match std::fs::read(&canon_target) {
            Ok(bytes) => Ok((canon_target, bytes)),
            Err(_) => Err((StatusCode::NOT_FOUND, "not_found", "Static asset not found")),
        }
    })
    .await;

    match read_result {
        Ok(Ok((canon_target, bytes))) => build_static_response(&canon_target, Body::from(bytes)),
        Ok(Err((status, code, msg))) => json_error(status, code, msg),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Failed to read static asset",
        ),
    }
}

fn is_reserved_no_spa_path(path: &str) -> bool {
    RESERVED_NO_SPA_EXACT.contains(&path)
        || RESERVED_NO_SPA_PREFIXES.iter().any(|p| path.starts_with(p))
}
