//! `AgentTimelineBackend` trait with both `SqliteTimelineBackend` (6 v2 `timeline_*` tables
//! including child scopes) and `MemoryTimelineBackend`, real serialized JSON UTF-8 byte
//! idempotent truncation, append-only `{ seq, retire_from_seq }` Rewind with legacy wire epochs,
//! `wholeTurns` backward pagination, `clientMessageId` alignment, and `select_fork_context_rows`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use uuid::Uuid;

use crate::database::{DaemonDatabase, DatabaseError};

/// Maximum serialized JSON UTF-8 bytes allowed for a `tool_call` timeline item (`64 KiB`).
pub const TOOL_CALL_BUDGET: usize = 64 * 1024;
/// Maximum serialized JSON UTF-8 bytes allowed for non-tool timeline items (`256 KiB`).
pub const ITEM_BUDGET: usize = 256 * 1024;
/// Maximum serialized JSON UTF-8 bytes allowed for plugin timeline card `data` (`64 KiB`).
pub const PLUGIN_TIMELINE_DATA_MAX_BYTES: usize = 64 * 1024;
/// Entries up to this serialized JSON byte size stay intact instead of being trimmed to a marker.
pub const SHORT_STRING: usize = 1024;
/// Maximum nesting depth allowed before emitting `DEPTH_TRUNCATED_MARKER`.
pub const MAX_DEPTH: usize = 64;
/// Default page limit when fetching timeline entries without an explicit limit.
pub const DEFAULT_TIMELINE_FETCH_LIMIT: usize = 200;
/// Soft target count of complete turns when `wholeTurns` backward pagination is requested.
pub const WHOLE_TURNS_SOFT_TARGET: usize = 40;
/// Sentinel byte count indicating a streamed text row has already been truncated.
pub const STREAMED_TEXT_TRUNCATED: i64 = -1;
/// Marker appended to truncated streamed text or depth-capped nodes.
pub const STREAMED_TEXT_TRUNCATED_MARKER: &str = "…[truncated]";

const DEPTH_TRUNCATED_MARKER: &str = "…[truncated]";

// ── Errors ───────────────────────────────────────────────────────────────────

/// Errors returned by timeline backends, truncation validators, and fork selectors.
#[derive(Debug, Error)]
pub enum TimelineError {
    /// Plugin timeline card data exceeded `64 KiB`.
    #[error(
        "Plugin timeline item data exceeds {PLUGIN_TIMELINE_DATA_MAX_BYTES} bytes (got {actual})"
    )]
    PluginDataTooLarge { actual: usize },
    /// Fork boundary epoch or position is no longer available.
    #[error("Selected timeline position is no longer available.")]
    BoundaryUnavailable,
    /// Underlying SQLite database error.
    #[error(transparent)]
    Database(#[from] DatabaseError),
    /// Serialization error.
    #[error("Timeline serialization error: {0}")]
    Serialization(String),
}

impl TimelineError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::PluginDataTooLarge { .. } => "plugin_data_too_large",
            Self::BoundaryUnavailable => "timeline_boundary_unavailable",
            Self::Database(_) => "timeline_database_error",
            Self::Serialization(_) => "timeline_serialization_error",
        }
    }
}

// ── UTF-8 JSON Byte Counting & Idempotent Truncation ─────────────────────────

/// Validates that plugin timeline card `data` fits inside `PLUGIN_TIMELINE_DATA_MAX_BYTES` (`64 KiB`).
pub fn validate_plugin_timeline_data_size(data: &Value) -> Result<(), TimelineError> {
    let bytes = serde_json::to_vec(data)
        .map_err(|e| TimelineError::Serialization(e.to_string()))?
        .len();
    if bytes > PLUGIN_TIMELINE_DATA_MAX_BYTES {
        return Err(TimelineError::PluginDataTooLarge { actual: bytes });
    }
    Ok(())
}

/// Returns the real serialized JSON UTF-8 byte length of `value`.
pub fn json_serialized_bytes(value: &Value) -> usize {
    measure_json_bytes_up_to(value, usize::MAX / 2, 0)
}

/// Returns the JSON string content bytes (excluding surrounding quotes) of `text`.
pub fn json_string_content_bytes(text: &str) -> usize {
    json_string_content_bytes_up_to(text, usize::MAX / 2)
}

fn json_char_bytes(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

fn json_string_content_bytes_up_to(text: &str, limit: usize) -> usize {
    let mut bytes = 0usize;
    for ch in text.chars() {
        bytes = bytes.saturating_add(json_char_bytes(ch));
        if bytes > limit {
            return limit.saturating_add(1);
        }
    }
    bytes
}

fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", (bytes as f64) / 1024.0)
    } else {
        format!("{:.1} MB", (bytes as f64) / (1024.0 * 1024.0))
    }
}

fn truncated_marker(bytes: usize) -> String {
    format!("…[truncated {}]", format_size(bytes))
}

fn retain_text_prefix_by_json_bytes(text: &str, max_bytes: usize) -> (String, usize) {
    if max_bytes == 0 {
        return (String::new(), 0);
    }
    let mut bytes = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let cost = json_char_bytes(ch);
        if bytes + cost > max_bytes {
            break;
        }
        bytes += cost;
        end = idx + ch.len_utf8();
    }
    (text[..end].to_owned(), bytes)
}

fn measure_json_bytes_up_to(value: &Value, limit: usize, depth: usize) -> usize {
    if depth > MAX_DEPTH {
        return limit.saturating_add(1);
    }
    match value {
        Value::Null => 4,
        Value::Bool(b) => {
            if *b {
                4
            } else {
                5
            }
        }
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => {
            if limit < 2 {
                return limit.saturating_add(1);
            }
            2usize.saturating_add(json_string_content_bytes_up_to(s, limit - 2))
        }
        Value::Array(items) => {
            let mut bytes = 2usize;
            if bytes > limit {
                return limit.saturating_add(1);
            }
            for (i, elem) in items.iter().enumerate() {
                if i > 0 {
                    bytes = bytes.saturating_add(1);
                    if bytes > limit {
                        return limit.saturating_add(1);
                    }
                }
                bytes = bytes.saturating_add(measure_json_bytes_up_to(
                    elem,
                    limit.saturating_sub(bytes),
                    depth + 1,
                ));
                if bytes > limit {
                    return limit.saturating_add(1);
                }
            }
            bytes
        }
        Value::Object(map) => {
            let mut bytes = 2usize;
            if bytes > limit {
                return limit.saturating_add(1);
            }
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    bytes = bytes.saturating_add(1);
                }
                bytes = bytes.saturating_add(3); // "", :
                if bytes > limit {
                    return limit.saturating_add(1);
                }
                bytes = bytes.saturating_add(json_string_content_bytes_up_to(
                    k,
                    limit.saturating_sub(bytes),
                ));
                if bytes > limit {
                    return limit.saturating_add(1);
                }
                bytes = bytes.saturating_add(measure_json_bytes_up_to(
                    v,
                    limit.saturating_sub(bytes),
                    depth + 1,
                ));
                if bytes > limit {
                    return limit.saturating_add(1);
                }
            }
            bytes
        }
    }
}

fn find_budget_cap(sizes: &[usize], available: usize) -> usize {
    let mut low = 0usize;
    let mut high = sizes.iter().copied().max().unwrap_or(0);
    while low < high {
        let cap = (low + high).div_ceil(2);
        let total: usize = sizes.iter().map(|s| (*s).min(cap)).sum();
        if total <= available {
            low = cap;
        } else {
            high = cap - 1;
        }
    }
    low
}

