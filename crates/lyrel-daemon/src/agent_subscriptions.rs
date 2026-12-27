//! SQLite-backed cross-host `agent_subscriptions` persistence store.
//!
//! Reuses the existing `agent_subscriptions` table defined in `schema.rs`:
//! `(id, subscriber_agent_id, target_agent_id, target_server_id, bound_to_parent,
//!   last_notified_turn_id, created_at, updated_at)`.
//!
//! Cross-host rows (`target_server_id IS NOT NULL`) survive full daemon restarts and link drops.
//! They are deleted ONLY when:
//! - the remote **Connected host** registration is explicitly removed, OR
//! - the target **Agent session** is confirmed archived or deleted on the remote daemon.

use std::sync::Arc;

use chrono::{SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::database::{DaemonDatabase, DatabaseError};

/// Persistent record for one `agent_subscriptions` edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSubscriptionRecord {
    /// Stable subscription record ID (`asub_...`).
    pub id: String,
    /// Local subscribing **Agent session** ID.
    pub subscriber_agent_id: String,
    /// Target **Agent session** ID (local or remote).
    pub target_agent_id: String,
    /// Remote **Daemon** `serverId`, or `None` for local subscriptions.
    pub target_server_id: Option<String>,
    /// Whether this subscription's lifecycle is bound to the subscriber's parent.
    pub bound_to_parent: bool,
    /// Last turn ID notified to the subscriber, for deduplication across reconnects.
    pub last_notified_turn_id: Option<String>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last-updated timestamp.
    pub updated_at: String,
}

/// Parameters to insert or update a persistent subscription edge.
#[derive(Debug, Clone)]
pub struct UpsertAgentSubscription {
    /// Local subscribing agent ID.
    pub subscriber_agent_id: String,
    /// Target agent ID.
    pub target_agent_id: String,
    /// Remote daemon `serverId` (`Some` for cross-host subscriptions).
    pub target_server_id: Option<String>,
    /// Whether bound to parent lifecycle.
    pub bound_to_parent: bool,
    /// Optional initial last-notified turn ID.
    pub last_notified_turn_id: Option<String>,
}

/// SQLite-backed store over the `agent_subscriptions` table.
pub struct AgentSubscriptionStore {
    db: Arc<DaemonDatabase>,
}

impl AgentSubscriptionStore {
    /// Creates a store backed by `db`.
    pub fn new(db: Arc<DaemonDatabase>) -> Self {
        Self { db }
    }

    /// Inserts a new edge or updates an existing `(subscriber, target, target_server_id)` edge.
    pub fn upsert(
        &self,
        input: UpsertAgentSubscription,
    ) -> Result<AgentSubscriptionRecord, DatabaseError> {
        let now = now_rfc3339();
        let new_id = format!("asub_{}", Uuid::new_v4().simple());
        let bound_int: i64 = i64::from(input.bound_to_parent);
        let server_key = input.target_server_id.clone().unwrap_or_default();

        let subscriber_agent_id = input.subscriber_agent_id;
        let target_agent_id = input.target_agent_id;
        let target_server_id = input.target_server_id;
        let bound_to_parent = input.bound_to_parent;
        let last_notified_turn_id = input.last_notified_turn_id;

        self.db.write(move |tx| {
            let existing: Option<(String, String, Option<String>)> = tx
                .query_row(
                    "SELECT id, created_at, last_notified_turn_id
                     FROM agent_subscriptions
                     WHERE subscriber_agent_id = ?1
                       AND target_agent_id = ?2
                       AND COALESCE(target_server_id, '') = ?3",
                    params![subscriber_agent_id, target_agent_id, server_key],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;

            let (id, created_at, last_turn) = match existing {
                Some((existing_id, existing_created_at, existing_last_turn)) => {
                    let merged_turn = last_notified_turn_id.or(existing_last_turn);
                    tx.execute(
                        "UPDATE agent_subscriptions
                         SET bound_to_parent = ?1,
                             last_notified_turn_id = ?2,
                             updated_at = ?3
                         WHERE id = ?4",
                        params![bound_int, merged_turn, now, existing_id],
                    )?;
                    (existing_id, existing_created_at, merged_turn)
                }
                None => {
                    tx.execute(
                        "INSERT INTO agent_subscriptions (
                             id, subscriber_agent_id, target_agent_id, target_server_id,
                             bound_to_parent, last_notified_turn_id, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            new_id,
                            subscriber_agent_id,
                            target_agent_id,
                            target_server_id,
                            bound_int,
                            last_notified_turn_id,
                            now,
                            now,
                        ],
                    )?;
                    (new_id, now.clone(), last_notified_turn_id)
                }
            };

            Ok(AgentSubscriptionRecord {
                id,
                subscriber_agent_id,
                target_agent_id,
                target_server_id,
                bound_to_parent,
                last_notified_turn_id: last_turn,
                created_at,
                updated_at: now,
            })
        })
    }

