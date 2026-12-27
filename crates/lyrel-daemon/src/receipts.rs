//! Creation & Message Receipts with 14-day retention, `6h` batched pruning (`2000` / `5000`),
//! SHA-256 request fingerprinting (NEVER stores raw prompts or secrets), strict preservation of
//! `in_flight` and `pending` records, and stable error code `agent_request_outcome_unknown`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::database::{DaemonDatabase, DatabaseError};

/// Retention window for settled receipts (`14` days in milliseconds).
pub const RECEIPT_RETENTION_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// Periodic pruning interval (`6` hours).
pub const PRUNE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// SQLite delete batch size for settled creation receipts.
pub const CREATION_PRUNE_BATCH_SIZE: usize = 2_000;

/// SQLite delete batch size for completed message receipts.
pub const MESSAGE_PRUNE_BATCH_SIZE: usize = 5_000;

/// Stable error code returned when restart/disconnect leaves delivery outcome unknown.
pub const CODE_AGENT_REQUEST_OUTCOME_UNKNOWN: &str = "agent_request_outcome_unknown";

/// Stable error code returned when an idempotency key is reused with a different request hash.
pub const CODE_AGENT_REQUEST_KEY_CONFLICT: &str = "agent_request_key_conflict";

/// Receipt kind for `creation_receipts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CreationKind {
    /// Workspace creation receipt.
    Workspace,
    /// Agent creation receipt.
    Agent,
}

impl CreationKind {
    /// Wire/SQL string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Agent => "agent",
        }
    }
}

/// Active in-flight stage stored in `creation_receipts.in_flight`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CreationInFlight {
    /// Provisioning workspace.
    Workspace,
    /// Creating agent.
    Agent,
    /// Delivering initial prompt.
    Prompt,
}

impl CreationInFlight {
    /// SQL column value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Agent => "agent",
            Self::Prompt => "prompt",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "workspace" => Some(Self::Workspace),
            "agent" => Some(Self::Agent),
            "prompt" => Some(Self::Prompt),
            _ => None,
        }
    }
}

/// Lifecycle phase of a creation receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CreationPhase {
    /// In progress or uncertain after crash.
    Pending,
    /// Durably completed.
    Completed,
    /// Durably failed without creating the resource.
    Failed,
}

impl CreationPhase {
    /// Wire/SQL string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

/// Sanitized creation snapshot persisted in SQLite — contains ONLY IDs, phase, and error code.
/// NEVER stores raw prompts, message bodies, or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreationSnapshot {
    /// Creation kind (`"workspace"` or `"agent"`).
    pub kind: CreationKind,
    /// Lifecycle phase.
    pub phase: CreationPhase,
    /// Created resource ID (workspace ID or agent ID), when assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    /// Optional stable error code when `phase == Failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Optional non-secret error message when `phase == Failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Stored creation receipt record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreationReceiptRecord {
    /// SHA-256 identity hash (`sha256([kind, idempotency_key])`).
    pub identity: String,
    /// SHA-256 canonical request fingerprint (never raw prompt/secrets).
    pub fingerprint: String,
    /// Non-`None` while in-flight / uncertain (NEVER pruned while `Some`).
    pub in_flight: Option<CreationInFlight>,
    /// Sanitized snapshot metadata.
    pub snapshot: CreationSnapshot,
}

/// Result of admitting a creation request under an idempotency key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreationAdmission {
    /// Receipt identity hash.
    pub identity: String,
    /// Canonical SHA-256 request fingerprint.
    pub fingerprint: String,
    /// Existing or newly created sanitized snapshot.
    pub snapshot: CreationSnapshot,
    is_new: bool,
}

impl CreationAdmission {
    /// Returns `true` when this caller won admission and must execute creation.
    pub const fn is_new(&self) -> bool {
        self.is_new
    }
}

/// Result of admitting a message send request under `(agent_id, message_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendAdmission {
    /// First attempt; caller must dispatch and then call `complete` (or `abort_before_dispatch`).
    Proceed {
        /// Canonical SHA-256 request fingerprint.
        fingerprint: String,
    },
    /// Already durably completed under the exact same fingerprint; skip duplicate delivery.
    AlreadyDelivered,
}