fn cut_string_to_bytes(text: &str, max_json_bytes: usize) -> String {
    if max_json_bytes < 2 {
        return String::new();
    }
    let max_content_bytes = max_json_bytes - 2;
    let total_bytes = json_string_content_bytes(text);
    if total_bytes <= max_content_bytes {
        return text.to_owned();
    }
    // Partial data: URLs are unusable to every reader, so replace them whole.
    if text.starts_with("data:") {
        let marker = truncated_marker(total_bytes);
        return if json_string_content_bytes(&marker) <= max_content_bytes {
            marker
        } else {
            String::new()
        };
    }
    let mut marker = truncated_marker(total_bytes);
    let marker_bytes = json_string_content_bytes(&marker);
    if marker_bytes > max_content_bytes {
        let short_marker_bytes = json_string_content_bytes(STREAMED_TEXT_TRUNCATED_MARKER);
        return if short_marker_bytes <= max_content_bytes {
            STREAMED_TEXT_TRUNCATED_MARKER.to_owned()
        } else {
            String::new()
        };
    }
    let mut prefix_budget = max_content_bytes - marker_bytes;
    let (mut prefix, mut kept_bytes) = retain_text_prefix_by_json_bytes(text, prefix_budget);
    marker = truncated_marker(total_bytes.saturating_sub(kept_bytes));
    while kept_bytes + json_string_content_bytes(&marker) > max_content_bytes && !prefix.is_empty()
    {
        prefix_budget = max_content_bytes.saturating_sub(json_string_content_bytes(&marker));
        let next = retain_text_prefix_by_json_bytes(&prefix, prefix_budget);
        prefix = next.0;
        kept_bytes = next.1;
        marker = truncated_marker(total_bytes.saturating_sub(kept_bytes));
    }
    if kept_bytes + json_string_content_bytes(&marker) > max_content_bytes {
        return String::new();
    }
    prefix.push_str(&marker);
    prefix
}

fn fit_container_entry(
    element: &Value,
    available: usize,
    depth: usize,
    has_kept_entries: bool,
) -> Option<(Value, usize)> {
    let size = measure_json_bytes_up_to(element, available, depth + 1);
    if size <= available {
        return Some((element.clone(), size));
    }
    if has_kept_entries
        && (available < SHORT_STRING
            || measure_json_bytes_up_to(element, SHORT_STRING, depth + 1) <= SHORT_STRING)
    {
        return None;
    }
    let next = fit_value(element, available, depth + 1);
    let next_size = measure_json_bytes_up_to(&next, available, depth + 1);
    if next_size <= available {
        Some((next, next_size))
    } else {
        None
    }
}

fn fit_array(items: &[Value], budget: usize, depth: usize) -> Value {
    let inner = budget.saturating_sub(2);
    let mut used = 0usize;
    let mut output = Vec::new();
    for elem in items {
        let comma = usize::from(!output.is_empty());
        let Some(available) = inner.checked_sub(used + comma) else {
            break;
        };
        if available == 0 {
            break;
        }
        let Some((fitted, size)) = fit_container_entry(elem, available, depth, !output.is_empty())
        else {
            // Array tail trimming without inserting a sentinel element.
            break;
        };
        output.push(fitted);
        used += comma + size;
    }
    Value::Array(output)
}

fn fit_object_dropping_keys(map: &Map<String, Value>, inner: usize, depth: usize) -> Value {
    let mut output = Map::new();
    let mut used = 0usize;
    for (key, child) in map {
        let key_overhead = 3 + json_string_content_bytes_up_to(key, inner);
        if key_overhead + 1 > inner {
            continue;
        }
        let comma = usize::from(!output.is_empty());
        let Some(available) = inner.checked_sub(used + comma + key_overhead) else {
            break;
        };
        if available < 1 {
            break;
        }
        let Some((fitted, size)) = fit_container_entry(child, available, depth, !output.is_empty())
        else {
            break;
        };
        output.insert(key.clone(), fitted);
        used += comma + key_overhead + size;
    }
    Value::Object(output)
}

fn fit_object(map: &Map<String, Value>, budget: usize, depth: usize) -> Value {
    let inner = budget.saturating_sub(2);
    let mut entries: Vec<(&str, &Value)> = Vec::new();
    let mut min_total = 0usize;
    let mut overhead_total = 0usize;
    let mut drop_mode = false;

    for (key, child) in map {
        let comma = usize::from(!entries.is_empty());
        let key_overhead = 3 + json_string_content_bytes_up_to(key, inner);
        if key_overhead > inner || min_total.saturating_add(comma + key_overhead) > inner {
            drop_mode = true;
            break;
        }
        let capped_size = measure_json_bytes_up_to(child, SHORT_STRING, depth + 1);
        min_total = min_total.saturating_add(comma + key_overhead + capped_size);
        if min_total > inner {
            drop_mode = true;
            break;
        }
        overhead_total += comma + key_overhead;
        entries.push((key.as_str(), child));
    }

    if drop_mode {
        return fit_object_dropping_keys(map, inner, depth);
    }

    let available = inner.saturating_sub(overhead_total);
    let child_sizes: Vec<usize> = entries
        .iter()
        .map(|(_, v)| measure_json_bytes_up_to(v, inner, depth + 1))
        .collect();
    let cap = find_budget_cap(&child_sizes, available);

    let mut output = Map::new();
    for (idx, (key, child)) in entries.into_iter().enumerate() {
        let entry_budget = child_sizes[idx].min(cap);
        let next = if child_sizes[idx] <= entry_budget {
            child.clone()
        } else {
            fit_value(child, entry_budget, depth + 1)
        };
        output.insert(key.to_owned(), next);
    }
    Value::Object(output)
}

fn fit_value(value: &Value, budget: usize, depth: usize) -> Value {
    if depth >= MAX_DEPTH {
        return Value::String(DEPTH_TRUNCATED_MARKER.to_owned());
    }
    match value {
        Value::String(s) => Value::String(cut_string_to_bytes(s, budget)),
        Value::Array(items) => fit_array(items, budget, depth),
        Value::Object(map) => fit_object(map, budget, depth),
        other => other.clone(),
    }
}

/// Bounds any timeline item strictly within its serialized JSON UTF-8 byte budget:
/// - `tool_call` -> `TOOL_CALL_BUDGET` (`64 KiB`)
/// - all other items -> `ITEM_BUDGET` (`256 KiB`)
///
/// Idempotent: calling this function a second time on its own output produces the exact same JSON.
pub fn limit_timeline_item_content(item: &Value) -> Value {
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
    let budget = if item_type == "tool_call" {
        TOOL_CALL_BUDGET
    } else {
        ITEM_BUDGET
    };
    if measure_json_bytes_up_to(item, budget, 0) <= budget {
        return item.clone();
    }
    fit_value(item, budget, 0)
}

/// Bounds standalone timeline text (such as prompt text) to `ITEM_BUDGET` (`256 KiB`).
pub fn limit_timeline_text(text: &str) -> String {
    cut_string_to_bytes(text, ITEM_BUDGET)
}

/// Derives the wire epoch exposed to legacy clients without `timeline_rewind_operations`.
pub fn derive_legacy_wire_epoch(base_epoch: &str, retirement_count: u64) -> String {
    if retirement_count == 0 {
        base_epoch.to_owned()
    } else {
        format!("{base_epoch}:r{retirement_count}")
    }
}

// ── Scope, Rows, Retires, Pages ──────────────────────────────────────────────

/// Identifies either an agent's root timeline or a `child_session` subagent timeline.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TimelineScope {
    pub agent_id: String,
    pub subagent_id: Option<String>,
}

impl TimelineScope {
    pub fn root(agent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            subagent_id: None,
        }
    }

    pub fn child(agent_id: impl Into<String>, subagent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            subagent_id: Some(subagent_id.into()),
        }
    }
}

/// Input row passed to [`AgentTimelineBackend::append`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineAppendInput {
    pub provider: String,
    pub item: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub turn_trigger: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    pub timestamp: String,
}

/// Stored/projected timeline row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineRow {
    pub seq_start: u64,
    pub seq_end: u64,
    pub provider: String,
    pub item: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub turn_trigger: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_by: Option<u64>,
    #[serde(default)]
    pub source_seq_ranges: Vec<Value>,
}

