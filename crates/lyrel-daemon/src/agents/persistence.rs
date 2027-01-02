//! SQLite persistence, queries, status updates, and directory sync projection for agents.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use rusqlite::params;
use serde_json::Value;

use super::manager::{AgentManager, now_iso};
use super::model::{
    AgentManagerError, AgentManagerEvent, AgentPersistenceHandle, AgentRecord, AgentStatus,
    normalize_provider_id,
};
use crate::database::DaemonDatabase;
use crate::directory_sync::BackgroundVisibility;

impl AgentManager {
    /// Lists agents applying fixed Background agent visibility rules.
    /// Hidden background agents are excluded from default discovery unless `include_background` is true.
    pub fn list_agents(
        &self,
        include_background: bool,
        include_internal: bool,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT record_json FROM agents WHERE archived_at IS NULL ORDER BY updated_at DESC",
            )?;
            let items: Vec<AgentRecord> = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .filter_map(|s| serde_json::from_str::<AgentRecord>(&s).ok())
                .filter(|a| include_background || !a.background)
                .filter(|a| include_internal || !a.internal)
                .collect();
            Ok(items)
        })?)
    }

    /// Lists archived agents.
    pub fn list_archived(
        &self,
        limit: usize,
        include_background: bool,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Self::query_archived_in_db(&self.db, Some(limit), include_background)
    }

    /// Lists all persisted archived agents from `db` without a head limit.
    pub fn list_all_archived_in_db(
        db: &DaemonDatabase,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Self::query_archived_in_db(db, None, true)
    }

    pub(super) fn query_archived_in_db(
        db: &DaemonDatabase,
        limit: Option<usize>,
        include_background: bool,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Ok(db.read(|conn| {
            let sql = if limit.is_some() {
                "SELECT record_json FROM agents
                 WHERE archived_at IS NOT NULL
                 ORDER BY archived_at DESC, id ASC
                 LIMIT ?1"
            } else {
                "SELECT record_json FROM agents
                 WHERE archived_at IS NOT NULL
                 ORDER BY archived_at DESC, id ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let mut items = Vec::new();
            if let Some(limit) = limit {
                let mut rows = stmt.query(params![limit as i64])?;
                while let Some(row) = rows.next()? {
                    if let Ok(raw) = row.get::<_, String>(0)
                        && let Ok(record) = serde_json::from_str::<AgentRecord>(&raw)
                        && (include_background || !record.background)
                    {
                        items.push(record);
                    }
                }
            } else {
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    if let Ok(raw) = row.get::<_, String>(0)
                        && let Ok(record) = serde_json::from_str::<AgentRecord>(&raw)
                        && (include_background || !record.background)
                    {
                        items.push(record);
                    }
                }
            }
            Ok(items)
        })?)
    }

    /// Fetches a single agent by ID (always addressable even if `background == true`).
    pub fn get_agent(&self, agent_id: &str) -> Result<Option<AgentRecord>, AgentManagerError> {
        let aid = agent_id.to_owned();
        Ok(self.db.read(|conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT record_json FROM agents WHERE id = ?1",
                    params![aid],
                    |r| r.get(0),
                )
                .ok();
            Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
        })?)
    }

    /// Returns active runtime status if live, or persisted status otherwise.
    pub fn runtime_status(&self, agent_id: &str) -> Option<AgentStatus> {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| rt.session.status())
    }

    /// Returns the set of `(canonical_provider, session_id_or_handle)` pairs already owned
    /// by non-archived Lyrel agents so import listing can deduplicate and count them.
    pub fn imported_provider_handles(
        &self,
    ) -> Result<HashSet<(String, String)>, AgentManagerError> {
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT a.provider, ps.session_id, a.id
                 FROM agents a
                 LEFT JOIN agent_provider_sessions ps
                   ON ps.agent_id = a.id
                 WHERE a.archived_at IS NULL",
            )?;
            let mut handles = HashSet::new();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let provider: String = row.get(0)?;
                let canon_provider = normalize_provider_id(&provider).to_owned();
                let agent_id: String = row.get(2)?;
                handles.insert((canon_provider.clone(), agent_id));
                if let Ok(Some(sid)) = row.get::<_, Option<String>>(1)
                    && !sid.trim().is_empty()
                {
                    handles.insert((canon_provider, sid));
                }
            }
            Ok(handles)
        })?)
    }

    pub(super) fn persist_live_session_handle(&self, agent_id: &str) {
        let session = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| Arc::clone(&rt.session));
        if let Some(session) = session
            && let Some(persisted) = session.describe_persistence()
        {
            let _ = self.save_persistence_handle(agent_id, &persisted);
        }
    }

    pub(super) fn update_status(
        &self,
        agent_id: &str,
        status: AgentStatus,
    ) -> Result<(), AgentManagerError> {
        let Some(mut record) = self.get_agent(agent_id)? else {
            return Ok(());
        };
        if record.status != status {
            record.status = status;
            let now = now_iso();
            record.updated_at = now.clone();
            record.last_activity_at = Some(now);
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentStatus {
                agent_id: agent_id.to_owned(),
                status,
            });
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record),
            });
        }
        Ok(())
    }

    pub(super) fn save_agent_record(&self, record: &AgentRecord) -> Result<(), AgentManagerError> {
        let json_str = serde_json::to_string(record)
            .map_err(|e| AgentManagerError::Serialization(e.to_string()))?;
        let r = record.clone();
        let owner_daemon_id = self.config.owner_daemon_id.clone();
        let owner_execution_id = self.config.owner_execution_id.clone();
        self.db.write(move |tx| {
            tx.execute(
                "INSERT INTO agents (
                   id, provider, cwd, workspace_id, title, last_status, internal, background,
                   owner_daemon_id, owner_execution_id, created_at, updated_at,
                   last_activity_at, last_user_message_at, archived_at, record_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT (id) DO UPDATE SET
                   provider = excluded.provider,
                   cwd = excluded.cwd,
                   workspace_id = excluded.workspace_id,
                   title = excluded.title,
                   last_status = excluded.last_status,
                   internal = excluded.internal,
                   background = excluded.background,
                   updated_at = excluded.updated_at,
                   last_activity_at = excluded.last_activity_at,
                   last_user_message_at = excluded.last_user_message_at,
                   archived_at = excluded.archived_at,
                   record_json = excluded.record_json",
                params![
                    r.id,
                    r.provider,
                    r.cwd,
                    r.workspace_id,
                    r.title,
                    r.status.as_str(),
                    i64::from(r.internal),
                    i64::from(r.background),
                    owner_daemon_id,
                    owner_execution_id,
                    r.created_at,
                    r.updated_at,
                    r.last_activity_at,
                    r.last_user_message_at,
                    r.archived_at,
                    json_str,
                ],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn save_persistence_handle(
        &self,
        agent_id: &str,
        handle: &AgentPersistenceHandle,
    ) -> Result<(), AgentManagerError> {
        let aid = agent_id.to_owned();
        let h = handle.clone();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_provider_sessions SET is_current = 0 WHERE agent_id = ?1",
                params![aid],
            )?;
            tx.execute(
                "INSERT INTO agent_provider_sessions (agent_id, provider, session_id, is_current, is_session_id)
                 VALUES (?1, ?2, ?3, 1, ?4)
                 ON CONFLICT (agent_id, provider, session_id, is_current)
                 DO UPDATE SET is_session_id = excluded.is_session_id",
                params![aid, h.provider, h.session_id, i64::from(h.is_session_id)],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn load_current_persistence_handle(
        &self,
        agent_id: &str,
    ) -> Result<Option<AgentPersistenceHandle>, AgentManagerError> {
        let aid = agent_id.to_owned();
        Ok(self.db.read(|conn| {
            let row: Option<(String, String, i64)> = conn
                .query_row(
                    "SELECT provider, session_id, is_session_id
                     FROM agent_provider_sessions
                     WHERE agent_id = ?1 AND is_current = 1
                     LIMIT 1",
                    params![aid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            Ok(
                row.map(|(provider, session_id, is_sid)| AgentPersistenceHandle {
                    provider,
                    session_id,
                    is_session_id: is_sid != 0,
                    metadata: BTreeMap::new(),
                }),
            )
        })?)
    }

    pub(super) fn sync_agent_directory_entry(&self, record: &AgentRecord) {
        if let Ok(all) = self.list_agents(false, false) {
            let snap: Vec<Value> = all
                .into_iter()
                .filter_map(|a| serde_json::to_value(a).ok())
                .collect();
            let _ = self.directory_sync.synchronize_agents(
                &snap,
                None,
                None,
                BackgroundVisibility::Exclude,
            );
        }
        let _ = record;
    }
}
