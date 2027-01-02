//! Per-session in-session Heartbeat reminder CRUD store (distinct from cross-session `schedule/*`).
//!
//! Persisted atomically in `agent_storage_meta` using key prefix `heartbeat:<agent_id>:<id>`
//! so the locked 11-module / 28-table SQLite schema remains unchanged.

use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::database::{DaemonDatabase, DatabaseError};
use crate::schedules::next_cron_run_after;

const HEARTBEAT_KEY_PREFIX: &str = "heartbeat:";

/// One in-session Heartbeat reminder attached to a single agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRecord {
    pub id: String,
    pub agent_id: String,
    pub label: String,
    /// Cron expression (e.g. `"*/5 * * * *"`).
    pub cron: String,
    /// Prompt text injected into the owning session when the heartbeat triggers.
    pub prompt: String,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_triggered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_trigger_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub trigger_count: u64,
}

/// Errors returned by [`HeartbeatStore`].
#[derive(Debug, Error)]
pub enum HeartbeatError {
    #[error("Heartbeat '{0}' not found")]
    NotFound(String),
    #[error("Invalid heartbeat field: {0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("Heartbeat serialization error: {0}")]
    Serialization(String),
}

impl HeartbeatError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "heartbeat_not_found",
            Self::Invalid(_) => "invalid_heartbeat",
            Self::Database(_) => "heartbeat_database_error",
            Self::Serialization(_) => "heartbeat_serialization_error",
        }
    }
}

/// Input for creating an in-session heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateHeartbeatInput {
    pub agent_id: String,
    pub label: String,
    pub cron: String,
    pub prompt: String,
    pub enabled: bool,
}

/// Patch fields for updating an in-session heartbeat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateHeartbeatInput {
    pub label: Option<String>,
    pub cron: Option<String>,
    pub prompt: Option<String>,
    pub enabled: Option<bool>,
}

/// Persistent per-session Heartbeat CRUD store.
pub struct HeartbeatStore {
    db: Arc<DaemonDatabase>,
}

impl HeartbeatStore {
    pub fn new(db: Arc<DaemonDatabase>) -> Self {
        Self { db }
    }

    fn meta_key(agent_id: &str, id: &str) -> String {
        format!("{HEARTBEAT_KEY_PREFIX}{agent_id}:{id}")
    }

    fn agent_prefix(agent_id: &str) -> String {
        format!("{HEARTBEAT_KEY_PREFIX}{agent_id}:%")
    }

    /// Creates a new heartbeat scoped to `input.agent_id`.
    pub fn create(&self, input: CreateHeartbeatInput) -> Result<HeartbeatRecord, HeartbeatError> {
        self.create_at(input, Utc::now())
    }

    /// Creates a new heartbeat scoped to `input.agent_id` using an explicit reference time `now`.
    pub fn create_at(
        &self,
        input: CreateHeartbeatInput,
        now_dt: DateTime<Utc>,
    ) -> Result<HeartbeatRecord, HeartbeatError> {
        if input.agent_id.trim().is_empty() {
            return Err(HeartbeatError::Invalid("agentId is required".to_owned()));
        }
        let cron = input.cron.trim();
        if let Err(reason) = validate_cron_expression(cron) {
            return Err(HeartbeatError::Invalid(reason.to_owned()));
        }
        let computed_next = next_cron_run_after(cron, None, now_dt)
            .map_err(|e| HeartbeatError::Invalid(e.to_string()))?;
        if input.prompt.trim().is_empty() {
            return Err(HeartbeatError::Invalid("prompt is required".to_owned()));
        }
        let now = format_iso(now_dt);
        let record = HeartbeatRecord {
            id: format!("hb_{}", Uuid::new_v4().simple()),
            agent_id: input.agent_id,
            label: if input.label.trim().is_empty() {
                "Heartbeat".to_owned()
            } else {
                input.label.trim().to_owned()
            },
            cron: cron.to_owned(),
            prompt: input.prompt,
            enabled: input.enabled,
            created_at: now.clone(),
            updated_at: now,
            last_triggered_at: None,
            next_trigger_at: if input.enabled {
                Some(format_iso(computed_next))
            } else {
                None
            },
            last_error: None,
            trigger_count: 0,
        };
        let key = Self::meta_key(&record.agent_id, &record.id);
        let value = serde_json::to_string(&record)
            .map_err(|e| HeartbeatError::Serialization(e.to_string()))?;
        self.db.write(move |tx| {
            tx.execute(
                "INSERT INTO agent_storage_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })?;
        Ok(record)
    }

    /// Lists all heartbeats across all agent sessions.
    pub fn list_all(&self) -> Result<Vec<HeartbeatRecord>, HeartbeatError> {
        let pattern = format!("{HEARTBEAT_KEY_PREFIX}%");
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT value FROM agent_storage_meta WHERE key LIKE ?1 ORDER BY key ASC",
            )?;
            let mut items: Vec<HeartbeatRecord> = stmt
                .query_map(params![pattern], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .filter_map(|s| serde_json::from_str(&s).ok())
                .collect();
            items.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            Ok(items)
        })?)
    }

