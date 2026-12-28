//! Client two-layer redacted diagnostics exporter (`DiagnosticsExporter`).
//!
//! Merges a client runtime summary, optional daemon `diagnostics.response` payload,
//! extra log lines, and optional local file snapshots while enforcing two independent
//! defense layers:
//! - **Layer 1 (file / key exclusion):** Drops sensitive files (`hosts.json`,
//!   `daemon-keypair.json`, `client-keypair.json*`, `local-credential*`,
//!   `hub-relationship*`, `hub-credentials.json*`, `hub-cli-auth.json*`,
//!   `push-tokens.json*`, `secure-store.json*`, `terminal-worker/*`, private keys,
//!   OAuth secrets/signing keys, `.env*`) and recursively removes sensitive JSON object keys.
//! - **Layer 2 (linear-time pattern scrubber):** Scrubs `pmcp_` tokens (body length >= 8,
//!   including full `pmcp_<16hex>_<43base64url>` and truncated forms),
//!   `Authorization: Bearer` / `Basic`, `Cookie` / `Set-Cookie`, well-known
//!   API key prefixes, JWTs, PEM private key blocks (including JSON-escaped `\n`),
//!   URL userinfo credentials, and sensitive URL query parameters (`token`, `invite`,
//!   `password`, `secret`, `ticket`, `key`, etc.).
//!
//! Pure in-memory merging and redaction run cleanly on all targets including `wasm32`.
//! Local `$LYREL_HOME` inspection and writing reports to disk are strictly gated to
//! `#[cfg(not(target_arch = "wasm32"))]`.

use std::collections::BTreeSet;

use nsh_core::prelude::*;
use serde_json::{Map, Value};

#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

const REDACTED_PMCP: &str = "[REDACTED_PMCP_TOKEN]";
const REDACTED_API_KEY: &str = "[REDACTED_API_KEY]";
const REDACTED_PRIVATE_KEY: &str = "[REDACTED_PRIVATE_KEY]";
const REDACTED_JWT: &str = "[REDACTED_JWT]";
const REDACTED_VALUE: &str = "[REDACTED]";

/// Input payload for [`DiagnosticsExporter::build_report`] and [`DiagnosticsExporter::export_to_file`].
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiagnosticsExportInputDto {
    /// JSON object (or plain text) summarizing client runtime state.
    pub client_summary_json: String,
    /// Optional JSON payload returned by daemon `diagnostics.request` / `diagnostics.response`.
    pub daemon_diagnostics_json: Option<String>,
    /// Optional extra trailing log lines (for example from `DesktopDaemon.readLogs`).
    pub extra_logs: Option<Vec<String>>,
    /// Optional JSON object mapping `{ "<relativePath>": "<fileContent>" }` to filter and merge.
    pub local_files_json: Option<String>,
    /// Optional `$LYREL_HOME` path to inspect safe non-secret metadata on native targets.
    pub lyrel_home: Option<String>,
    /// Optional Unix epoch timestamp in milliseconds for deterministic exports.
    pub exported_at_ms: Option<i64>,
}

/// Output of [`DiagnosticsExporter::build_report`].
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiagnosticsExportResultDto {
    /// Merged, two-layer redacted JSON diagnostics report.
    pub report_json: String,
    /// Normalized names or categories excluded by Layer 1 (never file contents).
    pub excluded_files: Vec<String>,
    /// Number of JSON object fields removed by Layer 1 key exclusion.
    pub redacted_field_count: u32,
    /// Number of sensitive substrings replaced by Layer 2 pattern scrubbing.
    pub scrubbed_match_count: u32,
    /// Whether native `$LYREL_HOME` metadata inspection was performed.
    pub local_home_included: bool,
}

/// Output of [`DiagnosticsExporter::scrub_text`].
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiagnosticsScrubResultDto {
    /// Scrubbed output string.
    pub text: String,
    /// Number of sensitive substrings replaced.
    pub match_count: u32,
}

/// Output of [`DiagnosticsExporter::export_to_file`].
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiagnosticsFileExportResultDto {
    /// Destination path written to disk.
    pub output_path: String,
    /// UTF-8 byte count written to `output_path`.
    pub bytes_written: u64,
    /// Normalized names or categories excluded by Layer 1 (never file contents).
    pub excluded_files: Vec<String>,
    /// Number of JSON object fields removed by Layer 1 key exclusion.
    pub redacted_field_count: u32,
    /// Number of sensitive substrings replaced by Layer 2 pattern scrubbing.
    pub scrubbed_match_count: u32,
}

/// Two-layer redacted diagnostics exporter exposed to TSX as `DiagnosticsExporter`.
#[module]
pub struct DiagnosticsExporter;

#[module]
impl DiagnosticsExporter {
    /// Merges client and daemon diagnostics payloads and applies Layer 1 exclusion + Layer 2 scrubbing.
    ///
    /// Runs purely in memory and works cleanly on Web (`wasm32`) as well as native targets.
    pub fn build_report(
        input: DiagnosticsExportInputDto,
    ) -> Result<DiagnosticsExportResultDto, String> {
        build_redacted_report(&input)
    }

    /// Runs Layer 2 secret pattern scrubbing on an arbitrary text string.
    pub fn scrub_text(text: String) -> DiagnosticsScrubResultDto {
        let (scrubbed, count) = scrub_string(&text);
        DiagnosticsScrubResultDto {
            text: scrubbed,
            match_count: count,
        }
    }

