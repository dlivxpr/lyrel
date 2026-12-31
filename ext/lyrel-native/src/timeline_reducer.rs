//! Rust-owned `TimelineReducer` with `16–32ms` streaming delta coalescing,
//! monotonic `seq` deduplication, forward gap detection, stable domain `id` keying,
//! and `wholeTurns` backward pagination prepending.
//!
//! Pure & `wasm32`-clean: contains zero OS/tokio dependencies so it compiles and
//! behaves identically on native and web targets.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Minimum allowed coalescing window in milliseconds (`16ms` ≈ 1 frame @ 60Hz).
pub const COALESCE_MIN_MS: u64 = 16;
/// Maximum allowed coalescing window in milliseconds (`32ms` ≈ 1 frame @ 30Hz).
pub const COALESCE_MAX_MS: u64 = 32;
/// Default coalescing window in milliseconds (`24ms`).
pub const COALESCE_DEFAULT_MS: u64 = 24;

/// Clamps any caller-supplied coalescing window into the contract range `16..=32ms`.
pub fn clamp_coalesce_window_ms(window_ms: u64) -> u64 {
    window_ms.clamp(COALESCE_MIN_MS, COALESCE_MAX_MS)
}

/// How an authoritative `fetch_agent_timeline_response` page should merge into state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageMergeMode {
    /// Replace current timeline state (initial tail load or epoch reset).
    Replace,
    /// Prepend older rows for `wholeTurns` backward pagination without touching newer items.
    Prepend,
    /// Reconcile after a detected `seq` gap without dropping visible anchor items unnecessarily.
    Resync,
}

/// Reduced timeline item keyed by stable domain `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
pub struct TimelineItemDto {
    /// Stable domain identifier (`messageId`, `callId`, `identity`, `clientMessageId`, `id`, or `seq:<n>`).
    pub id: String,
    /// Starting sequence number assigned by the daemon.
    pub seq_start: u64,
    /// Ending sequence number assigned by the daemon.
    pub seq_end: u64,
    /// Owning provider identifier.
    pub provider: String,
    /// Item discriminator (`user_message`, `assistant_message`, `tool_call`, `reasoning`, etc.).
    pub item_type: String,
    /// Lossless item JSON payload.
    pub item: Value,
    /// Optional owning turn identifier.
    pub turn_id: Option<String>,
    /// Whether this row starts a new turn.
    pub turn_trigger: bool,
    /// Optional server identity used to fold status updates (`running` -> `completed`).
    pub identity: Option<String>,
    /// Optional client idempotency message ID.
    pub client_message_id: Option<String>,
    /// ISO timestamp string.
    pub timestamp: String,
    /// True while this item is actively receiving streaming deltas.
    pub streaming: bool,
}

/// Single batched slice update pushed across the Rust -> TSX bridge per coalescing window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
pub struct TimelineBatchDto {
    /// Target agent session identifier.
    pub agent_id: String,
    /// Authoritative timeline epoch string (if known).
    pub epoch: Option<String>,
    /// Ordered reduced timeline items (`seq_start` ascending).
    pub items: Vec<TimelineItemDto>,
    /// Stable domain IDs created or mutated in this coalesced batch.
    pub changed_ids: Vec<String>,
    /// Count of older items prepended by `wholeTurns` pagination in this batch.
    pub prepended_count: u32,
    /// Count of raw inbound events folded into this single batch.
    pub coalesced_events: u32,
    /// Count of duplicate `seq` events dropped in this batch.
    pub deduped_events: u32,
    /// True when a monotonic `seq` gap was detected and TSX should trigger a resync fetch.
    pub needs_resync: bool,
    /// Inclusive lower bound of detected `seq` gap (when `needs_resync` is true).
    pub gap_from_seq: Option<u64>,
    /// Inclusive upper bound of detected `seq` gap (when `needs_resync` is true).
    pub gap_to_seq: Option<u64>,
    /// Whether older turns remain available on the daemon.
    pub has_older: bool,
    /// Oldest retained sequence number (for `before` pagination cursor).
    pub start_seq: Option<u64>,
    /// Newest retained sequence number.
    pub end_seq: Option<u64>,
    /// Currently active turn identifier, if running.
    pub active_turn_id: Option<String>,
    /// Whether the agent session is currently running/initializing.
    pub is_running: bool,
    /// True if an epoch change or server `reset` cleared prior entries.
    pub is_reset: bool,
    /// Latest agent status string (e.g. `"running"`, `"idle"`).
    pub status_text: Option<String>,
    /// Latest input token count reported by `usage_updated`.
    pub input_tokens: Option<u64>,
    /// Latest output token count reported by `usage_updated`.
    pub output_tokens: Option<u64>,
}

/// Honest NSH 0.12 capability note surfaced alongside `pane-find` results.
pub const PANE_FIND_LIMITATION_NOTE: &str = "NSH 0.12 TextView searchMatches highlights plain-text ranges and skips code blocks, formulas, and images.";

/// One UTF-16 `TextViewRange` match emitted by `pane-find`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct PaneFindMatchDto {
    /// Stable domain item identifier owning this match.
    pub item_id: String,
    /// Item starting sequence number (chronological ordering).
    pub seq_start: u64,
    /// Inclusive UTF-16 code-unit start offset within the item's searchable plain text.
    pub start: u32,
    /// Exclusive UTF-16 code-unit end offset within the item's searchable plain text.
    pub end: u32,
    /// Zero-based match index local to `item_id` (maps to `TextView.currentSearchMatch`).
    pub match_index_in_item: u32,
}

/// Complete `pane-find` result across loaded and historical reduced items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct PaneFindResultDto {
    /// Target agent session identifier.
    pub agent_id: String,
    /// Normalized query string searched.
    pub query: String,
    /// Total count of matches across all retained items.
    pub total_matches: u32,
    /// Currently selected global match index (wrapped into `0..total_matches`).
    pub active_index: Option<u32>,
    /// Stable item ID owning the active match, if any.
    pub active_item_id: Option<String>,
    /// Ordered match list (`seq_start` ascending, then offset ascending).
    pub matches: Vec<PaneFindMatchDto>,
    /// Honest platform limitation note for `TextView.searchMatches`.
    pub note: String,
}

/// Steps a find match index forward or backward with wrap-around.
/// Returns `None` when `total == 0`.
pub fn step_find_index(total: usize, current: usize, delta: isize) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let total_i = total as isize;
    let curr_i = (current % total) as isize;
    let next = (curr_i + delta).rem_euclid(total_i);
    Some(next as usize)
}