    /// Lists all heartbeats attached to `agent_id`.
    pub fn list(&self, agent_id: &str) -> Result<Vec<HeartbeatRecord>, HeartbeatError> {
        let pattern = Self::agent_prefix(agent_id);
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT value FROM agent_storage_meta WHERE key LIKE ?1 ORDER BY key ASC",
            )?;
            let mut items: Vec<HeartbeatRecord> = stmt
                .query_map(params![pattern], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .filter_map(|s| serde_json::from_str(&s).ok())
                .collect();
            items.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            Ok(items)
        })?)
    }

    /// Retrieves a single heartbeat by `(agent_id, id)`.
    pub fn get(&self, agent_id: &str, id: &str) -> Result<Option<HeartbeatRecord>, HeartbeatError> {
        let key = Self::meta_key(agent_id, id);
        Ok(self.db.read(|conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT value FROM agent_storage_meta WHERE key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .ok();
            Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
        })?)
    }

    /// Updates an existing heartbeat.
    pub fn update(
        &self,
        agent_id: &str,
        id: &str,
        patch: UpdateHeartbeatInput,
    ) -> Result<HeartbeatRecord, HeartbeatError> {
        self.update_at(agent_id, id, patch, Utc::now())
    }

    /// Updates an existing heartbeat using an explicit reference time `now_dt`.
    pub fn update_at(
        &self,
        agent_id: &str,
        id: &str,
        patch: UpdateHeartbeatInput,
        now_dt: DateTime<Utc>,
    ) -> Result<HeartbeatRecord, HeartbeatError> {
        let mut record = self
            .get(agent_id, id)?
            .ok_or_else(|| HeartbeatError::NotFound(id.to_owned()))?;
        let mut recompute_next = false;
        if let Some(label) = patch.label {
            let trimmed = label.trim();
            record.label = if trimmed.is_empty() {
                "Heartbeat".to_owned()
            } else {
                trimmed.to_owned()
            };
        }
        if let Some(cron) = patch.cron {
            let trimmed = cron.trim();
            if let Err(reason) = validate_cron_expression(trimmed) {
                return Err(HeartbeatError::Invalid(reason.to_owned()));
            }
            let _ = next_cron_run_after(trimmed, None, now_dt)
                .map_err(|e| HeartbeatError::Invalid(e.to_string()))?;
            if record.cron != trimmed {
                recompute_next = true;
            }
            record.cron = trimmed.to_owned();
        }
        if let Some(prompt) = patch.prompt {
            if prompt.trim().is_empty() {
                return Err(HeartbeatError::Invalid("prompt cannot be empty".to_owned()));
            }
            record.prompt = prompt;
        }
        if let Some(enabled) = patch.enabled {
            if record.enabled != enabled {
                recompute_next = true;
            }
            record.enabled = enabled;
        }
        if !record.enabled {
            record.next_trigger_at = None;
        } else if recompute_next || record.next_trigger_at.is_none() {
            let next = next_cron_run_after(&record.cron, None, now_dt)
                .map_err(|e| HeartbeatError::Invalid(e.to_string()))?;
            record.next_trigger_at = Some(format_iso(next));
            record.last_error = None;
        }
        record.updated_at = format_iso(now_dt);
        let key = Self::meta_key(agent_id, id);
        let value = serde_json::to_string(&record)
            .map_err(|e| HeartbeatError::Serialization(e.to_string()))?;
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_storage_meta SET value = ?1 WHERE key = ?2",
                params![value, key],
            )?;
            Ok(())
        })?;
        Ok(record)
    }

    /// Deletes an existing heartbeat.
    pub fn delete(&self, agent_id: &str, id: &str) -> Result<bool, HeartbeatError> {
        let key = Self::meta_key(agent_id, id);
        let removed = self.db.write(move |tx| {
            let n = tx.execute(
                "DELETE FROM agent_storage_meta WHERE key = ?1",
                params![key],
            )?;
            Ok(n > 0)
        })?;
        Ok(removed)
    }

    /// Disables all heartbeats belonging to `agent_id` (used when archiving or closing an agent).
    pub fn disable_for_agent(&self, agent_id: &str) -> Result<usize, HeartbeatError> {
        let items = self.list(agent_id)?;
        let now = now_iso();
        let mut updates = Vec::new();
        for mut record in items {
            if record.enabled || record.next_trigger_at.is_some() {
                record.enabled = false;
                record.next_trigger_at = None;
                record.updated_at = now.clone();
                let key = Self::meta_key(agent_id, &record.id);
                let val = serde_json::to_string(&record)
                    .map_err(|e| HeartbeatError::Serialization(e.to_string()))?;
                updates.push((key, val));
            }
        }
        let count = updates.len();
        if count > 0 {
            self.db.write(move |tx| {
                for (key, val) in updates {
                    tx.execute(
                        "UPDATE agent_storage_meta SET value = ?1 WHERE key = ?2",
                        params![val, key],
                    )?;
                }
                Ok(())
            })?;
        }
        Ok(count)
    }

    /// Deletes all heartbeats belonging to `agent_id` (used when permanently deleting an agent).
    pub fn delete_for_agent(&self, agent_id: &str) -> Result<usize, HeartbeatError> {
        let pattern = Self::agent_prefix(agent_id);
        let count = self.db.write(move |tx| {
            let n = tx.execute(
                "DELETE FROM agent_storage_meta WHERE key LIKE ?1",
                params![pattern],
            )?;
            Ok(n)
        })?;
        Ok(count)
    }

    /// Initializes `next_trigger_at` on legacy enabled heartbeats missing it.
    pub fn ensure_next_trigger_at(
        &self,
        agent_id: &str,
        id: &str,
        now_dt: DateTime<Utc>,
    ) -> Result<HeartbeatRecord, HeartbeatError> {
        let key = Self::meta_key(agent_id, id);
        let mut record = self
            .get(agent_id, id)?
            .ok_or_else(|| HeartbeatError::NotFound(id.to_owned()))?;
        if record.enabled && record.next_trigger_at.is_none() {
            let next = next_cron_run_after(&record.cron, None, now_dt)
                .map_err(|e| HeartbeatError::Invalid(e.to_string()))?;
            record.next_trigger_at = Some(format_iso(next));
            record.updated_at = format_iso(now_dt);
            let value = serde_json::to_string(&record)
                .map_err(|e| HeartbeatError::Serialization(e.to_string()))?;
            self.db.write(move |tx| {
                tx.execute(
                    "UPDATE agent_storage_meta SET value = ?1 WHERE key = ?2",
                    params![value, key],
                )?;
                Ok(())
            })?;
        }
        Ok(record)
    }

    /// Atomically claims one due heartbeat at `now_dt`, advancing `next_trigger_at` and
    /// incrementing `trigger_count` before dispatching so restarts or overlapping ticks
    /// never double-fire the same cron slot.
    pub fn claim_due(
        &self,
        agent_id: &str,
        id: &str,
        now_dt: DateTime<Utc>,
    ) -> Result<Option<HeartbeatRecord>, HeartbeatError> {
        let key = Self::meta_key(agent_id, id);
        let key_for_tx = key.clone();
        self.db
            .write(move |tx| {
                let raw: Option<String> = tx
                    .query_row(
                        "SELECT value FROM agent_storage_meta WHERE key = ?1",
                        params![&key_for_tx],
                        |r| r.get(0),
                    )
                    .ok();
                let Some(raw_str) = raw else {
                    return Ok(None);
                };
                let Ok(mut record) = serde_json::from_str::<HeartbeatRecord>(&raw_str) else {
                    return Ok(None);
                };
                if !record.enabled {
                    return Ok(None);
                }
                let Some(ref next_raw) = record.next_trigger_at else {
                    return Ok(None);
                };
                let Ok(next_dt) =
                    DateTime::parse_from_rfc3339(next_raw).map(|d| d.with_timezone(&Utc))
                else {
                    return Ok(None);
                };
                if next_dt > now_dt {
                    return Ok(None);
                }
                let next_after = match next_cron_run_after(&record.cron, None, now_dt) {
                    Ok(dt) => dt,
                    Err(_) => return Ok(None),
                };
                let now_s = format_iso(now_dt);
                record.last_triggered_at = Some(now_s.clone());
                record.next_trigger_at = Some(format_iso(next_after));
                record.updated_at = now_s;
                record.last_error = None;
                record.trigger_count = record.trigger_count.saturating_add(1);
                let value = serde_json::to_string(&record).map_err(|e| {
                    rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
                        e.to_string(),
                    )))
                })?;
                tx.execute(
                    "UPDATE agent_storage_meta SET value = ?1 WHERE key = ?2",
                    params![value, key_for_tx],
                )?;
                Ok(Some(record))
            })
            .map_err(HeartbeatError::from)
    }

    /// Records a delivery error on `id` without changing its cadence.
    pub fn record_error(
        &self,
        agent_id: &str,
        id: &str,
        error: String,
    ) -> Result<(), HeartbeatError> {
        let Some(mut record) = self.get(agent_id, id)? else {
            return Ok(());
        };
        record.last_error = Some(error);
        record.updated_at = now_iso();
        let key = Self::meta_key(agent_id, id);
        let value = serde_json::to_string(&record)
            .map_err(|e| HeartbeatError::Serialization(e.to_string()))?;
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_storage_meta SET value = ?1 WHERE key = ?2",
                params![value, key],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Records a manual trigger execution on `id` and returns the updated record.
    pub fn mark_triggered(
        &self,
        agent_id: &str,
        id: &str,
    ) -> Result<HeartbeatRecord, HeartbeatError> {
        self.mark_triggered_at(agent_id, id, Utc::now())
    }

    /// Records a manual trigger execution on `id` at `now_dt` and returns the updated record.
    pub fn mark_triggered_at(
        &self,
        agent_id: &str,
        id: &str,
        now_dt: DateTime<Utc>,
    ) -> Result<HeartbeatRecord, HeartbeatError> {
        let mut record = self
            .get(agent_id, id)?
            .ok_or_else(|| HeartbeatError::NotFound(id.to_owned()))?;
        let now = format_iso(now_dt);
        record.last_triggered_at = Some(now.clone());
        record.updated_at = now;
        record.last_error = None;
        record.trigger_count = record.trigger_count.saturating_add(1);
        if record.enabled
            && record.next_trigger_at.is_none()
            && let Ok(next) = next_cron_run_after(&record.cron, None, now_dt)
        {
            record.next_trigger_at = Some(format_iso(next));
        }
        let key = Self::meta_key(agent_id, id);
        let value = serde_json::to_string(&record)
            .map_err(|e| HeartbeatError::Serialization(e.to_string()))?;
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_storage_meta SET value = ?1 WHERE key = ?2",
                params![value, key],
            )?;
            Ok(())
        })?;
        Ok(record)
    }
}

