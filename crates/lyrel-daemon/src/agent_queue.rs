//! SQLite-persisted per-session message queue (`agent_message_queues` tables):
//! - Hard cap of `100` items per session.
//! - Agent-to-agent message batching (`2s` quiet / `10s` max window).
//! - Human `Steer` / Interrupt never clears the queue; `Stop` sets `held = true`.
//! - Post-restart unsettled `dispatching` items surface as `unknown` (`agent_request_outcome_unknown`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::database::{DaemonDatabase, DatabaseError};

/// Maximum queued messages allowed per agent session.
pub const MAX_QUEUE_ITEMS_PER_AGENT: usize = 100;
/// Quiet debounce window for batching agent-originated messages (`2s`).
pub const AGENT_BATCH_QUIET_WINDOW: Duration = Duration::from_secs(2);
/// Maximum coalescing window for batching agent-originated messages (`10s`).
pub const AGENT_BATCH_MAX_WINDOW: Duration = Duration::from_secs(10);

/// Stable error code for post-restart unsettled deliveries.
pub const CODE_OUTCOME_UNKNOWN: &str = "agent_request_outcome_unknown";

/// Errors returned by [`AgentMessageQueueStore`].
#[derive(Debug, Error)]
pub enum QueueError {
    /// Per-session queue reached `MAX_QUEUE_ITEMS_PER_AGENT` (`100`).
    #[error("Agent message queue is full (cap {MAX_QUEUE_ITEMS_PER_AGENT})")]
    QueueFull,
    /// Item was not found in the queue.
    #[error("Queue item '{0}' not found")]
    NotFound(String),
    /// Invalid queue mutation field.
    #[error("Invalid queue input: {0}")]
    InvalidInput(String),
    /// Underlying SQLite error.
    #[error(transparent)]
    Database(#[from] DatabaseError),
    /// Serialization failure.
    #[error("Queue serialization error: {0}")]
    Serialization(String),
}

impl QueueError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::QueueFull => "agent_queue_full",
            Self::NotFound(_) => "queue_item_not_found",
            Self::InvalidInput(_) => "invalid_queue_input",
            Self::Database(_) => "queue_database_error",
            Self::Serialization(_) => "queue_serialization_error",
        }
    }
}

/// Optional urgency hint on a queued message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueUrgency {
    Steer,
    Interrupt,
}

impl QueueUrgency {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Interrupt => "interrupt",
        }
    }

    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw {
            Some("steer") => Some(Self::Steer),
            Some("interrupt") => Some(Self::Interrupt),
            _ => None,
        }
    }
}

/// One persisted queue entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    pub recipient_id: String,
    pub seq: u64,
    pub enqueued_at: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urgency: Option<QueueUrgency>,
    pub held: bool,
    /// `"queued"` or `"dispatching"`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_attempted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Value>,
    /// Populated when reconciling an interrupted post-restart `dispatching` item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_status: Option<String>,
}

/// Tracks debounce timing for agent-originated messages (`2s` quiet / `10s` max).
#[derive(Debug, Clone)]
pub struct AgentBatchWindow {
    first_at: Instant,
    last_at: Instant,
    quiet: Duration,
    max: Duration,
}

impl AgentBatchWindow {
    pub fn new(now: Instant) -> Self {
        Self::with_durations(now, AGENT_BATCH_QUIET_WINDOW, AGENT_BATCH_MAX_WINDOW)
    }

    pub fn with_durations(now: Instant, quiet: Duration, max: Duration) -> Self {
        Self {
            first_at: now,
            last_at: now,
            quiet,
            max,
        }
    }

    pub fn record(&mut self, now: Instant) {
        self.last_at = now;
    }

    pub fn is_ready(&self, now: Instant) -> bool {
        now.duration_since(self.last_at) >= self.quiet
            || now.duration_since(self.first_at) >= self.max
    }

    pub fn deadline(&self) -> Instant {
        (self.last_at + self.quiet).min(self.first_at + self.max)
    }
}

/// Input payload for enqueueing a message.
#[derive(Debug, Clone)]
pub struct EnqueueMessageInput {
    pub recipient_id: String,
    pub id: Option<String>,
    pub text: String,
    pub attachments: Vec<Value>,
    pub source: Option<Value>,
    pub urgency: Option<QueueUrgency>,
    pub author: Option<Value>,
}

