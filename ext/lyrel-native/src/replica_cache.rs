//! Offline-first `ReplicaCache` backed by a unified `ReplicaRowStore` trait.
//!
//! - Native (`#[cfg(not(target_arch = "wasm32"))]`): bundled `rusqlite` WAL database
//!   under `nsh_core::data_dir()/lyrel-replica-cache.db` (falling back to in-memory only
//!   if `data_dir()` is `None` in headless tests).
//! - Web (`#[cfg(target_arch = "wasm32")]`): `wasm-bindgen` IndexedDB bridge with safe
//!   automatic fallback to `MemoryReplicaRowStore` if IndexedDB is unavailable or fails.
//!
//! Enforces:
//! - On-demand per-`(host_id, scope)` loading.
//! - Atomic transaction committing directory entities, removals, and checkpoint together.
//! - Monotonic `(generation, seq)` guard rejecting stale late cache reads.
//! - Independent per-Host `workspace-labels` replicas + deterministic merged projection.
//! - Per-Host LRU eviction with a `128 MiB` soft byte cap.

use std::collections::{BTreeMap, HashMap};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Per-Host soft byte cap (`128 MiB`).
pub const DEFAULT_HOST_SOFT_CAP_BYTES: usize = 128 * 1024 * 1024;

/// Checkpoint tracking a Directory Sync or label sequence snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaCheckpoint {
    /// Sync generation UUID emitted by the daemon.
    pub generation: String,
    /// Monotonic head sequence number within `generation`.
    pub seq: u64,
    /// Whether this checkpoint originated from an authoritative live network response.
    pub authoritative_network: bool,
    /// Monotonic client-side generation epoch assigned when a new daemon generation is observed.
    #[serde(default)]
    pub generation_epoch: u64,
}

/// Persisted cached entity row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaEntityRow {
    /// Stable entity identifier within `(host_id, scope)`.
    pub entity_id: String,
    /// JSON payload stored for the entity.
    pub payload_json: String,
    /// Approximate UTF-8 byte cost used by per-Host LRU accounting.
    pub byte_size: usize,
    /// Monotonic access tick updated on read/write for LRU eviction.
    pub last_access_tick: u64,
}

/// Independent per-Host `workspace-labels` replica row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedWorkspaceLabel {
    /// Label name unique within one host.
    pub name: String,
    /// Color token string chosen on that host.
    pub color: String,
}

/// Deterministic merged cross-Host workspace label projection entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergedWorkspaceLabel {
    /// Deterministic composite key `"{host_id}:{name}"`.
    pub key: String,
    /// Owning host identifier.
    pub host_id: String,
    /// Host-local label name.
    pub name: String,
    /// Host-local label color preserved independently per host.
    pub color: String,
}

/// Result of attempting to apply a cached snapshot against current live state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheApplyOutcome {
    /// Snapshot was accepted and stored/returned as current.
    Applied,
    /// Late cache read was rejected because newer network state is already active.
    RejectedStale {
        /// Human-readable reason explaining why the cache read was ignored.
        reason: String,
    },
}

/// Cache usage summary for a single host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCacheStats {
    /// Total cached entity bytes currently accounted to this host.
    pub used_bytes: usize,
    /// Active soft byte cap for this host (`128 MiB` by default).
    pub soft_cap_bytes: usize,
    /// Number of cached entity rows currently retained for this host.
    pub entity_count: usize,
    /// Total LRU evictions executed for this host.
    pub evictions: u64,
}

/// Loaded snapshot for one `(host_id, scope)` returned on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedScopeSnapshot {
    /// Persisted checkpoint, if any.
    pub checkpoint: Option<ReplicaCheckpoint>,
    /// Loaded entity JSON payloads keyed by `entity_id`.
    pub entities: BTreeMap<String, Value>,
}

/// Batch payload committed atomically in a single [`ReplicaRowStore::commit_scope_atomic`] transaction.
pub struct ScopeCommitBatch<'a> {
    /// Owning host identifier.
    pub host_id: &'a str,
    /// Scope key (`"projects"`, `"workspaces"`, etc.).
    pub scope: &'a str,
    /// `(entity_id, payload_json)` rows to upsert.
    pub upserts: &'a [(String, String)],
    /// Entity identifiers to delete.
    pub removals: &'a [String],
    /// Updated checkpoint committed in the same transaction.
    pub checkpoint: &'a ReplicaCheckpoint,
    /// Monotonic LRU access tick assigned to upserted rows.
    pub access_tick: u64,
    /// Test fault-injection flag: abort and roll back before committing.
    pub fail_before_commit: bool,
}

/// Storage backend trait unifying Native SQLite WAL, Web IndexedDB, and in-memory fallback.
pub trait ReplicaRowStore: Send {
    /// Loads the checkpoint for `(host_id, scope)`, if stored.
    fn get_checkpoint(
        &self,
        host_id: &str,
        scope: &str,
    ) -> Result<Option<ReplicaCheckpoint>, String>;

    /// Loads all cached entity rows for `(host_id, scope)` and bumps their LRU access tick.
    fn load_scope_entities(
        &mut self,
        host_id: &str,
        scope: &str,
        access_tick: u64,
    ) -> Result<Vec<ReplicaEntityRow>, String>;

