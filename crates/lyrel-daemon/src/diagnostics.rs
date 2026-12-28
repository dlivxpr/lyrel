//! Two-layer mandatory redacted diagnostics builder for `diagnostics.request` / `diagnostics.response`.
//!
//! - **Layer 1 (file/structural exclusion)**: never reads or emits `daemon-keypair.json`,
//!   `client-keypair.json*` (including `client-keypair.json.hosts/*`), `hosts.json` credential
//!   fields, `local-credential*`, `hub-relationship*`, `hub-credentials.json*`,
//!   `hub-cli-auth.json*`, `push-tokens.json`, `secure-store.json*`, `.env*`,
//!   `terminal-worker/*`, SSH/OAuth private/signing keys, or sensitive config keys.
//! - **Layer 2 (linear-time pattern scrubber)**: single-pass scanners without backtracking regexes
//!   scrub `pmcp_` tokens (body length >= 8), `Authorization`/`Proxy-Authorization` headers,
//!   `Cookie`/`Set-Cookie` headers, `Bearer`/`Basic` tokens, JWTs (`eyJ...`), API key prefixes
//!   (`sk-`, `sk-ant-`, `sk-proj-`, `ghp_`, `github_pat_`, `AKIA`, etc.), PEM private key blocks,
//!   URL userinfo, and sensitive query/key-value params.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use lyrel_protocol::session::hosts_hub::HostStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::http_server::SharedDaemonState;

/// Placeholder replacing scrubbed secret values.
pub const REDACTED_VALUE: &str = "[REDACTED]";

/// Placeholder replacing scrubbed PEM private key blocks.
pub const REDACTED_PEM_BLOCK: &str = "[REDACTED_PEM_PRIVATE_KEY]";

/// Maximum trailing bytes read from `$LYREL_HOME/daemon.log` (`64 KiB`).
pub const MAX_LOG_TAIL_BYTES: u64 = 64 * 1024;

/// Maximum number of log lines included in diagnostics output.
pub const MAX_LOG_TAIL_LINES: usize = 100;

/// Maximum recursion depth allowed when scrubbing nested JSON values.
const MAX_SCRUB_JSON_DEPTH: usize = 32;

/// Summary counters recording what the two redaction layers removed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactionStats {
    /// Count of excluded secret files/entries observed under `$LYREL_HOME` (never read).
    pub excluded_secret_files: usize,
    /// Count of excluded sensitive JSON fields dropped by Layer 1 structural filtering.
    pub excluded_fields: usize,
    /// Count of secret patterns replaced by Layer 2 linear-time scrubbing.
    pub scrubbed_patterns: usize,
}

const SENSITIVE_FILE_PREFIXES: &[&str] = &[
    "daemon-keypair.json",
    "client-keypair.json",
    "hosts.json",
    "local-credential",
    "hub-relationship",
    "hub-credentials.json",
    "hub-cli-auth.json",
    "push-tokens.json",
    "secure-store.json",
];

const SENSITIVE_KEY_MARKERS: &[&str] = &[
    "authorization",
    "bearer",
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "privatekey",
    "signingkey",
    "oauth",
    "credential",
    "cookie",
    "accesskey",
    "invite",
    "ticket",
    "hash",
    "salt",
    "certkey",
    "clientkey",
    "masterkey",
    "encryptionkey",
    "seed",
];

const SECRET_TOKEN_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-proj-",
    "sk-svcacct-",
    "sk-",
    "github_pat_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "glpat-",
    "npm_",
    "AIza",
];

const SENSITIVE_PARAM_KEYS: &[&str] = &[
    "proxy-authorization",
    "authorization",
    "refresh_token",
    "session_token",
    "access_token",
    "client_secret",
    "oauth_secret",
    "oauth_token",
    "private_key",
    "id_token",
    "password",
    "api_key",
    "api-key",
    "apikey",
    "passwd",
    "secret",
    "invite",
    "ticket",
    "token",
    "key",
];

