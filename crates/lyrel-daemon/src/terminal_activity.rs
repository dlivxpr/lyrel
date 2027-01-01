//! Per-terminal activity tracking and token authentication for `POST /api/terminal-activity`.
//!
//! State rules:
//! - `working -> idle` sets `state: "idle"` and `attentionReason: "finished"`.
//! - `needs-input` sets `state: "idle"` and `attentionReason: "needs_input"`.
//! - Focusing a terminal clears attention (`finished` AND `needs_input`).
//! - `Mark as read` clears `finished` ONLY and MUST NOT clear `needs_input`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Coarse activity state reported by shell integration / agent hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalActivityState {
    /// Terminal prompt or agent is idle.
    Idle,
    /// Terminal agent is actively working.
    Working,
}

/// Reason a terminal requests user attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAttentionReason {
    /// An active run transitioned `working -> idle`.
    Finished,
    /// The agent inside the terminal is waiting for user input/approval.
    NeedsInput,
}

/// Public immutable view of a terminal's tracked activity and attention state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalActivitySnapshot {
    /// Domain terminal identifier.
    pub terminal_id: String,
    /// Current activity state (`"idle"` or `"working"`).
    pub state: TerminalActivityState,
    /// Whether the terminal currently requires user attention.
    pub requires_attention: bool,
    /// Specific attention reason (`"finished"` or `"needs_input"`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<TerminalAttentionReason>,
    /// ISO-8601 UTC timestamp when attention was last raised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_timestamp: Option<String>,
    /// ISO-8601 UTC timestamp of the latest recorded activity event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    /// Optional last raw event name reported by the hook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event: Option<String>,
}

/// Normalized event outcome produced by [`TerminalActivityTracker::record_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityTransition {
    /// Updated activity snapshot.
    pub snapshot: TerminalActivitySnapshot,
    /// Whether `state` changed.
    pub state_changed: bool,
    /// Whether `attention_reason` changed.
    pub attention_changed: bool,
    /// Newly entered attention reason when `terminal_attention_required` should be emitted.
    pub newly_required_attention: Option<TerminalAttentionReason>,
}

/// Errors produced when authenticating or applying terminal activity updates.
#[derive(Debug, Error)]
pub enum ActivityError {
    /// Unknown terminal ID.
    #[error("unknown terminal id: {0}")]
    UnknownTerminal(String),
    /// Invalid or unsupported activity event name.
    #[error("invalid terminal activity event: {0}")]
    InvalidEvent(String),
}

struct Entry {
    token: String,
    state: TerminalActivityState,
    attention_reason: Option<TerminalAttentionReason>,
    attention_timestamp: Option<String>,
    last_activity_at: Option<String>,
    last_event: Option<String>,
}

impl Entry {
    fn snapshot(&self, terminal_id: &str) -> TerminalActivitySnapshot {
        TerminalActivitySnapshot {
            terminal_id: terminal_id.to_owned(),
            state: self.state,
            requires_attention: self.attention_reason.is_some(),
            attention_reason: self.attention_reason,
            attention_timestamp: self.attention_timestamp.clone(),
            last_activity_at: self.last_activity_at.clone(),
            last_event: self.last_event.clone(),
        }
    }
}

/// Thread-safe tracker owning per-terminal activity tokens and attention state transitions.
#[derive(Default)]
pub struct TerminalActivityTracker {
    entries: Mutex<BTreeMap<String, Entry>>,
}

impl TerminalActivityTracker {
    /// Creates an empty [`TerminalActivityTracker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a terminal (if absent) and returns its 64-hex random activity token.
    pub fn register_or_get_token(&self, terminal_id: &str) -> String {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = entries.get(terminal_id) {
            return existing.token.clone();
        }
        let token = generate_activity_token();
        entries.insert(
            terminal_id.to_owned(),
            Entry {
                token: token.clone(),
                state: TerminalActivityState::Idle,
                attention_reason: None,
                attention_timestamp: None,
                last_activity_at: None,
                last_event: None,
            },
        );
        token
    }

    /// Verifies `provided_token` against the stored token for `terminal_id` in constant time.
    ///
    /// Returns `false` if the terminal is unknown or the token does not match.
    pub fn verify_token_constant_time(&self, terminal_id: &str, provided_token: &str) -> bool {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get(terminal_id) else {
            return false;
        };
        constant_time_hash_eq(&entry.token, provided_token)
    }