    /// Builds a two-layer redacted diagnostics report and writes it atomically to `outputPath`.
    ///
    /// Returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Web (`wasm32`).
    pub fn export_to_file(
        output_path: String,
        input: DiagnosticsExportInputDto,
    ) -> Result<DiagnosticsFileExportResultDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (output_path, input);
            Err(feature_unavailable_error(
                "DiagnosticsExporter.exportToFile",
                "writing diagnostics bundles to disk is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let trimmed = output_path.trim();
            if trimmed.is_empty() {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "outputPath must not be empty",
                    false,
                ));
            }
            let report = build_redacted_report(&input)?;
            let path = std::path::Path::new(trimmed);
            write_file_atomic(path, report.report_json.as_bytes())?;
            Ok(DiagnosticsFileExportResultDto {
                output_path: trimmed.to_owned(),
                bytes_written: report.report_json.len() as u64,
                excluded_files: report.excluded_files,
                redacted_field_count: report.redacted_field_count,
                scrubbed_match_count: report.scrubbed_match_count,
            })
        }
    }
}

#[derive(Default)]
struct RedactionStats {
    excluded_files: BTreeSet<String>,
    redacted_fields: u32,
    scrubbed_matches: u32,
}

fn build_redacted_report(
    input: &DiagnosticsExportInputDto,
) -> Result<DiagnosticsExportResultDto, String> {
    let mut stats = RedactionStats::default();

    let client_val = parse_and_redact_payload(&input.client_summary_json, &mut stats);
    let daemon_val = input
        .daemon_diagnostics_json
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse_and_redact_payload(s, &mut stats))
        .unwrap_or(Value::Null);

    let logs_val = if let Some(lines) = &input.extra_logs {
        let mut out = Vec::with_capacity(lines.len());
        for line in lines {
            let (scrubbed, n) = scrub_string(line);
            stats.scrubbed_matches = stats.scrubbed_matches.saturating_add(n);
            out.push(Value::String(scrubbed));
        }
        Value::Array(out)
    } else {
        Value::Array(Vec::new())
    };

    let files_val = if let Some(raw_files) = &input.local_files_json {
        if raw_files.trim().is_empty() {
            Value::Object(Map::new())
        } else {
            let parsed: Value = serde_json::from_str(raw_files).map_err(|err| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("localFilesJson must be a valid JSON object: {err}"),
                    false,
                )
            })?;
            let Some(obj) = parsed.as_object() else {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    "localFilesJson must be a JSON object",
                    false,
                ));
            };
            let mut safe_files = Map::new();
            for (path, content) in obj {
                if let Some(category) = classify_excluded_file(path) {
                    stats.excluded_files.insert(category);
                    continue;
                }
                let redacted_content = redact_value(content.clone(), &mut stats);
                let (safe_key, key_hits) = scrub_string(path);
                stats.scrubbed_matches = stats.scrubbed_matches.saturating_add(key_hits);
                safe_files.insert(safe_key, redacted_content);
            }
            Value::Object(safe_files)
        }
    } else {
        Value::Object(Map::new())
    };

    #[cfg(not(target_arch = "wasm32"))]
    let (local_home_val, local_home_included) = if let Some(home) = input
        .lyrel_home
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (
            collect_safe_home_metadata(std::path::Path::new(home), &mut stats),
            true,
        )
    } else {
        (Value::Null, false)
    };
    #[cfg(target_arch = "wasm32")]
    let (local_home_val, local_home_included) = (Value::Null, false);

    let exported_at_ms = input.exported_at_ms.unwrap_or_else(current_epoch_ms);
    let excluded_files: Vec<String> = stats.excluded_files.iter().cloned().collect();

    let mut root = Map::new();
    root.insert("schemaVersion".to_owned(), Value::from(1));
    root.insert("exportedAtMs".to_owned(), Value::from(exported_at_ms));
    root.insert("client".to_owned(), client_val);
    root.insert("daemon".to_owned(), daemon_val);
    root.insert("logs".to_owned(), logs_val);
    root.insert("files".to_owned(), files_val);
    root.insert("localHome".to_owned(), local_home_val);
    root.insert(
        "redaction".to_owned(),
        serde_json::json!({
            "layer1ExcludedFiles": excluded_files,
            "layer1RedactedFieldCount": stats.redacted_fields,
            "layer2ScrubbedMatchCount": stats.scrubbed_matches,
        }),
    );

    let report_json = serde_json::to_string_pretty(&Value::Object(root)).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("failed to serialize diagnostics report: {err}"),
            false,
        )
    })?;

    Ok(DiagnosticsExportResultDto {
        report_json,
        excluded_files,
        redacted_field_count: stats.redacted_fields,
        scrubbed_match_count: stats.scrubbed_matches,
        local_home_included,
    })
}

fn parse_and_redact_payload(raw: &str, stats: &mut RedactionStats) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => redact_value(value, stats),
        Err(_) => {
            let (scrubbed, n) = scrub_string(raw);
            stats.scrubbed_matches = stats.scrubbed_matches.saturating_add(n);
            Value::String(scrubbed)
        }
    }
}