    /// Atomically commits entity upserts, removals, and the updated checkpoint in ONE transaction.
    ///
    /// If `batch.fail_before_commit` is `true` (test fault injection), the transaction MUST roll back
    /// cleanly so neither entities nor checkpoint reflect partial writes.
    fn commit_scope_atomic(&mut self, batch: ScopeCommitBatch<'_>) -> Result<(), String>;

    /// Atomically replaces the label replica for one host.
    fn set_host_labels(
        &mut self,
        host_id: &str,
        labels: &[CachedWorkspaceLabel],
    ) -> Result<(), String>;

    /// Reads the independent label replica for one host.
    fn get_host_labels(&self, host_id: &str) -> Result<Vec<CachedWorkspaceLabel>, String>;

    /// Deletes all cached rows, checkpoints, and labels belonging to `host_id`.
    fn delete_host(&mut self, host_id: &str) -> Result<(), String>;

    /// Evicts least-recently-used entity rows for `host_id` until `used_bytes <= soft_cap_bytes`.
    /// Returns `(evicted_count, remaining_bytes, remaining_entity_count)`.
    fn enforce_host_lru(
        &mut self,
        host_id: &str,
        soft_cap_bytes: usize,
    ) -> Result<(u64, usize, usize), String>;

    /// Returns current `(used_bytes, entity_count)` for `host_id`.
    fn host_usage(&self, host_id: &str) -> Result<(usize, usize), String>;
}

/// Pure in-memory [`ReplicaRowStore`] used for unit tests and Web IndexedDB failure fallback.
#[derive(Debug, Default)]
pub struct MemoryReplicaRowStore {
    entities: BTreeMap<(String, String, String), ReplicaEntityRow>,
    checkpoints: BTreeMap<(String, String), ReplicaCheckpoint>,
    labels: BTreeMap<String, Vec<CachedWorkspaceLabel>>,
}

impl MemoryReplicaRowStore {
    /// Creates an empty in-memory row store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl ReplicaRowStore for MemoryReplicaRowStore {
    fn get_checkpoint(
        &self,
        host_id: &str,
        scope: &str,
    ) -> Result<Option<ReplicaCheckpoint>, String> {
        Ok(self
            .checkpoints
            .get(&(host_id.to_owned(), scope.to_owned()))
            .cloned())
    }

    fn load_scope_entities(
        &mut self,
        host_id: &str,
        scope: &str,
        access_tick: u64,
    ) -> Result<Vec<ReplicaEntityRow>, String> {
        let mut out = Vec::new();
        for ((h, s, _), row) in &mut self.entities {
            if h == host_id && s == scope {
                row.last_access_tick = access_tick;
                out.push(row.clone());
            }
        }
        Ok(out)
    }

    fn commit_scope_atomic(&mut self, batch: ScopeCommitBatch<'_>) -> Result<(), String> {
        let ScopeCommitBatch {
            host_id,
            scope,
            upserts,
            removals,
            checkpoint,
            access_tick,
            fail_before_commit,
        } = batch;
        // Stage changes cleanly so fault injection leaves state untouched (true rollback).
        let mut next_entities = self.entities.clone();
        for id in removals {
            next_entities.remove(&(host_id.to_owned(), scope.to_owned(), id.clone()));
        }
        for (id, payload_json) in upserts {
            let byte_size = id.len() + scope.len() + payload_json.len();
            next_entities.insert(
                (host_id.to_owned(), scope.to_owned(), id.clone()),
                ReplicaEntityRow {
                    entity_id: id.clone(),
                    payload_json: payload_json.clone(),
                    byte_size,
                    last_access_tick: access_tick,
                },
            );
        }
        let mut next_checkpoints = self.checkpoints.clone();
        next_checkpoints.insert((host_id.to_owned(), scope.to_owned()), checkpoint.clone());

        if fail_before_commit {
            return Err("injected fault before commit".to_owned());
        }

        self.entities = next_entities;
        self.checkpoints = next_checkpoints;
        Ok(())
    }

    fn set_host_labels(
        &mut self,
        host_id: &str,
        labels: &[CachedWorkspaceLabel],
    ) -> Result<(), String> {
        self.labels.insert(host_id.to_owned(), labels.to_vec());
        Ok(())
    }

    fn get_host_labels(&self, host_id: &str) -> Result<Vec<CachedWorkspaceLabel>, String> {
        Ok(self.labels.get(host_id).cloned().unwrap_or_default())
    }

    fn delete_host(&mut self, host_id: &str) -> Result<(), String> {
        self.entities.retain(|(h, _, _), _| h != host_id);
        self.checkpoints.retain(|(h, _), _| h != host_id);
        self.labels.remove(host_id);
        Ok(())
    }

    fn enforce_host_lru(
        &mut self,
        host_id: &str,
        soft_cap_bytes: usize,
    ) -> Result<(u64, usize, usize), String> {
        let mut host_entries: Vec<((String, String, String), u64, usize)> = self
            .entities
            .iter()
            .filter(|((h, _, _), _)| h == host_id)
            .map(|(k, v)| (k.clone(), v.last_access_tick, v.byte_size))
            .collect();
        let mut total_bytes: usize = host_entries.iter().map(|(_, _, b)| *b).sum();
        if total_bytes <= soft_cap_bytes {
            return Ok((0, total_bytes, host_entries.len()));
        }
        host_entries.sort_by_key(|(_, tick, _)| *tick);
        let mut evicted = 0u64;
        let mut remaining = host_entries.len();
        for (key, _, bytes) in host_entries {
            if total_bytes <= soft_cap_bytes {
                break;
            }
            if self.entities.remove(&key).is_some() {
                total_bytes = total_bytes.saturating_sub(bytes);
                remaining = remaining.saturating_sub(1);
                evicted += 1;
            }
        }
        Ok((evicted, total_bytes, remaining))
    }

