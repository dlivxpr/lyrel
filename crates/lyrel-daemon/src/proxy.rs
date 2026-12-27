//! One-time read-only outbound proxy configuration for the daemon itself.
//!
//! Never mutates the process environment or child process environments.

use std::collections::HashMap;
use std::fmt;

use url::Url;

use crate::atomic_fs::{PlatformKind, current_platform};

const LOOPBACK_NO_PROXY_HOSTS: [&str; 4] = ["localhost", "127.0.0.1", "[::1]", "::1"];

/// Redacted diagnostic for an ignored proxy environment variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredProxyVar {
    /// Environment variable name (never the raw value).
    pub variable: String,
    /// Safe summary reason without credentials or raw URLs.
    pub reason: &'static str,
}

impl fmt::Display for IgnoredProxyVar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ignoring invalid proxy env var {}: {}",
            self.variable, self.reason
        )
    }
}

/// Resolved outbound proxy settings applied strictly to daemon-owned HTTP/WS clients.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ProxyConfig {
    /// Validated `http://` or `https://` proxy URL for HTTP/WS outbound traffic.
    pub http_proxy: Option<String>,
    /// Validated `http://` or `https://` proxy URL for HTTPS/WSS outbound traffic.
    pub https_proxy: Option<String>,
    /// Normalized bypass entries (always includes loopback unless `*`).
    pub no_proxy: Vec<String>,
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyConfig")
            .field(
                "http_proxy",
                &self.http_proxy.as_deref().map(redact_proxy_url),
            )
            .field(
                "https_proxy",
                &self.https_proxy.as_deref().map(redact_proxy_url),
            )
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

impl ProxyConfig {
    /// Returns whether `address` bypasses the configured proxy.
    pub fn should_bypass(&self, address: &str) -> bool {
        let Ok(url) = Url::parse(address) else {
            return false;
        };
        let Some(host_raw) = url.host_str() else {
            return false;
        };
        let hostname = normalize_host(host_raw);
        let port = url.port_or_known_default();

        for entry in &self.no_proxy {
            let entry = entry.trim().to_ascii_lowercase();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                return true;
            }
            let (entry_host, entry_port) = split_host_and_optional_port(&entry);
            if let Some(expected_port) = entry_port
                && port != Some(expected_port)
            {
                continue;
            }
            let trimmed_host =
                normalize_host(entry_host.trim_start_matches("*.").trim_start_matches('.'));
            if !trimmed_host.is_empty()
                && (hostname == trimmed_host || hostname.ends_with(&format!(".{trimmed_host}")))
            {
                return true;
            }
        }
        false
    }

    /// Selects the proxy URL for an outbound target URL, or `None` when bypassed or unset.
    pub fn proxy_for_url(&self, address: &str) -> Option<&str> {
        if self.should_bypass(address) {
            return None;
        }
        let url = Url::parse(address).ok()?;
        match url.scheme() {
            "https" | "wss" => self.https_proxy.as_deref().or(self.http_proxy.as_deref()),
            "http" | "ws" => self.http_proxy.as_deref(),
            _ => None,
        }
    }
}

/// Result of parsing proxy environment variables once at daemon startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyResolution {
    /// Resolved daemon outbound proxy configuration.
    pub config: ProxyConfig,
    /// Invalid or unsupported variables that were ignored (redacted).
    pub ignored: Vec<IgnoredProxyVar>,
}

/// Reads proxy settings once from the current process environment without modifying it.
pub fn resolve_proxy_from_current_env() -> ProxyResolution {
    resolve_proxy_from_env(std::env::vars(), current_platform())
}