/// One append-only rewind retirement marker stored in `timeline_retirements`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineRetirement {
    pub seq: u64,
    pub retire_from_seq: u64,
}

/// Direction for [`TimelineFetchOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineFetchDirection {
    #[default]
    Tail,
    Before,
    After,
}

/// Cursor passed to timeline pagination requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineCursor {
    pub epoch: String,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement_count: Option<u64>,
}

/// Options for fetching a timeline page.
#[derive(Debug, Clone, Default)]
pub struct TimelineFetchOptions {
    pub direction: TimelineFetchDirection,
    pub cursor: Option<TimelineCursor>,
    pub limit: Option<usize>,
    /// When true, expands page edges to complete turns (soft target `WHOLE_TURNS_SOFT_TARGET = 40`).
    pub whole_turns: bool,
    /// When false, derives a new wire epoch after rewinds for legacy clients.
    pub supports_rewind_operations: bool,
}

/// Window bounds of a timeline scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineWindowBounds {
    pub min_seq: u64,
    pub max_seq: u64,
    pub next_seq: u64,
}

/// Result returned by [`AgentTimelineBackend::fetch_page`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineFetchPage {
    pub epoch: String,
    pub direction: TimelineFetchDirection,
    pub reset: bool,
    pub stale_cursor: bool,
    pub gap: bool,
    pub window: TimelineWindowBounds,
    pub has_older: bool,
    pub has_newer: bool,
    pub start_seq: Option<u64>,
    pub end_seq: Option<u64>,
    pub rows: Vec<TimelineRow>,
    pub retirements: Vec<TimelineRetirement>,
    pub retirement_count: u64,
    pub active_segment_start_seq: u64,
}

/// Metadata summary of a `child_session` subagent scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildScopeDescriptor {
    pub subagent_id: String,
    pub epoch: String,
    pub active_count: u64,
    pub retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descriptor: Option<Value>,
}

// ── Fork Context Selection ───────────────────────────────────────────────────

/// Optional cursor boundary for [`select_fork_context_rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkCursorBoundary {
    pub timeline_epoch: String,
    pub cursor_epoch: String,
    pub cursor_seq: u64,
}

/// Result of [`select_fork_context_rows`].
#[derive(Debug, Clone, PartialEq)]
pub struct ForkContextSelection {
    pub items: Vec<Value>,
    pub boundary_seq: Option<u64>,
    pub boundary_message_id: Option<String>,
}

/// Selects projected context items for forking a session:
/// - Validates epoch equality when `cursor_boundary` is supplied.
/// - Supports completed-turn fork (`cursor_boundary` or `boundary_message_id`) and mid-run fork
///   (both `None`, keeping everything up to the live head).
/// - Always drops `plugin` cards.
/// - Clones cross-boundary running `tool_call` items reset to `{ status: "running", error: null }`.
pub fn select_fork_context_rows(
    rows: &[TimelineRow],
    cursor_boundary: Option<&ForkCursorBoundary>,
    boundary_message_id: Option<&str>,
) -> Result<ForkContextSelection, TimelineError> {
    let trimmed_msg_id = boundary_message_id.map(str::trim).filter(|s| !s.is_empty());

    let active_rows: Vec<&TimelineRow> = rows
        .iter()
        .filter(|r| r.retired_by.is_none())
        .filter(|r| r.item.get("type").and_then(Value::as_str) != Some("plugin"))
        .collect();

    if cursor_boundary.is_none() && trimmed_msg_id.is_none() {
        return Ok(ForkContextSelection {
            items: active_rows.into_iter().map(|r| r.item.clone()).collect(),
            boundary_seq: None,
            boundary_message_id: None,
        });
    }

    if let Some(cb) = cursor_boundary
        && cb.cursor_epoch != cb.timeline_epoch
    {
        return Err(TimelineError::BoundaryUnavailable);
    }

    let boundary_idx = if let Some(cb) = cursor_boundary {
        active_rows.iter().position(|r| {
            r.seq_end == cb.cursor_seq
                || (r.seq_start <= cb.cursor_seq && r.seq_end >= cb.cursor_seq)
        })
    } else if let Some(msg_id) = trimmed_msg_id {
        active_rows.iter().rposition(|r| {
            r.item.get("type").and_then(Value::as_str) == Some("assistant_message")
                && r.item.get("messageId").and_then(Value::as_str) == Some(msg_id)
        })
    } else {
        None
    };

    let Some(idx) = boundary_idx else {
        return Err(TimelineError::BoundaryUnavailable);
    };
    let boundary_seq = active_rows[idx].seq_end.min(
        cursor_boundary
            .map(|cb| cb.cursor_seq)
            .unwrap_or(active_rows[idx].seq_end),
    );

    let mut items = Vec::new();
    for row in active_rows {
        if row.seq_end <= boundary_seq {
            items.push(row.item.clone());
        } else if row.seq_start <= boundary_seq
            && row.item.get("type").and_then(Value::as_str) == Some("tool_call")
        {
            items.push(tool_call_at_checkpoint(&row.item));
        }
    }

    Ok(ForkContextSelection {
        items,
        boundary_seq: Some(boundary_seq),
        boundary_message_id: trimmed_msg_id.map(ToOwned::to_owned),
    })
}

fn tool_call_at_checkpoint(item: &Value) -> Value {
    let mut cloned = item.clone();
    if let Some(obj) = cloned.as_object_mut() {
        obj.insert("status".to_owned(), Value::String("running".to_owned()));
        obj.insert("error".to_owned(), Value::Null);
    }
    cloned
}

// ── Shared Page Selection & Whole-Turns Logic ────────────────────────────────

fn is_standalone_marker(row: &TimelineRow) -> bool {
    matches!(
        row.item.get("type").and_then(Value::as_str),
        Some("provider_switch") | Some("compaction")
    )
}

fn continues_turn(prev: &TimelineRow, next: &TimelineRow) -> bool {
    if next.turn_trigger || is_standalone_marker(next) || is_standalone_marker(prev) {
        return false;
    }
    match (prev.turn_id.as_deref(), next.turn_id.as_deref()) {
        (Some(a), Some(b)) => a == b,
        _ => next.item.get("type").and_then(Value::as_str) != Some("user_message"),
    }
}

fn count_turn_starts(rows: &[TimelineRow], start: usize, end: usize) -> usize {
    let mut count = 0usize;
    for i in start..end {
        if i == start || rows[i].turn_trigger || !continues_turn(&rows[i - 1], &rows[i]) {
            count += 1;
        }
    }
    count
}

fn whole_turn_window_start(rows: &[TimelineRow], mut start: usize) -> usize {
    while start > 0 && continues_turn(&rows[start - 1], &rows[start]) {
        start -= 1;
    }
    start
}

struct ScopePageHistory<'a> {
    epoch: &'a str,
    min_seq: u64,
    next_seq: u64,
    retirement_count: u64,
    active_segment_start_seq: u64,
}

