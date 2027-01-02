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
use lyrel_terminal_worker::framing::{
    CommandZonePhase, ProgramBlockedKind, ProgramStatusEvent, ProgramStatusReport,
    ProgramStatusState,
};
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
    /// Optional exit code reported by the most recent OSC 133 `D` command finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<i32>,
    /// Optional stable program identifier from the primary OSC 7501 **Program status** record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_app: Option<String>,
    /// Optional blocked reason (`"permission"`, `"question"`, or `"auth"`) from OSC 7501.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_kind: Option<String>,
    /// Optional progress percentage (`0..=100`) from the primary OSC 7501 record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Optional human-readable status message from the primary OSC 7501 record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    /// Optional short status title from the primary OSC 7501 record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_title: Option<String>,
}

/// Normalized event outcome produced by [`TerminalActivityTracker`] updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityTransition {
    /// Updated activity snapshot.
    pub snapshot: TerminalActivitySnapshot,
    /// Whether `state` changed.
    pub state_changed: bool,
    /// Whether `attention_reason` changed.
    pub attention_changed: bool,
    /// Whether `last_exit_code` changed.
    pub exit_code_changed: bool,
    /// Whether the aggregated OSC 7501 **Program status** summary fields changed.
    pub summary_changed: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttentionSource {
    Hook,
    Osc7501,
    Osc133,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProgramStatusRecord {
    status: ProgramStatusReport,
    seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProgramStatusSummary {
    program_app: Option<String>,
    blocked_kind: Option<String>,
    progress: Option<u8>,
    status_message: Option<String>,
    status_title: Option<String>,
}

fn normalize_program_status_id(id: Option<String>) -> Option<String> {
    id.filter(|s| !s.is_empty())
}

fn program_state_priority(state: ProgramStatusState) -> u8 {
    match state {
        ProgramStatusState::Blocked => 4,
        ProgramStatusState::Working => 3,
        ProgramStatusState::Error => 2,
        ProgramStatusState::Done => 1,
        ProgramStatusState::Idle | ProgramStatusState::Clear => 0,
    }
}

fn blocked_kind_str(kind: ProgramBlockedKind) -> String {
    match kind {
        ProgramBlockedKind::Permission => "permission".to_owned(),
        ProgramBlockedKind::Question => "question".to_owned(),
        ProgramBlockedKind::Auth => "auth".to_owned(),
    }
}

fn is_path_or_descendant(candidate: &Option<String>, target: &str) -> bool {
    let Some(path) = candidate.as_deref() else {
        return false;
    };
    path == target
        || path
            .strip_prefix(target)
            .is_some_and(|rest| rest.starts_with('/'))
}

struct Entry {
    token: String,
    state: TerminalActivityState,
    attention_reason: Option<TerminalAttentionReason>,
    attention_source: Option<AttentionSource>,
    attention_timestamp: Option<String>,
    last_activity_at: Option<String>,
    last_event: Option<String>,
    last_exit_code: Option<i32>,
    hook_working: bool,
    program_statuses: BTreeMap<Option<String>, ProgramStatusRecord>,
    program_status_seq: u64,
}

impl Entry {
    fn has_osc7501_working(&self) -> bool {
        self.program_statuses
            .values()
            .any(|rec| rec.status.state == ProgramStatusState::Working)
    }

    fn has_osc7501_blocked(&self) -> bool {
        self.program_statuses
            .values()
            .any(|rec| rec.status.state == ProgramStatusState::Blocked)
    }

    fn program_status_summary(&self) -> ProgramStatusSummary {
        let primary = self
            .program_statuses
            .values()
            .max_by_key(|rec| (program_state_priority(rec.status.state), rec.seq));
        let Some(rec) = primary else {
            return ProgramStatusSummary::default();
        };
        let blocked_kind = if rec.status.state == ProgramStatusState::Blocked {
            rec.status.kind.map(blocked_kind_str)
        } else {
            None
        };
        let progress = if matches!(
            rec.status.state,
            ProgramStatusState::Working | ProgramStatusState::Blocked
        ) {
            rec.status.progress.filter(|&p| p <= 100)
        } else {
            None
        };
        ProgramStatusSummary {
            program_app: rec.status.app.clone(),
            blocked_kind,
            progress,
            status_message: rec.status.msg.clone(),
            status_title: rec.status.title.clone(),
        }
    }

    fn snapshot(&self, terminal_id: &str) -> TerminalActivitySnapshot {
        let summary = self.program_status_summary();
        TerminalActivitySnapshot {
            terminal_id: terminal_id.to_owned(),
            state: self.state,
            requires_attention: self.attention_reason.is_some(),
            attention_reason: self.attention_reason,
            attention_timestamp: self.attention_timestamp.clone(),
            last_activity_at: self.last_activity_at.clone(),
            last_event: self.last_event.clone(),
            last_exit_code: self.last_exit_code,
            program_app: summary.program_app,
            blocked_kind: summary.blocked_kind,
            progress: summary.progress,
            status_message: summary.status_message,
            status_title: summary.status_title,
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
                attention_source: None,
                attention_timestamp: None,
                last_activity_at: None,
                last_event: None,
                last_exit_code: None,
                hook_working: false,
                program_statuses: BTreeMap::new(),
                program_status_seq: 0,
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

    /// Restores active OSC 7501 **Program status** records and `last_exit_code` reported by
    /// a surviving detached **Terminal worker** during `--keep-terminals` daemon adoption.
    pub fn restore_worker_state(
        &self,
        terminal_id: &str,
        program_statuses: &[ProgramStatusReport],
        last_exit_code: Option<i32>,
    ) {
        if let Some(code) = last_exit_code {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.get_mut(terminal_id)
                && entry.last_exit_code.is_none()
            {
                entry.last_exit_code = Some(code);
            }
        }
        for status in program_statuses {
            let _ = self.apply_program_status(
                terminal_id,
                ProgramStatusEvent::Report {
                    status: status.clone(),
                },
            );
        }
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
                entry.hook_working = true;
                // Starting new work clears prior attention.
                entry.attention_reason = None;
                entry.attention_source = None;
                entry.attention_timestamp = None;
            }
            "idle" | "done" | "finished" | "stop" => {
                entry.state = TerminalActivityState::Idle;
                entry.hook_working = false;
                if prev_state == TerminalActivityState::Working {
                    entry.attention_reason = Some(TerminalAttentionReason::Finished);
                    entry.attention_source = Some(AttentionSource::Hook);
                    entry.attention_timestamp = Some(now.clone());
                    newly_required_attention = Some(TerminalAttentionReason::Finished);
                }
            }
            "needs-input" | "permission" | "question" | "attention" => {
                entry.state = TerminalActivityState::Idle;
                entry.hook_working = false;
                entry.attention_reason = Some(TerminalAttentionReason::NeedsInput);
                entry.attention_source = Some(AttentionSource::Hook);
                entry.attention_timestamp = Some(now.clone());
                if prev_reason != Some(TerminalAttentionReason::NeedsInput) {
                    newly_required_attention = Some(TerminalAttentionReason::NeedsInput);
                }
            }
            "clear" | "focus" => {
                entry.attention_reason = None;
                entry.attention_source = None;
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
            exit_code_changed: false,
            summary_changed: false,
            newly_required_attention,
        })
    }

    /// Applies an explicit top-priority OSC 7501 **Program status** report or lifecycle event
    /// (`PromptStart` / `Reset`).
    ///
    /// Rules enforced:
    /// - Whole-record overwrite per slash-delimited `id` (with `None`/`""` normalized to root).
    /// - `state = Clear` removes the addressed `id` and all child paths (`<id>/*`), or clears all
    ///   records when `id` is `None`.
    /// - `PromptStart` (OSC 133 `A`) removes all `Working` and `Blocked` (and stale `Idle`)
    ///   records while preserving `Done` and `Error`.
    /// - `Reset` (RIS) clears all records.
    /// - Shares top priority with `/api/terminal-activity` HTTP hooks above shell-inferred OSC 133.
    pub fn apply_program_status(
        &self,
        terminal_id: &str,
        event: ProgramStatusEvent,
    ) -> Option<ActivityTransition> {
        let now = now_iso8601();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(terminal_id)?;

        let prev_state = entry.state;
        let prev_reason = entry.attention_reason;
        let prev_summary = entry.program_status_summary();
        let mut newly_required_attention = None;

        match event {
            ProgramStatusEvent::Report { status } => {
                let key = normalize_program_status_id(status.id.clone());
                let incoming_state = status.state;
                if incoming_state == ProgramStatusState::Clear {
                    match key.as_deref() {
                        Some(target) => {
                            entry
                                .program_statuses
                                .retain(|k, _| !is_path_or_descendant(k, target));
                        }
                        None => {
                            entry.program_statuses.clear();
                        }
                    }
                    if entry.has_osc7501_blocked() {
                        entry.state = TerminalActivityState::Idle;
                        entry.attention_reason = Some(TerminalAttentionReason::NeedsInput);
                        entry.attention_source = Some(AttentionSource::Osc7501);
                        if prev_reason != Some(TerminalAttentionReason::NeedsInput) {
                            entry.attention_timestamp = Some(now.clone());
                            newly_required_attention = Some(TerminalAttentionReason::NeedsInput);
                        }
                    } else if entry.has_osc7501_working() {
                        entry.state = TerminalActivityState::Working;
                        entry.attention_reason = None;
                        entry.attention_source = None;
                        entry.attention_timestamp = None;
                    } else if entry.hook_working {
                        entry.state = TerminalActivityState::Working;
                        if entry.attention_reason == Some(TerminalAttentionReason::NeedsInput)
                            && entry.attention_source == Some(AttentionSource::Osc7501)
                        {
                            entry.attention_reason = None;
                            entry.attention_source = None;
                            entry.attention_timestamp = None;
                        }
                    } else {
                        entry.state = TerminalActivityState::Idle;
                        if entry.attention_reason == Some(TerminalAttentionReason::NeedsInput)
                            && entry.attention_source == Some(AttentionSource::Osc7501)
                        {
                            entry.attention_reason = None;
                            entry.attention_source = None;
                            entry.attention_timestamp = None;
                        }
                    }
                    entry.last_activity_at = Some(now);
                    entry.last_event = Some("osc7501:clear".to_owned());
                } else {
                    entry.program_status_seq = entry.program_status_seq.saturating_add(1);
                    let seq = entry.program_status_seq;
                    let mut normalized_status = status;
                    normalized_status.id = key.clone();
                    entry.program_statuses.insert(
                        key,
                        ProgramStatusRecord {
                            status: normalized_status,
                            seq,
                        },
                    );
                    if entry.has_osc7501_blocked() {
                        entry.state = TerminalActivityState::Idle;
                        entry.hook_working = false;
                        entry.attention_reason = Some(TerminalAttentionReason::NeedsInput);
                        entry.attention_source = Some(AttentionSource::Osc7501);
                        entry.attention_timestamp = Some(now.clone());
                        if prev_reason != Some(TerminalAttentionReason::NeedsInput) {
                            newly_required_attention = Some(TerminalAttentionReason::NeedsInput);
                        }
                    } else if entry.has_osc7501_working() {
                        entry.state = TerminalActivityState::Working;
                        entry.hook_working = false;
                        entry.attention_reason = None;
                        entry.attention_source = None;
                        entry.attention_timestamp = None;
                    } else {
                        entry.state = TerminalActivityState::Idle;
                        entry.hook_working = false;
                        match incoming_state {
                            ProgramStatusState::Done | ProgramStatusState::Error => {
                                entry.attention_reason = Some(TerminalAttentionReason::Finished);
                                entry.attention_source = Some(AttentionSource::Osc7501);
                                entry.attention_timestamp = Some(now.clone());
                                if prev_reason != Some(TerminalAttentionReason::Finished) {
                                    newly_required_attention =
                                        Some(TerminalAttentionReason::Finished);
                                }
                            }
                            ProgramStatusState::Idle => {
                                if prev_state == TerminalActivityState::Working {
                                    entry.attention_reason =
                                        Some(TerminalAttentionReason::Finished);
                                    entry.attention_source = Some(AttentionSource::Osc7501);
                                    entry.attention_timestamp = Some(now.clone());
                                    if prev_reason != Some(TerminalAttentionReason::Finished) {
                                        newly_required_attention =
                                            Some(TerminalAttentionReason::Finished);
                                    }
                                } else if entry.attention_reason
                                    == Some(TerminalAttentionReason::NeedsInput)
                                    && entry.attention_source == Some(AttentionSource::Osc7501)
                                {
                                    entry.attention_reason = None;
                                    entry.attention_source = None;
                                    entry.attention_timestamp = None;
                                }
                            }
                            ProgramStatusState::Working
                            | ProgramStatusState::Blocked
                            | ProgramStatusState::Clear => {}
                        }
                    }
                    entry.last_activity_at = Some(now);
                    entry.last_event = Some(format!(
                        "osc7501:{}",
                        match incoming_state {
                            ProgramStatusState::Idle => "idle",
                            ProgramStatusState::Working => "working",
                            ProgramStatusState::Done => "done",
                            ProgramStatusState::Blocked => "blocked",
                            ProgramStatusState::Error => "error",
                            ProgramStatusState::Clear => "clear",
                        }
                    ));
                }
            }
            ProgramStatusEvent::PromptStart => {
                let had_working = entry.has_osc7501_working();
                let had_blocked = entry.has_osc7501_blocked();
                // Retain only `Done` and `Error` records per OSC 7501 rev 0.4.
                entry.program_statuses.retain(|_, rec| {
                    matches!(
                        rec.status.state,
                        ProgramStatusState::Done | ProgramStatusState::Error
                    )
                });
                if had_working && !entry.hook_working {
                    entry.state = TerminalActivityState::Idle;
                }
                if had_blocked
                    && entry.attention_reason == Some(TerminalAttentionReason::NeedsInput)
                    && entry.attention_source == Some(AttentionSource::Osc7501)
                {
                    entry.attention_reason = None;
                    entry.attention_source = None;
                    entry.attention_timestamp = None;
                }
                entry.last_activity_at = Some(now);
                entry.last_event = Some("osc7501:prompt_start".to_owned());
            }
            ProgramStatusEvent::Reset => {
                let had_working = entry.has_osc7501_working();
                entry.program_statuses.clear();
                if had_working && !entry.hook_working {
                    entry.state = TerminalActivityState::Idle;
                }
                if entry.attention_source == Some(AttentionSource::Osc7501) {
                    entry.attention_reason = None;
                    entry.attention_source = None;
                    entry.attention_timestamp = None;
                }
                entry.last_activity_at = Some(now);
                entry.last_event = Some("osc7501:reset".to_owned());
            }
        }

        let new_summary = entry.program_status_summary();
        let snapshot = entry.snapshot(terminal_id);
        Some(ActivityTransition {
            snapshot,
            state_changed: prev_state != entry.state,
            attention_changed: prev_reason != entry.attention_reason,
            exit_code_changed: false,
            summary_changed: prev_summary != new_summary,
            newly_required_attention,
        })
    }

    /// Applies a lower-priority OSC 133 **Command zone** lifecycle transition.
    ///
    /// Never overwrites or clears a higher-priority `needs_input` attention state, and never
    /// transitions the terminal to `idle` while an explicit OSC 7501 `Working` record is active.
    pub fn apply_command_event(
        &self,
        terminal_id: &str,
        phase: CommandZonePhase,
        exit_code: Option<i32>,
    ) -> Option<ActivityTransition> {
        let now = now_iso8601();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(terminal_id)?;

        let prev_state = entry.state;
        let prev_reason = entry.attention_reason;
        let prev_exit_code = entry.last_exit_code;
        let mut newly_required_attention = None;
        let has_explicit_blocked = entry.attention_reason
            == Some(TerminalAttentionReason::NeedsInput)
            || entry.has_osc7501_blocked();
        let has_explicit_working = entry.hook_working || entry.has_osc7501_working();

        match phase {
            CommandZonePhase::Running => {
                if !has_explicit_blocked {
                    entry.state = TerminalActivityState::Working;
                    if entry.attention_reason == Some(TerminalAttentionReason::Finished) {
                        entry.attention_reason = None;
                        entry.attention_source = None;
                        entry.attention_timestamp = None;
                    }
                }
                entry.last_activity_at = Some(now);
                entry.last_event = Some("osc133:running".to_owned());
            }
            CommandZonePhase::Finished => {
                entry.last_exit_code = exit_code;
                entry.last_activity_at = Some(now.clone());
                entry.last_event = Some("osc133:finished".to_owned());
                if !has_explicit_blocked && !has_explicit_working {
                    entry.state = TerminalActivityState::Idle;
                    if prev_state == TerminalActivityState::Working {
                        entry.attention_reason = Some(TerminalAttentionReason::Finished);
                        entry.attention_source = Some(AttentionSource::Osc133);
                        entry.attention_timestamp = Some(now);
                        newly_required_attention = Some(TerminalAttentionReason::Finished);
                    }
                }
            }
            CommandZonePhase::Prompt | CommandZonePhase::Input => {}
        }

        let snapshot = entry.snapshot(terminal_id);
        Some(ActivityTransition {
            snapshot,
            state_changed: prev_state != entry.state,
            attention_changed: prev_reason != entry.attention_reason,
            exit_code_changed: prev_exit_code != entry.last_exit_code,
            summary_changed: false,
            newly_required_attention,
        })
    }

    /// Focusing a terminal clears attention for **both** `finished` and `needs_input`.
    pub fn focus_terminal(&self, terminal_id: &str) -> Option<ActivityTransition> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(terminal_id)?;
        let prev_reason = entry.attention_reason;
        entry.attention_reason = None;
        entry.attention_source = None;
        entry.attention_timestamp = None;
        let snapshot = entry.snapshot(terminal_id);
        Some(ActivityTransition {
            snapshot,
            state_changed: false,
            attention_changed: prev_reason.is_some(),
            exit_code_changed: false,
            summary_changed: false,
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
            entry.attention_source = None;
            entry.attention_timestamp = None;
        }
        let attention_changed = prev_reason != entry.attention_reason;
        let snapshot = entry.snapshot(terminal_id);
        Some(ActivityTransition {
            snapshot,
            state_changed: false,
            attention_changed,
            exit_code_changed: false,
            summary_changed: false,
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

    #[test]
    fn osc133_running_and_finished_transitions_preserve_needs_input_and_record_exit_code() {
        use lyrel_terminal_worker::framing::CommandZonePhase;

        let tracker = TerminalActivityTracker::new();
        tracker.register_or_get_token("term_osc_1");

        // Running moves idle -> working.
        let r1 = tracker
            .apply_command_event("term_osc_1", CommandZonePhase::Running, None)
            .unwrap();
        assert!(r1.state_changed);
        assert_eq!(r1.snapshot.state, TerminalActivityState::Working);
        assert!(!r1.snapshot.requires_attention);

        // Finished moves working -> idle, raises `finished` attention, and records last_exit_code.
        let f1 = tracker
            .apply_command_event("term_osc_1", CommandZonePhase::Finished, Some(2))
            .unwrap();
        assert!(f1.state_changed);
        assert!(f1.attention_changed);
        assert_eq!(
            f1.newly_required_attention,
            Some(TerminalAttentionReason::Finished)
        );
        assert_eq!(f1.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(
            f1.snapshot.attention_reason,
            Some(TerminalAttentionReason::Finished)
        );
        assert_eq!(f1.snapshot.last_exit_code, Some(2));

        // Higher-priority `needs_input` hook blocks OSC 133 from clearing attention.
        let ni = tracker.record_event("term_osc_1", "needs-input").unwrap();
        assert_eq!(
            ni.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );

        let r_blocked = tracker
            .apply_command_event("term_osc_1", CommandZonePhase::Running, None)
            .unwrap();
        assert_eq!(
            r_blocked.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        assert_eq!(r_blocked.snapshot.state, TerminalActivityState::Idle);

        let f_blocked = tracker
            .apply_command_event("term_osc_1", CommandZonePhase::Finished, Some(0))
            .unwrap();
        assert_eq!(
            f_blocked.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        assert_eq!(f_blocked.newly_required_attention, None);
        assert_eq!(f_blocked.snapshot.last_exit_code, Some(0));

        // Focusing clears `needs_input`, allowing subsequent OSC 133 transitions to resume normally.
        let _ = tracker.focus_terminal("term_osc_1").unwrap();
        let r2 = tracker
            .apply_command_event("term_osc_1", CommandZonePhase::Running, None)
            .unwrap();
        assert_eq!(r2.snapshot.state, TerminalActivityState::Working);
        let f2 = tracker
            .apply_command_event("term_osc_1", CommandZonePhase::Finished, Some(0))
            .unwrap();
        assert_eq!(
            f2.newly_required_attention,
            Some(TerminalAttentionReason::Finished)
        );
        assert_eq!(f2.snapshot.last_exit_code, Some(0));
    }

    #[test]
    fn osc7501_path_records_overwrite_subtree_clear_prompt_start_and_reset() {
        use lyrel_terminal_worker::framing::{
            ProgramBlockedKind, ProgramStatusEvent, ProgramStatusReport, ProgramStatusState,
        };

        let tracker = TerminalActivityTracker::new();
        tracker.register_or_get_token("term_ps_1");

        // 1. Root record (None and Some("") normalize to the same root key) with whole-record overwrite.
        let t1 = tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Working,
                        kind: None,
                        app: Some("cargo".to_owned()),
                        msg: Some("Building workspace".to_owned()),
                        title: Some("Cargo".to_owned()),
                        progress: Some(30),
                        id: Some("".to_owned()),
                    },
                },
            )
            .unwrap();
        assert_eq!(t1.snapshot.state, TerminalActivityState::Working);
        assert_eq!(t1.snapshot.program_app.as_deref(), Some("cargo"));
        assert_eq!(t1.snapshot.progress, Some(30));
        assert_eq!(t1.snapshot.status_title.as_deref(), Some("Cargo"));
        assert_eq!(
            t1.snapshot.status_message.as_deref(),
            Some("Building workspace")
        );

        // Overwrite root record with `id: None` and absent title/msg -> absent fields become None!
        let t2 = tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Working,
                        kind: None,
                        app: Some("cargo".to_owned()),
                        msg: None,
                        title: None,
                        progress: Some(75),
                        id: None,
                    },
                },
            )
            .unwrap();
        assert!(t2.summary_changed);
        assert_eq!(t2.snapshot.progress, Some(75));
        assert_eq!(t2.snapshot.status_title, None);
        assert_eq!(t2.snapshot.status_message, None);

        // 2. Hierarchical path records & subtree Clear (`build` clears `build` & `build/rust`, NOT `builder`).
        tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Working,
                        kind: None,
                        app: Some("cargo".to_owned()),
                        msg: Some("compiling".to_owned()),
                        title: None,
                        progress: Some(40),
                        id: Some("build".to_owned()),
                    },
                },
            )
            .unwrap();
        tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Blocked,
                        kind: Some(ProgramBlockedKind::Permission),
                        app: Some("claude-code".to_owned()),
                        msg: Some("Allow shell tool?".to_owned()),
                        title: Some("Permission".to_owned()),
                        progress: None,
                        id: Some("build/rust".to_owned()),
                    },
                },
            )
            .unwrap();
        tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Done,
                        kind: None,
                        app: Some("builder".to_owned()),
                        msg: Some("ok".to_owned()),
                        title: Some("Builder".to_owned()),
                        progress: None,
                        id: Some("builder".to_owned()),
                    },
                },
            )
            .unwrap();

        // Active Blocked record takes priority over Working & Done.
        let snap_blocked = tracker.snapshot("term_ps_1").unwrap();
        assert_eq!(snap_blocked.state, TerminalActivityState::Idle);
        assert_eq!(
            snap_blocked.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        assert_eq!(snap_blocked.blocked_kind.as_deref(), Some("permission"));
        assert_eq!(snap_blocked.program_app.as_deref(), Some("claude-code"));

        // Clear `build` -> removes `build` AND `build/rust`, preserves root (Working 75%) and `builder` (Done).
        let after_clear = tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Clear,
                        kind: None,
                        app: None,
                        msg: None,
                        title: None,
                        progress: None,
                        id: Some("build".to_owned()),
                    },
                },
            )
            .unwrap();
        assert_eq!(after_clear.snapshot.state, TerminalActivityState::Working);
        assert_eq!(after_clear.snapshot.attention_reason, None);
        assert_eq!(after_clear.snapshot.blocked_kind, None);
        assert_eq!(after_clear.snapshot.progress, Some(75));

        // 3. PromptStart (OSC 133 A) removes Working & Blocked while preserving Done & Error!
        tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Blocked,
                        kind: Some(ProgramBlockedKind::Question),
                        app: Some("opencode".to_owned()),
                        msg: Some("Select target".to_owned()),
                        title: None,
                        progress: None,
                        id: Some("agent/q".to_owned()),
                    },
                },
            )
            .unwrap();
        tracker
            .apply_program_status(
                "term_ps_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Error,
                        kind: None,
                        app: Some("terraform".to_owned()),
                        msg: Some("Plan failed".to_owned()),
                        title: Some("Terraform".to_owned()),
                        progress: None,
                        id: Some("infra".to_owned()),
                    },
                },
            )
            .unwrap();

        let after_prompt = tracker
            .apply_program_status("term_ps_1", ProgramStatusEvent::PromptStart)
            .unwrap();
        // Working (root) and Blocked (agent/q) removed; Error (infra) & Done (builder) preserved!
        assert_eq!(after_prompt.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(after_prompt.snapshot.blocked_kind, None);
        assert_eq!(after_prompt.snapshot.progress, None);
        assert_eq!(
            after_prompt.snapshot.program_app.as_deref(),
            Some("terraform")
        );
        assert_eq!(
            after_prompt.snapshot.status_message.as_deref(),
            Some("Plan failed")
        );

        // 4. Reset (RIS) clears ALL records (including Done/Error) and clears summary fields.
        let after_reset = tracker
            .apply_program_status("term_ps_1", ProgramStatusEvent::Reset)
            .unwrap();
        assert_eq!(after_reset.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(after_reset.snapshot.program_app, None);
        assert_eq!(after_reset.snapshot.blocked_kind, None);
        assert_eq!(after_reset.snapshot.progress, None);
        assert_eq!(after_reset.snapshot.status_title, None);
        assert_eq!(after_reset.snapshot.status_message, None);

        // Backward-compatible serde: none of the optional program status fields appear in JSON when absent.
        let json = serde_json::to_value(&after_reset.snapshot).unwrap();
        assert!(json.get("programApp").is_none());
        assert!(json.get("blockedKind").is_none());
        assert!(json.get("progress").is_none());
        assert!(json.get("statusMessage").is_none());
        assert!(json.get("statusTitle").is_none());
    }

    #[test]
    fn osc7501_priority_arbitration_against_osc133_http_hook_focus_and_mark_as_read() {
        use lyrel_terminal_worker::framing::{
            ProgramBlockedKind, ProgramStatusEvent, ProgramStatusReport, ProgramStatusState,
        };

        let tracker = TerminalActivityTracker::new();
        tracker.register_or_get_token("term_arb_1");

        // 1. Explicit OSC 7501 Working prevents lower-priority OSC 133 D (Finished) from flipping to Idle!
        let w = tracker
            .apply_program_status(
                "term_arb_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Working,
                        kind: None,
                        app: Some("omp".to_owned()),
                        msg: Some("Running sub-command".to_owned()),
                        title: None,
                        progress: Some(50),
                        id: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(w.snapshot.state, TerminalActivityState::Working);

        let d_while_working = tracker
            .apply_command_event("term_arb_1", CommandZonePhase::Finished, Some(0))
            .unwrap();
        assert_eq!(
            d_while_working.snapshot.state,
            TerminalActivityState::Working,
            "OSC 133 D must NOT transition terminal to idle while explicit OSC 7501 Working is active"
        );
        assert_eq!(d_while_working.snapshot.attention_reason, None);
        assert_eq!(d_while_working.newly_required_attention, None);
        assert_eq!(d_while_working.snapshot.last_exit_code, Some(0));

        // 2. Explicit OSC 7501 Blocked { auth } -> Idle + NeedsInput; OSC 133 C/D MUST NOT clear NeedsInput!
        let b = tracker
            .apply_program_status(
                "term_arb_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Blocked,
                        kind: Some(ProgramBlockedKind::Auth),
                        app: Some("omp".to_owned()),
                        msg: Some("Sign in required".to_owned()),
                        title: Some("Login".to_owned()),
                        progress: None,
                        id: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(b.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(
            b.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        assert_eq!(
            b.newly_required_attention,
            Some(TerminalAttentionReason::NeedsInput)
        );
        assert_eq!(b.snapshot.blocked_kind.as_deref(), Some("auth"));

        let d_while_blocked = tracker
            .apply_command_event("term_arb_1", CommandZonePhase::Finished, Some(1))
            .unwrap();
        assert_eq!(
            d_while_blocked.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        assert_eq!(d_while_blocked.snapshot.state, TerminalActivityState::Idle);

        // 3. Mark as read MUST NOT clear NeedsInput; Focus clears ALL attention.
        let mar = tracker.mark_as_read("term_arb_1").unwrap();
        assert_eq!(
            mar.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        let focused = tracker.focus_terminal("term_arb_1").unwrap();
        assert_eq!(focused.snapshot.attention_reason, None);

        // 4. Explicit OSC 7501 Done / Error -> Idle + Finished; Mark as read clears Finished.
        let done = tracker
            .apply_program_status(
                "term_arb_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Done,
                        kind: None,
                        app: Some("omp".to_owned()),
                        msg: Some("All checks passed".to_owned()),
                        title: None,
                        progress: None,
                        id: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(done.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(
            done.snapshot.attention_reason,
            Some(TerminalAttentionReason::Finished)
        );
        assert_eq!(
            done.newly_required_attention,
            Some(TerminalAttentionReason::Finished)
        );

        let mar_done = tracker.mark_as_read("term_arb_1").unwrap();
        assert_eq!(mar_done.snapshot.attention_reason, None);

        // 5. Explicit HTTP Hook shares top priority with OSC 7501 (can move Working -> NeedsInput -> Working).
        let hook_work = tracker.record_event("term_arb_1", "working").unwrap();
        assert_eq!(hook_work.snapshot.state, TerminalActivityState::Working);
        let hook_ni = tracker.record_event("term_arb_1", "needs-input").unwrap();
        assert_eq!(
            hook_ni.snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
        // OSC 7501 Working (co-equal top priority) transitions back to Working and clears attention.
        let ps_work = tracker
            .apply_program_status(
                "term_arb_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Working,
                        kind: None,
                        app: Some("omp".to_owned()),
                        msg: None,
                        title: None,
                        progress: Some(10),
                        id: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(ps_work.snapshot.state, TerminalActivityState::Working);
        assert_eq!(ps_work.snapshot.attention_reason, None);

        // Clear all with `id: None` clears all records and returns to Idle.
        let cleared = tracker
            .apply_program_status(
                "term_arb_1",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Clear,
                        kind: None,
                        app: None,
                        msg: None,
                        title: None,
                        progress: None,
                        id: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(cleared.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(cleared.snapshot.program_app, None);
        assert_eq!(cleared.snapshot.progress, None);
    }

    #[test]
    fn http_hook_working_is_not_clobbered_by_osc133_finished_or_osc7501_clear() {
        let tracker = TerminalActivityTracker::new();
        tracker.register_or_get_token("term_hook_prio");

        // Top-priority HTTP Hook marks terminal as working.
        let hw = tracker.record_event("term_hook_prio", "working").unwrap();
        assert_eq!(hw.snapshot.state, TerminalActivityState::Working);
        assert_eq!(hw.snapshot.attention_reason, None);

        // Lower-priority OSC 133 `D` (finished) must NOT transition hook-working to Idle
        // or raise premature `finished` attention, while still recording `last_exit_code`.
        let osc_done = tracker
            .apply_command_event("term_hook_prio", CommandZonePhase::Finished, Some(0))
            .unwrap();
        assert_eq!(
            osc_done.snapshot.state,
            TerminalActivityState::Working,
            "OSC 133 D must not clobber active HTTP hook working state"
        );
        assert_eq!(osc_done.snapshot.attention_reason, None);
        assert_eq!(osc_done.newly_required_attention, None);
        assert_eq!(osc_done.snapshot.last_exit_code, Some(0));

        // OSC 7501 `Clear` (e.g. clearing an unrelated or empty OSC 7501 status) must NOT
        // clear an active HTTP hook `working` state.
        let cleared = tracker
            .apply_program_status(
                "term_hook_prio",
                ProgramStatusEvent::Report {
                    status: ProgramStatusReport {
                        state: ProgramStatusState::Clear,
                        kind: None,
                        app: None,
                        msg: None,
                        title: None,
                        progress: None,
                        id: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(
            cleared.snapshot.state,
            TerminalActivityState::Working,
            "OSC 7501 Clear must not force Idle while HTTP hook working is active"
        );
        assert_eq!(cleared.snapshot.attention_reason, None);

        // A subsequent OSC 133 `D` STILL must not clobber hook_working (proving hook_working was not wiped).
        let osc_done_2 = tracker
            .apply_command_event("term_hook_prio", CommandZonePhase::Finished, Some(0))
            .unwrap();
        assert_eq!(osc_done_2.snapshot.state, TerminalActivityState::Working);
        assert_eq!(osc_done_2.snapshot.attention_reason, None);

        // Only explicit HTTP hook `idle` transitions back to Idle + Finished.
        let hook_idle = tracker.record_event("term_hook_prio", "idle").unwrap();
        assert_eq!(hook_idle.snapshot.state, TerminalActivityState::Idle);
        assert_eq!(
            hook_idle.snapshot.attention_reason,
            Some(TerminalAttentionReason::Finished)
        );
    }
}