    /// Returns a single subscription by ID, if present.
    pub fn get(&self, id: &str) -> Result<Option<AgentSubscriptionRecord>, DatabaseError> {
        self.db.read(|conn| {
            conn.query_row(
                "SELECT id, subscriber_agent_id, target_agent_id, target_server_id,
                        bound_to_parent, last_notified_turn_id, created_at, updated_at
                 FROM agent_subscriptions WHERE id = ?1",
                params![id],
                row_to_record,
            )
            .optional()
            .map_err(DatabaseError::from)
        })
    }

    /// Lists all persisted subscription rows.
    pub fn list_all(&self) -> Result<Vec<AgentSubscriptionRecord>, DatabaseError> {
        self.db.read(|conn| collect_rows(conn, None))
    }

    /// Lists all cross-host subscription rows (`target_server_id IS NOT NULL`).
    pub fn list_remote(&self) -> Result<Vec<AgentSubscriptionRecord>, DatabaseError> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, subscriber_agent_id, target_agent_id, target_server_id,
                        bound_to_parent, last_notified_turn_id, created_at, updated_at
                 FROM agent_subscriptions
                 WHERE target_server_id IS NOT NULL
                 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = stmt
                .query_map([], row_to_record)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Lists all cross-host subscriptions targeting `target_server_id`.
    pub fn list_for_server(
        &self,
        target_server_id: &str,
    ) -> Result<Vec<AgentSubscriptionRecord>, DatabaseError> {
        self.db
            .read(|conn| collect_rows(conn, Some(target_server_id)))
    }

    /// Lists all subscriptions owned by `subscriber_agent_id`.
    pub fn list_for_subscriber(
        &self,
        subscriber_agent_id: &str,
    ) -> Result<Vec<AgentSubscriptionRecord>, DatabaseError> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, subscriber_agent_id, target_agent_id, target_server_id,
                        bound_to_parent, last_notified_turn_id, created_at, updated_at
                 FROM agent_subscriptions
                 WHERE subscriber_agent_id = ?1
                 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = stmt
                .query_map(params![subscriber_agent_id], row_to_record)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Records the latest notified turn ID for an existing subscription.
    pub fn update_last_notified_turn(
        &self,
        id: &str,
        turn_id: &str,
    ) -> Result<bool, DatabaseError> {
        let now = now_rfc3339();
        let id = id.to_owned();
        let turn_id = turn_id.to_owned();
        self.db.write(move |tx| {
            let changed = tx.execute(
                "UPDATE agent_subscriptions
                 SET last_notified_turn_id = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![turn_id, now, id],
            )?;
            Ok(changed > 0)
        })
    }

    /// Deletes a single subscription by ID.
    pub fn delete(&self, id: &str) -> Result<bool, DatabaseError> {
        let id = id.to_owned();
        self.db.write(move |tx| {
            let changed =
                tx.execute("DELETE FROM agent_subscriptions WHERE id = ?1", params![id])?;
            Ok(changed > 0)
        })
    }

    /// Deletes all subscriptions targeting a removed remote host (`target_server_id`).
    pub fn delete_for_server(&self, target_server_id: &str) -> Result<usize, DatabaseError> {
        let target_server_id = target_server_id.to_owned();
        self.db.write(move |tx| {
            let changed = tx.execute(
                "DELETE FROM agent_subscriptions WHERE target_server_id = ?1",
                params![target_server_id],
            )?;
            Ok(changed)
        })
    }

    /// Deletes all subscriptions targeting a confirmed archived/deleted remote agent.
    pub fn delete_for_target(
        &self,
        target_agent_id: &str,
        target_server_id: Option<&str>,
    ) -> Result<usize, DatabaseError> {
        let target_agent_id = target_agent_id.to_owned();
        let server_key = target_server_id.unwrap_or_default().to_owned();
        self.db.write(move |tx| {
            let changed = tx.execute(
                "DELETE FROM agent_subscriptions
                 WHERE target_agent_id = ?1
                   AND COALESCE(target_server_id, '') = ?2",
                params![target_agent_id, server_key],
            )?;
            Ok(changed)
        })
    }
}