fn build_page_from_active(
    history: ScopePageHistory<'_>,
    active_rows: &[TimelineRow],
    all_retirements: &[TimelineRetirement],
    options: &TimelineFetchOptions,
) -> TimelineFetchPage {
    let ScopePageHistory {
        epoch,
        min_seq,
        next_seq,
        retirement_count,
        active_segment_start_seq,
    } = history;
    let effective_epoch = if options.supports_rewind_operations {
        epoch.to_owned()
    } else {
        derive_legacy_wire_epoch(epoch, retirement_count)
    };
    let max_seq = next_seq.saturating_sub(1);
    let window = TimelineWindowBounds {
        min_seq,
        max_seq,
        next_seq,
    };
    let has_rows = min_seq != 0 && !active_rows.is_empty();

    let stale_cursor = options.cursor.as_ref().is_some_and(|c| {
        c.epoch != effective_epoch
            || (c.retirement_count.is_some() && c.retirement_count != Some(retirement_count))
    });
    let gap = !stale_cursor
        && options.direction == TimelineFetchDirection::After
        && options
            .cursor
            .as_ref()
            .is_some_and(|c| (has_rows && c.seq < min_seq.saturating_sub(1)) || c.seq > max_seq);
    let reset = stale_cursor || gap;
    let effective_dir = if reset {
        TimelineFetchDirection::Tail
    } else {
        options.direction
    };

    if active_rows.is_empty() {
        return TimelineFetchPage {
            epoch: effective_epoch,
            direction: options.direction,
            reset,
            stale_cursor,
            gap,
            window,
            has_older: false,
            has_newer: false,
            start_seq: None,
            end_seq: None,
            rows: Vec::new(),
            retirements: Vec::new(),
            retirement_count,
            active_segment_start_seq,
        };
    }

    let (slice_start, slice_end, end_seq_override) = match effective_dir {
        TimelineFetchDirection::Tail => {
            if options.whole_turns {
                let target_turns = options.limit.unwrap_or(WHOLE_TURNS_SOFT_TARGET);
                let mut start = if target_turns == 0 {
                    0
                } else {
                    let mut idx = active_rows.len();
                    let mut turns = 0usize;
                    while idx > 0 {
                        idx -= 1;
                        if idx == 0
                            || active_rows[idx].turn_trigger
                            || !continues_turn(&active_rows[idx - 1], &active_rows[idx])
                        {
                            turns += 1;
                            if turns >= target_turns {
                                break;
                            }
                        }
                    }
                    idx
                };
                start = whole_turn_window_start(active_rows, start);
                (start, active_rows.len(), None)
            } else {
                let limit = options.limit.unwrap_or(DEFAULT_TIMELINE_FETCH_LIMIT);
                let start = if limit == 0 {
                    0
                } else {
                    active_rows.len().saturating_sub(limit)
                };
                (start, active_rows.len(), None)
            }
        }
        TimelineFetchDirection::Before => {
            let cursor_seq = options.cursor.as_ref().map(|c| c.seq).unwrap_or(next_seq);
            let mut end = active_rows.partition_point(|r| r.seq_start < cursor_seq);
            if end == 0 {
                return TimelineFetchPage {
                    epoch: effective_epoch,
                    direction: options.direction,
                    reset,
                    stale_cursor,
                    gap,
                    window,
                    has_older: false,
                    has_newer: true,
                    start_seq: None,
                    end_seq: None,
                    rows: Vec::new(),
                    retirements: Vec::new(),
                    retirement_count,
                    active_segment_start_seq,
                };
            }
            let start = if options.whole_turns {
                let target_turns = options.limit.unwrap_or(WHOLE_TURNS_SOFT_TARGET);
                let mut idx = end;
                if target_turns == 0 {
                    idx = 0;
                } else {
                    let mut turns = 0usize;
                    while idx > 0 {
                        idx -= 1;
                        if idx == 0
                            || active_rows[idx].turn_trigger
                            || !continues_turn(&active_rows[idx - 1], &active_rows[idx])
                        {
                            turns += 1;
                            if turns >= target_turns {
                                break;
                            }
                        }
                    }
                }
                while end < active_rows.len()
                    && continues_turn(&active_rows[end - 1], &active_rows[end])
                {
                    end += 1;
                }
                whole_turn_window_start(active_rows, idx)
            } else {
                let limit = options.limit.unwrap_or(DEFAULT_TIMELINE_FETCH_LIMIT);
                if limit == 0 {
                    0
                } else {
                    end.saturating_sub(limit)
                }
            };
            let _ = count_turn_starts(active_rows, start, end);
            let selected_end = if options.whole_turns {
                if end == active_rows.len() {
                    max_seq
                } else {
                    active_rows[end].seq_start.saturating_sub(1)
                }
            } else {
                active_rows[end - 1].seq_end
            };
            (start, end, Some(selected_end))
        }
        TimelineFetchDirection::After => {
            let cursor_seq = options.cursor.as_ref().map(|c| c.seq).unwrap_or(0);
            let start = active_rows.partition_point(|r| r.seq_end <= cursor_seq);
            let limit = options.limit.unwrap_or(DEFAULT_TIMELINE_FETCH_LIMIT);
            let end = if limit == 0 {
                active_rows.len()
            } else {
                (start + limit).min(active_rows.len())
            };
            (start, end, None)
        }
    };

    let selected: Vec<TimelineRow> = active_rows[slice_start..slice_end]
        .iter()
        .map(|r| {
            let mut copy = r.clone();
            copy.item = limit_timeline_item_content(&r.item);
            copy
        })
        .collect();
    let start_seq = selected.first().map(|r| r.seq_start);
    let end_seq = end_seq_override.or_else(|| selected.last().map(|r| r.seq_end));
    let retirements = match (start_seq, end_seq) {
        (Some(s), Some(e)) => all_retirements
            .iter()
            .copied()
            .filter(|ret| ret.seq >= s && ret.seq <= e.max(next_seq))
            .collect(),
        _ => Vec::new(),
    };

    TimelineFetchPage {
        epoch: effective_epoch,
        direction: options.direction,
        reset,
        stale_cursor,
        gap,
        window,
        has_older: slice_start > 0,
        has_newer: slice_end < active_rows.len(),
        start_seq,
        end_seq,
        rows: selected,
        retirements,
        retirement_count,
        active_segment_start_seq,
    }
}

// ── AgentTimelineBackend Trait ───────────────────────────────────────────────

/// Dual-backend timeline persistence trait implemented by [`SqliteTimelineBackend`]
/// and [`MemoryTimelineBackend`].
pub trait AgentTimelineBackend: Send + Sync {
    /// Appends (or identity-updates) a timeline row inside `scope`.
    fn append(
        &self,
        scope: &TimelineScope,
        input: TimelineAppendInput,
    ) -> Result<TimelineRow, TimelineError>;

    /// Fetches a paginated projected view over `scope`.
    fn fetch_page(
        &self,
        scope: &TimelineScope,
        options: &TimelineFetchOptions,
    ) -> Result<TimelineFetchPage, TimelineError>;

    /// Returns all raw rows (including retired rows) for fork selection and audit tests.
    fn all_rows(&self, scope: &TimelineScope) -> Result<Vec<TimelineRow>, TimelineError>;

    /// Executes an append-only rewind: records `{ seq, retire_from_seq }` in
    /// `timeline_retirements` and marks affected rows `retired_by = seq` without deleting rows.
    fn rewind(
        &self,
        scope: &TimelineScope,
        retire_from_seq: u64,
    ) -> Result<TimelineRetirement, TimelineError>;

    /// Finds an active row matching `client_message_id` for foreground echo alignment.
    fn find_by_client_message_id(
        &self,
        scope: &TimelineScope,
        client_message_id: &str,
    ) -> Result<Option<TimelineRow>, TimelineError>;

    /// Lists all `child_session` subagent scopes belonging to `agent_id`.
    fn list_child_scopes(&self, agent_id: &str)
    -> Result<Vec<ChildScopeDescriptor>, TimelineError>;

    /// Updates metadata descriptor on a `child_session` scope.
    fn set_child_descriptor(
        &self,
        scope: &TimelineScope,
        descriptor: Value,
        retired: bool,
    ) -> Result<(), TimelineError>;

    /// Returns the base timeline epoch for `scope` (creating the scope if needed).
    fn epoch(&self, scope: &TimelineScope) -> Result<String, TimelineError>;

    /// Returns the total count of stored rows in `timeline_rows` (active + retired).
    fn physical_row_count(&self, scope: &TimelineScope) -> Result<usize, TimelineError>;

    /// Marks unsettled post-restart rows matching pending deliveries with `"deliveryStatus": "unknown"`.
    fn mark_unsettled_unknown(&self, scope: &TimelineScope) -> Result<usize, TimelineError>;
}

// ── MemoryTimelineBackend ────────────────────────────────────────────────────

