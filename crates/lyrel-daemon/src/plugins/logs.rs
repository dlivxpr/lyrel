//! Bounded per-plugin memory tail ring buffer with structured redacted mirror to `daemon.log`.
//!
//! Guarantees:
//! - Every plugin gets an independent fixed-capacity ring buffer (`VecDeque<PluginLogEntry>`).
//! - Known secrets, tokens, `Authorization` headers, `Bearer`/`Basic` credentials, and sensitive
//!   JSON field values are redacted before entering memory OR `daemon.log`.
//! - Raw binary payloads (`0x20`–`0x2f`) are never stringified into logs.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use lyrel_protocol::session::plugins::{PluginLogEntry, PluginLogLevel};
use serde_json::{Map, Value, json};

use crate::supervisor::append_daemon_log;

/// Default maximum number of log entries retained per plugin in memory.
pub const DEFAULT_PLUGIN_LOG_CAPACITY: usize = 500;

/// Maximum recursion depth allowed when redacting nested JSON values.
const MAX_REDACT_JSON_DEPTH: usize = 32;

/// Replacement token substituted for redacted secrets and credentials.
pub const REDACTED_VALUE: &str = "[REDACTED]";

const SENSITIVE_FIELD_MARKERS: &[&str] = &[
    "authorization",
    "bearer",
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "private_key",
    "privatekey",
    "credential",
    "cookie",
    "session_token",
    "access_key",
];

const SECRET_PREFIXES: &[&str] = &[
    "sk-", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "xoxb-", "xoxp-", "pmcp_", "AKIA",
];

struct PluginLogBuffer {
    entries: VecDeque<PluginLogEntry>,
    truncated: bool,
}

impl PluginLogBuffer {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            truncated: false,
        }
    }
}

/// Thread-safe store of bounded per-plugin redacted log ring buffers.
pub struct PluginLogStore {
    capacity: usize,
    buffers: Mutex<HashMap<String, PluginLogBuffer>>,
}

impl Default for PluginLogStore {
    fn default() -> Self {
        Self::new(DEFAULT_PLUGIN_LOG_CAPACITY)
    }
}

impl PluginLogStore {
    /// Creates a new log store retaining up to `capacity` entries per plugin.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            buffers: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the configured maximum number of entries retained per plugin.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Redacts, stores in the plugin's bounded ring buffer, and mirrors to `$LYREL_HOME/daemon.log`.
    pub fn append_entry(
        &self,
        home: &Path,
        plugin_id: &str,
        level: PluginLogLevel,
        message: &str,
        fields: Option<Value>,
    ) {
        let redacted_message = redact_sensitive_text(message);
        let redacted_fields = fields.map(|v| redact_json_value(&v));
        let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

        let entry = PluginLogEntry {
            timestamp,
            level,
            message: redacted_message.clone(),
            fields: redacted_fields.clone(),
        };

        {
            let mut guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            let buf = guard
                .entry(plugin_id.to_owned())
                .or_insert_with(PluginLogBuffer::new);
            if buf.entries.len() >= self.capacity {
                buf.entries.pop_front();
                buf.truncated = true;
            }
            buf.entries.push_back(entry);
        }

        let mut log_fields = Map::new();
        log_fields.insert("pluginId".to_owned(), json!(plugin_id));
        if let Some(Value::Object(extra)) = redacted_fields {
            for (k, v) in extra {
                if k != "pluginId" {
                    log_fields.insert(k, v);
                }
            }
        } else if let Some(other) = redacted_fields {
            log_fields.insert("data".to_owned(), other);
        }
        append_daemon_log(
            home,
            log_level_str(level),
            &format!("[plugin:{plugin_id}] {redacted_message}"),
            Value::Object(log_fields),
        );
    }

    /// Returns a snapshot of the plugin's tail log entries and whether older entries were dropped.
    pub fn get_tail(&self, plugin_id: &str) -> (Vec<PluginLogEntry>, bool) {
        let guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        match guard.get(plugin_id) {
            Some(buf) => (buf.entries.iter().cloned().collect(), buf.truncated),
            None => (Vec::new(), false),
        }
    }

    /// Removes the in-memory ring buffer for `plugin_id` (bounded housekeeping on plugin removal).
    pub fn remove_plugin(&self, plugin_id: &str) {
        let mut guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(plugin_id);
    }
}

/// Converts a [`PluginLogLevel`] to the lowercase level string used in `daemon.log`.
pub const fn log_level_str(level: PluginLogLevel) -> &'static str {
    match level {
        PluginLogLevel::Trace => "trace",
        PluginLogLevel::Debug => "debug",
        PluginLogLevel::Info => "info",
        PluginLogLevel::Warn => "warn",
        PluginLogLevel::Error => "error",
    }
}

/// Recursively redacts sensitive keys and secret substrings inside a JSON value.
pub fn redact_json_value(value: &Value) -> Value {
    redact_json_value_depth(value, 0)
}