/// Errors produced by creation or message receipt stores.
#[derive(Debug, Error)]
pub enum ReceiptError {
    /// Previous attempt may have executed before receipt completed; do NOT replay automatically.
    #[error("Request outcome is unknown; verify state before retrying")]
    OutcomeUnknown,
    /// Same idempotency key reused with a different canonical request SHA-256 fingerprint.
    #[error("Idempotency key was already used for a different request")]
    KeyConflict,
    /// SQLite database error.
    #[error("receipt database error: {0}")]
    Database(#[from] DatabaseError),
    /// JSON serialization/deserialization error.
    #[error("receipt JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl ReceiptError {
    /// Stable wire error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::OutcomeUnknown => CODE_AGENT_REQUEST_OUTCOME_UNKNOWN,
            Self::KeyConflict => CODE_AGENT_REQUEST_KEY_CONFLICT,
            Self::Database(_) => "database_error",
            Self::Json(_) => "receipt_json_error",
        }
    }
}

/// Computes a key-order-independent SHA-256 hex fingerprint for any JSON request payload.
pub fn fingerprint_request(value: &Value) -> String {
    let canonical = canonicalize_json(value);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Computes `sha256(["send", agent_id, message_id])`.
pub fn message_receipt_key(agent_id: &str, message_id: &str) -> String {
    fingerprint_request(&serde_json::json!(["send", agent_id, message_id]))
}

/// Computes `sha256([kind, idempotency_key])`.
pub fn creation_identity(kind: CreationKind, idempotency_key: &str) -> String {
    fingerprint_request(&serde_json::json!([kind.as_str(), idempotency_key]))
}

/// Computes a SHA-256 hex digest for a claimed resource ID (`creation_claims.claim_hash`).
pub fn claim_hash(resource_id: &str) -> String {
    sha256_hex(resource_id.as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), canonicalize_json(v)))
                .collect();
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

/// SQLite-backed store for `creation_receipts` and `creation_claims`.
pub struct CreationReceiptStore {
    database: Arc<DaemonDatabase>,
}

impl CreationReceiptStore {
    /// Creates a new [`CreationReceiptStore`].
    pub fn new(database: Arc<DaemonDatabase>) -> Self {
        Self { database }
    }

    /// Admits a new creation request or returns its settled receipt.
    ///
    /// Stores ONLY the canonical SHA-256 `fingerprint` and sanitized resource IDs — never raw
    /// prompt text or secrets. An existing row still marked `in_flight` returns
    /// `Err(ReceiptError::OutcomeUnknown)` (`agent_request_outcome_unknown`).
    pub fn begin_or_lookup(
        &self,
        kind: CreationKind,
        idempotency_key: &str,
        request_payload: &Value,
        resource_id: &str,
        claim_ids: &[&str],
        now_ms: i64,
    ) -> Result<CreationAdmission, ReceiptError> {
        let identity = creation_identity(kind, idempotency_key);
        let fingerprint = fingerprint_request(request_payload);
        let claims: Vec<String> = claim_ids.iter().map(|id| claim_hash(id)).collect();
        let initial_snapshot = CreationSnapshot {
            kind,
            phase: CreationPhase::Pending,
            resource_id: Some(resource_id.to_owned()),
            error_code: None,
            error_message: None,
        };
        let initial_in_flight = match kind {
            CreationKind::Workspace => CreationInFlight::Workspace,
            CreationKind::Agent => CreationInFlight::Agent,
        };
        let snapshot_json = serde_json::to_string(&initial_snapshot)?;

        let id_clone = identity.clone();
        let fp_clone = fingerprint.clone();
        self.database.write(move |tx| {
            let existing: Option<(String, Option<String>, String)> = tx
                .query_row(
                    "SELECT fingerprint, in_flight, snapshot_json FROM creation_receipts WHERE identity = ?1",
                    [&id_clone],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;

            if let Some((stored_fp, in_flight, stored_snap)) = existing {
                if stored_fp != fp_clone {
                    return Ok(Err(ReceiptError::KeyConflict));
                }
                if in_flight.is_some() {
                    return Ok(Err(ReceiptError::OutcomeUnknown));
                }
                let snap: CreationSnapshot = serde_json::from_str(&stored_snap)
                    .map_err(|e| DatabaseError::Open(e.to_string()))?;
                return Ok(Ok(CreationAdmission {
                    identity: id_clone,
                    fingerprint: fp_clone,
                    snapshot: snap,
                    is_new: false,
                }));
            }

            tx.execute(
                "INSERT INTO creation_receipts (identity, kind, fingerprint, in_flight, phase, snapshot_json, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![
                    id_clone,
                    kind.as_str(),
                    fp_clone,
                    initial_in_flight.as_str(),
                    CreationPhase::Pending.as_str(),
                    snapshot_json,
                    now_ms,
                ],
            )?;
            for ch in &claims {
                tx.execute(
                    "INSERT OR IGNORE INTO creation_claims (claim_hash, identity) VALUES (?1, ?2)",
                    params![ch, id_clone],
                )?;
            }
            Ok(Ok(CreationAdmission {
                identity: id_clone,
                fingerprint: fp_clone,
                snapshot: initial_snapshot,
                is_new: true,
            }))
        })?
    }