fn redact_value(value: Value, stats: &mut RedactionStats) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value,
        Value::String(s) => {
            let (scrubbed, n) = scrub_string(&s);
            stats.scrubbed_matches = stats.scrubbed_matches.saturating_add(n);
            Value::String(scrubbed)
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_value(item, stats))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                // Layer 1: drop entries keyed by an excluded secret filename.
                if let Some(category) = classify_excluded_file(&k) {
                    stats.excluded_files.insert(category);
                    stats.redacted_fields = stats.redacted_fields.saturating_add(1);
                    continue;
                }
                // Layer 1: drop sensitive credential/key fields (keep non-secret boolean presence flags).
                if is_sensitive_key(&k) && !is_safe_boolean_flag(&k, &v) {
                    stats.redacted_fields = stats.redacted_fields.saturating_add(1);
                    continue;
                }
                let (safe_key, key_hits) = scrub_string(&k);
                stats.scrubbed_matches = stats.scrubbed_matches.saturating_add(key_hits);
                out.insert(safe_key, redact_value(v, stats));
            }
            Value::Object(out)
        }
    }
}

/// Returns a sanitized exclusion label if `raw_path` refers to a secret file/directory
/// that Layer 1 must never export.
pub fn classify_excluded_file(raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<String> = trimmed
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if parts.is_empty() {
        return None;
    }

    for part in &parts {
        let norm = part.strip_prefix('.').unwrap_or(part);
        if norm == "terminal-worker" {
            return Some("terminal-worker/*".to_owned());
        }
        if norm == "client-keypair.json.hosts" {
            return Some("client-keypair.json.hosts/*".to_owned());
        }
        if norm.starts_with("client-keypair.json") {
            return Some("client-keypair.json*".to_owned());
        }
        if norm == "daemon-keypair.json" || norm.starts_with("daemon-keypair.json.") {
            return Some("daemon-keypair.json".to_owned());
        }
        if norm == "hosts.json" || norm.starts_with("hosts.json.") || norm.starts_with("hosts-") {
            return Some("hosts.json".to_owned());
        }
        if norm.starts_with("local-credential") {
            return Some("local-credential*".to_owned());
        }
        if norm.starts_with("hub-relationship") {
            return Some("hub-relationship*".to_owned());
        }
        if norm.starts_with("hub-credentials.json") {
            return Some("hub-credentials.json*".to_owned());
        }
        if norm.starts_with("hub-cli-auth.json") {
            return Some("hub-cli-auth.json*".to_owned());
        }
        if norm.starts_with("push-tokens.json") {
            return Some("push-tokens.json*".to_owned());
        }
        if norm.starts_with("secure-store.json") {
            return Some("secure-store.json*".to_owned());
        }
    }

    let base = parts.last()?;
    let norm = base.strip_prefix('.').unwrap_or(base);
    if base == ".env" || base.starts_with(".env.") {
        return Some(".env*".to_owned());
    }
    if norm.ends_with(".pem")
        || norm.ends_with(".key")
        || norm.ends_with(".p12")
        || norm.ends_with(".pfx")
        || norm.ends_with(".jks")
        || norm.starts_with("id_rsa")
        || norm.starts_with("id_ed25519")
        || norm.starts_with("id_ecdsa")
        || norm.starts_with("id_dsa")
        || (norm.contains("private") && norm.contains("key"))
    {
        return Some("device-private-key".to_owned());
    }
    if (norm.contains("oauth")
        && (norm.contains("secret")
            || norm.contains("token")
            || norm.contains("key")
            || norm.contains("cred")))
        || (norm.contains("signing") && norm.contains("key"))
    {
        return Some("oauth-or-signing-secret".to_owned());
    }
    None
}

fn is_safe_boolean_flag(key: &str, value: &Value) -> bool {
    if !value.is_boolean() {
        return false;
    }
    let norm: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    norm.starts_with("has") || norm.starts_with("is") || norm.ends_with("enabled")
}

fn is_sensitive_key(key: &str) -> bool {
    let norm: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if norm.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "passphrase",
        "secret",
        "secrets",
        "token",
        "tokens",
        "accesstoken",
        "refreshtoken",
        "idtoken",
        "authtoken",
        "bearertoken",
        "pushtoken",
        "apikey",
        "xapikey",
        "clientsecret",
        "oauthsecret",
        "signingkey",
        "privatekey",
        "devicekey",
        "deviceprivatekey",
        "daemonkeypair",
        "clientkeypair",
        "seed",
        "seedb64",
        "credential",
        "credentials",
        "authorization",
        "proxyauthorization",
        "cookie",
        "setcookie",
        "invite",
        "invitetoken",
        "invitelink",
        "relayinvite",
        "ticket",
        "tunnelticket",
        "mcpauthtoken",
        "sessionsecret",
        "pem",
        "keypair",
        "secretkey",
        "accesskey",
        "secretaccesskey",
        "webhooksecret",
        "passwordhash",
    ];
    if EXACT.contains(&norm.as_str()) {
        return true;
    }
    const SUFFIXES: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "clientsecret",
        "oauthsecret",
        "signingkey",
        "privatekey",
        "apikey",
        "accesstoken",
        "refreshtoken",
        "idtoken",
        "authtoken",
        "bearertoken",
        "seedb64",
        "secretkey",
        "accesskey",
        "webhooksecret",
        "credentials",
    ];
    SUFFIXES.iter().any(|suffix| norm.ends_with(suffix))
}

/// Applies all Layer 2 linear-time secret scrubbers to `input`.
pub fn scrub_string(input: &str) -> (String, u32) {
    let mut total = 0u32;
    let (s, n) = scrub_pem_private_keys(input);
    total = total.saturating_add(n);
    let (s, n) = scrub_pmcp_tokens(&s);
    total = total.saturating_add(n);
    let (s, n) = scrub_auth_and_cookie_headers(&s);
    total = total.saturating_add(n);
    let (s, n) = scrub_api_keys_and_jwts(&s);
    total = total.saturating_add(n);
    let (s, n) = scrub_url_userinfo(&s);
    total = total.saturating_add(n);
    let (s, n) = scrub_sensitive_query_params(&s);
    total = total.saturating_add(n);
    (s, total)
}