/// Layer 1 check: returns `true` if `relative_path` under `$LYREL_HOME` must never be read or
/// exported in diagnostics.
pub fn is_excluded_diagnostic_file(relative_path: &str) -> bool {
    let normalized = relative_path.replace('\\', "/");
    let mut parts = normalized
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(first_raw) = parts.next() else {
        return false;
    };
    let first = first_raw.to_ascii_lowercase();
    let first_unhidden = first.strip_prefix('.').unwrap_or(&first);

    if first_unhidden == "terminal-worker" {
        return true;
    }
    if first_unhidden.starts_with("hosts-") {
        return true;
    }
    if SENSITIVE_FILE_PREFIXES
        .iter()
        .any(|p| first_unhidden == *p || first_unhidden.starts_with(&format!("{p}.")))
    {
        return true;
    }

    let last = normalized
        .rsplit('/')
        .next()
        .unwrap_or(first_raw)
        .to_ascii_lowercase();
    if last == ".env" || last.starts_with(".env.") {
        return true;
    }
    let last_unhidden = last.strip_prefix('.').unwrap_or(&last);
    if last_unhidden.ends_with(".pem")
        || last_unhidden.ends_with(".key")
        || last_unhidden.ends_with(".p12")
        || last_unhidden.ends_with(".pfx")
        || last_unhidden.starts_with("id_rsa")
        || last_unhidden.starts_with("id_ed25519")
        || last_unhidden.starts_with("id_ecdsa")
        || last_unhidden.starts_with("id_dsa")
    {
        return true;
    }
    if last_unhidden.contains("oauth")
        && (last_unhidden.contains("key")
            || last_unhidden.contains("secret")
            || last_unhidden.contains("token")
            || last_unhidden.contains("sign"))
    {
        return true;
    }
    false
}

/// Layer 1 check: returns `true` if a JSON field name denotes credentials or secret material.
pub fn is_sensitive_config_key(key: &str) -> bool {
    let compact: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    SENSITIVE_KEY_MARKERS.iter().any(|m| compact.contains(m))
}

/// Recursively applies Layer 1 key exclusion and Layer 2 string scrubbing to a JSON value.
pub fn scrub_json_value(value: &Value, stats: &mut RedactionStats) -> Value {
    scrub_json_value_depth(value, 0, stats)
}