fn redact_json_value_depth(value: &Value, depth: usize) -> Value {
    if depth >= MAX_REDACT_JSON_DEPTH {
        return Value::String(REDACTED_VALUE.to_owned());
    }
    match value {
        Value::String(s) => Value::String(redact_sensitive_text(s)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_json_value_depth(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
                    out.insert(k.clone(), Value::String(REDACTED_VALUE.to_owned()));
                } else {
                    out.insert(k.clone(), redact_json_value_depth(v, depth + 1));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SENSITIVE_FIELD_MARKERS.iter().any(|m| lower.contains(m))
}

/// Redacts common credential patterns (`Bearer`, `Basic`, `Authorization:`, key/value secrets,
/// and well-known API token prefixes) without pulling in a regex engine.
pub fn redact_sensitive_text(input: &str) -> String {
    let mut out = redact_auth_header_lines(input);
    out = redact_scheme_tokens(&out, "Bearer ");
    out = redact_scheme_tokens(&out, "bearer ");
    out = redact_scheme_tokens(&out, "Basic ");
    out = redact_scheme_tokens(&out, "basic ");
    out = redact_key_value_secrets(&out);
    out = redact_prefixed_tokens(&out);
    out
}

fn redact_auth_header_lines(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "authorization:";
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(needle) {
        let start = cursor + rel;
        let after_colon = start + needle.len();
        out.push_str(&input[cursor..after_colon]);
        out.push(' ');
        out.push_str(REDACTED_VALUE);
        let rest = &input[after_colon..];
        let end_rel = rest.find(['\n', '\r', ';', ',']).unwrap_or(rest.len());
        cursor = after_colon + end_rel;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_scheme_tokens(input: &str, scheme: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find(scheme) {
        let start = cursor + rel;
        let tok_start = start + scheme.len();
        out.push_str(&input[cursor..tok_start]);
        let rest = &input[tok_start..];
        let tok_end_rel = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '}'))
            .unwrap_or(rest.len());
        let token = &rest[..tok_end_rel];
        if token.is_empty() || token == REDACTED_VALUE {
            out.push_str(token);
        } else {
            out.push_str(REDACTED_VALUE);
        }
        cursor = tok_start + tok_end_rel;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_key_value_secrets(input: &str) -> String {
    const KEYS: &[&str] = &[
        "api_key",
        "apikey",
        "api-key",
        "access_token",
        "refresh_token",
        "client_secret",
        "private_key",
        "secret",
        "password",
        "token",
        "authorization",
    ];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched = false;
        // Match only at start of input or after a non-alphanumeric ASCII boundary.
        let at_boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_boundary && input.is_char_boundary(i) {
            for &key in KEYS {
                if i + key.len() < bytes.len()
                    && input.is_char_boundary(i + key.len())
                    && input[i..i + key.len()].eq_ignore_ascii_case(key)
                {
                    let mut j = i + key.len();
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
                        out.push_str(&input[i..j]);
                        out.push_str(REDACTED_VALUE);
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
                                    b',' | b';' | b'&' | b')' | b'}' | b'"' | b'\''
                                )
                            {
                                k += 1;
                            }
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
    out
}

fn redact_prefixed_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        let mut matched = false;
        let at_boundary = i == 0
            || !input.as_bytes()[i - 1].is_ascii_alphanumeric() && input.as_bytes()[i - 1] != b'_';
        if at_boundary && input.is_char_boundary(i) {
            for &prefix in SECRET_PREFIXES {
                if input[i..].starts_with(prefix) {
                    let rest = &input[i + prefix.len()..];
                    let body_len = rest
                        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                        .unwrap_or(rest.len());
                    if body_len >= 8 {
                        out.push_str(REDACTED_VALUE);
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
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_and_bearer_tokens() {
        let raw = "Authorization: Bearer super_secret_tok123, api_key=abc123456789, key=sk-1234567890abcdef";
        let redacted = redact_sensitive_text(raw);
        assert!(!redacted.contains("super_secret_tok123"));
        assert!(!redacted.contains("abc123456789"));
        assert!(!redacted.contains("sk-1234567890abcdef"));
        assert!(redacted.contains(REDACTED_VALUE));
    }

    #[test]
    fn redacts_safely_with_multibyte_utf8_text() {
        let raw = "失败原因：系统找不到指定的文件。token=secret_utf8_123456 中文日志 Bearer my_utf8_tok_987";
        let redacted = redact_sensitive_text(raw);
        assert!(redacted.contains("系统找不到指定的文件"));
        assert!(!redacted.contains("secret_utf8_123456"));
        assert!(!redacted.contains("my_utf8_tok_987"));
    }

    #[test]
    fn ring_buffer_bounds_and_marks_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PluginLogStore::new(3);
        for i in 0..5 {
            store.append_entry(
                tmp.path(),
                "demo",
                PluginLogLevel::Info,
                &format!("msg-{i}"),
                None,
            );
        }
        let (entries, truncated) = store.get_tail("demo");
        assert!(truncated);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].message, "msg-2");
        assert_eq!(entries[2].message, "msg-4");

        store.remove_plugin("demo");
        let (after, truncated_after) = store.get_tail("demo");
        assert!(after.is_empty());
        assert!(!truncated_after);
    }

    #[test]
    fn redacts_escaped_quotes_and_bounds_json_recursion_depth() {
        let escaped = r#"secret="abc\"def\"ghi", next=visible"#;
        let redacted = redact_sensitive_text(escaped);
        assert!(!redacted.contains("abc"));
        assert!(!redacted.contains("def"));
        assert!(!redacted.contains("ghi"));
        assert!(redacted.contains("visible"));

        let mut deep = json!("sk-1234567890abcdef");
        for _ in 0..40 {
            deep = json!({ "nested": deep });
        }
        let clean = redact_json_value(&deep);
        let serialized = serde_json::to_string(&clean).unwrap();
        assert!(!serialized.contains("sk-1234567890abcdef"));
        assert!(serialized.contains(REDACTED_VALUE));
    }
}