fn scrub_pem_private_keys(input: &str) -> (String, u32) {
    const BEGIN_PREFIX: &str = "-----BEGIN ";
    const PRIVATE_KEY_TAIL: &str = "PRIVATE KEY-----";
    const END_PREFIX: &str = "-----END ";

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0u32;

    while cursor < input.len() {
        let rest = &input[cursor..];
        let Some(rel_begin) = rest.find(BEGIN_PREFIX) else {
            out.push_str(rest);
            break;
        };
        let begin_idx = cursor + rel_begin;
        let after_begin = &input[begin_idx + BEGIN_PREFIX.len()..];
        let Some(rel_tail) = after_begin.find(PRIVATE_KEY_TAIL) else {
            out.push_str(&input[cursor..begin_idx + BEGIN_PREFIX.len()]);
            cursor = begin_idx + BEGIN_PREFIX.len();
            continue;
        };
        let label = &after_begin[..rel_tail];
        let valid_label = label
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ');
        if !valid_label {
            out.push_str(&input[cursor..begin_idx + BEGIN_PREFIX.len()]);
            cursor = begin_idx + BEGIN_PREFIX.len();
            continue;
        }

        out.push_str(&input[cursor..begin_idx]);
        let body_start = begin_idx + BEGIN_PREFIX.len() + rel_tail + PRIVATE_KEY_TAIL.len();
        let end_marker = format!("{END_PREFIX}{label}{PRIVATE_KEY_TAIL}");
        if let Some(rel_end) = input[body_start..].find(&end_marker) {
            out.push_str(REDACTED_PRIVATE_KEY);
            cursor = body_start + rel_end + end_marker.len();
        } else {
            out.push_str(REDACTED_PRIVATE_KEY);
            cursor = input.len();
        }
        count = count.saturating_add(1);
    }
    (out, count)
}