fn scrub_json_value_depth(value: &Value, depth: usize, stats: &mut RedactionStats) -> Value {
    if depth >= MAX_SCRUB_JSON_DEPTH {
        stats.excluded_fields += 1;
        return Value::String(REDACTED_VALUE.to_owned());
    }
    match value {
        Value::String(s) => {
            let (clean, count) = scrub_secrets(s);
            stats.scrubbed_patterns += count;
            Value::String(clean)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_json_value_depth(item, depth + 1, stats))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_config_key(k) {
                    stats.excluded_fields += 1;
                } else {
                    out.insert(k.clone(), scrub_json_value_depth(v, depth + 1, stats));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Layer 2 linear-time scrubber returning `(scrubbed_text, replacement_count)`.
///
/// Idempotent on already-redacted output (`[REDACTED]`, `[REDACTED_PEM_PRIVATE_KEY]`).
pub fn scrub_secrets(input: &str) -> (String, usize) {
    let mut total = 0usize;
    let (s, c) = scrub_pem_private_keys(input);
    total += c;
    let (s, c) = scrub_auth_headers(&s);
    total += c;
    let (s, c) = scrub_cookie_headers(&s);
    total += c;
    let (s, c) = scrub_scheme_tokens(&s, "bearer");
    total += c;
    let (s, c) = scrub_scheme_tokens(&s, "basic");
    total += c;
    let (s, c) = scrub_url_userinfo(&s);
    total += c;
    let (s, c) = scrub_key_value_params(&s);
    total += c;
    let (s, c) = scrub_pmcp_tokens(&s);
    total += c;
    let (s, c) = scrub_prefixed_tokens(&s);
    total += c;
    let (s, c) = scrub_jwts(&s);
    total += c;
    (s, total)
}

fn scrub_pem_private_keys(input: &str) -> (String, usize) {
    const BEGIN_PREFIX: &str = "-----BEGIN ";
    const PRIVATE_SUFFIX: &str = "PRIVATE KEY-----";
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0usize;

    while let Some(rel) = input[cursor..].find(BEGIN_PREFIX) {
        let start = cursor + rel;
        let label_start = start + BEGIN_PREFIX.len();
        let search_limit = (label_start + 64).min(input.len());
        let label_window = &input[label_start..search_limit];
        let Some(end_label_rel) = label_window.find(PRIVATE_SUFFIX) else {
            out.push_str(&input[cursor..label_start]);
            cursor = label_start;
            continue;
        };
        let label = &label_window[..end_label_rel];
        if !label
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ' || b == b'-')
        {
            out.push_str(&input[cursor..label_start]);
            cursor = label_start;
            continue;
        }
        out.push_str(&input[cursor..start]);
        out.push_str(REDACTED_PEM_BLOCK);
        count += 1;

        let after_header = label_start + end_label_rel + PRIVATE_SUFFIX.len();
        let end_marker = format!("-----END {label}{PRIVATE_SUFFIX}");
        if let Some(end_rel) = input[after_header..].find(&end_marker) {
            cursor = after_header + end_rel + end_marker.len();
        } else {
            cursor = input.len();
        }
    }
    out.push_str(&input[cursor..]);
    (out, count)
}

fn scrub_auth_headers(input: &str) -> (String, usize) {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0usize;
    let bytes = input.as_bytes();

    while cursor < input.len() {
        let next_auth = lower[cursor..].find("authorization:");
        let next_proxy = lower[cursor..].find("proxy-authorization:");
        let (rel, needle_len) = match (next_proxy, next_auth) {
            (Some(p), Some(a)) if p <= a => (p, "proxy-authorization:".len()),
            (Some(_), Some(a)) => (a, "authorization:".len()),
            (Some(p), None) => (p, "proxy-authorization:".len()),
            (None, Some(a)) => (a, "authorization:".len()),
            (None, None) => break,
        };
        let start = cursor + rel;
        let at_boundary = start == 0
            || !(bytes[start - 1].is_ascii_alphanumeric()
                || bytes[start - 1] == b'_'
                || bytes[start - 1] == b'-');
        let after_colon = start + needle_len;
        if !at_boundary {
            out.push_str(&input[cursor..after_colon]);
            cursor = after_colon;
            continue;
        }
        out.push_str(&input[cursor..after_colon]);
        out.push(' ');
        let rest = &input[after_colon..];
        let trimmed_start = rest.len() - rest.trim_start_matches(' ').len();
        let value_rest = &rest[trimmed_start..];
        let end_rel = value_rest
            .find(['\n', '\r', ';', ',', '"', '\'', '}'])
            .unwrap_or(value_rest.len());
        let val = value_rest[..end_rel].trim();
        if val.is_empty() || val == REDACTED_VALUE {
            out.push_str(val);
        } else {
            out.push_str(REDACTED_VALUE);
            count += 1;
        }
        cursor = after_colon + trimmed_start + end_rel;
    }
    out.push_str(&input[cursor..]);
    (out, count)
}

fn scrub_cookie_headers(input: &str) -> (String, usize) {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0usize;
    let bytes = input.as_bytes();

    while cursor < input.len() {
        let next_cookie = lower[cursor..].find("cookie:");
        let next_set_cookie = lower[cursor..].find("set-cookie:");
        let (rel, needle_len) = match (next_set_cookie, next_cookie) {
            (Some(s), Some(c)) if s <= c => (s, "set-cookie:".len()),
            (Some(_), Some(c)) => (c, "cookie:".len()),
            (Some(s), None) => (s, "set-cookie:".len()),
            (None, Some(c)) => (c, "cookie:".len()),
            (None, None) => break,
        };
        let start = cursor + rel;
        let at_boundary = start == 0
            || !(bytes[start - 1].is_ascii_alphanumeric()
                || bytes[start - 1] == b'_'
                || bytes[start - 1] == b'-');
        let after_colon = start + needle_len;
        if !at_boundary {
            out.push_str(&input[cursor..after_colon]);
            cursor = after_colon;
            continue;
        }
        out.push_str(&input[cursor..after_colon]);
        out.push(' ');
        let rest = &input[after_colon..];
        let trimmed_start = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        let value_rest = &rest[trimmed_start..];
        if let Some(rest_after) = value_rest.strip_prefix(REDACTED_VALUE) {
            let boundary = rest_after.as_bytes().first().is_none_or(|b| {
                matches!(b, b'\n' | b'\r' | b'"' | b'\'' | b'}' | b']' | b' ' | b'\t')
            });
            if boundary {
                out.push_str(REDACTED_VALUE);
                cursor = after_colon + trimmed_start + REDACTED_VALUE.len();
                continue;
            }
        }
        let mut end_rel = 0usize;
        let vbytes = value_rest.as_bytes();
        while end_rel < vbytes.len() {
            let b = vbytes[end_rel];
            if matches!(b, b'\n' | b'\r' | b'"' | b'\'' | b'}' | b']') {
                break;
            }
            if b == b'\\'
                && end_rel + 1 < vbytes.len()
                && matches!(vbytes[end_rel + 1], b'n' | b'r' | b'"')
            {
                break;
            }
            end_rel += 1;
        }
        let val = value_rest[..end_rel].trim();
        if val.is_empty() || val == REDACTED_VALUE {
            out.push_str(val);
        } else {
            out.push_str(REDACTED_VALUE);
            count += 1;
        }
        cursor = after_colon + trimmed_start + end_rel;
    }
    out.push_str(&input[cursor..]);
    (out, count)
}

fn scrub_scheme_tokens(input: &str, scheme_lower: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let slen = scheme_lower.len();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let at_boundary = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-');
        if at_boundary
            && i + slen < bytes.len()
            && input.is_char_boundary(i)
            && input.is_char_boundary(i + slen)
            && input[i..i + slen].eq_ignore_ascii_case(scheme_lower)
            && bytes[i + slen].is_ascii_whitespace()
        {
            out.push_str(&input[i..i + slen]);
            let mut j = i + slen;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                out.push(bytes[j] as char);
                j += 1;
            }
            let rest = &input[j..];
            let tok_end = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '}')
                })
                .unwrap_or(rest.len());
            let tok = &rest[..tok_end];
            if tok.is_empty() || tok == REDACTED_VALUE {
                out.push_str(tok);
            } else {
                out.push_str(REDACTED_VALUE);
                count += 1;
            }
            i = j + tok_end;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn scrub_url_userinfo(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0usize;

    while let Some(rel) = input[cursor..].find("://") {
        let marker = cursor + rel;
        let auth_start = marker + 3;
        let rest = &input[auth_start..];
        let auth_end = rest
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '"' | '\'' | ')' | '}' | ',' | ';')
                    || c.is_whitespace()
            })
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            out.push_str(&input[cursor..auth_start]);
            if userinfo == REDACTED_VALUE {
                out.push_str(REDACTED_VALUE);
            } else {
                out.push_str(REDACTED_VALUE);
                count += 1;
            }
            out.push('@');
            cursor = auth_start + at_pos + 1;
        } else {
            out.push_str(&input[cursor..auth_start]);
            cursor = auth_start;
        }
    }
    out.push_str(&input[cursor..]);
    (out, count)
}

