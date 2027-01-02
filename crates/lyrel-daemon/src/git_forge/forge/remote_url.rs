//! Git remote URL parsing, authenticated host matching, and guarded HTTP/1.1 self-hosted probes.

use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use lyrel_protocol::forge_manifest::{ForgeDefinition, forge_definition_by_cloud_host};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::ForgeError;
use super::cli_runner::read_bounded;

/// Maximum response body accepted from a guarded HTTP/1.1 probe (`1 MiB`).
const MAX_PROBE_BODY_BYTES: usize = 1024 * 1024;

/// Parsed Git remote coordinates pointing at a **Forge** host and repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeRemoteRef {
    /// Git remote name (e.g. `origin`).
    pub remote_name: String,
    /// Original remote URL as configured in Git.
    pub raw_url: String,
    /// Normalized lowercase host (with non-default port preserved, trailing dot stripped).
    pub host: String,
    /// Lowercase hostname without port (used for cloud-host comparisons).
    pub hostname: String,
    /// Optional explicit non-default port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// URL scheme (`https`, `http`, `ssh`, `git`).
    pub scheme: String,
    /// Owner/namespace path (supports nested GitLab groups such as `org/team`).
    pub owner: String,
    /// Repository short name without `.git` suffix.
    pub repo: String,
    /// Combined `owner/repo` path.
    pub repository: String,
}

impl ForgeRemoteRef {
    /// Returns the base origin URL (`scheme://host`) for API or guarded HTTP probing.
    pub fn base_url(&self) -> String {
        let scheme = if self.scheme == "http" {
            "http"
        } else {
            "https"
        };
        format!("{scheme}://{}", self.host)
    }

    /// Parses HTTPS/HTTP/SSH/SCP-style Git remote URLs into a [`ForgeRemoteRef`].
    ///
    /// Rejects local paths, `file://` URLs, control characters, backslashes, and `..` traversal.
    pub fn parse_remote_url(remote_name: &str, raw_url: &str) -> Option<Self> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty()
            || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f)
            || trimmed.contains('\\')
            || trimmed.starts_with('/')
        {
            return None;
        }
        // Reject Windows drive paths (`C:/...`).
        if trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
        {
            return None;
        }

        let (scheme, hostname, port, raw_path) = if let Some(scheme_pos) = trimmed.find("://") {
            let scheme = trimmed[..scheme_pos].to_ascii_lowercase();
            if !matches!(
                scheme.as_str(),
                "https" | "http" | "ssh" | "git" | "git+ssh" | "git+https"
            ) {
                return None;
            }
            let after_scheme = &trimmed[scheme_pos + 3..];
            let raw_before_parse = after_scheme.split_once('/').map(|(_, p)| p).unwrap_or("");
            if raw_before_parse
                .split('/')
                .any(|seg| seg == ".." || seg == ".")
            {
                return None;
            }
            let parse_url = match scheme.as_str() {
                "git+ssh" => format!("ssh://{after_scheme}"),
                "git+https" => format!("https://{after_scheme}"),
                _ => trimmed.to_owned(),
            };
            let parsed = Url::parse(&parse_url).ok()?;
            let host_str = parsed
                .host_str()?
                .trim_end_matches('.')
                .to_ascii_lowercase();
            let port = parsed.port();
            let norm_scheme = match scheme.as_str() {
                "git+ssh" => "ssh".to_owned(),
                "git+https" => "https".to_owned(),
                other => other.to_owned(),
            };
            (norm_scheme, host_str, port, parsed.path().to_owned())
        } else if let Some((authority, path)) = trimmed.split_once(':') {
            if path.is_empty() || path.starts_with('/') {
                return None;
            }
            let host_str = authority
                .rsplit_once('@')
                .map(|(_, h)| h)
                .unwrap_or(authority)
                .trim()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if host_str.is_empty() || host_str.contains('/') {
                return None;
            }
            ("ssh".to_owned(), host_str, None, path.to_owned())
        } else {
            return None;
        };

        if hostname.is_empty() || hostname.contains("..") {
            return None;
        }
        let is_default_port = matches!(
            (scheme.as_str(), port),
            ("ssh", Some(22)) | ("https", Some(443)) | ("http", Some(80)) | ("git", Some(9418))
        );
        let kept_port = port.filter(|_| !is_default_port);
        let host = match kept_port {
            Some(p) => format!("{hostname}:{p}"),
            None => hostname.clone(),
        };

        let mut path_norm = raw_path.trim_matches('/').to_owned();
        if let Some(stripped) = path_norm.strip_suffix(".git") {
            path_norm = stripped.trim_end_matches('/').to_owned();
        }
        let segments: Vec<&str> = path_norm.split('/').collect();
        if segments.len() < 2
            || segments
                .iter()
                .any(|s| s.is_empty() || *s == "." || *s == "..")
        {
            return None;
        }
        let repo = segments[segments.len() - 1].to_owned();
        let owner = segments[..segments.len() - 1].join("/");
        let repository = format!("{owner}/{repo}");

        Some(Self {
            remote_name: remote_name.to_owned(),
            raw_url: trimmed.to_owned(),
            host,
            hostname,
            port: kept_port,
            scheme,
            owner,
            repo,
            repository,
        })
    }
}