    /// Returns a snapshot of the terminal's current activity state, if registered.
    pub fn snapshot(&self, terminal_id: &str) -> Option<TerminalActivitySnapshot> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .get(terminal_id)
            .map(|entry| entry.snapshot(terminal_id))
    }

    /// Removes activity tracking and token state for a closed/killed terminal.
    pub fn remove(&self, terminal_id: &str) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.remove(terminal_id);
    }

    /// Applies a validated activity event (`"working"`, `"idle"`, `"needs-input"`, `"clear"`, `"focus"`).
    pub fn record_event(
        &self,
        terminal_id: &str,
        raw_event: &str,
    ) -> Result<ActivityTransition, ActivityError> {
        let normalized = raw_event.trim().to_ascii_lowercase().replace('_', "-");
        let now = now_iso8601();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries
            .get_mut(terminal_id)
            .ok_or_else(|| ActivityError::UnknownTerminal(terminal_id.to_owned()))?;

        let prev_state = entry.state;
        let prev_reason = entry.attention_reason;
        let mut newly_required_attention = None;

        match normalized.as_str() {
            "working" | "busy" | "running" | "start" => {
                entry.state = TerminalActivityState::Working;
                // Starting new work clears prior attention.
                entry.attention_reason = None;
                entry.attention_timestamp = None;
            }
            "idle" | "done" | "finished" | "stop" => {
                entry.state = TerminalActivityState::Idle;
                if prev_state == TerminalActivityState::Working {
                    entry.attention_reason = Some(TerminalAttentionReason::Finished);
                    entry.attention_timestamp = Some(now.clone());
                    newly_required_attention = Some(TerminalAttentionReason::Finished);
                }
            }
            "needs-input" | "permission" | "question" | "attention" => {
                entry.state = TerminalActivityState::Idle;
                entry.attention_reason = Some(TerminalAttentionReason::NeedsInput);
                entry.attention_timestamp = Some(now.clone());
                if prev_reason != Some(TerminalAttentionReason::NeedsInput) {
                    newly_required_attention = Some(TerminalAttentionReason::NeedsInput);
                }
            }
            "clear" | "focus" => {
                entry.attention_reason = None;
                entry.attention_timestamp = None;
            }
            _ => {
                return Err(ActivityError::InvalidEvent(raw_event.to_owned()));
            }
        }

        entry.last_activity_at = Some(now);
        entry.last_event = Some(normalized);

        let snapshot = entry.snapshot(terminal_id);
        Ok(ActivityTransition {
            snapshot,
            state_changed: prev_state != entry.state,
            attention_changed: prev_reason != entry.attention_reason,
            newly_required_attention,
        })
    }

    /// Focusing a terminal clears attention for **both** `finished` and `needs_input`.
    pub fn focus_terminal(&self, terminal_id: &str) -> Option<ActivityTransition> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(terminal_id)?;
        let prev_reason = entry.attention_reason;
        entry.attention_reason = None;
        entry.attention_timestamp = None;
        let snapshot = entry.snapshot(terminal_id);
        Some(ActivityTransition {
            snapshot,
            state_changed: false,
            attention_changed: prev_reason.is_some(),
            newly_required_attention: None,
        })
    }

    /// **Mark as read** clears `finished` ONLY and MUST NOT clear `needs_input`.
    pub fn mark_as_read(&self, terminal_id: &str) -> Option<ActivityTransition> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(terminal_id)?;
        let prev_reason = entry.attention_reason;
        if entry.attention_reason == Some(TerminalAttentionReason::Finished) {
            entry.attention_reason = None;
            entry.attention_timestamp = None;
        }
        let attention_changed = prev_reason != entry.attention_reason;
        let snapshot = entry.snapshot(terminal_id);
        Some(ActivityTransition {
            snapshot,
            state_changed: false,
            attention_changed,
            newly_required_attention: None,
        })
    }
}

fn generate_activity_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::fill(&mut bytes).is_err() {
        // Fallback entropy from UUID v4 randomness if OS CSPRNG temporarily fails.
        let u1 = uuid::Uuid::new_v4();
        let u2 = uuid::Uuid::new_v4();
        bytes[..16].copy_from_slice(u1.as_bytes());
        bytes[16..].copy_from_slice(u2.as_bytes());
    }
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn constant_time_hash_eq(expected: &str, provided: &str) -> bool {
    let a = Sha256::digest(expected.as_bytes());
    let b = Sha256::digest(provided.as_bytes());
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn now_iso8601() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_clears_all_attention_while_mark_as_read_preserves_needs_input() {
        let tracker = TerminalActivityTracker::new();
        let token = tracker.register_or_get_token("term_act_1");
        assert!(tracker.verify_token_constant_time("term_act_1", &token));

        let t1 = tracker.record_event("term_act_1", "working").unwrap();
        assert_eq!(t1.snapshot.state, TerminalActivityState::Working);
        let t2 = tracker.record_event("term_act_1", "idle").unwrap();
        assert_eq!(
            t2.snapshot.attention_reason,
            Some(TerminalAttentionReason::Finished)
        );

        let read_finished = tracker.mark_as_read("term_act_1").unwrap();
        assert!(!read_finished.snapshot.requires_attention);
        assert_eq!(read_finished.snapshot.attention_reason, None);

        let t3 = tracker.record_event("term_act_1", "needs-input").unwrap();
        assert_eq!(
            t3.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        let read_needs_input = tracker.mark_as_read("term_act_1").unwrap();
        assert!(read_needs_input.snapshot.requires_attention);
        assert_eq!(
            read_needs_input.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );

        let focused = tracker.focus_terminal("term_act_1").unwrap();
        assert!(!focused.snapshot.requires_attention);
        assert_eq!(focused.snapshot.attention_reason, None);
    }
}
