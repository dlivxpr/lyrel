//! HTTP Host/Origin/DNS-rebinding guards and constant-time bearer authentication helpers.

use std::collections::HashSet;
use std::net::IpAddr;

use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, HOST};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use super::oauth_routes::is_oauth_path;
use super::{AppContext, json_error};

pub(crate) async fn host_guard_middleware(
    State(ctx): State<AppContext>,
    req: Request,
    next: Next,
) -> Response {
    // OAuth discovery/login routes perform their own `knownOrigins -> 421 Misdirected Request`
    // validation (supporting configured `publicUrl` and returning 421 instead of 403).
    if is_oauth_path(req.uri().path()) {
        return next.run(req).await;
    }
    let host = req.headers().get(HOST).and_then(|v| v.to_str().ok());
    if !is_hostname_allowed(host, &ctx.config.allowed_hosts) {
        let configured = ctx.state.daemon_config.allowed_hostnames();
        if configured.is_empty() || !is_hostname_allowed(host, &configured) {
            return json_error(
                StatusCode::FORBIDDEN,
                "host_not_allowed",
                "Host not allowed",
            );
        }
    }
    next.run(req).await
}

pub(crate) fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

/// Vite-style hostname allowlist check protecting against DNS-rebinding attacks.
///
/// Always allows `localhost`, `*.localhost`, IPv4/IPv6 literals, plus configured exact or
/// leading-dot suffix patterns (e.g. `.example.com`).
pub fn is_hostname_allowed(host_header: Option<&str>, extra_hosts: &HashSet<String>) -> bool {
    let Some(hostname) = host_header.and_then(parse_hostname_from_host_header) else {
        return false;
    };
    if hostname == "localhost" || hostname.ends_with(".localhost") {
        return true;
    }
    if hostname.parse::<IpAddr>().is_ok() {
        return true;
    }
    for pattern in extra_hosts {
        let pat = pattern.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if let Some(base) = pat.strip_prefix('.') {
            if !base.is_empty() && (hostname == base || hostname.ends_with(&format!(".{base}"))) {
                return true;
            }
        } else if hostname == pat {
            return true;
        }
    }
    false
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn parse_hostname_from_host_header(raw: &str) -> Option<String> {
    parse_host_and_port(raw, 80).map(|(host, _)| host)
}

fn parse_host_and_port(raw: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = rest[..end].trim().to_ascii_lowercase();
        let after = &rest[end + 1..];
        let port = if let Some(port_str) = after.strip_prefix(':') {
            port_str.trim().parse::<u16>().ok()?
        } else if after.is_empty() {
            default_port
        } else {
            return None;
        };
        return Some((host, port));
    }
    match trimmed.split_once(':') {
        Some((host, port_str)) => {
            let host = host.trim().to_ascii_lowercase();
            let port = port_str.trim().parse::<u16>().ok()?;
            if host.is_empty() {
                None
            } else {
                Some((host, port))
            }
        }
        None => Some((trimmed.to_ascii_lowercase(), default_port)),
    }
}

/// Validates browser `Origin` headers against configured allowlist entries or exact
/// `(scheme, host, port)` match with the request `Host` header (defaulting ports to `80`/`443`).
pub fn is_origin_allowed_with_scheme(
    origin: &str,
    host_header: Option<&str>,
    forwarded_proto: Option<&str>,
    allowed: &HashSet<String>,
) -> bool {
    let trimmed = origin.trim();
    if allowed.iter().any(|a| a.eq_ignore_ascii_case(trimmed)) {
        return true;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    let origin_scheme = parsed.scheme().to_ascii_lowercase();
    if origin_scheme != "http" && origin_scheme != "https" {
        return false;
    }
    let Some(origin_host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    let Some(origin_port) = parsed.port_or_known_default() else {
        return false;
    };

    let req_scheme = forwarded_proto
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| s.eq_ignore_ascii_case("https"))
        .map(|_| "https")
        .unwrap_or("http");
    let default_port = if req_scheme == "https" { 443 } else { 80 };

    let Some((req_host, req_port)) = host_header.and_then(|h| parse_host_and_port(h, default_port))
    else {
        return false;
    };

    // Strip brackets from URL::host_str() for IPv6 comparisons (url returns "[::1]").
    let origin_host_norm = origin_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&origin_host);

    origin_scheme == req_scheme && origin_host_norm == req_host && origin_port == req_port
}

#[cfg(test)]
fn is_origin_allowed(origin: &str, host_header: Option<&str>, allowed: &HashSet<String>) -> bool {
    is_origin_allowed_with_scheme(origin, host_header, None, allowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_compares_bytes_accurately() {
        assert!(constant_time_eq(b"secret-tok", b"secret-tok"));
        assert!(!constant_time_eq(b"secret-tok", b"secret-toX"));
        assert!(!constant_time_eq(b"short", b"longer-value"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn origin_check_enforces_scheme_host_and_port_match() {
        let mut allowed = HashSet::new();
        allowed.insert("https://trusted.example".to_owned());

        // Exact same origin allowed.
        assert!(is_origin_allowed(
            "http://127.0.0.1:8080",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Cross-port rejected.
        assert!(!is_origin_allowed(
            "http://127.0.0.1:9999",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Cross-scheme rejected.
        assert!(!is_origin_allowed(
            "https://127.0.0.1:8080",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Forwarded HTTPS matches https origin and default port 443.
        assert!(is_origin_allowed_with_scheme(
            "https://127.0.0.1",
            Some("127.0.0.1"),
            Some("https"),
            &allowed
        ));
        assert!(is_origin_allowed_with_scheme(
            "https://127.0.0.1:443",
            Some("127.0.0.1"),
            Some("https"),
            &allowed
        ));
        // Default HTTP port 80 matches omitted port.
        assert!(is_origin_allowed(
            "http://localhost:80",
            Some("localhost"),
            &allowed
        ));
        // IPv6 host + port match and cross-port reject.
        assert!(is_origin_allowed(
            "http://[::1]:6789",
            Some("[::1]:6789"),
            &allowed
        ));
        assert!(!is_origin_allowed(
            "http://[::1]:9999",
            Some("[::1]:6789"),
            &allowed
        ));
        // Configured allowlist origin allowed regardless of Host header.
        assert!(is_origin_allowed(
            "https://trusted.example",
            Some("127.0.0.1:8080"),
            &allowed
        ));
        // Malformed origin rejected.
        assert!(!is_origin_allowed(
            "not-a-url",
            Some("127.0.0.1:8080"),
            &allowed
        ));
    }
}