/// SQLite-backed per-session queue store reusing `agent_message_queue_recipients` and
/// `agent_message_queue_items`.
pub struct AgentMessageQueueStore {
    db: Arc<DaemonDatabase>,
    batches: Mutex<HashMap<String, AgentBatchWindow>>,
}

impl AgentMessageQueueStore {
    pub fn new(db: Arc<DaemonDatabase>) -> Self {
        Self {
            db,
            batches: Mutex::new(HashMap::new()),
        }
    }

    /// Enqueues a message for `recipient_id`, enforcing `MAX_QUEUE_ITEMS_PER_AGENT` (`100`).
    pub fn enqueue(&self, input: EnqueueMessageInput) -> Result<QueuedMessage, QueueError> {
        let id = input
            .id
            .unwrap_or_else(|| format!("q_{}", Uuid::new_v4().simple()));
        let enqueued_at = now_iso();
        let id_json =
            serde_json::to_string(&id).map_err(|e| QueueError::Serialization(e.to_string()))?;
        let text_json = serde_json::to_string(&input.text)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let attachments_json = serde_json::to_string(&input.attachments)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let source_json = input
            .source
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let author_json = input
            .author
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let recipient_id = input.recipient_id.clone();
        let urgency_str = input
            .urgency
            .map(QueueUrgency::as_str)
            .map(ToOwned::to_owned);
        let is_agent_source = input.source.is_some();

        let item = self.db.write(move |tx| {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM agent_message_queue_items WHERE recipient_id = ?1",
                params![recipient_id],
                |r| r.get(0),
            )?;
            if count as usize >= MAX_QUEUE_ITEMS_PER_AGENT {
                return Err(DatabaseError::Open(QueueError::QueueFull.to_string()));
            }
            let next_seq: i64 = tx
                .query_row(
                    "SELECT next_seq FROM agent_message_queue_recipients WHERE recipient_id = ?1",
                    params![recipient_id],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            tx.execute(
                "INSERT INTO agent_message_queue_recipients (recipient_id, next_seq)
                 VALUES (?1, ?2)
                 ON CONFLICT (recipient_id) DO UPDATE SET next_seq = ?2",
                params![recipient_id, next_seq + 1],
            )?;
            // Preserve held state if any existing item is held.
            let currently_held: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(held), 0) FROM agent_message_queue_items
                     WHERE recipient_id = ?1",
                    params![recipient_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            tx.execute(
                "INSERT INTO agent_message_queue_items (
                   recipient_id, id_json, seq, enqueued_at, text_json, attachments_json,
                   source_json, session_mode_json, provider_switch_json,
                   unarchive, clear_pending_permissions, urgency, held, state,
                   dispatch_attempted_at, fingerprint_json, author_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, 0, 0, ?8, ?9, 'queued', NULL, NULL, ?10)",
                params![
                    recipient_id,
                    id_json,
                    next_seq,
                    enqueued_at,
                    text_json,
                    attachments_json,
                    source_json,
                    urgency_str,
                    currently_held,
                    author_json,
                ],
            )?;
            Ok(QueuedMessage {
                id,
                recipient_id,
                seq: next_seq as u64,
                enqueued_at,
                text: input.text,
                attachments: input.attachments,
                source: input.source,
                urgency: input.urgency,
                held: currently_held != 0,
                state: "queued".to_owned(),
                dispatch_attempted_at: None,
                author: input.author,
                delivery_status: None,
            })
        });