/// Finds all non-overlapping case-insensitive occurrences of `query` in `text`,
/// returning `(start_utf16, end_utf16)` pairs matching JS string / `TextViewRange` indexing.
/// Correctly handles multi-byte UTF-8 characters (CJK) and non-BMP surrogate pairs (emoji).
pub fn find_utf16_matches(text: &str, query: &str) -> Vec<(u32, u32)> {
    let needle = query.trim();
    if needle.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let needle_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let needle_len = needle_chars.len();
    if needle_len == 0 {
        return Vec::new();
    }

    // Build parallel vectors of lowercased chars and their starting UTF-16 code-unit offset
    // in the original `text` (preserving exact surrogate-pair accounting even if case-folding
    // expands a character).
    let mut folded: Vec<char> = Vec::with_capacity(text.len());
    let mut utf16_starts: Vec<u32> = Vec::with_capacity(text.len() + 1);
    let mut utf16_pos: u32 = 0;

    for ch in text.chars() {
        let cu = ch.len_utf16() as u32;
        for lower_ch in ch.to_lowercase() {
            folded.push(lower_ch);
            utf16_starts.push(utf16_pos);
        }
        utf16_pos = utf16_pos.saturating_add(cu);
    }
    utf16_starts.push(utf16_pos);

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle_len <= folded.len() {
        if folded[i..i + needle_len] == needle_chars[..] {
            let start = utf16_starts[i];
            let end = utf16_starts[i + needle_len];
            // Guard against zero-width matches from unexpected folding edge cases.
            if end > start {
                out.push((start, end));
                i += needle_len;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Extracts searchable text for one timeline item (respecting any exact `TextView.plainText` override).
fn extract_item_searchable_text(item: &TimelineItemDto) -> String {
    let obj = match item.item.as_object() {
        Some(m) => m,
        None => return String::new(),
    };
    match item.item_type.as_str() {
        "user_message" | "assistant_message" | "reasoning" => obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "tool_call" => {
            let title = obj
                .get("title")
                .or_else(|| obj.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            title.to_owned()
        }
        "error" | "notification" => obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        "provider_switch" => {
            let from_p = obj
                .get("fromProvider")
                .and_then(Value::as_str)
                .unwrap_or("");
            let to_p = obj.get("toProvider").and_then(Value::as_str).unwrap_or("");
            if !from_p.is_empty() || !to_p.is_empty() {
                format!("{from_p} -> {to_p}")
            } else {
                String::new()
            }
        }
        "todo" => obj
            .get("items")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("title").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Core pure-Rust state machine backing both `HostRuntime` subscriptions and the TSX class facade.
pub struct TimelineReducerCore {
    agent_id: String,
    coalesce_window_ms: u64,
    epoch: Option<String>,
    items_by_id: HashMap<String, TimelineItemDto>,
    /// Optional exact `TextView.plainText` overrides keyed by stable item ID.
    plain_text_overrides: HashMap<String, String>,
    /// Secondary ordering index: `seq_start -> stable item id`.
    seq_order: BTreeMap<u64, String>,
    /// Tracks `seq_start -> highest seq_end` already applied for deduping.
    seen_seqs: HashMap<u64, u64>,
    highest_seq: u64,
    lowest_seq: u64,
    has_older: bool,
    active_turn_id: Option<String>,
    is_running: bool,
    status_text: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,

    // Pending coalescing window accumulators.
    dirty: bool,
    window_opened_at_ms: Option<u64>,
    pending_changed_ids: BTreeSet<String>,
    pending_coalesced_events: u32,
    pending_deduped_events: u32,
    pending_prepended_count: u32,
    pending_needs_resync: bool,
    pending_gap_from: Option<u64>,
    pending_gap_to: Option<u64>,
    pending_is_reset: bool,

    // Lifetime telemetry for tests / diagnostics.
    total_emitted_batches: u64,
    total_ingested_events: u64,
}

impl TimelineReducerCore {
    /// Creates a new reducer for `agent_id` with coalescing window clamped to `16..=32ms`.
    pub fn new(agent_id: impl Into<String>, coalesce_window_ms: u64) -> Self {
        Self {
            agent_id: agent_id.into(),
            coalesce_window_ms: clamp_coalesce_window_ms(coalesce_window_ms),
            epoch: None,
            items_by_id: HashMap::new(),
            plain_text_overrides: HashMap::new(),
            seq_order: BTreeMap::new(),
            seen_seqs: HashMap::new(),
            highest_seq: 0,
            lowest_seq: 0,
            has_older: false,
            active_turn_id: None,
            is_running: false,
            status_text: None,
            input_tokens: None,
            output_tokens: None,
            dirty: false,
            window_opened_at_ms: None,
            pending_changed_ids: BTreeSet::new(),
            pending_coalesced_events: 0,
            pending_deduped_events: 0,
            pending_prepended_count: 0,
            pending_needs_resync: false,
            pending_gap_from: None,
            pending_gap_to: None,
            pending_is_reset: false,
            total_emitted_batches: 0,
            total_ingested_events: 0,
        }
    }

    /// Returns the effective coalescing window in milliseconds (`16..=32`).
    pub fn coalesce_window_ms(&self) -> u64 {
        self.coalesce_window_ms
    }

    /// Returns the total count of emitted batched updates.
    pub fn total_emitted_batches(&self) -> u64 {
        self.total_emitted_batches
    }

    /// Stores an exact `TextView.plainText` string for `item_id` so `find_in_pane`
    /// emits UTF-16 offsets matching rendered Markdown blocks exactly.
    pub fn set_plain_text_override(&mut self, item_id: &str, plain_text: &str) {
        self.plain_text_overrides
            .insert(item_id.to_owned(), plain_text.to_owned());
    }

    /// Searches across all retained (loaded and historical prepended) timeline items
    /// and returns UTF-16 `TextViewRange` match indices with wrapped `active_index`.
    pub fn find_in_pane(&self, query: &str, requested_index: Option<i64>) -> PaneFindResultDto {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return PaneFindResultDto {
                agent_id: self.agent_id.clone(),
                query: String::new(),
                total_matches: 0,
                active_index: None,
                active_item_id: None,
                matches: Vec::new(),
                note: PANE_FIND_LIMITATION_NOTE.to_owned(),
            };
        }

        let mut matches = Vec::new();
        for id in self.seq_order.values() {
            let Some(item) = self.items_by_id.get(id) else {
                continue;
            };
            let text_owned;
            let searchable = match self.plain_text_overrides.get(id) {
                Some(ov) => ov.as_str(),
                None => {
                    text_owned = extract_item_searchable_text(item);
                    text_owned.as_str()
                }
            };
            for (local_idx, (start, end)) in find_utf16_matches(searchable, trimmed)
                .into_iter()
                .enumerate()
            {
                matches.push(PaneFindMatchDto {
                    item_id: item.id.clone(),
                    seq_start: item.seq_start,
                    start,
                    end,
                    match_index_in_item: local_idx as u32,
                });
            }
        }

        let total = matches.len();
        let active_index = if total == 0 {
            None
        } else {
            let raw = requested_index.unwrap_or(0);
            let wrapped = raw.rem_euclid(total as i64) as usize;
            Some(wrapped as u32)
        };
        let active_item_id = active_index
            .and_then(|idx| matches.get(idx as usize))
            .map(|m| m.item_id.clone());

        PaneFindResultDto {
            agent_id: self.agent_id.clone(),
            query: trimmed.to_owned(),
            total_matches: total as u32,
            active_index,
            active_item_id,
            matches,
            note: PANE_FIND_LIMITATION_NOTE.to_owned(),
        }
    }

    /// Returns the total count of raw ingested events.
    pub fn total_ingested_events(&self) -> u64 {
        self.total_ingested_events
    }

    /// Returns the current ordered item snapshot without draining the dirty window.
    pub fn items_snapshot(&self) -> Vec<TimelineItemDto> {
        self.seq_order
            .values()
            .filter_map(|id| self.items_by_id.get(id).cloned())
            .collect()
    }

    /// Returns true if a gap resync is currently requested and not yet cleared.
    pub fn needs_resync(&self) -> bool {
        self.pending_needs_resync
    }

    /// Clears internal items and sequence watermarks (preserving `agent_id` & window).
    fn reset_state(&mut self, next_epoch: Option<String>) {
        self.epoch = next_epoch;
        self.items_by_id.clear();
        self.plain_text_overrides.clear();
        self.seq_order.clear();
        self.seen_seqs.clear();
        self.highest_seq = 0;
        self.lowest_seq = 0;
        self.has_older = false;
        self.pending_needs_resync = false;
        self.pending_gap_from = None;
        self.pending_gap_to = None;
        self.pending_is_reset = true;
    }

    fn mark_dirty(&mut self, now_ms: u64) {
        if !self.dirty {
            self.dirty = true;
            self.window_opened_at_ms = Some(now_ms);
        }
    }

    fn record_gap(&mut self, from_seq: u64, to_seq: u64) {
        self.pending_needs_resync = true;
        self.pending_gap_from = Some(match self.pending_gap_from {
            Some(existing) => existing.min(from_seq),
            None => from_seq,
        });
        self.pending_gap_to = Some(match self.pending_gap_to {
            Some(existing) => existing.max(to_seq),
            None => to_seq,
        });
    }

    fn upsert_item(&mut self, dto: TimelineItemDto) {
        let id = dto.id.clone();
        let new_seq = dto.seq_start;
        if let Some(prev) = self.items_by_id.get(&id)
            && prev.seq_start != new_seq
        {
            // Remove old ordering pointer only if it still points to this id.
            if self.seq_order.get(&prev.seq_start).map(String::as_str) == Some(id.as_str()) {
                self.seq_order.remove(&prev.seq_start);
            }
        }
        self.seen_seqs
            .entry(dto.seq_start)
            .and_modify(|end| *end = (*end).max(dto.seq_end))
            .or_insert(dto.seq_end);
        self.seq_order.insert(new_seq, id.clone());
        self.items_by_id.insert(id.clone(), dto);

        if self.highest_seq == 0 || new_seq > self.highest_seq {
            // Track highest seq_end too when spans exist.
            let seq_end = self
                .items_by_id
                .get(&id)
                .map(|i| i.seq_end)
                .unwrap_or(new_seq);
            self.highest_seq = self.highest_seq.max(seq_end);
        } else if let Some(existing) = self.items_by_id.get(&id) {
            self.highest_seq = self.highest_seq.max(existing.seq_end);
        }
        if self.lowest_seq == 0 || new_seq < self.lowest_seq {
            self.lowest_seq = new_seq;
        }
        self.pending_changed_ids.insert(id);
    }

    /// Merges a `fetch_agent_timeline_response` payload (or its inner `payload` object).
    pub fn apply_page(
        &mut self,
        raw: &Value,
        mode: PageMergeMode,
        now_ms: u64,
    ) -> TimelineBatchDto {
        let payload = raw.get("payload").unwrap_or(raw);
        let page_epoch = payload
            .get("epoch")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let server_reset = payload
            .get("reset")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let server_gap = payload.get("gap").and_then(Value::as_bool).unwrap_or(false);
        let has_older = payload
            .get("hasOlder")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let epoch_changed = match (&self.epoch, &page_epoch) {
            (Some(curr), Some(next)) => curr != next,
            _ => false,
        };

        let effective_mode = if server_reset || epoch_changed || mode == PageMergeMode::Replace {
            self.reset_state(page_epoch.clone());
            PageMergeMode::Replace
        } else {
            if self.epoch.is_none() && page_epoch.is_some() {
                self.epoch = page_epoch.clone();
            }
            mode
        };

        let entries = payload
            .get("entries")
            .or_else(|| payload.get("rows"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let prev_ids: BTreeSet<String> = self.items_by_id.keys().cloned().collect();
        let mut prepended_count = 0u32;

        for row in &entries {
            if let Some(dto) = parse_timeline_row(row, false) {
                if effective_mode == PageMergeMode::Prepend {
                    let is_new_id = !prev_ids.contains(&dto.id);
                    if let Some(prev_end) = self.seen_seqs.get(&dto.seq_start).copied()
                        && dto.seq_end <= prev_end
                        && !is_new_id
                    {
                        self.pending_deduped_events += 1;
                        continue;
                    }
                    if is_new_id {
                        prepended_count += 1;
                    }
                }
                self.upsert_item(dto);
            }
        }

        if effective_mode == PageMergeMode::Prepend || effective_mode == PageMergeMode::Replace {
            self.has_older = has_older;
        } else if effective_mode == PageMergeMode::Resync {
            // Preserve the ability to page older if the resync page says older rows exist
            // or we already loaded older history before the gap.
            self.has_older = self.has_older || has_older;
            self.pending_needs_resync = false;
            self.pending_gap_from = None;
            self.pending_gap_to = None;
        }

        if server_gap && effective_mode != PageMergeMode::Resync {
            self.pending_needs_resync = true;
        }

        self.pending_prepended_count += prepended_count;
        self.pending_coalesced_events += 1;
        self.total_ingested_events += 1;
        self.mark_dirty(now_ms);
        self.build_and_clear_batch()
    }

    /// Ingests a single live `TimelineRow` JSON object, applying `seq` deduplication
    /// and forward gap detection.
    pub fn ingest_row(&mut self, row: &Value, now_ms: u64) -> bool {
        self.total_ingested_events += 1;
        self.mark_dirty(now_ms);

        let Some(mut dto) = parse_timeline_row(row, false) else {
            return false;
        };

        // Mark trailing assistant messages as streaming while turn is active.
        if self.is_running && dto.item_type == "assistant_message" {
            dto.streaming = true;
        }

        // Exact monotonic dedup: drop already-seen `(seq_start, seq_end)` with identical identity.
        if let Some(prev_end) = self.seen_seqs.get(&dto.seq_start).copied()
            && dto.seq_end <= prev_end
        {
            let is_status_upgrade = self
                .items_by_id
                .get(&dto.id)
                .is_some_and(|existing| existing.item != dto.item);
            if !is_status_upgrade {
                self.pending_deduped_events += 1;
                return true;
            }
        }

        // Forward monotonic gap detection (only after we have seen at least one seq).
        if self.highest_seq > 0 && dto.seq_start > self.highest_seq + 1 {
            self.record_gap(self.highest_seq + 1, dto.seq_start - 1);
        }

        // Clear any streaming flag on prior assistant items if a newer assistant item arrives.
        if dto.item_type == "assistant_message" {
            for existing in self.items_by_id.values_mut() {
                if existing.streaming && existing.id != dto.id {
                    existing.streaming = false;
                    self.pending_changed_ids.insert(existing.id.clone());
                }
            }
        }

        self.upsert_item(dto);
        self.pending_coalesced_events += 1;
        false
    }

    /// Ingests an incremental streaming text delta into an existing or newly created item.
    /// Returns `true` when deduplicated.
    pub fn ingest_text_delta(
        &mut self,
        seq: u64,
        item_id: &str,
        turn_id: Option<&str>,
        delta: &str,
        timestamp: &str,
        now_ms: u64,
    ) -> bool {
        self.ingest_text_delta_with_type(
            seq,
            item_id,
            "assistant_message",
            turn_id,
            delta,
            timestamp,
            now_ms,
        )
    }

    /// Ingests an incremental streaming delta with an explicit `item_type` (e.g. `"reasoning"`).
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_text_delta_with_type(
        &mut self,
        seq: u64,
        item_id: &str,
        item_type: &str,
        turn_id: Option<&str>,
        delta: &str,
        timestamp: &str,
        now_ms: u64,
    ) -> bool {
        self.total_ingested_events += 1;
        self.mark_dirty(now_ms);

        if let Some(prev_end) = self.seen_seqs.get(&seq).copied()
            && seq <= prev_end
        {
            self.pending_deduped_events += 1;
            return true;
        }

        if self.highest_seq > 0 && seq > self.highest_seq + 1 {
            self.record_gap(self.highest_seq + 1, seq - 1);
        }

        if let Some(existing) = self.items_by_id.get_mut(item_id) {
            let next_text = match existing.item.get("text").and_then(Value::as_str) {
                Some(t) => format!("{t}{delta}"),
                None => delta.to_owned(),
            };
            if let Some(obj) = existing.item.as_object_mut() {
                obj.insert("text".to_owned(), Value::String(next_text));
            } else {
                existing.item = json!({
                    "type": "assistant_message",
                    "messageId": item_id,
                    "text": next_text,
                });
            }
            existing.seq_end = existing.seq_end.max(seq);
            existing.streaming = true;
            self.seen_seqs
                .entry(existing.seq_start)
                .and_modify(|e| *e = (*e).max(seq))
                .or_insert(seq);
            self.highest_seq = self.highest_seq.max(seq);
            self.pending_changed_ids.insert(item_id.to_owned());
            self.pending_coalesced_events += 1;
            return false;
        }

        let resolved_type = if item_type.is_empty() {
            "assistant_message"
        } else {
            item_type
        };
        let dto = TimelineItemDto {
            id: item_id.to_owned(),
            seq_start: seq,
            seq_end: seq,
            provider: "stream".to_owned(),
            item_type: resolved_type.to_owned(),
            item: json!({
                "type": resolved_type,
                "messageId": item_id,
                "text": delta,
            }),
            turn_id: turn_id.map(ToOwned::to_owned),
            turn_trigger: false,
            identity: Some(item_id.to_owned()),
            client_message_id: None,
            timestamp: timestamp.to_owned(),
            streaming: true,
        };
        self.upsert_item(dto);
        self.pending_coalesced_events += 1;
        false
    }

    /// Ingests a daemon WebSocket session notification (`agent_stream`, `agent_status`,
    /// or `agent.timeline.rewind`).
    pub fn ingest_notification(&mut self, notification: &Value, now_ms: u64) {
        let msg_type = notification
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let payload = notification.get("payload").unwrap_or(notification);

        match msg_type {
            "agent_status" => {
                if let Some(status) = payload.get("status").and_then(Value::as_str) {
                    self.ingest_status(status, now_ms);
                }
            }
            "agent_stream" => {
                let evt = payload.get("event").unwrap_or(payload);
                self.ingest_stream_event(evt, now_ms);
            }
            "agent.timeline.replacement" => {
                let _ = self.apply_page(payload, PageMergeMode::Replace, now_ms);
            }
            "agent.timeline.rewind" => {
                if let Some(retire_from) = payload
                    .get("retirement")
                    .and_then(|r| r.get("retireFromSeq"))
                    .and_then(Value::as_u64)
                {
                    let to_remove: Vec<String> = self
                        .items_by_id
                        .values()
                        .filter(|item| item.seq_start >= retire_from)
                        .map(|item| item.id.clone())
                        .collect();
                    for id in &to_remove {
                        if let Some(removed) = self.items_by_id.remove(id) {
                            self.plain_text_overrides.remove(id);
                            self.seq_order.remove(&removed.seq_start);
                            self.seen_seqs.remove(&removed.seq_start);
                        }
                    }
                    self.highest_seq = self
                        .items_by_id
                        .values()
                        .map(|i| i.seq_end)
                        .max()
                        .unwrap_or(0);
                    self.lowest_seq = self
                        .items_by_id
                        .values()
                        .map(|i| i.seq_start)
                        .min()
                        .unwrap_or(0);
                    self.pending_coalesced_events += 1;
                    self.mark_dirty(now_ms);
                }
            }
            _ => {}
        }
    }

    /// Ingests an `agent_stream.payload.event` object.
    /// Supports both canonical Paseo `event.type` (`"timeline"`, `"turn_started"`,
    /// `"turn_completed"`, `"turn_failed"`, `"turn_canceled"`, etc.) and legacy `event.kind`.
    pub fn ingest_stream_event(&mut self, event: &Value, now_ms: u64) {
        let kind = event
            .get("type")
            .or_else(|| event.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "timeline" | "timeline_item" => {
                if let Some(row) = event.get("row").filter(|v| v.get("seqStart").is_some()) {
                    self.ingest_row(row, now_ms);
                } else if let Some(candidate) = event.get("item").or_else(|| event.get("row"))
                    && candidate.is_object()
                {
                    if candidate.get("seqStart").is_some() && candidate.get("item").is_some() {
                        self.ingest_row(candidate, now_ms);
                    } else if let Some(seq_start) = event
                        .get("seqStart")
                        .or_else(|| event.get("seq"))
                        .or_else(|| candidate.get("seqStart"))
                        .or_else(|| candidate.get("seq"))
                        .and_then(Value::as_u64)
                    {
                        let seq_end = event
                            .get("seqEnd")
                            .or_else(|| candidate.get("seqEnd"))
                            .and_then(Value::as_u64)
                            .unwrap_or(seq_start);
                        let mut wrapped = json!({
                            "seqStart": seq_start,
                            "seqEnd": seq_end,
                            "provider": event.get("provider").and_then(Value::as_str).unwrap_or("stream"),
                            "turnTrigger": event.get("turnTrigger").and_then(Value::as_bool).unwrap_or(false),
                            "timestamp": event.get("timestamp").and_then(Value::as_str).unwrap_or(""),
                            "item": candidate.clone(),
                        });
                        if let Some(obj) = wrapped.as_object_mut() {
                            if let Some(t) = event.get("turnId") {
                                obj.insert("turnId".to_owned(), t.clone());
                            }
                            if let Some(ident) = event.get("identity") {
                                obj.insert("identity".to_owned(), ident.clone());
                            }
                            if let Some(cmid) = event.get("clientMessageId") {
                                obj.insert("clientMessageId".to_owned(), cmid.clone());
                            }
                        }
                        self.ingest_row(&wrapped, now_ms);
                    }
                }
            }
            "text_delta" | "timeline_delta" | "reasoning_delta" => {
                let seq = event.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let item_id = event
                    .get("itemId")
                    .or_else(|| event.get("messageId"))
                    .and_then(Value::as_str)
                    .unwrap_or("stream_active");
                let delta = event
                    .get("delta")
                    .or_else(|| event.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let item_type = if kind == "reasoning_delta" {
                    "reasoning"
                } else {
                    event
                        .get("itemType")
                        .and_then(Value::as_str)
                        .unwrap_or("assistant_message")
                };
                let turn_id = event.get("turnId").and_then(Value::as_str);
                let ts = event.get("timestamp").and_then(Value::as_str).unwrap_or("");
                if seq > 0 {
                    self.ingest_text_delta_with_type(
                        seq, item_id, item_type, turn_id, delta, ts, now_ms,
                    );
                }
            }
            "turn_started" | "thread_started" => {
                self.total_ingested_events += 1;
                if let Some(tid) = event.get("turnId").and_then(Value::as_str) {
                    self.active_turn_id = Some(tid.to_owned());
                }
                self.is_running = true;
                self.status_text = Some("running".to_owned());
                self.pending_coalesced_events += 1;
                self.mark_dirty(now_ms);
            }
            "turn_completed" | "turn_failed" | "turn_canceled" => {
                self.total_ingested_events += 1;
                let next_pending = event
                    .get("nextTurnPending")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !next_pending {
                    self.active_turn_id = None;
                    self.is_running = false;
                }
                let has_error = event
                    .get("error")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                let interrupted = event
                    .get("interrupted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.status_text = Some(match kind {
                    "turn_failed" => "error".to_owned(),
                    "turn_canceled" => "canceled".to_owned(),
                    _ if next_pending => "running".to_owned(),
                    _ if has_error => "error".to_owned(),
                    _ if interrupted => "canceled".to_owned(),
                    _ => "idle".to_owned(),
                });
                if let Some(usage) = event.get("usage") {
                    if let Some(inp) = usage.get("inputTokens").and_then(Value::as_u64) {
                        self.input_tokens = Some(inp);
                    }
                    if let Some(out) = usage.get("outputTokens").and_then(Value::as_u64) {
                        self.output_tokens = Some(out);
                    }
                }
                for item in self.items_by_id.values_mut() {
                    if item.streaming {
                        item.streaming = false;
                        self.pending_changed_ids.insert(item.id.clone());
                    }
                }
                self.pending_coalesced_events += 1;
                self.mark_dirty(now_ms);
            }
            "permission_requested" => {
                self.total_ingested_events += 1;
                for item in self.items_by_id.values_mut() {
                    if item.streaming {
                        item.streaming = false;
                        self.pending_changed_ids.insert(item.id.clone());
                    }
                }
                self.pending_coalesced_events += 1;
                self.mark_dirty(now_ms);
            }
            "usage_updated" => {
                self.total_ingested_events += 1;
                self.input_tokens = event.get("inputTokens").and_then(Value::as_u64);
                self.output_tokens = event.get("outputTokens").and_then(Value::as_u64);
                self.pending_coalesced_events += 1;
                self.mark_dirty(now_ms);
            }
            "model_changed" => {
                // Runtime model/thinking/mode change updates session metadata cleanly without
                // injecting synthetic timeline rows or disrupting active streaming items.
                self.total_ingested_events += 1;
                self.pending_coalesced_events += 1;
                self.mark_dirty(now_ms);
            }
            "error" => {
                self.total_ingested_events += 1;
                if let Some(seq) = event
                    .get("seqStart")
                    .or_else(|| event.get("seq"))
                    .and_then(Value::as_u64)
                {
                    let wrapped = json!({
                        "seqStart": seq,
                        "seqEnd": seq,
                        "provider": event.get("provider").and_then(Value::as_str).unwrap_or("stream"),
                        "turnId": event.get("turnId"),
                        "turnTrigger": false,
                        "timestamp": event.get("timestamp").and_then(Value::as_str).unwrap_or(""),
                        "item": {
                            "type": "error",
                            "message": event.get("message").and_then(Value::as_str).unwrap_or("Error"),
                            "code": event.get("code"),
                        }
                    });
                    self.ingest_row(&wrapped, now_ms);
                } else {
                    self.active_turn_id = None;
                    self.is_running = false;
                    self.status_text = Some("error".to_owned());
                    for item in self.items_by_id.values_mut() {
                        if item.streaming {
                            item.streaming = false;
                            self.pending_changed_ids.insert(item.id.clone());
                        }
                    }
                    self.pending_coalesced_events += 1;
                    self.mark_dirty(now_ms);
                }
            }
            _ => {}
        }
    }

    /// Updates agent running status inside the coalescing window.
    pub fn ingest_status(&mut self, status: &str, now_ms: u64) {
        self.total_ingested_events += 1;
        let running = matches!(status, "running" | "initializing");
        self.is_running = running;
        self.status_text = Some(status.to_owned());
        if !running {
            for item in self.items_by_id.values_mut() {
                if item.streaming {
                    item.streaming = false;
                    self.pending_changed_ids.insert(item.id.clone());
                }
            }
        }
        self.pending_coalesced_events += 1;
        self.mark_dirty(now_ms);
    }

    /// Emits a single batched update if `dirty` and the `16–32ms` window has elapsed.
    pub fn flush_if_due(&mut self, now_ms: u64) -> Option<TimelineBatchDto> {
        if !self.dirty {
            return None;
        }
        let opened = self.window_opened_at_ms.unwrap_or(now_ms);
        if now_ms.saturating_sub(opened) < self.coalesce_window_ms {
            return None;
        }
        Some(self.build_and_clear_batch())
    }

    /// Immediately flushes any pending coalesced updates into one batched DTO.
    pub fn force_flush(&mut self) -> Option<TimelineBatchDto> {
        if !self.dirty {
            return None;
        }
        Some(self.build_and_clear_batch())
    }

    fn build_and_clear_batch(&mut self) -> TimelineBatchDto {
        let items = self.items_snapshot();
        let start_seq = items.first().map(|i| i.seq_start);
        let end_seq = items.last().map(|i| i.seq_end);
        let changed_ids: Vec<String> = self.pending_changed_ids.iter().cloned().collect();

        let batch = TimelineBatchDto {
            agent_id: self.agent_id.clone(),
            epoch: self.epoch.clone(),
            items,
            changed_ids,
            prepended_count: self.pending_prepended_count,
            coalesced_events: self.pending_coalesced_events,
            deduped_events: self.pending_deduped_events,
            needs_resync: self.pending_needs_resync,
            gap_from_seq: self.pending_gap_from,
            gap_to_seq: self.pending_gap_to,
            has_older: self.has_older,
            start_seq,
            end_seq,
            active_turn_id: self.active_turn_id.clone(),
            is_running: self.is_running,
            is_reset: self.pending_is_reset,
            status_text: self.status_text.clone(),
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        };

        self.dirty = false;
        self.window_opened_at_ms = None;
        self.pending_changed_ids.clear();
        self.pending_coalesced_events = 0;
        self.pending_deduped_events = 0;
        self.pending_prepended_count = 0;
        self.pending_is_reset = false;
        self.total_emitted_batches += 1;

        batch
    }
}

/// Derives a stable domain identifier for a timeline row.
pub fn derive_stable_item_id(row: &Value, item: &Value, seq_start: u64) -> String {
    if let Some(id) = item
        .get("messageId")
        .or_else(|| item.get("callId"))
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return id.to_owned();
    }
    if let Some(id) = row
        .get("identity")
        .or_else(|| row.get("clientMessageId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return id.to_owned();
    }
    format!("seq:{seq_start}")
}

fn parse_timeline_row(row: &Value, streaming: bool) -> Option<TimelineItemDto> {
    let seq_start = row.get("seqStart").and_then(Value::as_u64)?;
    let seq_end = row
        .get("seqEnd")
        .and_then(Value::as_u64)
        .unwrap_or(seq_start);
    let item = row.get("item")?.clone();
    let item_type = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let provider = row
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let turn_id = row
        .get("turnId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let turn_trigger = row
        .get("turnTrigger")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let identity = row
        .get("identity")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let client_message_id = row
        .get("clientMessageId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let timestamp = row
        .get("timestamp")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let id = derive_stable_item_id(row, &item, seq_start);

    Some(TimelineItemDto {
        id,
        seq_start,
        seq_end,
        provider,
        item_type,
        item,
        turn_id,
        turn_trigger,
        identity,
        client_message_id,
        timestamp,
        streaming,
    })
}

/// TSX-facing `TimelineReducer` class wrapping [`TimelineReducerCore`].
/// Every fallible method returns `Result<_, String>` so web builds (`panic = "abort"`) stay safe.
#[class]
pub struct TimelineReducer {
    inner: TimelineReducerCore,
}

#[class]
impl TimelineReducer {
    /// Creates a new `TimelineReducer` with coalescing window clamped to `16..=32ms`.
    pub fn new(agent_id: String, coalesce_window_ms: Option<u64>) -> Self {
        Self {
            inner: TimelineReducerCore::new(
                agent_id,
                coalesce_window_ms.unwrap_or(COALESCE_DEFAULT_MS),
            ),
        }
    }

    /// Returns the effective coalescing window in milliseconds (`16..=32`).
    #[getter]
    pub fn coalesce_window_ms(&self) -> u64 {
        self.inner.coalesce_window_ms()
    }

    /// Returns the total number of batched updates emitted so far.
    #[getter]
    pub fn total_emitted_batches(&self) -> u64 {
        self.inner.total_emitted_batches()
    }

    /// Applies an authoritative `fetch_agent_timeline_response` page (`"replace"`, `"prepend"`, or `"resync"`).
    pub fn apply_page(&mut self, page: Value, mode: String) -> Result<TimelineBatchDto, String> {
        let merge_mode = match mode.as_str() {
            "replace" => PageMergeMode::Replace,
            "prepend" => PageMergeMode::Prepend,
            "resync" => PageMergeMode::Resync,
            other => {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("invalid page merge mode '{other}'"),
                    false,
                ));
            }
        };
        Ok(self.inner.apply_page(&page, merge_mode, 0))
    }

    /// Ingests one live notification frame at logical timestamp `now_ms`.
    pub fn ingest_notification(&mut self, notification: Value, now_ms: u64) -> Result<(), String> {
        self.inner.ingest_notification(&notification, now_ms);
        Ok(())
    }

    /// Ingests one incremental text delta at `now_ms` (coalesced within `16–32ms`).
    pub fn ingest_text_delta(
        &mut self,
        seq: u64,
        item_id: String,
        delta: String,
        now_ms: u64,
    ) -> Result<bool, String> {
        Ok(self
            .inner
            .ingest_text_delta(seq, &item_id, None, &delta, "", now_ms))
    }

    /// Flushes a single batched slice update if the `16–32ms` window has elapsed.
    pub fn flush_if_due(&mut self, now_ms: u64) -> Option<TimelineBatchDto> {
        self.inner.flush_if_due(now_ms)
    }

    /// Immediately flushes pending coalesced updates into one batched DTO.
    pub fn force_flush(&mut self) -> Option<TimelineBatchDto> {
        self.inner.force_flush()
    }

    /// Stores an exact `TextView.plainText` string for `item_id` so `findInPane`
    /// emits UTF-16 offsets matching rendered Markdown blocks exactly.
    pub fn set_plain_text_override(&mut self, item_id: String, plain_text: String) {
        self.inner.set_plain_text_override(&item_id, &plain_text);
    }

    /// Searches across loaded and historical reduced items, returning UTF-16 `TextViewRange`
    /// matches and wrapped `activeIndex`. Note: NSH 0.12.0 `TextView.searchMatches` skips
    /// code blocks, formulas, and images.
    pub fn find_in_pane(&self, query: String, requested_index: Option<i64>) -> PaneFindResultDto {
        self.inner.find_in_pane(&query, requested_index)
    }

    /// Returns the ordered reduced item snapshot.
    pub fn snapshot(&self) -> Vec<TimelineItemDto> {
        self.inner.items_snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(seq: u64, item_type: &str, id: &str, text: &str, turn_id: &str) -> Value {
        json!({
            "seqStart": seq,
            "seqEnd": seq,
            "provider": "mock",
            "turnId": turn_id,
            "turnTrigger": item_type == "user_message",
            "identity": id,
            "timestamp": "2026-12-26T00:00:00Z",
            "item": {
                "type": item_type,
                "messageId": id,
                "text": text,
            }
        })
    }

    #[test]
    fn clamps_coalescing_window_to_16_32ms() {
        assert_eq!(clamp_coalesce_window_ms(1), 16);
        assert_eq!(clamp_coalesce_window_ms(16), 16);
        assert_eq!(clamp_coalesce_window_ms(24), 24);
        assert_eq!(clamp_coalesce_window_ms(32), 32);
        assert_eq!(clamp_coalesce_window_ms(200), 32);
    }

    #[test]
    fn coalesces_streaming_deltas_into_one_batch_per_window() {
        let mut r = TimelineReducerCore::new("ag_1", 24);

        // 50 rapid token deltas within 20ms must produce ZERO premature commits
        // and collapse into exactly ONE batched slice update at t = 24ms.
        for i in 1..=50u64 {
            let now_ms = (i - 1) / 3; // 0..=16ms
            let deduped = r.ingest_text_delta(
                i,
                "msg_stream",
                Some("turn_1"),
                &format!("tok{i} "),
                "2026-12-26T00:00:00Z",
                now_ms,
            );
            assert!(!deduped);
            assert!(r.flush_if_due(now_ms).is_none());
        }

        // At t = 23ms still inside the 24ms window.
        assert!(r.flush_if_due(23).is_none());

        // At t = 24ms exactly ONE batch emits containing all 50 coalesced tokens.
        let batch = r.flush_if_due(24).expect("expected batch at 24ms");
        assert_eq!(batch.coalesced_events, 50);
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.changed_ids, vec!["msg_stream".to_owned()]);
        assert_eq!(batch.items[0].seq_start, 1);
        assert_eq!(batch.items[0].seq_end, 50);
        assert!(batch.items[0].streaming);
        let text = batch.items[0].item["text"].as_str().unwrap();
        assert!(text.starts_with("tok1 tok2 "));
        assert!(text.ends_with("tok50 "));
        assert!(!batch.needs_resync);
        assert_eq!(r.total_emitted_batches(), 1);

        // Next window starts fresh.
        assert!(r.flush_if_due(40).is_none());
        r.ingest_text_delta(51, "msg_stream", Some("turn_1"), "end", "", 30);
        assert!(r.flush_if_due(53).is_none());
        let batch2 = r.flush_if_due(54).expect("expected second batch");
        assert_eq!(batch2.coalesced_events, 1);
        assert_eq!(r.total_emitted_batches(), 2);
    }

    #[test]
    fn deduplicates_repeated_seq_and_folds_tool_call_status_updates() {
        let mut r = TimelineReducerCore::new("ag_1", 16);

        let running_call = json!({
            "seqStart": 1,
            "seqEnd": 1,
            "provider": "mock",
            "turnId": "turn_1",
            "identity": "call_1",
            "timestamp": "2026-12-26T00:00:00Z",
            "item": {
                "type": "tool_call",
                "callId": "call_1",
                "name": "read_file",
                "title": "Read README.md",
                "status": "running",
            }
        });
        let completed_call = json!({
            "seqStart": 2,
            "seqEnd": 2,
            "provider": "mock",
            "turnId": "turn_1",
            "identity": "call_1",
            "timestamp": "2026-12-26T00:00:01Z",
            "item": {
                "type": "tool_call",
                "callId": "call_1",
                "name": "read_file",
                "title": "Read README.md",
                "status": "completed",
            }
        });

        assert!(!r.ingest_row(&running_call, 0));
        // Exact duplicate of seq 1 must be dropped.
        assert!(r.ingest_row(&running_call, 4));
        // Status upgrade with same stable callId folds into ONE item.
        assert!(!r.ingest_row(&completed_call, 8));

        let batch = r.flush_if_due(16).expect("batch due");
        assert_eq!(batch.deduped_events, 1);
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].id, "call_1");
        assert_eq!(batch.items[0].item["status"], "completed");
    }

    #[test]
    fn detects_forward_seq_gap_and_clears_on_resync() {
        let mut r = TimelineReducerCore::new("ag_1", 16);
        r.ingest_row(&sample_row(1, "user_message", "u1", "hi", "t1"), 0);
        r.ingest_row(&sample_row(2, "assistant_message", "a1", "yo", "t1"), 2);
        // Jump from seq 2 -> seq 5 (gap 3..=4).
        r.ingest_row(&sample_row(5, "assistant_message", "a2", "later", "t2"), 4);

        let batch = r.flush_if_due(16).expect("batch due");
        assert!(batch.needs_resync);
        assert_eq!(batch.gap_from_seq, Some(3));
        assert_eq!(batch.gap_to_seq, Some(4));

        // Authoritative resync fills the gap and clears needs_resync.
        let resync_page = json!({
            "epoch": "ep_1",
            "reset": false,
            "gap": false,
            "hasOlder": false,
            "entries": [
                sample_row(1, "user_message", "u1", "hi", "t1"),
                sample_row(2, "assistant_message", "a1", "yo", "t1"),
                sample_row(3, "user_message", "u2", "fill 1", "t2"),
                sample_row(4, "assistant_message", "a_mid", "fill 2", "t2"),
                sample_row(5, "assistant_message", "a2", "later", "t2"),
            ]
        });
        let reconciled = r.apply_page(&resync_page, PageMergeMode::Resync, 20);
        assert!(!reconciled.needs_resync);
        assert_eq!(reconciled.gap_from_seq, None);
        assert_eq!(reconciled.items.len(), 5);
        assert_eq!(reconciled.items[2].id, "u2");
        assert_eq!(reconciled.items[3].id, "a_mid");
    }

    #[test]
    fn prepends_whole_turns_without_disturbing_newer_items_and_resets_on_epoch_change() {
        let mut r = TimelineReducerCore::new("ag_1", 16);

        let tail = json!({
            "epoch": "ep_1",
            "hasOlder": true,
            "entries": [
                sample_row(5, "user_message", "u3", "turn 3", "t3"),
                sample_row(6, "assistant_message", "a3", "reply 3", "t3"),
            ]
        });
        let b1 = r.apply_page(&tail, PageMergeMode::Replace, 0);
        assert_eq!(b1.items.len(), 2);
        assert!(b1.has_older);
        assert_eq!(b1.start_seq, Some(5));

        // Prepend older whole turns (with intentional overlap on seq 5 to test dedup).
        let older = json!({
            "epoch": "ep_1",
            "hasOlder": false,
            "entries": [
                sample_row(1, "user_message", "u1", "turn 1", "t1"),
                sample_row(2, "assistant_message", "a1", "reply 1", "t1"),
                sample_row(3, "user_message", "u2", "turn 2", "t2"),
                sample_row(4, "assistant_message", "a2", "reply 2", "t2"),
                sample_row(5, "user_message", "u3", "turn 3", "t3"),
            ]
        });
        let b2 = r.apply_page(&older, PageMergeMode::Prepend, 10);
        assert_eq!(b2.prepended_count, 4);
        assert_eq!(b2.deduped_events, 1);
        assert!(!b2.has_older);
        assert_eq!(b2.start_seq, Some(1));
        assert_eq!(b2.end_seq, Some(6));
        assert_eq!(
            b2.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["u1", "a1", "u2", "a2", "u3", "a3"]
        );

        // Epoch change resets cleanly.
        let new_epoch = json!({
            "epoch": "ep_2",
            "hasOlder": false,
            "entries": [sample_row(1, "user_message", "u_new", "fresh", "t_new")]
        });
        let b3 = r.apply_page(&new_epoch, PageMergeMode::Prepend, 20);
        assert!(b3.is_reset);
        assert_eq!(b3.items.len(), 1);
        assert_eq!(b3.items[0].id, "u_new");
        assert_eq!(b3.epoch.as_deref(), Some("ep_2"));
    }

    #[test]
    fn pane_find_indexes_loaded_and_historical_items_with_utf16_offsets_and_wrapping() {
        let mut r = TimelineReducerCore::new("ag_1", 16);

        let tail = json!({
            "epoch": "ep_1",
            "hasOlder": true,
            "entries": [
                sample_row(10, "assistant_message", "a_tail", "🚀 Needle here and needle again", "t2"),
                {
                    "seqStart": 11,
                    "seqEnd": 11,
                    "provider": "mock",
                    "turnId": "t2",
                    "identity": "call_1",
                    "timestamp": "2026-12-26T00:00:02Z",
                    "item": {
                        "type": "tool_call",
                        "callId": "call_1",
                        "name": "read_file",
                        "title": "Read needle.md",
                        "status": "completed",
                        "detail": { "kind": "read", "path": "needle.md" }
                    }
                }
            ]
        });
        r.apply_page(&tail, PageMergeMode::Replace, 0);

        let older = json!({
            "epoch": "ep_1",
            "hasOlder": false,
            "entries": [
                sample_row(1, "user_message", "u_hist", "中文 NEEDLE 测试", "t1"),
            ]
        });
        r.apply_page(&older, PageMergeMode::Prepend, 10);

        // Empty/whitespace query yields zero matches.
        let empty = r.find_in_pane("   ", None);
        assert_eq!(empty.total_matches, 0);
        assert!(empty.matches.is_empty());
        assert_eq!(empty.active_index, None);

        // Case-insensitive search across historical + loaded items in seq order.
        let res = r.find_in_pane("needle", Some(0));
        assert_eq!(res.total_matches, 4);
        assert_eq!(res.active_index, Some(0));
        assert_eq!(res.active_item_id.as_deref(), Some("u_hist"));

        // Match 0: "中文 NEEDLE 测试" -> UTF-16 offset 3..9 ("中文 " = 3 UTF-16 code units).
        assert_eq!(res.matches[0].item_id, "u_hist");
        assert_eq!(res.matches[0].start, 3);
        assert_eq!(res.matches[0].end, 9);
        assert_eq!(res.matches[0].match_index_in_item, 0);

        // Match 1: "🚀 Needle here and needle again" -> "🚀" is 2 UTF-16 units + " " = 3..9.
        assert_eq!(res.matches[1].item_id, "a_tail");
        assert_eq!(res.matches[1].start, 3);
        assert_eq!(res.matches[1].end, 9);
        assert_eq!(res.matches[1].match_index_in_item, 0);

        // Match 2: second "needle" in "a_tail" -> 19..25.
        assert_eq!(res.matches[2].item_id, "a_tail");
        assert_eq!(res.matches[2].start, 19);
        assert_eq!(res.matches[2].end, 25);
        assert_eq!(res.matches[2].match_index_in_item, 1);

        // Match 3: tool_call title "Read needle.md" -> 5..11.
        assert_eq!(res.matches[3].item_id, "call_1");
        assert_eq!(res.matches[3].start, 5);
        assert_eq!(res.matches[3].end, 11);

        // Honest NSH 0.12.0 limitation note is included.
        assert!(res.note.contains("code blocks"));

        // Wrapping navigation: prev from 0 wraps to 3; next from 3 wraps to 0.
        assert_eq!(step_find_index(4, 0, -1), Some(3));
        assert_eq!(step_find_index(4, 3, 1), Some(0));
        assert_eq!(step_find_index(4, 1, 1), Some(2));
        assert_eq!(step_find_index(0, 0, 1), None);

        // Negative / out-of-range active index wraps cleanly inside find_in_pane.
        let wrapped_prev = r.find_in_pane("needle", Some(-1));
        assert_eq!(wrapped_prev.active_index, Some(3));
        assert_eq!(wrapped_prev.active_item_id.as_deref(), Some("call_1"));

        let wrapped_next = r.find_in_pane("needle", Some(4));
        assert_eq!(wrapped_next.active_index, Some(0));
        assert_eq!(wrapped_next.active_item_id.as_deref(), Some("u_hist"));

        // Plain-text override aligns UTF-16 offsets with TextView.plainText(parse(md)).
        r.set_plain_text_override("a_tail", "Plain needle");
        let overridden = r.find_in_pane("needle", Some(1));
        assert_eq!(overridden.total_matches, 3);
        assert_eq!(overridden.matches[1].item_id, "a_tail");
        assert_eq!(overridden.matches[1].start, 6);
        assert_eq!(overridden.matches[1].end, 12);
    }

    #[test]
    fn reasoning_delta_creates_reasoning_item_type() {
        let mut r = TimelineReducer::new("agt_1".to_owned(), Some(16));
        r.inner.ingest_stream_event(
            &json!({
                "kind": "reasoning_delta",
                "seq": 1,
                "itemId": "reason_1",
                "turnId": "turn_1",
                "delta": "thinking step 1",
                "timestamp": "2026-12-28T00:00:00Z"
            }),
            100,
        );
        let items = r.snapshot();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_type, "reasoning");
        assert_eq!(
            items[0].item.get("text").and_then(Value::as_str),
            Some("thinking step 1")
        );
    }

    #[test]
    fn reduces_provider_switch_markers_model_changed_errors_and_replacement_cleanly() {
        let mut r = TimelineReducerCore::new("ag_sw", 16);

        // 1. Imported / paged history containing provider_switch & error items
        let imported = json!({
            "epoch": "ep_import_1",
            "hasOlder": false,
            "entries": [
                sample_row(1, "user_message", "u1", "start on omp", "t1"),
                sample_row(2, "assistant_message", "a1", "done on omp", "t1"),
                {
                    "seqStart": 3,
                    "seqEnd": 3,
                    "provider": "pi",
                    "turnTrigger": false,
                    "timestamp": "2026-12-31T08:00:02Z",
                    "item": {
                        "type": "provider_switch",
                        "fromProvider": "omp",
                        "toProvider": "pi",
                        "fromModel": "claude-sonnet-4",
                        "toModel": "kimi-k2",
                        "context": {
                            "includedItems": 2,
                            "charCount": 24,
                            "budgetChars": 32000,
                            "truncated": false,
                            "omittedReasons": []
                        }
                    }
                },
                {
                    "seqStart": 4,
                    "seqEnd": 4,
                    "provider": "pi",
                    "turnId": "t2",
                    "turnTrigger": false,
                    "timestamp": "2026-12-31T08:00:03Z",
                    "item": {
                        "type": "error",
                        "message": "rate limit reached",
                        "code": "provider_error"
                    }
                }
            ]
        });
        let b1 = r.apply_page(&imported, PageMergeMode::Replace, 0);
        assert_eq!(b1.items.len(), 4);
        assert_eq!(b1.items[2].item_type, "provider_switch");
        assert_eq!(b1.items[2].id, "seq:3");
        assert_eq!(b1.items[2].item["fromProvider"], "omp");
        assert_eq!(b1.items[2].item["toProvider"], "pi");
        assert_eq!(b1.items[3].item_type, "error");

        // Searchable text finds provider_switch endpoints cleanly
        let find_res = r.find_in_pane("pi", None);
        assert_eq!(find_res.total_matches, 1);
        assert_eq!(find_res.matches[0].item_id, "seq:3");

        // 2. Live Paseo-style `type: "timeline"` stream event with `provider_switch` + `model_changed`
        r.ingest_notification(
            &json!({
                "type": "agent_stream",
                "payload": {
                    "agentId": "ag_sw",
                    "event": {
                        "type": "timeline",
                        "seq": 5,
                        "provider": "kimi",
                        "timestamp": "2026-12-31T08:00:04Z",
                        "item": {
                            "type": "provider_switch",
                            "fromProvider": "pi",
                            "toProvider": "kimi",
                            "context": { "includedItems": 4, "charCount": 80, "budgetChars": 32000 }
                        }
                    }
                }
            }),
            10,
        );
        r.ingest_notification(
            &json!({
                "type": "agent_stream",
                "payload": {
                    "agentId": "ag_sw",
                    "event": {
                        "kind": "model_changed",
                        "model": "kimi-k2-thinking",
                        "thinking": "high",
                        "mode": "default"
                    }
                }
            }),
            12,
        );
        let b2 = r.flush_if_due(32).expect("batch due after 16ms");
        assert_eq!(b2.items.len(), 5);
        assert_eq!(b2.items[4].item_type, "provider_switch");
        assert_eq!(b2.items[4].item["toProvider"], "kimi");

        // 3. Interrupted / failed turn_completed updates status_text accurately and stops streaming
        r.ingest_text_delta(6, "stream_1", Some("t3"), "partial", "", 40);
        r.ingest_stream_event(
            &json!({
                "kind": "turn_completed",
                "turnId": "t3",
                "interrupted": true
            }),
            42,
        );
        let b3 = r.flush_if_due(60).expect("canceled batch");
        assert_eq!(b3.status_text.as_deref(), Some("canceled"));
        assert!(!b3.is_running);
        assert!(!b3.items.last().unwrap().streaming);

        r.ingest_stream_event(
            &json!({
                "kind": "turn_completed",
                "turnId": "t4",
                "interrupted": false,
                "error": "process exited with status 1"
            }),
            70,
        );
        let b4 = r.flush_if_due(90).expect("error batch");
        assert_eq!(b4.status_text.as_deref(), Some("error"));

        // 4. `agent.timeline.replacement` replaces cleanly without stale entries
        r.ingest_notification(
            &json!({
                "type": "agent.timeline.replacement",
                "payload": {
                    "epoch": "ep_replaced",
                    "hasOlder": false,
                    "entries": [sample_row(1, "user_message", "u_rep", "reconciled", "t1")]
                }
            }),
            100,
        );
        let snap = r.items_snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].id, "u_rep");
    }
}