/// Pure proxy resolver honoring POSIX lowercase-first and Windows case-insensitive lookup.
pub fn resolve_proxy_from_env<I, K, V>(env: I, platform: PlatformKind) -> ProxyResolution
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    let mut values: HashMap<String, String> = HashMap::new();
    for (k, v) in env {
        let key = k.into();
        let norm_key = if platform == PlatformKind::Windows {
            key.to_ascii_lowercase()
        } else {
            key
        };
        values.insert(norm_key, v.into());
    }

    let mut ignored = Vec::new();
    let http_proxy =
        resolve_single_proxy(&values, platform, "http_proxy", "HTTP_PROXY", &mut ignored);
    let https_proxy = resolve_single_proxy(
        &values,
        platform,
        "https_proxy",
        "HTTPS_PROXY",
        &mut ignored,
    )
    .or_else(|| http_proxy.clone());
    let raw_no_proxy = lookup_var(&values, platform, "no_proxy", "NO_PROXY").unwrap_or_default();
    let no_proxy = build_bypass_list(raw_no_proxy);

    ProxyResolution {
        config: ProxyConfig {
            http_proxy,
            https_proxy,
            no_proxy,
        },
        ignored,
    }
}

fn lookup_var<'a>(
    values: &'a HashMap<String, String>,
    platform: PlatformKind,
    lower: &str,
    upper: &str,
) -> Option<&'a str> {
    if platform == PlatformKind::Windows {
        values.get(lower).map(String::as_str)
    } else {
        values
            .get(lower)
            .or_else(|| values.get(upper))
            .map(String::as_str)
    }
}

fn resolve_single_proxy(
    values: &HashMap<String, String>,
    platform: PlatformKind,
    lower: &str,
    upper: &str,
    ignored: &mut Vec<IgnoredProxyVar>,
) -> Option<String> {
    let candidates: &[&str] = if platform == PlatformKind::Windows {
        &[lower]
    } else {
        &[lower, upper]
    };
    for &name in candidates {
        let Some(raw) = values.get(name) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_and_validate_proxy_url(trimmed) {
            Ok(href) => return Some(href),
            Err(reason) => {
                ignored.push(IgnoredProxyVar {
                    variable: name.to_owned(),
                    reason,
                });
                // On POSIX, if lowercase is explicitly set but invalid, fall through to uppercase?
                // Paseo's `proxy("http_proxy") ?? proxy("HTTP_PROXY")` falls through, so we match it.
            }
        }
    }
    None
}

fn parse_and_validate_proxy_url(raw: &str) -> Result<String, &'static str> {
    let candidate = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let parsed = Url::parse(&candidate).map_err(|_| "malformed proxy URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("unsupported proxy protocol (only http/https allowed)");
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("missing proxy host");
    }
    validate_percent_encoding(parsed.username())?;
    if let Some(password) = parsed.password() {
        validate_percent_encoding(password)?;
    }
    Ok(parsed.to_string())
}

fn validate_percent_encoding(component: &str) -> Result<(), &'static str> {
    let bytes = component.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err("invalid percent-encoding in proxy credentials");
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

fn build_bypass_list(raw_no_proxy: &str) -> Vec<String> {
    let entries: Vec<String> = raw_no_proxy
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if entries.iter().any(|e| e == "*") {
        return vec!["*".to_owned()];
    }
    let mut out = entries;
    for loopback in LOOPBACK_NO_PROXY_HOSTS {
        if !out.iter().any(|e| e.eq_ignore_ascii_case(loopback)) {
            out.push(loopback.to_owned());
        }
    }
    out
}

fn normalize_host(host: &str) -> String {
    let lower = host.trim().to_ascii_lowercase();
    lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower)
        .to_owned()
}

fn split_host_and_optional_port(entry: &str) -> (&str, Option<u16>) {
    if let Some(after_open) = entry.strip_prefix('[')
        && let Some(close_idx) = after_open.find(']')
    {
        let host = &entry[..=close_idx + 1];
        let rest = &after_open[close_idx + 1..];
        let port = rest.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (host, port);
    }
    if let Some((host, port_str)) = entry.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (entry, None)
}

fn redact_proxy_url(raw: &str) -> String {
    let Ok(mut url) = Url::parse(raw) else {
        return "<invalid-redacted>".to_owned();
    };
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("***");
        let _ = url.set_password(Some("***"));
    }
    url.to_string()
}