        match item {
            Ok(msg) => {
                if is_agent_source {
                    let mut guard = self.batches.lock().unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    guard
                        .entry(msg.recipient_id.clone())
                        .and_modify(|w| w.record(now))
                        .or_insert_with(|| AgentBatchWindow::new(now));
                }
                Ok(msg)
            }
            Err(DatabaseError::Open(ref msg)) if msg.contains("queue is full") => {
                Err(QueueError::QueueFull)
            }
            Err(err) => Err(QueueError::Database(err)),
        }
    }

    /// Lists queued messages for `recipient_id` in ascending `seq` order.
    pub fn list(&self, recipient_id: &str) -> Result<Vec<QueuedMessage>, QueueError> {
        let rid = recipient_id.to_owned();
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id_json, seq, enqueued_at, text_json, attachments_json, source_json,
                        urgency, held, state, dispatch_attempted_at, author_json
                 FROM agent_message_queue_items
                 WHERE recipient_id = ?1
                 ORDER BY seq ASC",
            )?;
            let rows = stmt
                .query_map(params![rid], |r| {
                    let id_json: String = r.get(0)?;
                    let seq: i64 = r.get(1)?;
                    let enqueued_at: String = r.get(2)?;
                    let text_json: String = r.get(3)?;
                    let att_json: String = r.get(4)?;
                    let src_json: Option<String> = r.get(5)?;
                    let urgency_raw: Option<String> = r.get(6)?;
                    let held: i64 = r.get(7)?;
                    let state: String = r.get(8)?;
                    let disp_at: Option<String> = r.get(9)?;
                    let author_json: Option<String> = r.get(10)?;
                    Ok(QueuedMessage {
                        id: serde_json::from_str(&id_json).unwrap_or(id_json),
                        recipient_id: rid.clone(),
                        seq: seq as u64,
                        enqueued_at,
                        text: serde_json::from_str(&text_json).unwrap_or(text_json),
                        attachments: serde_json::from_str(&att_json).unwrap_or_default(),
                        source: src_json.and_then(|s| serde_json::from_str(&s).ok()),
                        urgency: QueueUrgency::parse(urgency_raw.as_deref()),
                        held: held != 0,
                        state,
                        dispatch_attempted_at: disp_at,
                        author: author_json.and_then(|s| serde_json::from_str(&s).ok()),
                        delivery_status: None,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })?)
    }

    /// Lists all queued items across all recipients (used to populate `agent_queue_sync`).
    pub fn list_all(&self) -> Result<Vec<QueuedMessage>, QueueError> {
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT recipient_id, id_json, seq, enqueued_at, text_json, attachments_json,
                        source_json, urgency, held, state, dispatch_attempted_at, author_json
                 FROM agent_message_queue_items
                 ORDER BY seq ASC",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    let recipient_id: String = r.get(0)?;
                    let id_json: String = r.get(1)?;
                    let seq: i64 = r.get(2)?;
                    let enqueued_at: String = r.get(3)?;
                    let text_json: String = r.get(4)?;
                    let att_json: String = r.get(5)?;
                    let src_json: Option<String> = r.get(6)?;
                    let urgency_raw: Option<String> = r.get(7)?;
                    let held: i64 = r.get(8)?;
                    let state: String = r.get(9)?;
                    let disp_at: Option<String> = r.get(10)?;
                    let author_json: Option<String> = r.get(11)?;
                    Ok(QueuedMessage {
                        id: serde_json::from_str(&id_json).unwrap_or(id_json),
                        recipient_id,
                        seq: seq as u64,
                        enqueued_at,
                        text: serde_json::from_str(&text_json).unwrap_or(text_json),
                        attachments: serde_json::from_str(&att_json).unwrap_or_default(),
                        source: src_json.and_then(|s| serde_json::from_str(&s).ok()),
                        urgency: QueueUrgency::parse(urgency_raw.as_deref()),
                        held: held != 0,
                        state,
                        dispatch_attempted_at: disp_at,
                        author: author_json.and_then(|s| serde_json::from_str(&s).ok()),
                        delivery_status: None,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })?)
    }

    /// Atomically removes and returns the lowest-`seq` queued item for `recipient_id`
    /// only if it is NOT `held` and NOT already `'dispatching'`.
    pub fn pop_next_if_unheld(
        &self,
        recipient_id: &str,
    ) -> Result<Option<QueuedMessage>, QueueError> {
        let rid = recipient_id.to_owned();
        let popped = self.db.write(move |tx| {
            let row_opt: Option<(String, QueuedMessage)> = match tx.query_row(
                "SELECT id_json, seq, enqueued_at, text_json, attachments_json, source_json,
                        urgency, held, state, dispatch_attempted_at, author_json
                 FROM agent_message_queue_items
                 WHERE recipient_id = ?1
                 ORDER BY seq ASC
                 LIMIT 1",
                params![rid],
                |r| {
                    let id_json: String = r.get(0)?;
                    let seq: i64 = r.get(1)?;
                    let enqueued_at: String = r.get(2)?;
                    let text_json: String = r.get(3)?;
                    let att_json: String = r.get(4)?;
                    let src_json: Option<String> = r.get(5)?;
                    let urgency_raw: Option<String> = r.get(6)?;
                    let held: i64 = r.get(7)?;
                    let state: String = r.get(8)?;
                    let disp_at: Option<String> = r.get(9)?;
                    let author_json: Option<String> = r.get(10)?;
                    Ok((
                        id_json.clone(),
                        QueuedMessage {
                            id: serde_json::from_str(&id_json).unwrap_or(id_json),
                            recipient_id: rid.clone(),
                            seq: seq as u64,
                            enqueued_at,
                            text: serde_json::from_str(&text_json).unwrap_or(text_json),
                            attachments: serde_json::from_str(&att_json).unwrap_or_default(),
                            source: src_json.and_then(|s| serde_json::from_str(&s).ok()),
                            urgency: QueueUrgency::parse(urgency_raw.as_deref()),
                            held: held != 0,
                            state,
                            dispatch_attempted_at: disp_at,
                            author: author_json.and_then(|s| serde_json::from_str(&s).ok()),
                            delivery_status: None,
                        },
                    ))
                },
            ) {
                Ok(row) => Some(row),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(err) => return Err(err.into()),
            };
            let Some((id_json, msg)) = row_opt else {
                return Ok(None);
            };
            if msg.held || msg.state == "dispatching" {
                return Ok(None);
            }
            tx.execute(
                "DELETE FROM agent_message_queue_items WHERE recipient_id = ?1 AND id_json = ?2",
                params![rid, id_json],
            )?;
            Ok(Some(msg))
        })?;
        Ok(popped)
    }

    /// Sets `held` on all queued items for `recipient_id` (e.g. `held = true` on `Stop`).
    /// Never clears queued items.
    pub fn set_held(&self, recipient_id: &str, held: bool) -> Result<(), QueueError> {
        let rid = recipient_id.to_owned();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_message_queue_items SET held = ?1 WHERE recipient_id = ?2",
                params![i64::from(held), rid],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Removes (withdraws) a single queued item by ID.
    pub fn withdraw(&self, recipient_id: &str, item_id: &str) -> Result<bool, QueueError> {
        let rid = recipient_id.to_owned();
        let id_json =
            serde_json::to_string(item_id).map_err(|e| QueueError::Serialization(e.to_string()))?;
        let deleted = self.db.write(move |tx| {
            let n = tx.execute(
                "DELETE FROM agent_message_queue_items WHERE recipient_id = ?1 AND id_json = ?2",
                params![rid, id_json],
            )?;
            Ok(n > 0)
        })?;
        Ok(deleted)
    }

    /// Updates a queued item's text in place while preserving its `id`, `seq`, `held`, and attachments.
    pub fn edit_text(
        &self,
        recipient_id: &str,
        item_id: &str,
        new_text: String,
    ) -> Result<QueuedMessage, QueueError> {
        if new_text.trim().is_empty() {
            return Err(QueueError::InvalidInput("text cannot be empty".to_owned()));
        }
        let rid = recipient_id.to_owned();
        let id_json =
            serde_json::to_string(item_id).map_err(|e| QueueError::Serialization(e.to_string()))?;
        let text_json = serde_json::to_string(&new_text)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let updated = self.db.write(move |tx| {
            let n = tx.execute(
                "UPDATE agent_message_queue_items
                 SET text_json = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![text_json, rid, id_json],
            )?;
            Ok(n)
        })?;
        if updated == 0 {
            return Err(QueueError::NotFound(item_id.to_owned()));
        }
        self.list(recipient_id)?
            .into_iter()
            .find(|m| m.id == item_id)
            .ok_or_else(|| QueueError::NotFound(item_id.to_owned()))
    }

    /// Moves a queued item one slot `"up"` or `"down"` by swapping its `seq` with its neighbor
    /// via a temporary `next_seq` slot, preserving `UNIQUE (recipient_id, seq)` and `held` state.
    pub fn reorder(
        &self,
        recipient_id: &str,
        item_id: &str,
        direction: &str,
    ) -> Result<Vec<QueuedMessage>, QueueError> {
        let move_up = match direction {
            "up" => true,
            "down" => false,
            _ => {
                return Err(QueueError::InvalidInput(format!(
                    "direction must be 'up' or 'down', got '{direction}'"
                )));
            }
        };
        let items = self.list(recipient_id)?;
        let Some(pos) = items.iter().position(|m| m.id == item_id) else {
            return Err(QueueError::NotFound(item_id.to_owned()));
        };
        let swap_pos = if move_up {
            if pos == 0 {
                return Ok(items);
            }
            pos - 1
        } else {
            if pos + 1 >= items.len() {
                return Ok(items);
            }
            pos + 1
        };
        let a_id_json = serde_json::to_string(&items[pos].id)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let b_id_json = serde_json::to_string(&items[swap_pos].id)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let a_seq = items[pos].seq as i64;
        let b_seq = items[swap_pos].seq as i64;
        let rid = recipient_id.to_owned();
        self.db.write(move |tx| {
            let pivot: i64 = tx.query_row(
                "SELECT next_seq FROM agent_message_queue_recipients WHERE recipient_id = ?1",
                params![rid],
                |r| r.get(0),
            )?;
            tx.execute(
                "UPDATE agent_message_queue_items SET seq = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![pivot, rid, a_id_json],
            )?;
            tx.execute(
                "UPDATE agent_message_queue_items SET seq = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![a_seq, rid, b_id_json],
            )?;
            tx.execute(
                "UPDATE agent_message_queue_items SET seq = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![b_seq, rid, a_id_json],
            )?;
            tx.execute(
                "UPDATE agent_message_queue_recipients SET next_seq = ?1 WHERE recipient_id = ?2",
                params![pivot + 1, rid],
            )?;
            Ok(())
        })?;
        self.list(recipient_id)
    }

    /// Promotes a queued item to be dispatched next by assigning it a lower `seq` than siblings
    /// (preserving `UNIQUE (recipient_id, seq)` via a temporary negative-free swap using `next_seq`).
    pub fn promote(&self, recipient_id: &str, item_id: &str) -> Result<QueuedMessage, QueueError> {
        let rid = recipient_id.to_owned();
        let id_json =
            serde_json::to_string(item_id).map_err(|e| QueueError::Serialization(e.to_string()))?;
        let target_id = item_id.to_owned();
        let res = self.db.write(move |tx| {
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT seq FROM agent_message_queue_items
                     WHERE recipient_id = ?1 AND id_json = ?2",
                    params![rid, id_json],
                    |r| r.get(0),
                )
                .ok();
            let Some(current_seq) = exists else {
                return Err(DatabaseError::Open(format!("not_found:{target_id}")));
            };
            // Re-assign all items in recipient queue starting from next_seq + 1 with target first.
            let next_seq: i64 = tx.query_row(
                "SELECT next_seq FROM agent_message_queue_recipients WHERE recipient_id = ?1",
                params![rid],
                |r| r.get(0),
            )?;
            let mut stmt = tx.prepare(
                "SELECT id_json FROM agent_message_queue_items
                 WHERE recipient_id = ?1 AND id_json != ?2
                 ORDER BY seq ASC",
            )?;
            let others: Vec<String> = stmt
                .query_map(params![rid, id_json], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            let mut cursor = next_seq;
            tx.execute(
                "UPDATE agent_message_queue_items SET seq = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![cursor, rid, id_json],
            )?;
            cursor += 1;
            for other_id in others {
                tx.execute(
                    "UPDATE agent_message_queue_items SET seq = ?1
                     WHERE recipient_id = ?2 AND id_json = ?3",
                    params![cursor, rid, other_id],
                )?;
                cursor += 1;
            }
            tx.execute(
                "UPDATE agent_message_queue_recipients SET next_seq = ?1 WHERE recipient_id = ?2",
                params![cursor, rid],
            )?;
            let _ = current_seq;
            Ok(())
        });
        match res {
            Ok(()) => self
                .list(recipient_id)?
                .into_iter()
                .find(|m| m.id == item_id)
                .ok_or_else(|| QueueError::NotFound(item_id.to_owned())),
            Err(DatabaseError::Open(ref msg)) if msg.starts_with("not_found:") => {
                Err(QueueError::NotFound(item_id.to_owned()))
            }
            Err(err) => Err(QueueError::Database(err)),
        }
    }

    /// Marks an item as `dispatching` before invoking the provider session.
    pub fn mark_dispatching(&self, recipient_id: &str, item_id: &str) -> Result<(), QueueError> {
        let rid = recipient_id.to_owned();
        let id_json =
            serde_json::to_string(item_id).map_err(|e| QueueError::Serialization(e.to_string()))?;
        let now = now_iso();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_message_queue_items
                 SET state = 'dispatching', dispatch_attempted_at = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![now, rid, id_json],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Reconciles items left in `state = 'dispatching'` after a daemon restart, surfacing them
    /// as `delivery_status = "unknown"` without silently discarding or auto-replaying them.
    pub fn reconcile_unsettled_after_restart(&self) -> Result<Vec<QueuedMessage>, QueueError> {
        let all = self.list_all()?;
        Ok(all
            .into_iter()
            .filter(|m| m.state == "dispatching")
            .map(|mut m| {
                m.delivery_status = Some("unknown".to_owned());
                m
            })
            .collect())
    }

    /// Checks whether the agent-message debounce batch window (`2s` quiet / `10s` max) is ready.
    pub fn is_agent_batch_ready(&self, recipient_id: &str, now: Instant) -> bool {
        let guard = self.batches.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(recipient_id)
            .is_none_or(|window| window.is_ready(now))
    }

    /// Clears the batch timer after flushing queued agent messages.
    pub fn clear_agent_batch(&self, recipient_id: &str) {
        let mut guard = self.batches.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(recipient_id);
    }

    /// Converts a queued item into a JSON value compatible with `agent_queue_sync`.
    pub fn to_sync_value(item: &QueuedMessage) -> Value {
        serde_json::to_value(item).unwrap_or(Value::Null)
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn held_is_preserved_across_promote_edit_reorder_enqueue_and_released_on_resume() {
        let dir = TempDir::new().unwrap();
        let db = Arc::new(DaemonDatabase::open(&dir.path().join("lyrel.db")).unwrap());
        let store = AgentMessageQueueStore::new(db);

        store
            .enqueue(EnqueueMessageInput {
                recipient_id: "ag_1".to_owned(),
                id: Some("m1".to_owned()),
                text: "first".to_owned(),
                attachments: Vec::new(),
                source: None,
                urgency: None,
                author: None,
            })
            .unwrap();
        store
            .enqueue(EnqueueMessageInput {
                recipient_id: "ag_1".to_owned(),
                id: Some("m2".to_owned()),
                text: "second".to_owned(),
                attachments: Vec::new(),
                source: None,
                urgency: None,
                author: None,
            })
            .unwrap();
        store
            .enqueue(EnqueueMessageInput {
                recipient_id: "ag_1".to_owned(),
                id: Some("m3".to_owned()),
                text: "third".to_owned(),
                attachments: Vec::new(),
                source: None,
                urgency: None,
                author: None,
            })
            .unwrap();

        // Stop sets held = true without clearing items.
        store.set_held("ag_1", true).unwrap();
        assert!(store.list("ag_1").unwrap().iter().all(|m| m.held));
        assert!(store.pop_next_if_unheld("ag_1").unwrap().is_none());

        // Promote preserves held = true and moves m3 to front.
        let promoted = store.promote("ag_1", "m3").unwrap();
        assert_eq!(promoted.id, "m3");
        assert!(promoted.held, "promote must preserve held state");
        assert!(store.pop_next_if_unheld("ag_1").unwrap().is_none());

        // Edit text preserves held = true and seq.
        let edited = store
            .edit_text("ag_1", "m3", "third edited".to_owned())
            .unwrap();
        assert_eq!(edited.text, "third edited");
        assert!(edited.held, "edit_text must preserve held state");

        // Reorder preserves held = true.
        let reordered = store.reorder("ag_1", "m3", "down").unwrap();
        assert_eq!(
            reordered.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["m1", "m3", "m2"]
        );
        assert!(reordered.iter().all(|m| m.held));

        // New enqueue while held inherits held = true.
        let m4 = store
            .enqueue(EnqueueMessageInput {
                recipient_id: "ag_1".to_owned(),
                id: Some("m4".to_owned()),
                text: "fourth".to_owned(),
                attachments: Vec::new(),
                source: None,
                urgency: None,
                author: None,
            })
            .unwrap();
        assert!(m4.held);
        assert!(store.pop_next_if_unheld("ag_1").unwrap().is_none());

        // Resume clears held cleanly and releases in ascending seq order.
        store.set_held("ag_1", false).unwrap();
        let resumed = store.list("ag_1").unwrap();
        assert!(resumed.iter().all(|m| !m.held));

        let mut popped_ids = Vec::new();
        while let Some(next) = store.pop_next_if_unheld("ag_1").unwrap() {
            popped_ids.push(next.id);
        }
        assert_eq!(popped_ids, vec!["m1", "m3", "m2", "m4"]);
    }
}