/// Checks whether `host` matches any authenticated host string (case-insensitive, port-aware).
pub fn host_matches_list(target_host: &str, target_hostname: &str, allowed: &[String]) -> bool {
    let target_host_l = target_host
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let target_name_l = target_hostname
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    allowed.iter().any(|entry| {
        let norm = normalize_auth_host(entry);
        !norm.is_empty()
            && (norm == target_host_l || (!norm.contains(':') && norm == target_name_l))
    })
}

/// Extracts a normalized `host[:port]` token from a CLI login entry (handles URLs and bare hosts).
pub fn normalize_auth_host(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("://")
        && let Ok(parsed) = Url::parse(trimmed)
        && let Some(host_str) = parsed.host_str()
    {
        let h = host_str.trim_end_matches('.').to_ascii_lowercase();
        let default_port = matches!(
            (parsed.scheme(), parsed.port()),
            ("https", Some(443)) | ("http", Some(80)) | ("ssh", Some(22))
        );
        return match parsed.port() {
            Some(p) if !default_port => format!("{h}:{p}"),
            _ => h,
        };
    }
    trimmed.trim_end_matches('.').to_ascii_lowercase()
}

/// Returns `true` if `remote` points at a known first-party cloud host in `FORGE_DEFINITIONS`.
pub fn is_known_cloud_host(remote: &ForgeRemoteRef) -> Option<&'static ForgeDefinition> {
    forge_definition_by_cloud_host(&remote.hostname)
}

/// Security guard checking whether `remote.host` may be contacted (known cloud host OR present in
/// local CLI authenticated hosts). Unknown remote hosts are hard-rejected before any socket call.
pub fn ensure_host_allowed_for_probe(
    remote: &ForgeRemoteRef,
    authenticated_hosts: &[String],
) -> Result<(), ForgeError> {
    if is_known_cloud_host(remote).is_some() {
        return Ok(());
    }
    if host_matches_list(&remote.host, &remote.hostname, authenticated_hosts) {
        return Ok(());
    }
    Err(ForgeError::ProbeBlocked(remote.host.clone()))
}

fn validate_probe_path(path: &str) -> Result<String, ForgeError> {
    if path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ForgeError::InvalidRequest(
            "probe path must not contain control characters".to_owned(),
        ));
    }
    Ok(if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    })
}

fn header_is_chunked(header_text: &str) -> bool {
    header_text.lines().skip(1).any(|line| {
        let Some((name, val)) = line.split_once(':') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case("transfer-encoding")
            && val
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("chunked"))
    })
}