struct MemoryScopeState {
    epoch: String,
    next_seq: u64,
    min_seq: u64,
    active_segment_start_seq: u64,
    rows: Vec<TimelineRow>,
    identities: HashMap<String, usize>,
    retirements: Vec<TimelineRetirement>,
    retired_keys: HashSet<(String, String)>,
    descriptor: Option<Value>,
    child_retired: bool,
}

impl MemoryScopeState {
    fn new() -> Self {
        Self {
            epoch: Uuid::new_v4().to_string(),
            next_seq: 1,
            min_seq: 0,
            active_segment_start_seq: 0,
            rows: Vec::new(),
            identities: HashMap::new(),
            retirements: Vec::new(),
            retired_keys: HashSet::new(),
            descriptor: None,
            child_retired: false,
        }
    }
}

/// Pure in-memory [`AgentTimelineBackend`] sharing identical truncation, Rewind, `wholeTurns`,
/// and `clientMessageId` semantics with [`SqliteTimelineBackend`].
#[derive(Default)]
pub struct MemoryTimelineBackend {
    scopes: Mutex<HashMap<TimelineScope, MemoryScopeState>>,
}

impl MemoryTimelineBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AgentTimelineBackend for MemoryTimelineBackend {
    fn append(
        &self,
        scope: &TimelineScope,
        input: TimelineAppendInput,
    ) -> Result<TimelineRow, TimelineError> {
        if input.item.get("type").and_then(Value::as_str) == Some("plugin")
            && let Some(data) = input.item.get("data")
        {
            validate_plugin_timeline_data_size(data)?;
        }
        let bounded_item = limit_timeline_item_content(&input.item);
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard
            .entry(scope.clone())
            .or_insert_with(MemoryScopeState::new);

        let seq = st.next_seq;
        st.next_seq += 1;
        if st.min_seq == 0 {
            st.min_seq = seq;
        }
        if st.active_segment_start_seq == 0 {
            st.active_segment_start_seq = seq;
        }

        if let Some(ref ident) = input.identity
            && let Some(&existing_idx) = st.identities.get(ident)
            && st.rows[existing_idx].retired_by.is_none()
        {
            let row = &mut st.rows[existing_idx];
            row.item = bounded_item;
            row.seq_end = seq;
            row.source_seq_ranges
                .push(serde_json::json!({ "startSeq": seq, "endSeq": seq }));
            if row.client_message_id.is_none() {
                row.client_message_id = input.client_message_id;
            }
            return Ok(row.clone());
        }

        let row = TimelineRow {
            seq_start: seq,
            seq_end: seq,
            provider: input.provider,
            item: bounded_item,
            turn_id: input.turn_id,
            turn_trigger: input.turn_trigger,
            identity: input.identity.clone(),
            client_message_id: input.client_message_id,
            timestamp: input.timestamp,
            retired_by: None,
            source_seq_ranges: vec![serde_json::json!({ "startSeq": seq, "endSeq": seq })],
        };
        let idx = st.rows.len();
        if let Some(ident) = input.identity {
            st.identities.insert(ident, idx);
        }
        st.rows.push(row.clone());
        Ok(row)
    }

    fn fetch_page(
        &self,
        scope: &TimelineScope,
        options: &TimelineFetchOptions,
    ) -> Result<TimelineFetchPage, TimelineError> {
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard
            .entry(scope.clone())
            .or_insert_with(MemoryScopeState::new);
        let active: Vec<TimelineRow> = st
            .rows
            .iter()
            .filter(|r| r.retired_by.is_none())
            .cloned()
            .collect();
        Ok(build_page_from_active(
            ScopePageHistory {
                epoch: &st.epoch,
                min_seq: st.min_seq,
                next_seq: st.next_seq,
                retirement_count: st.retirements.len() as u64,
                active_segment_start_seq: st.active_segment_start_seq,
            },
            &active,
            &st.retirements,
            options,
        ))
    }

    fn all_rows(&self, scope: &TimelineScope) -> Result<Vec<TimelineRow>, TimelineError> {
        let guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard
            .get(scope)
            .map(|st| st.rows.clone())
            .unwrap_or_default())
    }

    fn rewind(
        &self,
        scope: &TimelineScope,
        retire_from_seq: u64,
    ) -> Result<TimelineRetirement, TimelineError> {
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard
            .entry(scope.clone())
            .or_insert_with(MemoryScopeState::new);
        let seq = st.next_seq;
        st.next_seq += 1;

        for row in &mut st.rows {
            if row.retired_by.is_none() && row.seq_start >= retire_from_seq {
                row.retired_by = Some(seq);
                if let Some(ref ident) = row.identity {
                    st.identities.remove(ident);
                    st.retired_keys
                        .insert(("identity".to_owned(), ident.clone()));
                }
                if let Some(ref tid) = row.turn_id {
                    st.retired_keys.insert(("turn".to_owned(), tid.clone()));
                }
            }
        }
        let retirement = TimelineRetirement {
            seq,
            retire_from_seq,
        };
        st.retirements.push(retirement);
        st.active_segment_start_seq = seq;
        Ok(retirement)
    }

    fn find_by_client_message_id(
        &self,
        scope: &TimelineScope,
        client_message_id: &str,
    ) -> Result<Option<TimelineRow>, TimelineError> {
        let guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get(scope).and_then(|st| {
            st.rows
                .iter()
                .rev()
                .find(|r| {
                    r.retired_by.is_none()
                        && r.client_message_id.as_deref() == Some(client_message_id)
                })
                .cloned()
        }))
    }

    fn list_child_scopes(
        &self,
        agent_id: &str,
    ) -> Result<Vec<ChildScopeDescriptor>, TimelineError> {
        let guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (scope, st) in guard.iter() {
            if scope.agent_id == agent_id
                && let Some(ref sub_id) = scope.subagent_id
            {
                let active_count = st.rows.iter().filter(|r| r.retired_by.is_none()).count() as u64;
                out.push(ChildScopeDescriptor {
                    subagent_id: sub_id.clone(),
                    epoch: st.epoch.clone(),
                    active_count,
                    retired: st.child_retired,
                    descriptor: st.descriptor.clone(),
                });
            }
        }
        out.sort_by(|a, b| a.subagent_id.cmp(&b.subagent_id));
        Ok(out)
    }

    fn set_child_descriptor(
        &self,
        scope: &TimelineScope,
        descriptor: Value,
        retired: bool,
    ) -> Result<(), TimelineError> {
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard
            .entry(scope.clone())
            .or_insert_with(MemoryScopeState::new);
        st.descriptor = Some(descriptor);
        st.child_retired = retired;
        Ok(())
    }

    fn epoch(&self, scope: &TimelineScope) -> Result<String, TimelineError> {
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard
            .entry(scope.clone())
            .or_insert_with(MemoryScopeState::new)
            .epoch
            .clone())
    }

    fn physical_row_count(&self, scope: &TimelineScope) -> Result<usize, TimelineError> {
        let guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get(scope).map(|st| st.rows.len()).unwrap_or(0))
    }

    fn mark_unsettled_unknown(&self, scope: &TimelineScope) -> Result<usize, TimelineError> {
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = guard.get_mut(scope) else {
            return Ok(0);
        };
        let mut updated = 0usize;
        for row in &mut st.rows {
            if row.retired_by.is_none()
                && row.item.get("deliveryStatus").and_then(Value::as_str) == Some("pending")
                && let Some(obj) = row.item.as_object_mut()
            {
                obj.insert(
                    "deliveryStatus".to_owned(),
                    Value::String("unknown".to_owned()),
                );
                updated += 1;
            }
        }
        Ok(updated)
    }
}

// ── SqliteTimelineBackend (6 v2 tables) ──────────────────────────────────────

/// SQLite-backed [`AgentTimelineBackend`] using the exact 6 v2 `timeline_*` tables.
pub struct SqliteTimelineBackend {
    db: Arc<DaemonDatabase>,
}

impl SqliteTimelineBackend {
    pub fn new(db: Arc<DaemonDatabase>) -> Self {
        Self { db }
    }
}