    /// Marks a creation receipt as settled (`completed` or `failed`), clearing `in_flight = NULL`.
    pub fn complete(
        &self,
        identity: &str,
        snapshot: CreationSnapshot,
        now_ms: i64,
    ) -> Result<(), ReceiptError> {
        let phase = snapshot.phase.as_str().to_owned();
        let json = serde_json::to_string(&snapshot)?;
        let id = identity.to_owned();
        self.database.write(move |tx| {
            tx.execute(
                "UPDATE creation_receipts SET in_flight = NULL, phase = ?1, snapshot_json = ?2, updated_at_ms = ?3 WHERE identity = ?4",
                params![phase, json, now_ms, id],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Reads one creation receipt by its SHA-256 identity hash.
    pub fn get_by_identity(
        &self,
        identity: &str,
    ) -> Result<Option<CreationReceiptRecord>, ReceiptError> {
        let row: Option<(String, Option<String>, String)> = self.database.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT fingerprint, in_flight, snapshot_json FROM creation_receipts WHERE identity = ?1",
                    [identity],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?)
        })?;
        let Some((fingerprint, in_flight_raw, snap_json)) = row else {
            return Ok(None);
        };
        let snapshot: CreationSnapshot = serde_json::from_str(&snap_json)?;
        Ok(Some(CreationReceiptRecord {
            identity: identity.to_owned(),
            fingerprint,
            in_flight: in_flight_raw.as_deref().and_then(CreationInFlight::parse),
            snapshot,
        }))
    }

    /// Returns the number of `in_flight` creation receipts surviving from before restart.
    pub fn count_in_flight(&self) -> Result<usize, ReceiptError> {
        let count: i64 = self.database.read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM creation_receipts WHERE in_flight IS NOT NULL",
                [],
                |r| r.get(0),
            )?)
        })?;
        Ok(count.max(0) as usize)
    }

    /// Deletes expired settled receipts (`in_flight IS NULL AND phase IN ('completed', 'failed')`)
    /// older than `14` days in batches of `2000`. NEVER deletes `in_flight IS NOT NULL`.
    pub fn prune_expired(&self, now_ms: i64) -> usize {
        let cutoff = now_ms.saturating_sub(RECEIPT_RETENTION_MS);
        let mut total = 0usize;
        loop {
            let deleted = self
                .database
                .write(move |tx| {
                    let changes = tx.execute(
                        "DELETE FROM creation_receipts WHERE identity IN (
                           SELECT identity FROM creation_receipts
                           WHERE in_flight IS NULL AND phase IN ('completed', 'failed') AND updated_at_ms < ?1
                           LIMIT ?2
                         )",
                        params![cutoff, CREATION_PRUNE_BATCH_SIZE as i64],
                    )?;
                    Ok(changes)
                })
                .unwrap_or(0);
            total = total.saturating_add(deleted);
            if deleted < CREATION_PRUNE_BATCH_SIZE {
                break;
            }
        }
        total
    }
}

/// SQLite-backed store for `message_receipts`.
pub struct MessageReceiptStore {
    database: Arc<DaemonDatabase>,
}

impl MessageReceiptStore {
    /// Creates a new [`MessageReceiptStore`].
    pub fn new(database: Arc<DaemonDatabase>) -> Self {
        Self { database }
    }