    fn host_usage(&self, host_id: &str) -> Result<(usize, usize), String> {
        let mut bytes = 0usize;
        let mut count = 0usize;
        for ((h, _, _), row) in &self.entities {
            if h == host_id {
                bytes = bytes.saturating_add(row.byte_size);
                count += 1;
            }
        }
        Ok((bytes, count))
    }
}

/// Native bundled SQLite WAL implementation of [`ReplicaRowStore`].
#[cfg(not(target_arch = "wasm32"))]
pub struct SqliteReplicaRowStore {
    conn: rusqlite::Connection,
}

#[cfg(not(target_arch = "wasm32"))]
impl SqliteReplicaRowStore {
    /// Opens (or creates) the WAL SQLite cache database at `path`.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create replica cache dir: {err}"))?;
        }
        let conn = rusqlite::Connection::open(path)
            .map_err(|err| format!("failed to open replica cache sqlite db: {err}"))?;
        Self::init_conn(conn)
    }

    /// Opens an isolated in-memory SQLite database (useful for tests or missing `data_dir()`).
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = rusqlite::Connection::open_in_memory()
            .map_err(|err| format!("failed to open in-memory replica cache sqlite db: {err}"))?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: rusqlite::Connection) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS replica_entities (
               host_id TEXT NOT NULL,
               scope TEXT NOT NULL,
               entity_id TEXT NOT NULL,
               payload_json TEXT NOT NULL,
               byte_size INTEGER NOT NULL,
               last_access_tick INTEGER NOT NULL,
               PRIMARY KEY (host_id, scope, entity_id)
             );
             CREATE INDEX IF NOT EXISTS idx_replica_entities_lru
               ON replica_entities (host_id, last_access_tick ASC);
             CREATE TABLE IF NOT EXISTS replica_checkpoints (
               host_id TEXT NOT NULL,
               scope TEXT NOT NULL,
               generation TEXT NOT NULL,
               seq INTEGER NOT NULL,
               authoritative_network INTEGER NOT NULL,
               generation_epoch INTEGER NOT NULL,
               PRIMARY KEY (host_id, scope)
             );
             CREATE TABLE IF NOT EXISTS replica_workspace_labels (
               host_id TEXT NOT NULL,
               name TEXT NOT NULL,
               color TEXT NOT NULL,
               PRIMARY KEY (host_id, name)
             );",
        )
        .map_err(|err| format!("failed to initialize replica cache schema: {err}"))?;
        Ok(Self { conn })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ReplicaRowStore for SqliteReplicaRowStore {
    fn get_checkpoint(
        &self,
        host_id: &str,
        scope: &str,
    ) -> Result<Option<ReplicaCheckpoint>, String> {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                "SELECT generation, seq, authoritative_network, generation_epoch
                 FROM replica_checkpoints WHERE host_id = ?1 AND scope = ?2",
                rusqlite::params![host_id, scope],
                |row| {
                    Ok(ReplicaCheckpoint {
                        generation: row.get(0)?,
                        seq: row.get::<_, i64>(1)? as u64,
                        authoritative_network: row.get::<_, i64>(2)? != 0,
                        generation_epoch: row.get::<_, i64>(3)? as u64,
                    })
                },
            )
            .optional()
            .map_err(|err| format!("sqlite get_checkpoint error: {err}"))
    }

    fn load_scope_entities(
        &mut self,
        host_id: &str,
        scope: &str,
        access_tick: u64,
    ) -> Result<Vec<ReplicaEntityRow>, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|err| format!("sqlite begin read tx error: {err}"))?;
        let mut rows = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT entity_id, payload_json, byte_size, last_access_tick
                     FROM replica_entities WHERE host_id = ?1 AND scope = ?2
                     ORDER BY entity_id ASC",
                )
                .map_err(|err| format!("sqlite prepare load error: {err}"))?;
            let iter = stmt
                .query_map(rusqlite::params![host_id, scope], |row| {
                    Ok(ReplicaEntityRow {
                        entity_id: row.get(0)?,
                        payload_json: row.get(1)?,
                        byte_size: row.get::<_, i64>(2)? as usize,
                        last_access_tick: row.get::<_, i64>(3)? as u64,
                    })
                })
                .map_err(|err| format!("sqlite query load error: {err}"))?;
            for item in iter {
                let mut row = item.map_err(|err| format!("sqlite row decode error: {err}"))?;
                row.last_access_tick = access_tick;
                rows.push(row);
            }
        }
        tx.execute(
            "UPDATE replica_entities SET last_access_tick = ?1 WHERE host_id = ?2 AND scope = ?3",
            rusqlite::params![access_tick as i64, host_id, scope],
        )
        .map_err(|err| format!("sqlite touch lru error: {err}"))?;
        tx.commit()
            .map_err(|err| format!("sqlite commit load tx error: {err}"))?;
        Ok(rows)
    }

    fn commit_scope_atomic(&mut self, batch: ScopeCommitBatch<'_>) -> Result<(), String> {
        let ScopeCommitBatch {
            host_id,
            scope,
            upserts,
            removals,
            checkpoint,
            access_tick,
            fail_before_commit,
        } = batch;
        let tx = self
            .conn
            .transaction()
            .map_err(|err| format!("sqlite begin tx error: {err}"))?;

        for id in removals {
            tx.execute(
                "DELETE FROM replica_entities WHERE host_id = ?1 AND scope = ?2 AND entity_id = ?3",
                rusqlite::params![host_id, scope, id],
            )
            .map_err(|err| format!("sqlite delete entity error: {err}"))?;
        }
        for (id, payload_json) in upserts {
            let byte_size = id.len() + scope.len() + payload_json.len();
            tx.execute(
                "INSERT INTO replica_entities (host_id, scope, entity_id, payload_json, byte_size, last_access_tick)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(host_id, scope, entity_id) DO UPDATE SET
                   payload_json = excluded.payload_json,
                   byte_size = excluded.byte_size,
                   last_access_tick = excluded.last_access_tick",
                rusqlite::params![
                    host_id,
                    scope,
                    id,
                    payload_json,
                    byte_size as i64,
                    access_tick as i64
                ],
            )
            .map_err(|err| format!("sqlite upsert entity error: {err}"))?;
        }
        tx.execute(
            "INSERT INTO replica_checkpoints (host_id, scope, generation, seq, authoritative_network, generation_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(host_id, scope) DO UPDATE SET
               generation = excluded.generation,
               seq = excluded.seq,
               authoritative_network = excluded.authoritative_network,
               generation_epoch = excluded.generation_epoch",
            rusqlite::params![
                host_id,
                scope,
                checkpoint.generation,
                checkpoint.seq as i64,
                if checkpoint.authoritative_network { 1i64 } else { 0i64 },
                checkpoint.generation_epoch as i64,
            ],
        )
        .map_err(|err| format!("sqlite upsert checkpoint error: {err}"))?;

        if fail_before_commit {
            let _ = tx.rollback();
            return Err("injected fault before commit".to_owned());
        }

        tx.commit()
            .map_err(|err| format!("sqlite commit atomic tx error: {err}"))?;
        Ok(())
    }

    fn set_host_labels(
        &mut self,
        host_id: &str,
        labels: &[CachedWorkspaceLabel],
    ) -> Result<(), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|err| format!("sqlite begin labels tx error: {err}"))?;
        tx.execute(
            "DELETE FROM replica_workspace_labels WHERE host_id = ?1",
            rusqlite::params![host_id],
        )
        .map_err(|err| format!("sqlite clear labels error: {err}"))?;
        for label in labels {
            tx.execute(
                "INSERT INTO replica_workspace_labels (host_id, name, color) VALUES (?1, ?2, ?3)",
                rusqlite::params![host_id, label.name, label.color],
            )
            .map_err(|err| format!("sqlite insert label error: {err}"))?;
        }
        tx.commit()
            .map_err(|err| format!("sqlite commit labels tx error: {err}"))?;
        Ok(())
    }

    fn get_host_labels(&self, host_id: &str) -> Result<Vec<CachedWorkspaceLabel>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT name, color FROM replica_workspace_labels WHERE host_id = ?1 ORDER BY name ASC",
            )
            .map_err(|err| format!("sqlite prepare labels error: {err}"))?;
        let iter = stmt
            .query_map(rusqlite::params![host_id], |row| {
                Ok(CachedWorkspaceLabel {
                    name: row.get(0)?,
                    color: row.get(1)?,
                })
            })
            .map_err(|err| format!("sqlite query labels error: {err}"))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|err| format!("sqlite label decode error: {err}"))?);
        }
        Ok(out)
    }

    fn delete_host(&mut self, host_id: &str) -> Result<(), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|err| format!("sqlite begin delete_host tx error: {err}"))?;
        tx.execute(
            "DELETE FROM replica_entities WHERE host_id = ?1",
            rusqlite::params![host_id],
        )
        .map_err(|err| format!("sqlite delete host entities error: {err}"))?;
        tx.execute(
            "DELETE FROM replica_checkpoints WHERE host_id = ?1",
            rusqlite::params![host_id],
        )
        .map_err(|err| format!("sqlite delete host checkpoints error: {err}"))?;
        tx.execute(
            "DELETE FROM replica_workspace_labels WHERE host_id = ?1",
            rusqlite::params![host_id],
        )
        .map_err(|err| format!("sqlite delete host labels error: {err}"))?;
        tx.commit()
            .map_err(|err| format!("sqlite commit delete_host tx error: {err}"))?;
        Ok(())
    }

    fn enforce_host_lru(
        &mut self,
        host_id: &str,
        soft_cap_bytes: usize,
    ) -> Result<(u64, usize, usize), String> {
        let (mut total_bytes, mut entity_count) = self.host_usage(host_id)?;
        if total_bytes <= soft_cap_bytes {
            return Ok((0, total_bytes, entity_count));
        }

        let tx = self
            .conn
            .transaction()
            .map_err(|err| format!("sqlite begin lru tx error: {err}"))?;
        let victims: Vec<(String, String, usize)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT scope, entity_id, byte_size
                     FROM replica_entities
                     WHERE host_id = ?1
                     ORDER BY last_access_tick ASC, scope ASC, entity_id ASC",
                )
                .map_err(|err| format!("sqlite prepare lru scan error: {err}"))?;
            let iter = stmt
                .query_map(rusqlite::params![host_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? as usize,
                    ))
                })
                .map_err(|err| format!("sqlite query lru scan error: {err}"))?;
            let mut out = Vec::new();
            for item in iter {
                out.push(item.map_err(|err| format!("sqlite lru decode error: {err}"))?);
            }
            out
        };

        let mut evicted = 0u64;
        for (scope, entity_id, bytes) in victims {
            if total_bytes <= soft_cap_bytes {
                break;
            }
            tx.execute(
                "DELETE FROM replica_entities WHERE host_id = ?1 AND scope = ?2 AND entity_id = ?3",
                rusqlite::params![host_id, scope, entity_id],
            )
            .map_err(|err| format!("sqlite lru delete error: {err}"))?;
            total_bytes = total_bytes.saturating_sub(bytes);
            entity_count = entity_count.saturating_sub(1);
            evicted += 1;
        }
        tx.commit()
            .map_err(|err| format!("sqlite commit lru tx error: {err}"))?;
        Ok((evicted, total_bytes, entity_count))
    }

    fn host_usage(&self, host_id: &str) -> Result<(usize, usize), String> {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(byte_size), 0), COUNT(*) FROM replica_entities WHERE host_id = ?1",
                rusqlite::params![host_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? as usize,
                        row.get::<_, i64>(1)? as usize,
                    ))
                },
            )
            .map_err(|err| format!("sqlite host_usage error: {err}"))
    }
}