fn collect_rows(
    conn: &Connection,
    target_server_id: Option<&str>,
) -> Result<Vec<AgentSubscriptionRecord>, DatabaseError> {
    if let Some(server_id) = target_server_id {
        let mut stmt = conn.prepare(
            "SELECT id, subscriber_agent_id, target_agent_id, target_server_id,
                    bound_to_parent, last_notified_turn_id, created_at, updated_at
             FROM agent_subscriptions
             WHERE target_server_id = ?1
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![server_id], row_to_record)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, subscriber_agent_id, target_agent_id, target_server_id,
                    bound_to_parent, last_notified_turn_id, created_at, updated_at
             FROM agent_subscriptions
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], row_to_record)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentSubscriptionRecord> {
    let bound_int: i64 = row.get(4)?;
    Ok(AgentSubscriptionRecord {
        id: row.get(0)?,
        subscriber_agent_id: row.get(1)?,
        target_agent_id: row.get(2)?,
        target_server_id: row.get(3)?,
        bound_to_parent: bound_int != 0,
        last_notified_turn_id: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn agent_subscriptions_persist_across_reopen_and_enforce_edge_uniqueness() {
        let tmp = TempDir::new().expect("temp dir");
        let db_path = tmp.path().join("lyrel.db");

        let original = {
            let db = Arc::new(DaemonDatabase::open(&db_path).expect("open db"));
            let store = AgentSubscriptionStore::new(Arc::clone(&db));
            let rec = store
                .upsert(UpsertAgentSubscription {
                    subscriber_agent_id: "agt_parent".to_owned(),
                    target_agent_id: "agt_remote_child".to_owned(),
                    target_server_id: Some("srv_b".to_owned()),
                    bound_to_parent: true,
                    last_notified_turn_id: Some("turn_1".to_owned()),
                })
                .expect("upsert");

            // Upserting the same edge updates in place without duplicating.
            let updated = store
                .upsert(UpsertAgentSubscription {
                    subscriber_agent_id: "agt_parent".to_owned(),
                    target_agent_id: "agt_remote_child".to_owned(),
                    target_server_id: Some("srv_b".to_owned()),
                    bound_to_parent: false,
                    last_notified_turn_id: None,
                })
                .expect("upsert update");
            assert_eq!(updated.id, rec.id);
            assert!(!updated.bound_to_parent);
            // Preserves previous last_notified_turn_id when omitted on upsert.
            assert_eq!(updated.last_notified_turn_id.as_deref(), Some("turn_1"));

            // Also insert a local subscription to verify list_remote filters properly.
            store
                .upsert(UpsertAgentSubscription {
                    subscriber_agent_id: "agt_parent".to_owned(),
                    target_agent_id: "agt_local_child".to_owned(),
                    target_server_id: None,
                    bound_to_parent: true,
                    last_notified_turn_id: None,
                })
                .expect("upsert local");

            assert!(
                store
                    .update_last_notified_turn(&rec.id, "turn_2")
                    .expect("turn")
            );
            rec
        };

        // Reopen database cleanly to simulate full daemon restart.
        let db2 = Arc::new(DaemonDatabase::open(&db_path).expect("reopen db"));
        let store2 = AgentSubscriptionStore::new(Arc::clone(&db2));
        let remote = store2.list_remote().expect("list remote");
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].id, original.id);
        assert_eq!(remote[0].target_server_id.as_deref(), Some("srv_b"));
        assert_eq!(remote[0].last_notified_turn_id.as_deref(), Some("turn_2"));

        assert_eq!(store2.list_for_server("srv_b").expect("for srv_b").len(), 1);
        assert_eq!(
            store2
                .list_for_subscriber("agt_parent")
                .expect("for sub")
                .len(),
            2
        );

        // Removing target server deletes only cross-host rows for that server.
        assert_eq!(store2.delete_for_server("srv_b").expect("delete server"), 1);
        assert!(store2.list_remote().expect("empty remote").is_empty());
        assert_eq!(store2.list_all().expect("local stays").len(), 1);

        // Delete local target explicitly.
        assert_eq!(
            store2
                .delete_for_target("agt_local_child", None)
                .expect("delete local"),
            1
        );
        assert!(store2.list_all().expect("all empty").is_empty());
    }
}