    /// Admits a message send request by `(agent_id, message_id)` storing ONLY its SHA-256 hash.
    ///
    /// - Existing `completed` + matching hash -> `SendAdmission::AlreadyDelivered`.
    /// - Existing `pending` + matching hash -> `Err(ReceiptError::OutcomeUnknown)`.
    /// - Existing different hash -> `Err(ReceiptError::KeyConflict)`.
    pub fn begin_send(
        &self,
        agent_id: &str,
        message_id: &str,
        request_payload: &Value,
        now_ms: i64,
    ) -> Result<SendAdmission, ReceiptError> {
        let key = message_receipt_key(agent_id, message_id);
        let fingerprint = fingerprint_request(request_payload);
        let agt = agent_id.to_owned();
        let fp = fingerprint.clone();
        self.database.write(move |tx| {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT fingerprint, state FROM message_receipts WHERE receipt_key = ?1",
                    [&key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((stored_fp, state)) = existing {
                if stored_fp != fp {
                    return Ok(Err(ReceiptError::KeyConflict));
                }
                if state == "completed" {
                    return Ok(Ok(SendAdmission::AlreadyDelivered));
                }
                return Ok(Err(ReceiptError::OutcomeUnknown));
            }
            tx.execute(
                "INSERT INTO message_receipts (receipt_key, agent_id, fingerprint, state, updated_at_ms)
                 VALUES (?1, ?2, ?3, 'pending', ?4)",
                params![key, agt, fp, now_ms],
            )?;
            Ok(Ok(SendAdmission::Proceed { fingerprint: fp }))
        })?
    }

    /// Marks a previously admitted message send receipt as `completed`.
    pub fn complete(
        &self,
        agent_id: &str,
        message_id: &str,
        fingerprint: &str,
        now_ms: i64,
    ) -> Result<(), ReceiptError> {
        let key = message_receipt_key(agent_id, message_id);
        let agt = agent_id.to_owned();
        let fp = fingerprint.to_owned();
        self.database.write(move |tx| {
            tx.execute(
                "INSERT INTO message_receipts (receipt_key, agent_id, fingerprint, state, updated_at_ms)
                 VALUES (?1, ?2, ?3, 'completed', ?4)
                 ON CONFLICT (receipt_key) DO UPDATE SET
                   agent_id = excluded.agent_id,
                   fingerprint = excluded.fingerprint,
                   state = 'completed',
                   updated_at_ms = excluded.updated_at_ms",
                params![key, agt, fp, now_ms],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Removes a `pending` receipt ONLY when failure occurred strictly before dispatch.
    pub fn abort_before_dispatch(
        &self,
        agent_id: &str,
        message_id: &str,
    ) -> Result<(), ReceiptError> {
        let key = message_receipt_key(agent_id, message_id);
        self.database.write(move |tx| {
            tx.execute(
                "DELETE FROM message_receipts WHERE receipt_key = ?1 AND state = 'pending'",
                [key],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Reads `(fingerprint, state)` for `(agent_id, message_id)`.
    pub fn get(
        &self,
        agent_id: &str,
        message_id: &str,
    ) -> Result<Option<(String, String)>, ReceiptError> {
        let key = message_receipt_key(agent_id, message_id);
        let row = self.database.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT fingerprint, state FROM message_receipts WHERE receipt_key = ?1",
                    [key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?)
        })?;
        Ok(row)
    }

    /// Deletes expired `completed` message receipts older than `14` days in batches of `5000`.
    /// NEVER deletes `pending` receipts!
    pub fn prune_expired(&self, now_ms: i64) -> usize {
        let cutoff = now_ms.saturating_sub(RECEIPT_RETENTION_MS);
        let mut total = 0usize;
        loop {
            let deleted = self
                .database
                .write(move |tx| {
                    let changes = tx.execute(
                        "DELETE FROM message_receipts WHERE receipt_key IN (
                           SELECT receipt_key FROM message_receipts
                           WHERE state = 'completed' AND updated_at_ms < ?1
                           LIMIT ?2
                         )",
                        params![cutoff, MESSAGE_PRUNE_BATCH_SIZE as i64],
                    )?;
                    Ok(changes)
                })
                .unwrap_or(0);
            total = total.saturating_add(deleted);
            if deleted < MESSAGE_PRUNE_BATCH_SIZE {
                break;
            }
        }
        total
    }
}

/// Spawns the periodic `6h` batched receipt pruning task, running one initial sweep immediately.
pub fn spawn_receipt_pruner(
    creation_store: Arc<CreationReceiptStore>,
    message_store: Arc<MessageReceiptStore>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let run_sweep = |c: &Arc<CreationReceiptStore>, m: &Arc<MessageReceiptStore>| {
            let now = now_epoch_ms();
            let _ = c.prune_expired(now);
            let _ = m.prune_expired(now);
        };
        run_sweep(&creation_store, &message_store);

        let mut interval = tokio::time::interval(PRUNE_INTERVAL);
        interval.tick().await; // skip immediate tick
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = interval.tick() => run_sweep(&creation_store, &message_store),
            }
        }
    })
}

/// Returns current UNIX epoch time in milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