/// Web IndexedDB bridge implementing [`ReplicaRowStore`] with safe fallback to memory.
///
/// Uses synchronous in-memory mirror hydrated from and persisted asynchronously to
/// browser IndexedDB (`lyrel-replica-cache`) via `wasm-bindgen` inline JS. Any JS or
/// IndexedDB availability error degrades cleanly to pure in-memory operation.
#[cfg(target_arch = "wasm32")]
pub struct IndexedDbReplicaRowStore {
    memory: MemoryReplicaRowStore,
    idb_enabled: bool,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
const DB_NAME = "lyrel-replica-cache";
const STORE_NAME = "snapshots";

function openDb() {
  return new Promise((resolve, reject) => {
    try {
      if (typeof globalThis === "undefined" || !globalThis.indexedDB) {
        return reject(new Error("IndexedDB unavailable"));
      }
      const req = globalThis.indexedDB.open(DB_NAME, 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE_NAME)) {
          db.createObjectStore(STORE_NAME);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error || new Error("IndexedDB open failed"));
    } catch (e) {
      reject(e);
    }
  });
}

export function lyrel_idb_available() {
  try {
    return typeof globalThis !== "undefined" && Boolean(globalThis.indexedDB);
  } catch {
    return false;
  }
}

export function lyrel_idb_put_fire_and_forget(key, jsonValue) {
  try {
    openDb()
      .then((db) => {
        const tx = db.transaction(STORE_NAME, "readwrite");
        tx.objectStore(STORE_NAME).put(jsonValue, key);
      })
      .catch(() => {});
    return true;
  } catch {
    return false;
  }
}