/// Validates a standard 5-field cron expression (`minute hour day-of-month month day-of-week`).
///
/// Accepts `*`, digits within field bounds, ranges `a-b` (`a <= b`), steps `*/n` or `a-b/n`
/// (`n >= 1`), and comma-separated lists.
pub fn validate_cron_expression(raw: &str) -> Result<(), &'static str> {
    let fields: Vec<&str> = raw.split_whitespace().collect();
    if fields.len() != 5 {
        return Err("cron expression must have exactly 5 fields");
    }
    const BOUNDS: [(u32, u32); 5] = [
        (0, 59), // minute
        (0, 23), // hour
        (1, 31), // day of month
        (1, 12), // month
        (0, 7),  // day of week (0 and 7 both Sunday)
    ];
    for (field, (min, max)) in fields.into_iter().zip(BOUNDS) {
        if !is_valid_cron_field(field, min, max) {
            return Err("cron expression contains an invalid field value");
        }
    }
    Ok(())
}

fn is_valid_cron_field(field: &str, min: u32, max: u32) -> bool {
    if field.is_empty() {
        return false;
    }
    for part in field.split(',') {
        if part.is_empty() {
            return false;
        }
        let mut slash_iter = part.split('/');
        let base = slash_iter.next().unwrap_or("");
        if let Some(step_str) = slash_iter.next() {
            if slash_iter.next().is_some() {
                return false;
            }
            if !is_ascii_digits(step_str) {
                return false;
            }
            let Ok(step) = step_str.parse::<u32>() else {
                return false;
            };
            if step == 0 {
                return false;
            }
        }
        if base == "*" {
            continue;
        }
        if let Some((start_str, end_str)) = base.split_once('-') {
            if end_str.contains('-') || !is_ascii_digits(start_str) || !is_ascii_digits(end_str) {
                return false;
            }
            let (Ok(start), Ok(end)) = (start_str.parse::<u32>(), end_str.parse::<u32>()) else {
                return false;
            };
            if start < min || end > max || start > end {
                return false;
            }
        } else {
            if !is_ascii_digits(base) {
                return false;
            }
            let Ok(val) = base.parse::<u32>() else {
                return false;
            };
            if val < min || val > max {
                return false;
            }
        }
    }
    true
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn format_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now_iso() -> String {
    format_iso(Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_validator_accepts_valid_five_field_expressions() {
        for expr in [
            "* * * * *",
            "*/5 * * * *",
            "0 9 * * 1-5",
            "0,30 8-18/2 1,15 */3 0",
            "59 23 31 12 7",
            "15/10 * * * *",
        ] {
            assert!(
                validate_cron_expression(expr).is_ok(),
                "expected '{expr}' to be valid"
            );
        }
    }

    #[test]
    fn cron_validator_rejects_invalid_expressions() {
        for expr in [
            "",
            "   ",
            "not a cron",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 0 *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "5-2 * * * *",
            "1,,2 * * * *",
            "1/ * * * *",
            "1-2-3 * * * *",
            "abc * * * *",
        ] {
            assert!(
                validate_cron_expression(expr).is_err(),
                "expected '{expr}' to be invalid"
            );
        }
    }
}