fn scrub_key_value_params(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let mut matched = false;
        let at_boundary = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-');
        if at_boundary && input.is_char_boundary(i) {
            for &key in SENSITIVE_PARAM_KEYS {
                let klen = key.len();
                if i + klen < bytes.len()
                    && input.is_char_boundary(i + klen)
                    && input[i..i + klen].eq_ignore_ascii_case(key)
                {
                    let mut j = i + klen;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                        j += 1;
                        while j < bytes.len() && bytes[j] == b' ' {
                            j += 1;
                        }
                        let quote = if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                            let q = bytes[j];
                            j += 1;
                            Some(q)
                        } else {
                            None
                        };
                        let mut k = j;
                        if let Some(q) = quote {
                            while k < bytes.len() {
                                if bytes[k] == b'\\' && k + 1 < bytes.len() {
                                    k += 2;
                                    continue;
                                }
                                if bytes[k] == q {
                                    break;
                                }
                                k += 1;
                            }
                        } else {
                            while k < bytes.len()
                                && !bytes[k].is_ascii_whitespace()
                                && !matches!(
                                    bytes[k],
                                    b',' | b';' | b'&' | b'#' | b')' | b'}' | b'"' | b'\''
                                )
                            {
                                k += 1;
                            }
                        }
                        let raw_val = &input[j..k];
                        out.push_str(&input[i..j]);
                        if raw_val.is_empty() || raw_val == REDACTED_VALUE {
                            out.push_str(raw_val);
                        } else {
                            out.push_str(REDACTED_VALUE);
                            count += 1;
                        }
                        i = k;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

fn scrub_pmcp_tokens(input: &str) -> (String, usize) {
    const PREFIX: &str = "pmcp_";
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;
    let bytes = input.as_bytes();

    while i < bytes.len() {
        let at_boundary = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-');
        if at_boundary && input.is_char_boundary(i) && input[i..].starts_with(PREFIX) {
            let rest = &input[i + PREFIX.len()..];
            // Exact `pmcp_<16hex>_<43base64url>` match or general `pmcp_` token >= 8 chars.
            let body_len = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                .unwrap_or(rest.len());
            if body_len >= 8 {
                out.push_str(REDACTED_VALUE);
                count += 1;
                i += PREFIX.len() + body_len;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn scrub_prefixed_tokens(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;
    let bytes = input.as_bytes();

    while i < bytes.len() {
        let mut matched = false;
        let at_boundary = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-');
        if at_boundary && input.is_char_boundary(i) {
            for &prefix in SECRET_TOKEN_PREFIXES {
                if input[i..].starts_with(prefix) {
                    let rest = &input[i + prefix.len()..];
                    let body_len = rest
                        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                        .unwrap_or(rest.len());
                    if body_len >= 8 {
                        out.push_str(REDACTED_VALUE);
                        count += 1;
                        i += prefix.len() + body_len;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

fn scrub_jwts(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;

    while i < bytes.len() {
        let at_boundary = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-');
        if at_boundary && bytes[i..].starts_with(b"eyJ") {
            let mut p = i;
            let mut valid = true;
            for idx in 0..3 {
                let seg_start = p;
                while p < bytes.len()
                    && (bytes[p].is_ascii_alphanumeric() || matches!(bytes[p], b'-' | b'_'))
                {
                    p += 1;
                }
                if p - seg_start < 10 {
                    valid = false;
                    break;
                }
                if idx < 2 {
                    if p >= bytes.len() || bytes[p] != b'.' {
                        valid = false;
                        break;
                    }
                    p += 1;
                }
            }
            if valid {
                out.push_str(REDACTED_VALUE);
                count += 1;
                i = p;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn count_excluded_secret_files(home: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(home) else {
        return 0;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_excluded_diagnostic_file(&name) {
            count += 1;
            // Count nested secret files inside excluded directories without reading their contents.
            if entry.file_type().is_ok_and(|ft| ft.is_dir())
                && let Ok(sub_entries) = std::fs::read_dir(entry.path())
            {
                count += sub_entries.flatten().count();
            }
        }
    }
    count
}

fn read_redacted_log_tail(home: &Path, stats: &mut RedactionStats) -> Vec<Value> {
    let log_path = crate::paths::daemon_log_path(home);
    let Ok(mut file) = File::open(log_path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let start = meta.len().saturating_sub(MAX_LOG_TAIL_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if file.take(MAX_LOG_TAIL_BYTES).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    // If we sought into the middle of the file, drop the likely-truncated first line.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(MAX_LOG_TAIL_LINES);
    lines[skip..]
        .iter()
        .map(|line| {
            if let Ok(parsed) = serde_json::from_str::<Value>(line) {
                scrub_json_value(&parsed, stats)
            } else {
                let (clean, count) = scrub_secrets(line);
                stats.scrubbed_patterns += count;
                Value::String(clean)
            }
        })
        .collect()
}

/// Builds the structured, two-layer redacted payload for `diagnostics.response`.
pub async fn build_redacted_diagnostics(request_id: &str, state: &SharedDaemonState) -> Value {
    let mut stats = RedactionStats {
        excluded_secret_files: count_excluded_secret_files(&state.lyrel_home),
        excluded_fields: 0,
        scrubbed_patterns: 0,
    };

    let listen = state
        .advertised_direct_endpoint()
        .map(|ep| ep.host_port)
        .map(|raw| {
            let (clean, c) = scrub_secrets(&raw);
            stats.scrubbed_patterns += c;
            clean
        });

    let daemon_config = scrub_json_value(&state.daemon_config.get(), &mut stats);

    let host_dir = state.connected_hosts.list();
    let online_hosts = host_dir
        .hosts
        .iter()
        .filter(|h| h.status == HostStatus::Online)
        .count();

    let mut provider_ids: Vec<String> = state
        .agents
        .snapshots()
        .all_providers()
        .into_iter()
        .map(|p| p.provider_id().to_owned())
        .collect();
    provider_ids.sort();

    let plugin_summaries = state.plugins.list_plugins();
    let enabled_plugins = plugin_summaries.iter().filter(|p| p.enabled).count();
    let safe_plugins: Vec<Value> = plugin_summaries
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "version": p.version,
                "enabled": p.enabled,
                "required": p.required,
                "state": p.state,
            })
        })
        .collect();

    let project_count = state.projects.list().len();
    let workspace_count = state
        .workspaces
        .list(true, false)
        .map(|w| w.len())
        .unwrap_or(0);
    let agent_count = state
        .agents
        .list_agents(true, true)
        .map(|a| a.len())
        .unwrap_or(0);
    let terminal_count = tokio::time::timeout(
        Duration::from_millis(250),
        state.terminals.list_terminals(None, None),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .map(|t| t.len())
    .unwrap_or(0);
    let push_token_count = state.notifications.list_push_tokens().len();

    let recent_logs = read_redacted_log_tail(&state.lyrel_home, &mut stats);

    let body = json!({
        "requestId": request_id,
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "generatedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "serverId": state.access.server_id(),
        "listen": listen,
        "daemonConfig": daemon_config,
        "hosts": {
            "count": host_dir.hosts.len(),
            "onlineCount": online_hosts,
        },
        "providers": {
            "count": provider_ids.len(),
            "ids": provider_ids,
        },
        "plugins": {
            "count": safe_plugins.len(),
            "enabledCount": enabled_plugins,
            "items": safe_plugins,
        },
        "counts": {
            "projects": project_count,
            "workspaces": workspace_count,
            "agents": agent_count,
            "terminals": terminal_count,
            "pushTokens": push_token_count,
        },
        "recentLogs": recent_logs,
        "redaction": {
            "excludedSecretFiles": stats.excluded_secret_files,
            "excludedFields": stats.excluded_fields,
            "scrubbedPatterns": stats.scrubbed_patterns,
            "layer1StructuralExclusion": true,
            "layer2PatternScrubber": true,
        }
    });

    // Defense-in-depth second pass over every string leaf without stripping our own
    // safe numeric summary keys (`counts.pushTokens`, `redaction.excludedSecretFiles`).
    scrub_string_leaves(body)
}

fn scrub_string_leaves(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(scrub_secrets(&s).0),
        Value::Array(items) => Value::Array(items.into_iter().map(scrub_string_leaves).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, scrub_string_leaves(v)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer1_excludes_all_sensitive_paths() {
        for secret in [
            "daemon-keypair.json",
            "client-keypair.json",
            ".client-keypair.json.tmp",
            "client-keypair.json.hosts/host-a.json",
            "hosts.json",
            "hosts-backup.json",
            "local-credential.json",
            "hub-relationship.json",
            "hub-credentials.json",
            "hub-cli-auth.json",
            "push-tokens.json",
            "secure-store.json",
            "secure-store.json.bak",
            ".env",
            ".env.local",
            "config/.env.production",
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
            "id_dsa",
            "terminal-worker/state.json",
            "oauth-signing-key.pem",
            "server.key",
        ] {
            assert!(
                is_excluded_diagnostic_file(secret),
                "expected excluded: {secret}"
            );
        }
        assert!(!is_excluded_diagnostic_file("daemon.log"));
        assert!(!is_excluded_diagnostic_file("lyrel.json"));
        assert!(!is_excluded_diagnostic_file("environment.json"));
    }

    #[test]
    fn layer2_scrubs_cookies_jwts_and_truncated_pmcp_tokens() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyLTEyMyJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let raw = format!(
            "Cookie: sid=secret123; theme=dark\nSet-Cookie: session=topsecret; HttpOnly\njwt={jwt} short=pmcp_0123456789abcdef keep=pmcp_abc12"
        );
        let (once, n1) = scrub_secrets(&raw);
        assert!(n1 >= 4, "expected >= 4 hits, got {n1}: {once}");
        assert!(!once.contains("secret123"));
        assert!(!once.contains("topsecret"));
        assert!(!once.contains("theme=dark"));
        assert!(!once.contains(jwt));
        assert!(!once.contains("pmcp_0123456789abcdef"));
        assert!(once.contains("pmcp_abc12"));

        let (twice, n2) = scrub_secrets(&once);
        assert_eq!(n2, 0);
        assert_eq!(once, twice);
    }

    #[test]
    fn layer2_scrubber_is_idempotent_and_preserves_utf8() {
        let raw =
            "错误：连接失败 https://u:pass@h.test/api?token=secret123&ok=1 Bearer abc.def.ghi";
        let (once, n1) = scrub_secrets(raw);
        assert!(n1 >= 3);
        assert!(once.contains("错误：连接失败"));
        assert!(once.contains("ok=1"));
        assert!(!once.contains("pass"));
        assert!(!once.contains("secret123"));
        assert!(!once.contains("abc.def.ghi"));

        let (twice, n2) = scrub_secrets(&once);
        assert_eq!(n2, 0);
        assert_eq!(once, twice);
    }
}