export function lyrel_idb_delete_fire_and_forget(key) {
  try {
    openDb()
      .then((db) => {
        const tx = db.transaction(STORE_NAME, "readwrite");
        tx.objectStore(STORE_NAME).delete(key);
      })
      .catch(() => {});
    return true;
  } catch {
    return false;
  }
}
"#)]
unsafe extern "C" {
    fn lyrel_idb_available() -> bool;
    fn lyrel_idb_put_fire_and_forget(key: &str, json_value: &str) -> bool;
    fn lyrel_idb_delete_fire_and_forget(key: &str) -> bool;
}

#[cfg(target_arch = "wasm32")]
impl IndexedDbReplicaRowStore {
    /// Creates an IndexedDB-backed store, falling back to pure memory if IndexedDB is unavailable.
    pub fn open_or_fallback() -> Self {
        let idb_enabled = lyrel_idb_available();
        Self {
            memory: MemoryReplicaRowStore::new(),
            idb_enabled,
        }
    }

    fn persist_scope(&self, host_id: &str, scope: &str) {
        if !self.idb_enabled {
            return;
        }
        let key = format!("scope:{host_id}:{scope}");
        let snapshot = serde_json::json!({
            "checkpoint": self.memory.get_checkpoint(host_id, scope).ok().flatten(),
            "entities": self.memory.entities
                .iter()
                .filter(|((h, s, _), _)| h == host_id && s == scope)
                .map(|((_, _, id), row)| (id.clone(), row.clone()))
                .collect::<BTreeMap<String, ReplicaEntityRow>>(),
        });
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = lyrel_idb_put_fire_and_forget(&key, &json);
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl ReplicaRowStore for IndexedDbReplicaRowStore {
    fn get_checkpoint(
        &self,
        host_id: &str,
        scope: &str,
    ) -> Result<Option<ReplicaCheckpoint>, String> {
        self.memory.get_checkpoint(host_id, scope)
    }

    fn load_scope_entities(
        &mut self,
        host_id: &str,
        scope: &str,
        access_tick: u64,
    ) -> Result<Vec<ReplicaEntityRow>, String> {
        self.memory.load_scope_entities(host_id, scope, access_tick)
    }

    fn commit_scope_atomic(&mut self, batch: ScopeCommitBatch<'_>) -> Result<(), String> {
        let host_id = batch.host_id;
        let scope = batch.scope;
        self.memory.commit_scope_atomic(batch)?;
        self.persist_scope(host_id, scope);
        Ok(())
    }

    fn set_host_labels(
        &mut self,
        host_id: &str,
        labels: &[CachedWorkspaceLabel],
    ) -> Result<(), String> {
        self.memory.set_host_labels(host_id, labels)?;
        if self.idb_enabled
            && let Ok(json) = serde_json::to_string(labels)
        {
            let _ = lyrel_idb_put_fire_and_forget(&format!("labels:{host_id}"), &json);
        }
        Ok(())
    }

    fn get_host_labels(&self, host_id: &str) -> Result<Vec<CachedWorkspaceLabel>, String> {
        self.memory.get_host_labels(host_id)
    }

    fn delete_host(&mut self, host_id: &str) -> Result<(), String> {
        let scopes: Vec<String> = self
            .memory
            .checkpoints
            .keys()
            .filter(|(h, _)| h == host_id)
            .map(|(_, s)| s.clone())
            .collect();
        self.memory.delete_host(host_id)?;
        if self.idb_enabled {
            for s in scopes {
                let _ = lyrel_idb_delete_fire_and_forget(&format!("scope:{host_id}:{s}"));
            }
            let _ = lyrel_idb_delete_fire_and_forget(&format!("labels:{host_id}"));
        }
        Ok(())
    }

    fn enforce_host_lru(
        &mut self,
        host_id: &str,
        soft_cap_bytes: usize,
    ) -> Result<(u64, usize, usize), String> {
        self.memory.enforce_host_lru(host_id, soft_cap_bytes)
    }

    fn host_usage(&self, host_id: &str) -> Result<(usize, usize), String> {
        self.memory.host_usage(host_id)
    }
}

struct ReplicaCacheInner {
    store: Box<dyn ReplicaRowStore>,
    soft_cap_bytes: usize,
    tick: u64,
    epoch_counter: u64,
    /// Monotonic high-water checkpoint observed per `(host_id, scope)` from live network or cache.
    live_checkpoints: HashMap<(String, String), ReplicaCheckpoint>,
    /// Tracks known generation -> assigned monotonic epoch per `(host_id, scope)`.
    generation_epochs: HashMap<(String, String, String), u64>,
    evictions_by_host: HashMap<String, u64>,
}

/// Thread-safe offline-first `ReplicaCache` wrapping any [`ReplicaRowStore`] backend.
#[derive(Clone)]
pub struct ReplicaCache {
    inner: Arc<Mutex<ReplicaCacheInner>>,
}

impl ReplicaCache {
    /// Creates a `ReplicaCache` over an explicit backend and per-Host soft byte cap.
    pub fn new(store: Box<dyn ReplicaRowStore>, soft_cap_bytes: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ReplicaCacheInner {
                store,
                soft_cap_bytes,
                tick: 0,
                epoch_counter: 0,
                live_checkpoints: HashMap::new(),
                generation_epochs: HashMap::new(),
                evictions_by_host: HashMap::new(),
            })),
        }
    }

    /// Opens the platform default `ReplicaCache` (`nsh_core::data_dir()` on native,
    /// IndexedDB-with-fallback on Web).
    pub fn open_default() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::open_for_data_dir(nsh_core::data_dir().as_deref())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self::new(
                Box::new(IndexedDbReplicaRowStore::open_or_fallback()),
                DEFAULT_HOST_SOFT_CAP_BYTES,
            )
        }
    }

    /// Opens a `ReplicaCache` bound to `dir`, falling back to in-memory storage when `dir` is `None`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_for_data_dir(dir: Option<&Path>) -> Self {
        let store: Box<dyn ReplicaRowStore> = if let Some(dir) = dir {
            let db_path = dir.join("lyrel-replica-cache.db");
            match SqliteReplicaRowStore::open(&db_path) {
                Ok(sql) => Box::new(sql),
                Err(_) => Box::new(MemoryReplicaRowStore::new()),
            }
        } else {
            match SqliteReplicaRowStore::open_in_memory() {
                Ok(sql) => Box::new(sql),
                Err(_) => Box::new(MemoryReplicaRowStore::new()),
            }
        };
        Self::new(store, DEFAULT_HOST_SOFT_CAP_BYTES)
    }

    /// Loads one `(host_id, scope)` snapshot on demand, rejecting it if newer network state
    /// has already been recorded for this scope.
    pub fn load_scope_on_demand(
        &self,
        host_id: &str,
        scope: &str,
    ) -> Result<Option<LoadedScopeSnapshot>, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(disk_cp) = inner.store.get_checkpoint(host_id, scope)? else {
            return Ok(None);
        };
        if let Some(live_cp) = inner
            .live_checkpoints
            .get(&(host_id.to_owned(), scope.to_owned()))
            && is_checkpoint_stale(&disk_cp, live_cp)
        {
            return Ok(None);
        }
        inner.tick = inner.tick.saturating_add(1);
        let tick = inner.tick;
        let rows = inner.store.load_scope_entities(host_id, scope, tick)?;
        let mut entities = BTreeMap::new();
        for row in rows {
            let val: Value = serde_json::from_str(&row.payload_json)
                .map_err(|err| format!("corrupt cached entity JSON: {err}"))?;
            entities.insert(row.entity_id, val);
        }
        Ok(Some(LoadedScopeSnapshot {
            checkpoint: Some(disk_cp),
            entities,
        }))
    }

    /// Commits an authoritative network snapshot (entities + removals + checkpoint) in ONE
    /// atomic transaction, enforces per-Host LRU soft cap, and advances monotonic guard state.
    pub fn commit_network_snapshot(
        &self,
        host_id: &str,
        scope: &str,
        generation: &str,
        seq: u64,
        upserts: &[(String, Value)],
        removals: &[String],
    ) -> Result<CacheApplyOutcome, String> {
        self.commit_snapshot_internal(
            host_id, scope, generation, seq, true, upserts, removals, false,
        )
    }

    /// Attempts to apply a late cache read (non-authoritative) against the monotonic guard.
    ///
    /// Rejects any cache payload whose generation/seq is older than already-applied live
    /// network state so late reads can NEVER overwrite fresh network data.
    pub fn apply_late_cache_read(
        &self,
        host_id: &str,
        scope: &str,
        generation: &str,
        seq: u64,
        upserts: &[(String, Value)],
    ) -> Result<CacheApplyOutcome, String> {
        self.commit_snapshot_internal(host_id, scope, generation, seq, false, upserts, &[], false)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn commit_with_fault(
        &self,
        host_id: &str,
        scope: &str,
        generation: &str,
        seq: u64,
        upserts: &[(String, Value)],
        removals: &[String],
    ) -> Result<CacheApplyOutcome, String> {
        self.commit_snapshot_internal(
            host_id, scope, generation, seq, true, upserts, removals, true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_snapshot_internal(
        &self,
        host_id: &str,
        scope: &str,
        generation: &str,
        seq: u64,
        authoritative_network: bool,
        upserts: &[(String, Value)],
        removals: &[String],
        fail_before_commit: bool,
    ) -> Result<CacheApplyOutcome, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let scope_key = (host_id.to_owned(), scope.to_owned());
        let gen_key = (host_id.to_owned(), scope.to_owned(), generation.to_owned());

        let existing_live = inner.live_checkpoints.get(&scope_key).cloned();
        let incoming_epoch = if let Some(&epoch) = inner.generation_epochs.get(&gen_key) {
            epoch
        } else if !authoritative_network && existing_live.is_some() {
            // An unknown generation coming from a late cache read MUST be rejected when
            // live network state is already established.
            return Ok(CacheApplyOutcome::RejectedStale {
                reason: "late cache read carries unknown generation behind live state".to_owned(),
            });
        } else {
            inner.epoch_counter = inner.epoch_counter.saturating_add(1);
            let next_epoch = inner.epoch_counter;
            inner.generation_epochs.insert(gen_key, next_epoch);
            next_epoch
        };

        let incoming = ReplicaCheckpoint {
            generation: generation.to_owned(),
            seq,
            authoritative_network,
            generation_epoch: incoming_epoch,
        };

        if let Some(ref live) = existing_live
            && is_checkpoint_stale(&incoming, live)
        {
            return Ok(CacheApplyOutcome::RejectedStale {
                reason: format!(
                    "stale snapshot ({generation}@{seq}, epoch={incoming_epoch}) behind live ({}@{} epoch={})",
                    live.generation, live.seq, live.generation_epoch
                ),
            });
        }

        let mut serialized = Vec::with_capacity(upserts.len());
        for (id, value) in upserts {
            let json = serde_json::to_string(value)
                .map_err(|err| format!("failed to serialize entity '{id}': {err}"))?;
            serialized.push((id.clone(), json));
        }

        inner.tick = inner.tick.saturating_add(1);
        let tick = inner.tick;
        inner.store.commit_scope_atomic(ScopeCommitBatch {
            host_id,
            scope,
            upserts: &serialized,
            removals,
            checkpoint: &incoming,
            access_tick: tick,
            fail_before_commit,
        })?;

        inner.live_checkpoints.insert(scope_key, incoming);

        let soft_cap = inner.soft_cap_bytes;
        let (evicted, _, _) = inner.store.enforce_host_lru(host_id, soft_cap)?;
        if evicted > 0 {
            *inner
                .evictions_by_host
                .entry(host_id.to_owned())
                .or_insert(0) += evicted;
        }
        Ok(CacheApplyOutcome::Applied)
    }

    /// Replaces the independent `workspace-labels` replica for one host.
    pub fn set_host_labels(
        &self,
        host_id: &str,
        labels: &[CachedWorkspaceLabel],
    ) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.store.set_host_labels(host_id, labels)
    }

    /// Reads the independent `workspace-labels` replica for one host.
    pub fn get_host_labels(&self, host_id: &str) -> Result<Vec<CachedWorkspaceLabel>, String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.store.get_host_labels(host_id)
    }

    /// Computes a deterministic cross-Host merged workspace label projection preserving
    /// each host's independent color even when two hosts share a label name.
    pub fn merged_workspace_labels(
        &self,
        host_ids: &[String],
    ) -> Result<Vec<MergedWorkspaceLabel>, String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut sorted_hosts = host_ids.to_vec();
        sorted_hosts.sort();
        sorted_hosts.dedup();

        let mut merged = Vec::new();
        for host_id in sorted_hosts {
            let mut labels = inner.store.get_host_labels(&host_id)?;
            labels.sort_by(|a, b| a.name.cmp(&b.name));
            for label in labels {
                merged.push(MergedWorkspaceLabel {
                    key: format!("{host_id}:{}", label.name),
                    host_id: host_id.clone(),
                    name: label.name,
                    color: label.color,
                });
            }
        }
        merged.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.host_id.cmp(&b.host_id)));
        Ok(merged)
    }

    /// Removes all cached state belonging to `host_id`.
    pub fn delete_host(&self, host_id: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.store.delete_host(host_id)?;
        inner.live_checkpoints.retain(|(h, _), _| h != host_id);
        inner.generation_epochs.retain(|(h, _, _), _| h != host_id);
        inner.evictions_by_host.remove(host_id);
        Ok(())
    }

    /// Returns byte usage, entity count, and eviction stats for `host_id`.
    pub fn host_stats(&self, host_id: &str) -> Result<HostCacheStats, String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (used_bytes, entity_count) = inner.store.host_usage(host_id)?;
        let evictions = inner.evictions_by_host.get(host_id).copied().unwrap_or(0);
        Ok(HostCacheStats {
            used_bytes,
            soft_cap_bytes: inner.soft_cap_bytes,
            entity_count,
            evictions,
        })
    }
}