fn scrub_pmcp_tokens(input: &str) -> (String, u32) {
    const PREFIX: &str = "pmcp_";
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0u32;

    while i < bytes.len() {
        if bytes[i..].starts_with(PREFIX.as_bytes()) && is_token_left_boundary(bytes, i) {
            let body_start = i + PREFIX.len();
            let mut body_end = body_start;
            while body_end < bytes.len()
                && (bytes[body_end].is_ascii_alphanumeric()
                    || matches!(bytes[body_end], b'_' | b'-'))
            {
                body_end += 1;
            }
            if body_end - body_start >= 8 {
                out.push_str(REDACTED_PMCP);
                count = count.saturating_add(1);
                i = body_end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn scrub_auth_and_cookie_headers(input: &str) -> (String, u32) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0u32;

    while i < bytes.len() {
        // Authorization: Bearer|Basic <token>
        if let Some(val_start) = match_auth_header(input, i) {
            let val_end = scan_auth_value_end(bytes, val_start);
            let value = &input[val_start..val_end];
            if !value.is_empty() && !is_already_redacted_header_value(&input[val_start..]) {
                out.push_str(&input[i..val_start]);
                out.push_str(REDACTED_VALUE);
                count = count.saturating_add(1);
                i = val_end;
                continue;
            }
        }

        // Cookie: <value> / Set-Cookie: <value>
        if let Some(val_start) = match_cookie_header(input, i) {
            let val_end = scan_header_line_end(bytes, val_start);
            let value = input[val_start..val_end].trim();
            if !value.is_empty()
                && !is_already_redacted_header_value(input[val_start..].trim_start())
            {
                out.push_str(&input[i..val_start]);
                out.push_str(REDACTED_VALUE);
                count = count.saturating_add(1);
                i = val_end;
                continue;
            }
        }

        // Standalone `Bearer <token>` (length >= 12) outside an explicit Authorization header.
        if is_token_left_boundary(bytes, i) && starts_with_ignore_ascii_case(&input[i..], "bearer ")
        {
            let val_start = i + 7;
            let val_end = scan_auth_value_end(bytes, val_start);
            let value = &input[val_start..val_end];
            if value.len() >= 12
                && !is_already_redacted_header_value(&input[val_start..])
                && looks_like_token_value(value)
            {
                out.push_str(&input[i..val_start]);
                out.push_str(REDACTED_VALUE);
                count = count.saturating_add(1);
                i = val_end;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn match_auth_header(input: &str, idx: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if !is_token_left_boundary(bytes, idx) {
        return None;
    }
    let slice = &input[idx..];
    let header_len = if starts_with_ignore_ascii_case(slice, "proxy-authorization") {
        "proxy-authorization".len()
    } else if starts_with_ignore_ascii_case(slice, "authorization") {
        "authorization".len()
    } else {
        return None;
    };
    let mut p = idx + header_len;
    while p < bytes.len()
        && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'"' || bytes[p] == b'\'')
    {
        p += 1;
    }
    if p >= bytes.len() || bytes[p] != b':' {
        return None;
    }
    p += 1;
    while p < bytes.len()
        && (bytes[p] == b' ' || bytes[p] == b'\t' || bytes[p] == b'"' || bytes[p] == b'\'')
    {
        p += 1;
    }
    let after_colon = &input[p..];
    let scheme_len = if starts_with_ignore_ascii_case(after_colon, "bearer") {
        6
    } else if starts_with_ignore_ascii_case(after_colon, "basic") {
        5
    } else {
        return None;
    };
    p += scheme_len;
    if p >= bytes.len() || !matches!(bytes[p], b' ' | b'\t') {
        return None;
    }
    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
        p += 1;
    }
    Some(p)
}

fn match_cookie_header(input: &str, idx: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if !is_token_left_boundary(bytes, idx) {
        return None;
    }
    let slice = &input[idx..];
    let header_len = if starts_with_ignore_ascii_case(slice, "set-cookie") {
        "set-cookie".len()
    } else if starts_with_ignore_ascii_case(slice, "cookie") {
        "cookie".len()
    } else {
        return None;
    };
    let mut p = idx + header_len;
    while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
        p += 1;
    }
    if p >= bytes.len() || bytes[p] != b':' {
        return None;
    }
    p += 1;
    while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
        p += 1;
    }
    Some(p)
}

fn is_already_redacted_header_value(s: &str) -> bool {
    const MARKERS: &[&str] = &[
        REDACTED_VALUE,
        REDACTED_PMCP,
        REDACTED_API_KEY,
        REDACTED_PRIVATE_KEY,
        REDACTED_JWT,
    ];
    for marker in MARKERS {
        if let Some(rest) = s.strip_prefix(marker) {
            if rest.is_empty() {
                return true;
            }
            let next = rest.as_bytes()[0];
            if next.is_ascii_whitespace()
                || matches!(
                    next,
                    b'"' | b'\'' | b',' | b';' | b'}' | b')' | b'>' | b'\\'
                )
            {
                return true;
            }
        }
    }
    false
}

fn scan_auth_value_end(bytes: &[u8], start: usize) -> usize {
    let mut p = start;
    while p < bytes.len() {
        let b = bytes[p];
        if b.is_ascii_whitespace()
            || matches!(
                b,
                b'"' | b'\'' | b',' | b';' | b'}' | b']' | b')' | b'>' | b'\\'
            )
        {
            break;
        }
        p += 1;
    }
    p
}

fn scan_header_line_end(bytes: &[u8], start: usize) -> usize {
    let mut p = start;
    while p < bytes.len() {
        let b = bytes[p];
        if matches!(b, b'\r' | b'\n' | b'"' | b'\'' | b'}' | b']') {
            break;
        }
        if b == b'\\' && p + 1 < bytes.len() && matches!(bytes[p + 1], b'n' | b'r' | b'"') {
            break;
        }
        p += 1;
    }
    p
}

fn scrub_api_keys_and_jwts(input: &str) -> (String, u32) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0u32;

    while i < bytes.len() {
        if is_token_left_boundary(bytes, i) {
            if let Some(end) = match_api_key(bytes, i) {
                out.push_str(REDACTED_API_KEY);
                count = count.saturating_add(1);
                i = end;
                continue;
            }
            if let Some(end) = match_jwt(bytes, i) {
                out.push_str(REDACTED_JWT);
                count = count.saturating_add(1);
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn match_api_key(bytes: &[u8], start: usize) -> Option<usize> {
    let rest = &bytes[start..];
    let prefixes: &[(&[u8], usize, bool)] = &[
        (b"sk-proj-", 16, true),
        (b"sk-ant-", 16, true),
        (b"sk-live-", 16, true),
        (b"sk_live_", 16, true),
        (b"pk_live_", 16, true),
        (b"sk-", 20, true),
        (b"github_pat_", 20, true),
        (b"ghp_", 20, false),
        (b"gho_", 20, false),
        (b"ghu_", 20, false),
        (b"ghs_", 20, false),
        (b"ghr_", 20, false),
        (b"glpat-", 20, true),
        (b"xoxb-", 10, true),
        (b"xoxa-", 10, true),
        (b"xoxp-", 10, true),
        (b"xoxr-", 10, true),
        (b"xoxs-", 10, true),
        (b"AIza", 20, true),
        (b"npm_", 20, false),
        (b"hf_", 20, false),
    ];
    for &(prefix, min_tail, allow_dash_underscore) in prefixes {
        if rest.starts_with(prefix) {
            let tail_start = start + prefix.len();
            let mut p = tail_start;
            while p < bytes.len() {
                let b = bytes[p];
                let ok = b.is_ascii_alphanumeric()
                    || (allow_dash_underscore && (b == b'-' || b == b'_'));
                if !ok {
                    break;
                }
                p += 1;
            }
            if p - tail_start >= min_tail {
                return Some(p);
            }
        }
    }
    if (rest.starts_with(b"AKIA") || rest.starts_with(b"ASIA")) && rest.len() >= 20 {
        let tail = &rest[4..20];
        if tail
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            let next_ok = rest.get(20).is_none_or(|b| !b.is_ascii_alphanumeric());
            if next_ok {
                return Some(start + 20);
            }
        }
    }
    None
}

fn match_jwt(bytes: &[u8], start: usize) -> Option<usize> {
    let rest = &bytes[start..];
    if !rest.starts_with(b"eyJ") {
        return None;
    }
    let mut p = start;
    let mut seg_lens = [0usize; 3];
    for (idx, seg_len) in seg_lens.iter_mut().enumerate() {
        let seg_start = p;
        while p < bytes.len() && is_base64url_byte(bytes[p]) {
            p += 1;
        }
        *seg_len = p - seg_start;
        if *seg_len < 10 {
            return None;
        }
        if idx < 2 {
            if p >= bytes.len() || bytes[p] != b'.' {
                return None;
            }
            p += 1;
        }
    }
    Some(p)
}

fn scrub_url_userinfo(input: &str) -> (String, u32) {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0u32;

    while cursor < input.len() {
        let rest = &input[cursor..];
        let Some(rel_sep) = rest.find("://") else {
            out.push_str(rest);
            break;
        };
        let auth_start = cursor + rel_sep + 3;
        out.push_str(&input[cursor..auth_start]);

        let after_sep = &input[auth_start..];
        let authority_end = after_sep
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '"' | '\'' | '\\' | ')' | '>') || c.is_whitespace()
            })
            .unwrap_or(after_sep.len());
        let authority = &after_sep[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            if userinfo.contains(':') && userinfo != REDACTED_VALUE {
                out.push_str(REDACTED_VALUE);
                out.push_str(&authority[at_pos..]);
                count = count.saturating_add(1);
                cursor = auth_start + authority_end;
                continue;
            }
        }
        out.push_str(authority);
        cursor = auth_start + authority_end;
    }
    (out, count)
}

fn scrub_sensitive_query_params(input: &str) -> (String, u32) {
    const PARAMS: &[&str] = &[
        "x-amz-security-token",
        "x-amz-credential",
        "x-amz-signature",
        "refresh_token",
        "client_secret",
        "invite_token",
        "access_token",
        "invitetoken",
        "auth_token",
        "signature",
        "id_token",
        "password",
        "apikey",
        "api_key",
        "passwd",
        "secret",
        "ticket",
        "invite",
        "token",
        "auth",
        "code",
        "pwd",
        "sig",
        "key",
    ];

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0u32;

    while i < bytes.len() {
        let delim_len = if matches!(bytes[i], b'?' | b'&' | b';' | b'#') {
            1
        } else if starts_with_ignore_ascii_case(&input[i..], "%3f")
            || starts_with_ignore_ascii_case(&input[i..], "%26")
        {
            3
        } else {
            0
        };

        if delim_len > 0 {
            let name_start = i + delim_len;
            let after_delim = &input[name_start..];
            let mut matched = None;
            for &param in PARAMS {
                if starts_with_ignore_ascii_case(after_delim, param) {
                    let eq_idx = name_start + param.len();
                    let eq_len = if eq_idx < bytes.len() && bytes[eq_idx] == b'=' {
                        1
                    } else if starts_with_ignore_ascii_case(&input[eq_idx..], "%3d") {
                        3
                    } else {
                        0
                    };
                    if eq_len > 0 {
                        matched = Some((eq_idx, eq_len));
                        break;
                    }
                }
            }
            if let Some((eq_idx, eq_len)) = matched {
                let val_start = eq_idx + eq_len;
                let mut val_end = val_start;
                while val_end < bytes.len() {
                    let b = bytes[val_end];
                    if b.is_ascii_whitespace()
                        || matches!(
                            b,
                            b'&' | b'#'
                                | b'"'
                                | b'\''
                                | b'\\'
                                | b')'
                                | b'>'
                                | b']'
                                | b'}'
                                | b','
                                | b';'
                        )
                    {
                        break;
                    }
                    if b == b'%'
                        && (starts_with_ignore_ascii_case(&input[val_end..], "%26")
                            || starts_with_ignore_ascii_case(&input[val_end..], "%23"))
                    {
                        break;
                    }
                    val_end += 1;
                }
                let val = &input[val_start..val_end];
                if !val.is_empty() && val != REDACTED_VALUE && !val.starts_with("[REDACTED") {
                    out.push_str(&input[i..val_start]);
                    out.push_str(REDACTED_VALUE);
                    count = count.saturating_add(1);
                    i = val_end;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn is_token_left_boundary(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_')
}

fn is_base64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn looks_like_token_value(val: &str) -> bool {
    val.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~' | b'+' | b'/' | b'=')
    })
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn current_epoch_ms() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_safe_home_metadata(home: &std::path::Path, stats: &mut RedactionStats) -> Value {
    let entries = match std::fs::read_dir(home) {
        Ok(rd) => rd,
        Err(_) => return serde_json::json!({ "exists": false }),
    };

    let mut visible_entries = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(category) = classify_excluded_file(&name) {
            stats.excluded_files.insert(category);
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let kind = if meta.is_dir() {
            "dir"
        } else if meta.is_file() {
            "file"
        } else {
            "other"
        };
        visible_entries.push(serde_json::json!({
            "name": name,
            "kind": kind,
            "sizeBytes": if meta.is_file() { meta.len() } else { 0 },
        }));
    }
    visible_entries.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .cmp(&b.get("name").and_then(Value::as_str))
    });

    serde_json::json!({
        "exists": true,
        "entries": visible_entries,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn write_file_atomic(path: &std::path::Path, content: &[u8]) -> Result<(), String> {
    use std::io::Write;

    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("failed to create diagnostics output directory: {err}"),
            false,
        )
    })?;
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("diagnostics"),
        uuid::Uuid::new_v4().simple()
    );
    let tmp_path = parent.join(tmp_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path).map_err(|err| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("failed to create temp diagnostics file: {err}"),
            false,
        )
    })?;
    if let Err(err) = file.write_all(content) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("failed to write temp diagnostics file: {err}"),
            false,
        ));
    }
    drop(file);
    std::fs::rename(&tmp_path, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_path);
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!("failed to finalize diagnostics file: {err}"),
            false,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_PMCP: &str = "pmcp_0123456789abcdef_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefg";
    const TEST_BEARER: &str =
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyLTEyMyJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    const TEST_SK_ANT: &str = "sk-ant-api03-abcdefghijklmnop1234567890";
    const TEST_SK_PROJ: &str = "sk-proj-1234567890abcdefghijklmnop";
    const TEST_GHP: &str = "ghp_1234567890abcdefghijklmnop";
    const TEST_AKIA: &str = "AKIAIOSFODNN7EXAMPLE";
    const TEST_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIIEvgIBADANBgkqhkiG9w0BAQEFAASCBK\n-----END PRIVATE KEY-----";
    const TEST_PASSWORD: &str = "super-secret-password-999";
    const TEST_INVITE: &str = "inv_secret_abc123xyz";
    const TEST_TICKET: &str = "tkt_live_987654321";

    #[test]
    fn layer1_excludes_secret_files_and_credential_keys_leaving_zero_residue() {
        let local_files = serde_json::json!({
            "hosts.json": { "hosts": [{ "id": "h1", "password": TEST_PASSWORD, "token": TEST_PMCP }] },
            "daemon-keypair.json": { "secret": "daemon-ed25519-private-seed" },
            "client-keypair.json": { "seedB64": "client-global-seed" },
            "client-keypair.json.hosts/srv_1.json": { "seedB64": "per-host-seed-xyz" },
            "local-credential.json": { "token": "local-cred-secret-val" },
            "hub-relationship.json": { "secret": "hub-rel-secret-val" },
            "oauth-secrets.json": { "clientSecret": "oauth-cs-secret-val" },
            "jwt-signing-key.pem": TEST_PEM,
            "device-private-key.json": { "privateKey": "dev-priv-key-val" },
            "safe-config.json": { "theme": "dark", "port": 6789 },
        });

        let daemon_diag = serde_json::json!({
            "serverId": "srv_diag_1",
            "version": "0.1.0",
            "hasPassword": true,
            "password": TEST_PASSWORD,
            "credentials": { "oauthSecret": "nested-oauth-secret-val" },
            "daemon-keypair.json": { "private": "must-be-dropped" },
            "nested": {
                "seedB64": "nested-seed-must-be-dropped",
                "signingKey": "nested-signing-key-must-be-dropped",
                "note": "healthy daemon"
            }
        });

        let client_summary = serde_json::json!({
            "appVersion": "0.1.0",
            "platform": "windows",
            "apiKey": TEST_SK_ANT,
        });

        let res = build_redacted_report(&DiagnosticsExportInputDto {
            client_summary_json: client_summary.to_string(),
            daemon_diagnostics_json: Some(daemon_diag.to_string()),
            extra_logs: Some(vec!["info: startup complete".to_owned()]),
            local_files_json: Some(local_files.to_string()),
            lyrel_home: None,
            exported_at_ms: Some(1_700_000_000_000),
        })
        .unwrap();

        let out = &res.report_json;
        for forbidden in [
            TEST_PASSWORD,
            TEST_PMCP,
            TEST_SK_ANT,
            TEST_PEM,
            "daemon-ed25519-private-seed",
            "client-global-seed",
            "per-host-seed-xyz",
            "local-cred-secret-val",
            "hub-rel-secret-val",
            "oauth-cs-secret-val",
            "dev-priv-key-val",
            "nested-oauth-secret-val",
            "must-be-dropped",
            "nested-seed-must-be-dropped",
            "nested-signing-key-must-be-dropped",
        ] {
            assert!(
                !out.contains(forbidden),
                "secret leaked: {forbidden}\n{out}"
            );
        }

        // Benign metadata survives intact.
        assert!(out.contains("srv_diag_1"));
        assert!(out.contains("healthy daemon"));
        assert!(out.contains("\"hasPassword\": true"));
        assert!(out.contains("safe-config.json"));
        assert!(res.redacted_field_count >= 5);
        assert!(res.excluded_files.contains(&"hosts.json".to_owned()));
        assert!(
            res.excluded_files
                .contains(&"daemon-keypair.json".to_owned())
        );
        assert!(
            res.excluded_files
                .contains(&"client-keypair.json*".to_owned())
        );
        assert!(res.excluded_files.contains(&"local-credential*".to_owned()));
        assert!(res.excluded_files.contains(&"hub-relationship*".to_owned()));
    }

    #[test]
    fn layer2_scrubs_all_adversarial_secret_patterns_and_is_idempotent() {
        let log = format!(
            concat!(
                "mcp={pmcp} ",
                "Authorization: Bearer {bearer} ",
                "Proxy-Authorization: Basic dXNlcjpwYXNz ",
                "Cookie: sid=secretcookie123\n",
                "k1={sk_ant} k2={sk_proj} k3={ghp} k4={akia} ",
                "pem={pem} ",
                "url=https://alice:{pw}@relay.example/ws?token={tok}&invite={inv}&password={pw}&secret=s3cr3t&ticket={tkt}&key=mykey123&ok=keepme"
            ),
            pmcp = TEST_PMCP,
            bearer = TEST_BEARER,
            sk_ant = TEST_SK_ANT,
            sk_proj = TEST_SK_PROJ,
            ghp = TEST_GHP,
            akia = TEST_AKIA,
            pem = TEST_PEM,
            pw = TEST_PASSWORD,
            tok = "tok_url_999",
            inv = TEST_INVITE,
            tkt = TEST_TICKET,
        );

        let (scrubbed, hits) = scrub_string(&log);
        assert!(hits >= 12, "expected >= 12 hits, got {hits}: {scrubbed}");

        for secret in [
            TEST_PMCP,
            TEST_BEARER,
            "dXNlcjpwYXNz",
            "secretcookie123",
            TEST_SK_ANT,
            TEST_SK_PROJ,
            TEST_GHP,
            TEST_AKIA,
            "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBK",
            "alice:",
            TEST_PASSWORD,
            "tok_url_999",
            TEST_INVITE,
            "s3cr3t",
            TEST_TICKET,
            "mykey123",
        ] {
            assert!(
                !scrubbed.contains(secret),
                "secret survived layer 2 scrub: {secret}\n{scrubbed}"
            );
        }

        // Harmless query parameter preserved.
        assert!(scrubbed.contains("ok=keepme"));

        // Second pass must be idempotent (0 additional matches, identical output).
        let (second, second_hits) = scrub_string(&scrubbed);
        assert_eq!(second_hits, 0, "expected idempotent scrub, got: {second}");
        assert_eq!(second, scrubbed);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_home_scan_and_export_to_file_exclude_secrets() {
        let dir = tempfile::TempDir::new().unwrap();
        let home = dir.path().join("lyrel-home");
        std::fs::create_dir_all(home.join("client-keypair.json.hosts")).unwrap();
        std::fs::create_dir_all(home.join("terminal-worker")).unwrap();
        std::fs::write(
            home.join("hosts.json"),
            r#"{"password":"top-secret-host-pw"}"#,
        )
        .unwrap();
        std::fs::write(
            home.join("daemon-keypair.json"),
            r#"{"seed":"top-secret-seed"}"#,
        )
        .unwrap();
        std::fs::write(
            home.join("client-keypair.json.hosts").join("srv_1.json"),
            r#"{"seed":"top-secret-cli-seed"}"#,
        )
        .unwrap();
        std::fs::write(home.join("local-credential.json"), "top-secret-local-cred").unwrap();
        std::fs::write(home.join("hub-relationship.json"), "top-secret-hub-rel").unwrap();
        std::fs::write(home.join("lyrel.json"), r#"{"listen":"127.0.0.1:6789"}"#).unwrap();

        let out_path = dir.path().join("diag-out.json");
        let res = DiagnosticsExporter::export_to_file(
            out_path.to_string_lossy().into_owned(),
            DiagnosticsExportInputDto {
                client_summary_json: serde_json::json!({
                    "note": format!("seen {TEST_PMCP}")
                })
                .to_string(),
                daemon_diagnostics_json: None,
                extra_logs: Some(vec![format!("Authorization: Bearer {TEST_BEARER}")]),
                local_files_json: None,
                lyrel_home: Some(home.to_string_lossy().into_owned()),
                exported_at_ms: Some(42),
            },
        )
        .unwrap();

        let written = std::fs::read_to_string(&out_path).unwrap();
        assert_eq!(res.bytes_written, written.len() as u64);
        assert!(written.contains("lyrel.json"));
        for secret in [
            "top-secret-host-pw",
            "top-secret-seed",
            "top-secret-cli-seed",
            "top-secret-local-cred",
            "top-secret-hub-rel",
            TEST_PMCP,
            TEST_BEARER,
        ] {
            assert!(
                !written.contains(secret),
                "leaked in exported file: {secret}"
            );
        }
        assert!(res.excluded_files.contains(&"hosts.json".to_owned()));
        assert!(
            res.excluded_files
                .contains(&"daemon-keypair.json".to_owned())
        );
        assert!(
            res.excluded_files
                .contains(&"client-keypair.json.hosts/*".to_owned())
        );
        assert!(res.excluded_files.contains(&"terminal-worker/*".to_owned()));
        assert!(res.excluded_files.contains(&"local-credential*".to_owned()));
        assert!(res.excluded_files.contains(&"hub-relationship*".to_owned()));
    }

    #[test]
    fn layer1_excludes_push_tokens_and_layer2_scrubs_truncated_pmcp_tokens() {
        assert_eq!(
            classify_excluded_file("push-tokens.json"),
            Some("push-tokens.json*".to_owned())
        );
        assert_eq!(
            classify_excluded_file(".push-tokens.json.bak"),
            Some("push-tokens.json*".to_owned())
        );

        let tail16 = "pmcp_0123456789abcdef";
        let tail41 = "pmcp_0123456789abcdef_ABCDEFGHIJKLMNOPQRSTUVWX";
        let sample = format!("t1={tail16} t2={tail41} short=pmcp_abc12");
        let (scrubbed, hits) = scrub_string(&sample);
        assert_eq!(hits, 2, "expected 2 truncated pmcp_ hits: {scrubbed}");
        assert!(!scrubbed.contains(tail16));
        assert!(!scrubbed.contains(tail41));
        assert!(scrubbed.contains("pmcp_abc12"));

        let (second, second_hits) = scrub_string(&scrubbed);
        assert_eq!(second_hits, 0);
        assert_eq!(second, scrubbed);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn write_file_atomic_creates_and_replaces_file_with_private_mode_on_unix() {
        let dir = tempfile::TempDir::new().unwrap();
        let out_path = dir.path().join("nested").join("diag.json");
        write_file_atomic(&out_path, br#"{"v":1}"#).unwrap();
        assert_eq!(std::fs::read(&out_path).unwrap(), br#"{"v":1}"#);

        write_file_atomic(&out_path, br#"{"v":2}"#).unwrap();
        assert_eq!(std::fs::read(&out_path).unwrap(), br#"{"v":2}"#);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&out_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // No stray temp files remain after atomic rename.
        let names: Vec<_> = std::fs::read_dir(out_path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["diag.json".to_owned()]);
    }
}