fn ensure_scope_tx(
    tx: &rusqlite::Transaction<'_>,
    scope: &TimelineScope,
) -> Result<(i64, String, i64, i64, i64, i64), DatabaseError> {
    let existing: Option<(i64, String, i64, i64, i64, i64)> = match scope.subagent_id.as_deref() {
        None => tx
            .query_row(
                "SELECT id, epoch, next_seq, min_seq, retirement_count, active_segment_start_seq
                 FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id IS NULL",
                params![scope.agent_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .ok(),
        Some(sub_id) => tx
            .query_row(
                "SELECT id, epoch, next_seq, min_seq, retirement_count, active_segment_start_seq
                 FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id = ?2",
                params![scope.agent_id, sub_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .ok(),
    };
    if let Some(found) = existing {
        return Ok(found);
    }
    let epoch = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO timeline_scopes (
           agent_id, subagent_id, epoch, next_seq, min_seq, active_count,
           active_max_seq_end, retirement_count, active_segment_start_seq
         ) VALUES (?1, ?2, ?3, 1, 0, 0, 0, 0, 0)",
        params![scope.agent_id, scope.subagent_id, epoch],
    )?;
    let id = tx.last_insert_rowid();
    Ok((id, epoch, 1, 0, 0, 0))
}

impl AgentTimelineBackend for SqliteTimelineBackend {
    fn append(
        &self,
        scope: &TimelineScope,
        input: TimelineAppendInput,
    ) -> Result<TimelineRow, TimelineError> {
        if input.item.get("type").and_then(Value::as_str) == Some("plugin")
            && let Some(data) = input.item.get("data")
        {
            validate_plugin_timeline_data_size(data)?;
        }
        let bounded_item = limit_timeline_item_content(&input.item);
        let scope_owned = scope.clone();

        Ok(self.db.write(move |tx| {
            let (scope_id, _epoch, next_seq, min_seq, _ret_cnt, active_seg_start) =
                ensure_scope_tx(tx, &scope_owned)?;
            let seq = next_seq;
            let new_next_seq = seq + 1;
            let new_min_seq = if min_seq == 0 { seq } else { min_seq };
            let new_seg_start = if active_seg_start == 0 {
                seq
            } else {
                active_seg_start
            };

            if let Some(ref ident) = input.identity {
                let existing: Option<(i64, String)> = tx
                    .query_row(
                        "SELECT seq_start, row FROM timeline_rows
                         WHERE scope_id = ?1 AND identity = ?2 AND identity_live = 1
                         LIMIT 1",
                        params![scope_id, ident],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .ok();
                if let Some((seq_start, row_json)) = existing {
                    let mut row: TimelineRow = serde_json::from_str(&row_json)
                        .map_err(|e| DatabaseError::Open(e.to_string()))?;
                    row.item = bounded_item.clone();
                    row.seq_end = seq as u64;
                    row.source_seq_ranges
                        .push(serde_json::json!({ "startSeq": seq, "endSeq": seq }));
                    if row.client_message_id.is_none() {
                        row.client_message_id = input.client_message_id.clone();
                    }
                    let new_row_json = serde_json::to_string(&row)
                        .map_err(|e| DatabaseError::Open(e.to_string()))?;
                    tx.execute(
                        "UPDATE timeline_rows SET seq_end = ?1, row = ?2,
                           client_message_id = COALESCE(client_message_id, ?3)
                         WHERE scope_id = ?4 AND seq_start = ?5",
                        params![seq, new_row_json, row.client_message_id, scope_id, seq_start],
                    )?;
                    tx.execute(
                        "INSERT INTO timeline_source_ranges (scope_id, start_seq, end_seq, row_seq_start)
                         VALUES (?1, ?2, ?2, ?3)",
                        params![scope_id, seq, seq_start],
                    )?;
                    tx.execute(
                        "UPDATE timeline_scopes SET next_seq = ?1, active_max_seq_end = ?2 WHERE id = ?3",
                        params![new_next_seq, seq, scope_id],
                    )?;
                    return Ok(row);
                }
            }

            let item_type = bounded_item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let row = TimelineRow {
                seq_start: seq as u64,
                seq_end: seq as u64,
                provider: input.provider,
                item: bounded_item.clone(),
                turn_id: input.turn_id,
                turn_trigger: input.turn_trigger,
                identity: input.identity.clone(),
                client_message_id: input.client_message_id,
                timestamp: input.timestamp,
                retired_by: None,
                source_seq_ranges: vec![serde_json::json!({ "startSeq": seq, "endSeq": seq })],
            };
            let row_json =
                serde_json::to_string(&row).map_err(|e| DatabaseError::Open(e.to_string()))?;

            tx.execute(
                "INSERT INTO timeline_rows (
                   scope_id, seq_start, seq_end, retired_by, span_start, identity,
                   identity_live, turn_id, turn_trigger, item_type, client_message_id, row
                 ) VALUES (?1, ?2, ?2, NULL, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    scope_id,
                    seq,
                    row.identity,
                    i64::from(row.identity.is_some()),
                    row.turn_id,
                    i64::from(row.turn_trigger),
                    item_type,
                    row.client_message_id,
                    row_json
                ],
            )?;
            if matches!(item_type.as_str(), "assistant_message" | "reasoning")
                && let Some(text) = bounded_item.get("text").and_then(Value::as_str)
            {
                let text_json =
                    serde_json::to_string(text).map_err(|e| DatabaseError::Open(e.to_string()))?;
                tx.execute(
                    "INSERT INTO timeline_text (scope_id, seq_start, seq, text_json)
                     VALUES (?1, ?2, ?2, ?3)",
                    params![scope_id, seq, text_json],
                )?;
            }
            tx.execute(
                "INSERT INTO timeline_source_ranges (scope_id, start_seq, end_seq, row_seq_start)
                 VALUES (?1, ?2, ?2, ?2)",
                params![scope_id, seq],
            )?;
            tx.execute(
                "UPDATE timeline_scopes
                 SET next_seq = ?1, min_seq = ?2, active_count = active_count + 1,
                     active_max_seq_end = ?3, active_segment_start_seq = ?4
                 WHERE id = ?5",
                params![new_next_seq, new_min_seq, seq, new_seg_start, scope_id],
            )?;
            Ok(row)
        })?)
    }

    fn fetch_page(
        &self,
        scope: &TimelineScope,
        options: &TimelineFetchOptions,
    ) -> Result<TimelineFetchPage, TimelineError> {
        let scope_owned = scope.clone();
        // Ensure scope exists so epoch is stable across restarts.
        let (scope_id, epoch, next_seq, min_seq, retirement_count, active_seg_start) =
            self.db.write(move |tx| ensure_scope_tx(tx, &scope_owned))?;

        let (active_rows, retirements) = self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT row FROM timeline_rows
                 WHERE scope_id = ?1 AND retired_by IS NULL
                 ORDER BY seq_start ASC",
            )?;
            let rows = stmt
                .query_map(params![scope_id], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .filter_map(|s| serde_json::from_str::<TimelineRow>(&s).ok())
                .collect::<Vec<_>>();

            let mut ret_stmt = conn.prepare(
                "SELECT seq, retire_from_seq FROM timeline_retirements
                 WHERE scope_id = ?1 ORDER BY seq ASC",
            )?;
            let rets = ret_stmt
                .query_map(params![scope_id], |r| {
                    Ok(TimelineRetirement {
                        seq: r.get::<_, i64>(0)? as u64,
                        retire_from_seq: r.get::<_, i64>(1)? as u64,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect::<Vec<_>>();
            Ok((rows, rets))
        })?;

        Ok(build_page_from_active(
            ScopePageHistory {
                epoch: &epoch,
                min_seq: min_seq as u64,
                next_seq: next_seq as u64,
                retirement_count: retirement_count as u64,
                active_segment_start_seq: active_seg_start as u64,
            },
            &active_rows,
            &retirements,
            options,
        ))
    }

    fn all_rows(&self, scope: &TimelineScope) -> Result<Vec<TimelineRow>, TimelineError> {
        let scope_owned = scope.clone();
        Ok(self.db.read(|conn| {
            let scope_id: Option<i64> = match scope_owned.subagent_id.as_deref() {
                None => conn
                    .query_row(
                        "SELECT id FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id IS NULL",
                        params![scope_owned.agent_id],
                        |r| r.get(0),
                    )
                    .ok(),
                Some(sub_id) => conn
                    .query_row(
                        "SELECT id FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id = ?2",
                        params![scope_owned.agent_id, sub_id],
                        |r| r.get(0),
                    )
                    .ok(),
            };
            let Some(sid) = scope_id else {
                return Ok(Vec::new());
            };
            let mut stmt = conn.prepare(
                "SELECT retired_by, row FROM timeline_rows WHERE scope_id = ?1 ORDER BY seq_start ASC",
            )?;
            let rows = stmt
                .query_map(params![sid], |r| {
                    Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
                })?
                .filter_map(|r| r.ok())
                .filter_map(|(ret_by, s)| {
                    let mut row = serde_json::from_str::<TimelineRow>(&s).ok()?;
                    row.retired_by = ret_by.map(|v| v as u64);
                    Some(row)
                })
                .collect();
            Ok(rows)
        })?)
    }

    fn rewind(
        &self,
        scope: &TimelineScope,
        retire_from_seq: u64,
    ) -> Result<TimelineRetirement, TimelineError> {
        let scope_owned = scope.clone();
        Ok(self.db.write(move |tx| {
            let (scope_id, _epoch, next_seq, _min_seq, ret_count, _seg_start) =
                ensure_scope_tx(tx, &scope_owned)?;
            let seq = next_seq;
            let from_seq_i64 = retire_from_seq as i64;

            // Record retired identities and turn IDs without deleting rows.
            let retired_meta: Vec<(Option<String>, Option<String>)> = {
                let mut stmt = tx.prepare(
                    "SELECT identity, turn_id FROM timeline_rows
                     WHERE scope_id = ?1 AND retired_by IS NULL AND seq_start >= ?2",
                )?;
                stmt.query_map(params![scope_id, from_seq_i64], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                    ))
                })?
                .filter_map(|r| r.ok())
                .collect()
            };
            for (ident, turn_id) in retired_meta {
                if let Some(i) = ident {
                    tx.execute(
                        "INSERT OR IGNORE INTO timeline_retired_keys (scope_id, kind, key)
                         VALUES (?1, 'identity', ?2)",
                        params![scope_id, i],
                    )?;
                }
                if let Some(t) = turn_id {
                    tx.execute(
                        "INSERT OR IGNORE INTO timeline_retired_keys (scope_id, kind, key)
                         VALUES (?1, 'turn', ?2)",
                        params![scope_id, t],
                    )?;
                }
            }

            // Append-only mark: NEVER physically delete rows from timeline_rows.
            tx.execute(
                "UPDATE timeline_rows SET retired_by = ?1, identity_live = 0
                 WHERE scope_id = ?2 AND retired_by IS NULL AND seq_start >= ?3",
                params![seq, scope_id, from_seq_i64],
            )?;
            tx.execute(
                "INSERT INTO timeline_retirements (scope_id, seq, retire_from_seq)
                 VALUES (?1, ?2, ?3)",
                params![scope_id, seq, from_seq_i64],
            )?;
            tx.execute(
                "INSERT INTO timeline_source_ranges (scope_id, start_seq, end_seq, row_seq_start)
                 VALUES (?1, ?2, ?2, NULL)",
                params![scope_id, seq],
            )?;

            let active_count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM timeline_rows WHERE scope_id = ?1 AND retired_by IS NULL",
                params![scope_id],
                |r| r.get(0),
            )?;
            let active_max: i64 = tx.query_row(
                "SELECT COALESCE(MAX(seq_end), 0) FROM timeline_rows
                 WHERE scope_id = ?1 AND retired_by IS NULL",
                params![scope_id],
                |r| r.get(0),
            )?;
            tx.execute(
                "UPDATE timeline_scopes
                 SET next_seq = ?1, active_count = ?2, active_max_seq_end = ?3,
                     retirement_count = ?4, active_segment_start_seq = ?5
                 WHERE id = ?6",
                params![
                    seq + 1,
                    active_count,
                    active_max,
                    ret_count + 1,
                    seq,
                    scope_id
                ],
            )?;
            Ok(TimelineRetirement {
                seq: seq as u64,
                retire_from_seq,
            })
        })?)
    }

    fn find_by_client_message_id(
        &self,
        scope: &TimelineScope,
        client_message_id: &str,
    ) -> Result<Option<TimelineRow>, TimelineError> {
        let scope_owned = scope.clone();
        let cmid = client_message_id.to_owned();
        Ok(self.db.read(|conn| {
            let row_json: Option<String> = match scope_owned.subagent_id.as_deref() {
                None => conn
                    .query_row(
                        "SELECT r.row FROM timeline_rows r
                         JOIN timeline_scopes s ON s.id = r.scope_id
                         WHERE s.agent_id = ?1 AND s.subagent_id IS NULL
                           AND r.client_message_id = ?2 AND r.retired_by IS NULL
                         ORDER BY r.seq_start DESC LIMIT 1",
                        params![scope_owned.agent_id, cmid],
                        |r| r.get(0),
                    )
                    .ok(),
                Some(sub_id) => conn
                    .query_row(
                        "SELECT r.row FROM timeline_rows r
                         JOIN timeline_scopes s ON s.id = r.scope_id
                         WHERE s.agent_id = ?1 AND s.subagent_id = ?2
                           AND r.client_message_id = ?3 AND r.retired_by IS NULL
                         ORDER BY r.seq_start DESC LIMIT 1",
                        params![scope_owned.agent_id, sub_id, cmid],
                        |r| r.get(0),
                    )
                    .ok(),
            };
            Ok(row_json.and_then(|s| serde_json::from_str::<TimelineRow>(&s).ok()))
        })?)
    }

    fn list_child_scopes(
        &self,
        agent_id: &str,
    ) -> Result<Vec<ChildScopeDescriptor>, TimelineError> {
        let aid = agent_id.to_owned();
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT subagent_id, epoch, active_count, child_retired, descriptor
                 FROM timeline_scopes
                 WHERE agent_id = ?1 AND subagent_id IS NOT NULL
                 ORDER BY subagent_id ASC",
            )?;
            let out = stmt
                .query_map(params![aid], |r| {
                    let subagent_id: String = r.get(0)?;
                    let epoch: String = r.get(1)?;
                    let active_count: i64 = r.get(2)?;
                    let child_retired: i64 = r.get(3)?;
                    let desc_str: Option<String> = r.get(4)?;
                    Ok(ChildScopeDescriptor {
                        subagent_id,
                        epoch,
                        active_count: active_count as u64,
                        retired: child_retired != 0,
                        descriptor: desc_str.and_then(|s| serde_json::from_str(&s).ok()),
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(out)
        })?)
    }

    fn set_child_descriptor(
        &self,
        scope: &TimelineScope,
        descriptor: Value,
        retired: bool,
    ) -> Result<(), TimelineError> {
        let scope_owned = scope.clone();
        let desc_json = serde_json::to_string(&descriptor)
            .map_err(|e| TimelineError::Serialization(e.to_string()))?;
        self.db.write(move |tx| {
            let (scope_id, ..) = ensure_scope_tx(tx, &scope_owned)?;
            tx.execute(
                "UPDATE timeline_scopes SET descriptor = ?1, child_retired = ?2 WHERE id = ?3",
                params![desc_json, i64::from(retired), scope_id],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn epoch(&self, scope: &TimelineScope) -> Result<String, TimelineError> {
        let scope_owned = scope.clone();
        Ok(self
            .db
            .write(move |tx| Ok(ensure_scope_tx(tx, &scope_owned)?.1))?)
    }

    fn physical_row_count(&self, scope: &TimelineScope) -> Result<usize, TimelineError> {
        let scope_owned = scope.clone();
        Ok(self.db.read(|conn| {
            let count: i64 = match scope_owned.subagent_id.as_deref() {
                None => conn
                    .query_row(
                        "SELECT COUNT(*) FROM timeline_rows r
                         JOIN timeline_scopes s ON s.id = r.scope_id
                         WHERE s.agent_id = ?1 AND s.subagent_id IS NULL",
                        params![scope_owned.agent_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0),
                Some(sub_id) => conn
                    .query_row(
                        "SELECT COUNT(*) FROM timeline_rows r
                         JOIN timeline_scopes s ON s.id = r.scope_id
                         WHERE s.agent_id = ?1 AND s.subagent_id = ?2",
                        params![scope_owned.agent_id, sub_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0),
            };
            Ok(count as usize)
        })?)
    }

    fn mark_unsettled_unknown(&self, scope: &TimelineScope) -> Result<usize, TimelineError> {
        let scope_owned = scope.clone();
        Ok(self.db.write(move |tx| {
            let (scope_id, ..) = ensure_scope_tx(tx, &scope_owned)?;
            let candidates: Vec<(i64, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT seq_start, row FROM timeline_rows
                     WHERE scope_id = ?1 AND retired_by IS NULL",
                )?;
                stmt.query_map(params![scope_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .filter_map(|r| r.ok())
                    .collect()
            };
            let mut updated = 0usize;
            for (seq_start, row_json) in candidates {
                let Ok(mut row) = serde_json::from_str::<TimelineRow>(&row_json) else {
                    continue;
                };
                if row.item.get("deliveryStatus").and_then(Value::as_str) == Some("pending")
                    && let Some(obj) = row.item.as_object_mut()
                {
                    obj.insert(
                        "deliveryStatus".to_owned(),
                        Value::String("unknown".to_owned()),
                    );
                    let new_json = serde_json::to_string(&row)
                        .map_err(|e| DatabaseError::Open(e.to_string()))?;
                    tx.execute(
                        "UPDATE timeline_rows SET row = ?1 WHERE scope_id = ?2 AND seq_start = ?3",
                        params![new_json, scope_id, seq_start],
                    )?;
                    updated += 1;
                }
            }
            Ok(updated)
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn run_provider_switch_and_replay_assertions(backend: &dyn AgentTimelineBackend) {
        let scope = TimelineScope::root("ag_switch_replay");

        // Turn 1 (omp)
        let r1 = backend
            .append(
                &scope,
                TimelineAppendInput {
                    provider: "omp".to_owned(),
                    item: json!({ "type": "user_message", "text": "hello omp" }),
                    turn_id: Some("t1".to_owned()),
                    turn_trigger: true,
                    identity: None,
                    client_message_id: Some("cm_1".to_owned()),
                    timestamp: "2026-12-31T08:00:00Z".to_owned(),
                },
            )
            .unwrap();
        assert_eq!(r1.seq_start, 1);

        backend
            .append(
                &scope,
                TimelineAppendInput {
                    provider: "omp".to_owned(),
                    item: json!({
                        "type": "assistant_message",
                        "messageId": "m1",
                        "text": "hi from omp"
                    }),
                    turn_id: Some("t1".to_owned()),
                    turn_trigger: false,
                    identity: None,
                    client_message_id: None,
                    timestamp: "2026-12-31T08:00:01Z".to_owned(),
                },
            )
            .unwrap();

        // Provider switch marker (omp -> pi)
        let sw = backend
            .append(
                &scope,
                TimelineAppendInput {
                    provider: "pi".to_owned(),
                    item: json!({
                        "type": "provider_switch",
                        "fromProvider": "omp",
                        "toProvider": "pi",
                        "fromModel": "claude-sonnet-4",
                        "toModel": "kimi-k2",
                        "context": {
                            "includedItems": 2,
                            "charCount": 20,
                            "budgetChars": 32000,
                            "truncated": false,
                            "omittedReasons": []
                        }
                    }),
                    turn_id: None,
                    turn_trigger: false,
                    identity: None,
                    client_message_id: None,
                    timestamp: "2026-12-31T08:00:02Z".to_owned(),
                },
            )
            .unwrap();
        assert_eq!(sw.seq_start, 3);
        assert_eq!(sw.item["type"], "provider_switch");

        // Turn 2 (pi)
        backend
            .append(
                &scope,
                TimelineAppendInput {
                    provider: "pi".to_owned(),
                    item: json!({ "type": "user_message", "text": "continue on pi" }),
                    turn_id: Some("t2".to_owned()),
                    turn_trigger: true,
                    identity: None,
                    client_message_id: Some("cm_2".to_owned()),
                    timestamp: "2026-12-31T08:00:03Z".to_owned(),
                },
            )
            .unwrap();
        backend
            .append(
                &scope,
                TimelineAppendInput {
                    provider: "pi".to_owned(),
                    item: json!({
                        "type": "assistant_message",
                        "messageId": "m2",
                        "text": "continuing"
                    }),
                    turn_id: Some("t2".to_owned()),
                    turn_trigger: false,
                    identity: None,
                    client_message_id: None,
                    timestamp: "2026-12-31T08:00:04Z".to_owned(),
                },
            )
            .unwrap();

        // wholeTurns limit=1 returns only Turn 2 (user + assistant), NOT glued to provider_switch
        let last_turn = backend
            .fetch_page(
                &scope,
                &TimelineFetchOptions {
                    direction: TimelineFetchDirection::Tail,
                    cursor: None,
                    limit: Some(1),
                    whole_turns: true,
                    supports_rewind_operations: true,
                },
            )
            .unwrap();
        assert_eq!(last_turn.rows.len(), 2);
        assert_eq!(last_turn.rows[0].seq_start, 4);
        assert!(last_turn.has_older);

        // wholeTurns limit=2 includes provider_switch as its own standalone boundary step
        let last_two = backend
            .fetch_page(
                &scope,
                &TimelineFetchOptions {
                    direction: TimelineFetchDirection::Tail,
                    cursor: None,
                    limit: Some(2),
                    whole_turns: true,
                    supports_rewind_operations: true,
                },
            )
            .unwrap();
        assert_eq!(last_two.rows.len(), 3);
        assert_eq!(last_two.rows[0].item["type"], "provider_switch");
        assert_eq!(last_two.rows[0].item["fromProvider"], "omp");
        assert_eq!(last_two.rows[0].item["toProvider"], "pi");
        assert_eq!(last_two.rows[0].item["context"]["includedItems"], 2);

        // Rewind from seq 4 retires Turn 2 while keeping provider_switch & Turn 1 active
        let retirement = backend.rewind(&scope, 4).unwrap();
        assert_eq!(retirement.retire_from_seq, 4);
        let after_rewind = backend
            .fetch_page(&scope, &TimelineFetchOptions::default())
            .unwrap();
        assert_eq!(after_rewind.rows.len(), 3);
        assert_eq!(after_rewind.rows[2].item["type"], "provider_switch");
        assert_eq!(after_rewind.active_segment_start_seq, retirement.seq);

        // Fork context preserves provider_switch and drops plugin cards
        let all = backend.all_rows(&scope).unwrap();
        let fork = select_fork_context_rows(&all, None, None).unwrap();
        assert_eq!(fork.items.len(), 3);
        assert_eq!(fork.items[2]["type"], "provider_switch");
    }

    #[test]
    fn provider_switch_marker_persistence_and_rewind_parity() {
        let mem = MemoryTimelineBackend::new();
        run_provider_switch_and_replay_assertions(&mem);

        let dir = TempDir::new().unwrap();
        let db = Arc::new(DaemonDatabase::open(&dir.path().join("lyrel.db")).unwrap());
        let sql = SqliteTimelineBackend::new(db);
        run_provider_switch_and_replay_assertions(&sql);
    }
}