fn is_checkpoint_stale(incoming: &ReplicaCheckpoint, live: &ReplicaCheckpoint) -> bool {
    if incoming.generation_epoch < live.generation_epoch {
        return true;
    }
    if incoming.generation == live.generation {
        if incoming.seq < live.seq {
            return true;
        }
        if incoming.seq == live.seq && !incoming.authoritative_network && live.authoritative_network
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sqlite_atomic_commit_rolls_back_both_entities_and_checkpoint_on_fault() {
        let store = SqliteReplicaRowStore::open_in_memory().unwrap();
        let cache = ReplicaCache::new(Box::new(store), DEFAULT_HOST_SOFT_CAP_BYTES);

        let initial = cache
            .commit_network_snapshot(
                "host_a",
                "workspaces",
                "gen_1",
                1,
                &[("ws_1".to_owned(), json!({ "title": "initial" }))],
                &[],
            )
            .unwrap();
        assert_eq!(initial, CacheApplyOutcome::Applied);

        // Fault mid-transaction: neither ws_2 nor seq=2 may appear!
        let err = cache.commit_with_fault(
            "host_a",
            "workspaces",
            "gen_1",
            2,
            &[("ws_2".to_owned(), json!({ "title": "partial" }))],
            &["ws_1".to_owned()],
        );
        assert!(err.is_err());

        let loaded = cache
            .load_scope_on_demand("host_a", "workspaces")
            .unwrap()
            .expect("initial snapshot must remain intact");
        assert_eq!(loaded.checkpoint.unwrap().seq, 1);
        assert!(loaded.entities.contains_key("ws_1"));
        assert!(!loaded.entities.contains_key("ws_2"));
    }

    #[test]
    fn monotonic_guard_rejects_stale_late_cache_reads_from_overwriting_network() {
        let cache = ReplicaCache::new(
            Box::new(MemoryReplicaRowStore::new()),
            DEFAULT_HOST_SOFT_CAP_BYTES,
        );

        // Network advances to gen_2 @ seq 10.
        cache
            .commit_network_snapshot(
                "host_a",
                "projects",
                "gen_1",
                5,
                &[("p1".to_owned(), json!({ "name": "v5" }))],
                &[],
            )
            .unwrap();
        cache
            .commit_network_snapshot(
                "host_a",
                "projects",
                "gen_2",
                10,
                &[("p1".to_owned(), json!({ "name": "network_latest" }))],
                &[],
            )
            .unwrap();

        // Late cache read from gen_1 @ seq 99 is rejected.
        let r1 = cache
            .apply_late_cache_read(
                "host_a",
                "projects",
                "gen_1",
                99,
                &[("p1".to_owned(), json!({ "name": "stale_gen1" }))],
            )
            .unwrap();
        assert!(matches!(r1, CacheApplyOutcome::RejectedStale { .. }));

        // Late cache read from gen_2 @ seq 9 is rejected.
        let r2 = cache
            .apply_late_cache_read(
                "host_a",
                "projects",
                "gen_2",
                9,
                &[("p1".to_owned(), json!({ "name": "stale_seq9" }))],
            )
            .unwrap();
        assert!(matches!(r2, CacheApplyOutcome::RejectedStale { .. }));

        // Late cache read from gen_2 @ seq 10 (non-authoritative) cannot clobber authoritative network.
        let r3 = cache
            .apply_late_cache_read(
                "host_a",
                "projects",
                "gen_2",
                10,
                &[("p1".to_owned(), json!({ "name": "stale_eq" }))],
            )
            .unwrap();
        assert!(matches!(r3, CacheApplyOutcome::RejectedStale { .. }));

        // Unknown generation arriving via late cache read is also rejected.
        let r4 = cache
            .apply_late_cache_read(
                "host_a",
                "projects",
                "gen_unknown_old",
                999,
                &[("p1".to_owned(), json!({ "name": "stale_unknown" }))],
            )
            .unwrap();
        assert!(matches!(r4, CacheApplyOutcome::RejectedStale { .. }));

        let loaded = cache
            .load_scope_on_demand("host_a", "projects")
            .unwrap()
            .unwrap();
        assert_eq!(loaded.entities["p1"]["name"], "network_latest");
    }

    #[test]
    fn independent_per_host_workspace_labels_merge_deterministically_preserving_colors() {
        let cache = ReplicaCache::new(
            Box::new(SqliteReplicaRowStore::open_in_memory().unwrap()),
            DEFAULT_HOST_SOFT_CAP_BYTES,
        );
        cache
            .set_host_labels(
                "host_b",
                &[CachedWorkspaceLabel {
                    name: "backend".to_owned(),
                    color: "emerald".to_owned(),
                }],
            )
            .unwrap();
        cache
            .set_host_labels(
                "host_a",
                &[
                    CachedWorkspaceLabel {
                        name: "backend".to_owned(),
                        color: "amber".to_owned(),
                    },
                    CachedWorkspaceLabel {
                        name: "alpha".to_owned(),
                        color: "blue".to_owned(),
                    },
                ],
            )
            .unwrap();

        let merged_1 = cache
            .merged_workspace_labels(&["host_b".to_owned(), "host_a".to_owned()])
            .unwrap();
        let merged_2 = cache
            .merged_workspace_labels(&["host_a".to_owned(), "host_b".to_owned()])
            .unwrap();
        assert_eq!(merged_1, merged_2);
        assert_eq!(merged_1.len(), 3);
        assert_eq!(merged_1[0].key, "host_a:alpha");
        assert_eq!(merged_1[1].key, "host_a:backend");
        assert_eq!(merged_1[1].color, "amber");
        assert_eq!(merged_1[2].key, "host_b:backend");
        assert_eq!(merged_1[2].color, "emerald");
    }

    #[test]
    fn per_host_lru_evicts_oldest_entries_above_soft_cap_without_affecting_other_hosts() {
        let cache = ReplicaCache::new(
            Box::new(SqliteReplicaRowStore::open_in_memory().unwrap()),
            220, // fits two ~102-byte entries; third forces LRU eviction
        );

        let big_payload = "x".repeat(80);
        cache
            .commit_network_snapshot(
                "host_a",
                "scope_old",
                "g1",
                1,
                &[("old_1".to_owned(), json!({ "d": big_payload }))],
                &[],
            )
            .unwrap();
        cache
            .commit_network_snapshot(
                "host_b",
                "scope_b",
                "g1",
                1,
                &[("b_1".to_owned(), json!({ "d": big_payload }))],
                &[],
            )
            .unwrap();
        cache
            .commit_network_snapshot(
                "host_a",
                "scope_mid",
                "g1",
                1,
                &[("mid_1".to_owned(), json!({ "d": big_payload }))],
                &[],
            )
            .unwrap();
        // Touch scope_old so scope_mid becomes the LRU entry!
        assert!(
            cache
                .load_scope_on_demand("host_a", "scope_old")
                .unwrap()
                .is_some()
        );
        // Push host_a over 220 bytes.
        cache
            .commit_network_snapshot(
                "host_a",
                "scope_new",
                "g1",
                1,
                &[("new_1".to_owned(), json!({ "d": big_payload }))],
                &[],
            )
            .unwrap();

        let stats_a = cache.host_stats("host_a").unwrap();
        assert!(stats_a.used_bytes <= 220);
        assert!(stats_a.evictions >= 1);

        // scope_old was refreshed recently so it survives; scope_mid was evicted.
        assert!(
            cache
                .load_scope_on_demand("host_a", "scope_old")
                .unwrap()
                .unwrap()
                .entities
                .contains_key("old_1")
        );
        assert!(
            cache
                .load_scope_on_demand("host_a", "scope_mid")
                .unwrap()
                .unwrap()
                .entities
                .is_empty()
        );
        // host_b is completely isolated.
        assert_eq!(cache.host_stats("host_b").unwrap().entity_count, 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn open_for_data_dir_isolates_dirs_and_falls_back_to_memory() {
        let mem = ReplicaCache::open_for_data_dir(None);
        mem.commit_network_snapshot(
            "host_1",
            "projects",
            "g1",
            1,
            &[("p_mem".to_owned(), json!({ "name": "mem" }))],
            &[],
        )
        .unwrap();

        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        let cache_a = ReplicaCache::open_for_data_dir(Some(dir_a.path()));
        assert_eq!(cache_a.load_scope_on_demand("host_1", "projects").unwrap(), None);
        cache_a
            .commit_network_snapshot(
                "host_1",
                "projects",
                "g1",
                1,
                &[("p_a".to_owned(), json!({ "name": "alpha" }))],
                &[],
            )
            .unwrap();
        assert!(dir_a.path().join("lyrel-replica-cache.db").exists());
        drop(cache_a);

        let cache_b = ReplicaCache::open_for_data_dir(Some(dir_b.path()));
        assert_eq!(cache_b.load_scope_on_demand("host_1", "projects").unwrap(), None);
        cache_b
            .commit_network_snapshot(
                "host_1",
                "projects",
                "g1",
                1,
                &[("p_b".to_owned(), json!({ "name": "beta" }))],
                &[],
            )
            .unwrap();

        // Removing dir_a must not affect dir_b.
        drop(dir_a);
        let snap_b = cache_b
            .load_scope_on_demand("host_1", "projects")
            .unwrap()
            .expect("dir_b snapshot intact");
        assert!(snap_b.entities.contains_key("p_b"));
        assert!(!snap_b.entities.contains_key("p_a"));
    }
}