pub(super) fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, ForgeError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let rel_end = raw[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| {
                ForgeError::ProbeFailed("malformed chunked HTTP encoding: missing CRLF".to_owned())
            })?;
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_end]).map_err(|_| {
            ForgeError::ProbeFailed("malformed chunked HTTP encoding: non-UTF8 size".to_owned())
        })?;
        let hex_size = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_size, 16).map_err(|_| {
            ForgeError::ProbeFailed(
                "malformed chunked HTTP encoding: invalid chunk size".to_owned(),
            )
        })?;
        pos += rel_end + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > MAX_PROBE_BODY_BYTES {
            return Err(ForgeError::ProbeFailed(
                "chunked HTTP response exceeds size limit".to_owned(),
            ));
        }
        let end = pos
            .checked_add(chunk_len)
            .filter(|&e| e + 2 <= raw.len())
            .ok_or_else(|| {
                ForgeError::ProbeFailed(
                    "malformed chunked HTTP encoding: truncated chunk".to_owned(),
                )
            })?;
        out.extend_from_slice(&raw[pos..end]);
        if &raw[end..end + 2] != b"\r\n" {
            return Err(ForgeError::ProbeFailed(
                "malformed chunked HTTP encoding: missing chunk terminator".to_owned(),
            ));
        }
        pos = end + 2;
    }
    Err(ForgeError::ProbeFailed(
        "malformed chunked HTTP encoding: missing terminating 0 chunk".to_owned(),
    ))
}

/// Performs a bounded pure-Rust HTTP/1.1 GET probe **only** after verifying the target host is
/// either a known cloud host or authenticated in a local companion CLI.
///
/// Unknown remote hosts return `Err(ForgeError::ProbeBlocked)` before any DNS lookup or TCP
/// connection is attempted.
pub fn probe_http_json_guarded(
    remote: &ForgeRemoteRef,
    path: &str,
    authenticated_hosts: &[String],
    timeout: Duration,
) -> Result<Value, ForgeError> {
    // STRICT SECURITY GATE: block unknown remote hosts BEFORE any network activity.
    ensure_host_allowed_for_probe(remote, authenticated_hosts)?;

    let safe_path = validate_probe_path(path)?;

    if remote.scheme != "http" {
        return Err(ForgeError::UnsupportedOperation(
            "HTTPS self-hosted probes must execute through the authenticated companion CLI"
                .to_owned(),
        ));
    }

    let port = remote.port.unwrap_or(80);
    let addr_str = format!("{}:{port}", remote.hostname);
    let sock_addr = addr_str
        .to_socket_addrs()
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?
        .next()
        .ok_or_else(|| ForgeError::ProbeFailed(format!("failed to resolve {addr_str}")))?;

    let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let request = format!(
        "GET {safe_path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: lyrel-daemon\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        remote.host
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?;
    stream
        .flush()
        .map_err(|e| ForgeError::ProbeFailed(e.to_string()))?;

    let raw = read_bounded(Some(stream), MAX_PROBE_BODY_BYTES);
    let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(ForgeError::ProbeFailed(
            "malformed HTTP response".to_owned(),
        ));
    };
    let header_text = String::from_utf8_lossy(&raw[..header_end]);
    let status_code = header_text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| ForgeError::ProbeFailed("missing HTTP status code".to_owned()))?;
    if !(200..300).contains(&status_code) {
        return Err(ForgeError::ProbeFailed(format!(
            "HTTP probe returned status {status_code}"
        )));
    }
    let raw_body = &raw[header_end + 4..];
    let decoded_body;
    let body = if header_is_chunked(&header_text) {
        decoded_body = decode_chunked_body(raw_body)?;
        decoded_body.as_slice()
    } else {
        raw_body
    };
    serde_json::from_slice::<Value>(body).map_err(|e| ForgeError::ProbeFailed(e.to_string()))
}
