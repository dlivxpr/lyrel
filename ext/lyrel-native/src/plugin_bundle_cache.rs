//! Persistent `(pluginId, sha256)` client extension bundle cache.
//!
//! - Native (`#[cfg(not(target_arch = "wasm32"))]`): bundled `rusqlite` WAL database
//!   under `nsh_core::data_dir()/lyrel-plugin-bundles.db` with idempotent versioned schema
//!   (falling back to in-memory only when `data_dir()` is `None` in headless tests).
//! - Web (`#[cfg(target_arch = "wasm32")]`): `wasm-bindgen` IndexedDB bridge
//!   (`lyrel-plugin-bundles`) with safe automatic fallback to `MemoryPluginBundleStore`.
//!
//! Security invariants:
//! - Every `put` verifies SHA-256 of `bytes` against the declared lowercase hex digest.
//! - Every `get` recomputes SHA-256 of stored bytes before returning them.
//! - Any mismatch IMMEDIATELY deletes the corrupt entry and returns stable error code
//!   `bundle_sha256_mismatch` — never returning tampered bytes.

use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use nsh_core::prelude::*;
use sha2::{Digest, Sha256};

use crate::dto::plugins_auth::{CODE_BUNDLE_SHA256_MISMATCH, PluginBundleCacheEntryDto};
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Current SQLite schema version recorded in `PRAGMA user_version`.
#[cfg(not(target_arch = "wasm32"))]
const SCHEMA_VERSION: i32 = 1;

/// Computes the lowercase 64-character hexadecimal SHA-256 digest of `bytes`.
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn validate_plugin_id_and_sha256(
    plugin_id: &str,
    sha256: &str,
) -> Result<(String, String), String> {
    let pid = plugin_id.trim();
    if pid.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "pluginId must not be empty",
            false,
        ));
    }
    let normalized_sha = sha256.trim().to_ascii_lowercase();
    if normalized_sha.len() != 64 || !normalized_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "bundle sha256 must be a 64-character hexadecimal string",
            false,
        ));
    }
    Ok((pid.to_owned(), normalized_sha))
}

fn bundle_mismatch_error(plugin_id: &str, expected: &str, actual: &str) -> String {
    coded_error(
        CODE_BUNDLE_SHA256_MISMATCH,
        format!(
            "client bundle SHA-256 mismatch for '{plugin_id}': expected {expected}, got {actual}"
        ),
        false,
    )
}

/// Stored row combining cache metadata with raw bundle bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredBundleRow {
    entry: PluginBundleCacheEntryDto,
    bytes: Vec<u8>,
}

/// Unified storage backend trait for Native SQLite, Web IndexedDB, and in-memory tests.
pub trait PluginBundleStore: Send {
    /// Stores verified bundle bytes keyed by `(plugin_id, sha256)`.
    fn put_raw(&mut self, entry: PluginBundleCacheEntryDto, bytes: Vec<u8>) -> Result<(), String>;

    /// Loads raw bundle bytes and metadata keyed by `(plugin_id, sha256)`.
    fn get_raw(
        &self,
        plugin_id: &str,
        sha256: &str,
    ) -> Result<Option<(PluginBundleCacheEntryDto, Vec<u8>)>, String>;

    /// Deletes a single cached entry keyed by `(plugin_id, sha256)`.
    fn delete_entry(&mut self, plugin_id: &str, sha256: &str) -> Result<bool, String>;

    /// Deletes all cached bundle entries belonging to `plugin_id`.
    fn delete_plugin(&mut self, plugin_id: &str) -> Result<u64, String>;

    /// Lists metadata for all currently cached bundles in deterministic order.
    fn list_entries(&self) -> Result<Vec<PluginBundleCacheEntryDto>, String>;

    /// Removes every entry from the bundle cache.
    fn clear_all(&mut self) -> Result<(), String>;
}

/// In-memory [`PluginBundleStore`] used for unit tests and Web IndexedDB failure fallback.
#[derive(Debug, Default)]
pub struct MemoryPluginBundleStore {
    rows: BTreeMap<(String, String), StoredBundleRow>,
}

impl MemoryPluginBundleStore {
    /// Creates an empty in-memory bundle store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl PluginBundleStore for MemoryPluginBundleStore {
    fn put_raw(&mut self, entry: PluginBundleCacheEntryDto, bytes: Vec<u8>) -> Result<(), String> {
        let key = (entry.plugin_id.clone(), entry.sha256.clone());
        self.rows.insert(key, StoredBundleRow { entry, bytes });
        Ok(())
    }

    fn get_raw(
        &self,
        plugin_id: &str,
        sha256: &str,
    ) -> Result<Option<(PluginBundleCacheEntryDto, Vec<u8>)>, String> {
        Ok(self
            .rows
            .get(&(plugin_id.to_owned(), sha256.to_owned()))
            .map(|r| (r.entry.clone(), r.bytes.clone())))
    }

    fn delete_entry(&mut self, plugin_id: &str, sha256: &str) -> Result<bool, String> {
        Ok(self
            .rows
            .remove(&(plugin_id.to_owned(), sha256.to_owned()))
            .is_some())
    }

    fn delete_plugin(&mut self, plugin_id: &str) -> Result<u64, String> {
        let before = self.rows.len();
        self.rows.retain(|(pid, _), _| pid != plugin_id);
        Ok((before - self.rows.len()) as u64)
    }

    fn list_entries(&self) -> Result<Vec<PluginBundleCacheEntryDto>, String> {
        Ok(self.rows.values().map(|r| r.entry.clone()).collect())
    }

    fn clear_all(&mut self) -> Result<(), String> {
        self.rows.clear();
        Ok(())
    }
}

/// Native bundled SQLite WAL implementation of [`PluginBundleStore`].
#[cfg(not(target_arch = "wasm32"))]
pub struct SqlitePluginBundleStore {
    conn: rusqlite::Connection,
}

#[cfg(not(target_arch = "wasm32"))]
impl SqlitePluginBundleStore {
    /// Opens (or creates) the versioned SQLite bundle cache database at `path`.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create plugin bundle cache dir: {err}"))?;
        }
        let conn = rusqlite::Connection::open(path)
            .map_err(|err| format!("failed to open plugin bundle cache sqlite db: {err}"))?;
        Self::init_conn(conn)
    }

    /// Opens an isolated in-memory SQLite bundle cache database (tests / missing `data_dir()`).
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = rusqlite::Connection::open_in_memory().map_err(|err| {
            format!("failed to open in-memory plugin bundle cache sqlite db: {err}")
        })?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: rusqlite::Connection) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )
        .map_err(|err| format!("failed to configure plugin bundle cache pragmas: {err}"))?;

        let current_version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|err| format!("failed to read plugin bundle cache schema version: {err}"))?;

        if current_version < SCHEMA_VERSION {
            let tx = conn
                .unchecked_transaction()
                .map_err(|err| format!("failed to begin bundle schema migration tx: {err}"))?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS plugin_client_bundles (
                   plugin_id TEXT NOT NULL,
                   sha256 TEXT NOT NULL,
                   bytes BLOB NOT NULL,
                   byte_len INTEGER NOT NULL,
                   api_version TEXT,
                   updated_at_ms INTEGER NOT NULL,
                   PRIMARY KEY (plugin_id, sha256)
                 );
                 CREATE INDEX IF NOT EXISTS idx_plugin_client_bundles_plugin
                   ON plugin_client_bundles (plugin_id);",
            )
            .map_err(|err| format!("failed to initialize plugin bundle cache schema: {err}"))?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(|err| {
                    format!("failed to update plugin bundle cache user_version: {err}")
                })?;
            tx.commit()
                .map_err(|err| format!("failed to commit bundle schema migration tx: {err}"))?;
        }

        Ok(Self { conn })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl PluginBundleStore for SqlitePluginBundleStore {
    fn put_raw(&mut self, entry: PluginBundleCacheEntryDto, bytes: Vec<u8>) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO plugin_client_bundles
                   (plugin_id, sha256, bytes, byte_len, api_version, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(plugin_id, sha256) DO UPDATE SET
                   bytes = excluded.bytes,
                   byte_len = excluded.byte_len,
                   api_version = excluded.api_version,
                   updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    entry.plugin_id,
                    entry.sha256,
                    bytes,
                    entry.byte_len as i64,
                    entry.api_version,
                    entry.updated_at_ms as i64,
                ],
            )
            .map_err(|err| format!("sqlite bundle put error: {err}"))?;
        Ok(())
    }

    fn get_raw(
        &self,
        plugin_id: &str,
        sha256: &str,
    ) -> Result<Option<(PluginBundleCacheEntryDto, Vec<u8>)>, String> {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                "SELECT plugin_id, sha256, bytes, byte_len, api_version, updated_at_ms
                 FROM plugin_client_bundles
                 WHERE plugin_id = ?1 AND sha256 = ?2",
                rusqlite::params![plugin_id, sha256],
                |row| {
                    let bytes: Vec<u8> = row.get(2)?;
                    Ok((
                        PluginBundleCacheEntryDto {
                            plugin_id: row.get(0)?,
                            sha256: row.get(1)?,
                            byte_len: row.get::<_, i64>(3)?.max(0) as u64,
                            api_version: row.get(4)?,
                            updated_at_ms: row.get::<_, i64>(5)?.max(0) as u64,
                        },
                        bytes,
                    ))
                },
            )
            .optional()
            .map_err(|err| format!("sqlite bundle get error: {err}"))
    }

    fn delete_entry(&mut self, plugin_id: &str, sha256: &str) -> Result<bool, String> {
        let deleted = self
            .conn
            .execute(
                "DELETE FROM plugin_client_bundles WHERE plugin_id = ?1 AND sha256 = ?2",
                rusqlite::params![plugin_id, sha256],
            )
            .map_err(|err| format!("sqlite bundle delete error: {err}"))?;
        Ok(deleted > 0)
    }

    fn delete_plugin(&mut self, plugin_id: &str) -> Result<u64, String> {
        let deleted = self
            .conn
            .execute(
                "DELETE FROM plugin_client_bundles WHERE plugin_id = ?1",
                rusqlite::params![plugin_id],
            )
            .map_err(|err| format!("sqlite bundle delete_plugin error: {err}"))?;
        Ok(deleted as u64)
    }

    fn list_entries(&self) -> Result<Vec<PluginBundleCacheEntryDto>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT plugin_id, sha256, byte_len, api_version, updated_at_ms
                 FROM plugin_client_bundles
                 ORDER BY plugin_id ASC, sha256 ASC",
            )
            .map_err(|err| format!("sqlite bundle prepare list error: {err}"))?;
        let iter = stmt
            .query_map([], |row| {
                Ok(PluginBundleCacheEntryDto {
                    plugin_id: row.get(0)?,
                    sha256: row.get(1)?,
                    byte_len: row.get::<_, i64>(2)?.max(0) as u64,
                    api_version: row.get(3)?,
                    updated_at_ms: row.get::<_, i64>(4)?.max(0) as u64,
                })
            })
            .map_err(|err| format!("sqlite bundle query list error: {err}"))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|err| format!("sqlite bundle list decode error: {err}"))?);
        }
        Ok(out)
    }

    fn clear_all(&mut self) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM plugin_client_bundles", [])
            .map_err(|err| format!("sqlite bundle clear error: {err}"))?;
        Ok(())
    }
}

/// Web IndexedDB bridge implementing [`PluginBundleStore`] with safe memory fallback.
///
/// Mirrors the pattern used by `IndexedDbReplicaRowStore`: synchronous in-memory mirror
/// backed by asynchronous fire-and-forget persistence to browser IndexedDB
/// (`lyrel-plugin-bundles`). Any unavailability or JS error degrades cleanly to memory.
#[cfg(target_arch = "wasm32")]
pub struct IndexedDbPluginBundleStore {
    memory: MemoryPluginBundleStore,
    idb_enabled: bool,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
const BUNDLE_DB_NAME = "lyrel-plugin-bundles";
const BUNDLE_STORE_NAME = "bundles";

function openBundleDb() {
  return new Promise((resolve, reject) => {
    try {
      if (typeof globalThis === "undefined" || !globalThis.indexedDB) {
        return reject(new Error("IndexedDB unavailable"));
      }
      const req = globalThis.indexedDB.open(BUNDLE_DB_NAME, 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(BUNDLE_STORE_NAME)) {
          db.createObjectStore(BUNDLE_STORE_NAME);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error || new Error("IndexedDB open failed"));
    } catch (e) {
      reject(e);
    }
  });
}

export function lyrel_bundle_idb_available() {
  try {
    return typeof globalThis !== "undefined" && Boolean(globalThis.indexedDB);
  } catch {
    return false;
  }
}

export function lyrel_bundle_idb_put(key, jsonValue) {
  try {
    openBundleDb()
      .then((db) => {
        const tx = db.transaction(BUNDLE_STORE_NAME, "readwrite");
        tx.objectStore(BUNDLE_STORE_NAME).put(jsonValue, key);
      })
      .catch(() => {});
    return true;
  } catch {
    return false;
  }
}

export function lyrel_bundle_idb_delete(key) {
  try {
    openBundleDb()
      .then((db) => {
        const tx = db.transaction(BUNDLE_STORE_NAME, "readwrite");
        tx.objectStore(BUNDLE_STORE_NAME).delete(key);
      })
      .catch(() => {});
    return true;
  } catch {
    return false;
  }
}

export function lyrel_bundle_idb_clear() {
  try {
    openBundleDb()
      .then((db) => {
        const tx = db.transaction(BUNDLE_STORE_NAME, "readwrite");
        tx.objectStore(BUNDLE_STORE_NAME).clear();
      })
      .catch(() => {});
    return true;
  } catch {
    return false;
  }
}

export function lyrel_bundle_idb_load_all(onLoaded) {
  try {
    openBundleDb()
      .then((db) => {
        const tx = db.transaction(BUNDLE_STORE_NAME, "readonly");
        const req = tx.objectStore(BUNDLE_STORE_NAME).getAll();
        req.onsuccess = () => {
          try {
            const values = Array.isArray(req.result) ? req.result : [];
            onLoaded(JSON.stringify(values));
          } catch {}
        };
        req.onerror = () => {};
      })
      .catch(() => {});
    return true;
  } catch {
    return false;
  }
}
"#)]
unsafe extern "C" {
    fn lyrel_bundle_idb_available() -> bool;
    fn lyrel_bundle_idb_put(key: &str, json_value: &str) -> bool;
    fn lyrel_bundle_idb_delete(key: &str) -> bool;
    fn lyrel_bundle_idb_clear() -> bool;
    fn lyrel_bundle_idb_load_all(on_loaded: &wasm_bindgen::JsValue) -> bool;
}

#[cfg(target_arch = "wasm32")]
impl IndexedDbPluginBundleStore {
    /// Creates an IndexedDB-backed bundle store, falling back to pure memory if unavailable.
    ///
    /// Schedules an asynchronous `lyrel_bundle_idb_load_all` hydration pass so persisted
    /// entries are re-verified via SHA-256 and loaded into the synchronous mirror.
    pub fn open_or_fallback() -> Self {
        let idb_enabled = lyrel_bundle_idb_available();
        if idb_enabled {
            let cb = wasm_bindgen::closure::Closure::once_into_js(|json_array: String| {
                shared_plugin_bundle_cache().hydrate_from_idb_json(&json_array);
            });
            let _ = lyrel_bundle_idb_load_all(&cb);
        }
        Self {
            memory: MemoryPluginBundleStore::new(),
            idb_enabled,
        }
    }

    fn key(plugin_id: &str, sha256: &str) -> String {
        format!("{plugin_id}:{sha256}")
    }
}

#[cfg(target_arch = "wasm32")]
impl PluginBundleStore for IndexedDbPluginBundleStore {
    fn put_raw(&mut self, entry: PluginBundleCacheEntryDto, bytes: Vec<u8>) -> Result<(), String> {
        if self.idb_enabled {
            let record = serde_json::json!({
                "entry": entry,
                "bytesBase64": STANDARD.encode(&bytes),
            });
            if let Ok(json) = serde_json::to_string(&record) {
                let _ = lyrel_bundle_idb_put(&Self::key(&entry.plugin_id, &entry.sha256), &json);
            }
        }
        self.memory.put_raw(entry, bytes)
    }

    fn get_raw(
        &self,
        plugin_id: &str,
        sha256: &str,
    ) -> Result<Option<(PluginBundleCacheEntryDto, Vec<u8>)>, String> {
        self.memory.get_raw(plugin_id, sha256)
    }

    fn delete_entry(&mut self, plugin_id: &str, sha256: &str) -> Result<bool, String> {
        if self.idb_enabled {
            let _ = lyrel_bundle_idb_delete(&Self::key(plugin_id, sha256));
        }
        self.memory.delete_entry(plugin_id, sha256)
    }

    fn delete_plugin(&mut self, plugin_id: &str) -> Result<u64, String> {
        if self.idb_enabled
            && let Ok(entries) = self.memory.list_entries()
        {
            for entry in entries.into_iter().filter(|e| e.plugin_id == plugin_id) {
                let _ = lyrel_bundle_idb_delete(&Self::key(&entry.plugin_id, &entry.sha256));
            }
        }
        self.memory.delete_plugin(plugin_id)
    }

    fn list_entries(&self) -> Result<Vec<PluginBundleCacheEntryDto>, String> {
        self.memory.list_entries()
    }

    fn clear_all(&mut self) -> Result<(), String> {
        if self.idb_enabled {
            let _ = lyrel_bundle_idb_clear();
        }
        self.memory.clear_all()
    }
}

/// SHA-256 verifying client extension bundle cache wrapping a [`PluginBundleStore`].
pub struct PluginBundleCacheCore {
    store: Mutex<Box<dyn PluginBundleStore>>,
}

impl PluginBundleCacheCore {
    /// Wraps any [`PluginBundleStore`] implementation.
    pub fn new(store: Box<dyn PluginBundleStore>) -> Self {
        Self {
            store: Mutex::new(store),
        }
    }

    /// Opens the default platform-persistent cache (Native SQLite WAL / Web IndexedDB).
    pub fn open_default() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::open_for_data_dir(nsh_core::data_dir().as_deref())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self::new(Box::new(IndexedDbPluginBundleStore::open_or_fallback()))
        }
    }

    /// Opens a bundle cache bound to `dir`, falling back to in-memory storage when `dir` is `None`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_for_data_dir(dir: Option<&Path>) -> Self {
        let store: Box<dyn PluginBundleStore> = match dir {
            Some(dir) => {
                let path = dir.join("lyrel-plugin-bundles.db");
                match SqlitePluginBundleStore::open(&path) {
                    Ok(sqlite) => Box::new(sqlite),
                    Err(err) => {
                        eprintln!(
                            "warn: failed to open plugin bundle SQLite cache at '{}': {err}; falling back to in-memory cache",
                            path.display()
                        );
                        match SqlitePluginBundleStore::open_in_memory() {
                            Ok(mem) => Box::new(mem),
                            Err(mem_err) => {
                                eprintln!(
                                    "warn: failed to open in-memory plugin bundle SQLite cache: {mem_err}; falling back to pure memory store"
                                );
                                Box::new(MemoryPluginBundleStore::new())
                            }
                        }
                    }
                }
            }
            None => match SqlitePluginBundleStore::open_in_memory() {
                Ok(mem) => Box::new(mem),
                Err(mem_err) => {
                    eprintln!(
                        "warn: failed to open in-memory plugin bundle SQLite cache: {mem_err}; falling back to pure memory store"
                    );
                    Box::new(MemoryPluginBundleStore::new())
                }
            },
        };
        Self::new(store)
    }

    /// Verifies `bytes` against `expected_sha256` and stores them under `(plugin_id, sha256)`.
    ///
    /// On digest mismatch, deletes any previously stored entry for the key and returns
    /// [`CODE_BUNDLE_SHA256_MISMATCH`] without storing the tampered bytes.
    pub fn put(
        &self,
        plugin_id: &str,
        expected_sha256: &str,
        bytes: Vec<u8>,
        api_version: Option<String>,
        updated_at_ms: u64,
    ) -> Result<PluginBundleCacheEntryDto, String> {
        let (pid, expected) = validate_plugin_id_and_sha256(plugin_id, expected_sha256)?;
        let actual = compute_sha256_hex(&bytes);
        if actual != expected {
            let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            let _ = guard.delete_entry(&pid, &expected);
            return Err(bundle_mismatch_error(&pid, &expected, &actual));
        }
        let entry = PluginBundleCacheEntryDto {
            plugin_id: pid,
            sha256: expected,
            byte_len: bytes.len() as u64,
            api_version,
            updated_at_ms,
        };
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.put_raw(entry.clone(), bytes)?;
        Ok(entry)
    }

    /// Fetches cached bytes for `(plugin_id, expected_sha256)` and re-verifies SHA-256.
    ///
    /// If stored bytes were tampered with or corrupted, the entry is IMMEDIATELY deleted and
    /// [`CODE_BUNDLE_SHA256_MISMATCH`] is returned — tampered bytes are never returned.
    pub fn get(
        &self,
        plugin_id: &str,
        expected_sha256: &str,
    ) -> Result<Option<(PluginBundleCacheEntryDto, Vec<u8>)>, String> {
        let (pid, expected) = validate_plugin_id_and_sha256(plugin_id, expected_sha256)?;
        let maybe_found = {
            let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            guard.get_raw(&pid, &expected)?
        };
        let Some((entry, bytes)) = maybe_found else {
            return Ok(None);
        };
        let actual = compute_sha256_hex(&bytes);
        if actual != expected {
            let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            let _ = guard.delete_entry(&pid, &expected);
            return Err(bundle_mismatch_error(&pid, &expected, &actual));
        }
        Ok(Some((entry, bytes)))
    }

    /// Lists all cached bundle entries for `plugin.catalog.get.request`'s `cachedClientBundles`.
    pub fn cached_client_bundles(&self) -> Result<Vec<PluginBundleCacheEntryDto>, String> {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.list_entries()
    }

    /// Removes a specific cached bundle entry.
    pub fn remove(&self, plugin_id: &str, sha256: &str) -> Result<bool, String> {
        let (pid, normalized) = validate_plugin_id_and_sha256(plugin_id, sha256)?;
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.delete_entry(&pid, &normalized)
    }

    /// Removes all cached bundles for `plugin_id`.
    pub fn remove_plugin(&self, plugin_id: &str) -> Result<u64, String> {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.delete_plugin(plugin_id.trim())
    }

    /// Clears every entry from the cache.
    pub fn clear(&self) -> Result<(), String> {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear_all()
    }

    /// Hydrates serialized IndexedDB records into the synchronous mirror, verifying SHA-256
    /// on every row and deleting tampered/corrupt entries.
    #[cfg(target_arch = "wasm32")]
    pub fn hydrate_from_idb_json(&self, raw_array_json: &str) {
        let Ok(items) = serde_json::from_str::<Vec<String>>(raw_array_json) else {
            return;
        };
        for item_json in items {
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&item_json) else {
                continue;
            };
            let Some(entry_val) = val.get("entry") else {
                continue;
            };
            let Some(b64) = val.get("bytesBase64").and_then(|v| v.as_str()) else {
                continue;
            };
            let Ok(entry) = serde_json::from_value::<PluginBundleCacheEntryDto>(entry_val.clone())
            else {
                continue;
            };
            let Ok(bytes) = STANDARD.decode(b64) else {
                continue;
            };
            // Re-verify SHA-256 via `put` (drops any tampered entry immediately).
            let _ = self.put(
                &entry.plugin_id,
                &entry.sha256,
                bytes,
                entry.api_version,
                entry.updated_at_ms,
            );
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct PluginBundleCacheSlot {
    cached: Mutex<Option<(Option<PathBuf>, Arc<PluginBundleCacheCore>)>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PluginBundleCacheSlot {
    const fn new() -> Self {
        Self {
            cached: Mutex::new(None),
        }
    }

    fn get_for_dir(&self, dir: Option<&Path>) -> Arc<PluginBundleCacheCore> {
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, cache)) = guard.as_ref()
            && cached_dir.as_deref() == dir
        {
            return Arc::clone(cache);
        }
        let opened = Arc::new(PluginBundleCacheCore::open_for_data_dir(dir));
        *guard = Some((dir.map(Path::to_path_buf), Arc::clone(&opened)));
        opened
    }
}

/// Returns the `(pluginId, sha256)` client bundle cache bound to the active `nsh_core::data_dir()`.
pub fn shared_plugin_bundle_cache() -> Arc<PluginBundleCacheCore> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static CACHE: PluginBundleCacheSlot = PluginBundleCacheSlot::new();
        CACHE.get_for_dir(nsh_core::data_dir().as_deref())
    }
    #[cfg(target_arch = "wasm32")]
    {
        use std::sync::OnceLock;
        static CACHE: OnceLock<Arc<PluginBundleCacheCore>> = OnceLock::new();
        Arc::clone(CACHE.get_or_init(|| Arc::new(PluginBundleCacheCore::open_default())))
    }
}

fn now_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

/// Persistent `(pluginId, sha256)` client extension bundle cache exposed to TSX.
#[module]
pub struct PluginBundleCache;

#[module]
impl PluginBundleCache {
    /// Stores a base64-encoded client bundle after verifying its SHA-256 digest.
    ///
    /// Rejects mismatches with `bundle_sha256_mismatch` and never persists tampered bytes.
    pub fn put_base64(
        plugin_id: String,
        expected_sha256: String,
        payload_base64: String,
        api_version: Option<String>,
    ) -> Result<PluginBundleCacheEntryDto, String> {
        let bytes = STANDARD.decode(payload_base64.trim()).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("invalid base64 client bundle payload: {err}"),
                false,
            )
        })?;
        shared_plugin_bundle_cache().put(&plugin_id, &expected_sha256, bytes, api_version, now_ms())
    }

    /// Retrieves a cached client bundle as base64 after re-verifying its SHA-256 digest.
    ///
    /// Immediately drops corrupted entries and returns `bundle_sha256_mismatch` on mismatch.
    pub fn get_base64(
        plugin_id: String,
        expected_sha256: String,
    ) -> Result<Option<String>, String> {
        let found = shared_plugin_bundle_cache().get(&plugin_id, &expected_sha256)?;
        Ok(found.map(|(_, bytes)| STANDARD.encode(bytes)))
    }

    /// Lists all cached `(pluginId, sha256)` bundle entries advertised in `plugin.catalog.get.request`.
    pub fn list() -> Result<Vec<PluginBundleCacheEntryDto>, String> {
        shared_plugin_bundle_cache().cached_client_bundles()
    }

    /// Removes one cached `(pluginId, sha256)` bundle entry.
    pub fn remove(plugin_id: String, sha256: String) -> Result<bool, String> {
        shared_plugin_bundle_cache().remove(&plugin_id, &sha256)
    }

    /// Removes all cached bundle entries belonging to `plugin_id`.
    pub fn remove_plugin(plugin_id: String) -> Result<u64, String> {
        shared_plugin_bundle_cache().remove_plugin(&plugin_id)
    }

    /// Clears every entry from the persistent client bundle cache.
    pub fn clear() -> Result<(), String> {
        shared_plugin_bundle_cache().clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_cache_verifies_sha256_on_put_and_get() {
        let cache = PluginBundleCacheCore::new(Box::new(MemoryPluginBundleStore::new()));
        let bytes = b"signed-extension-bundle-v1".to_vec();
        let digest = compute_sha256_hex(&bytes);

        let entry = cache
            .put(
                "hello-plugin",
                &digest.to_ascii_uppercase(),
                bytes.clone(),
                Some("1.0.0".to_owned()),
                100,
            )
            .expect("valid digest should store");
        assert_eq!(entry.sha256, digest);
        assert_eq!(entry.byte_len, bytes.len() as u64);

        let (_, loaded) = cache
            .get("hello-plugin", &digest)
            .expect("valid get")
            .expect("should hit");
        assert_eq!(loaded, bytes);

        let bad_digest = "0".repeat(64);
        let err = cache
            .put("hello-plugin", &bad_digest, b"tampered".to_vec(), None, 101)
            .expect_err("mismatch must fail");
        assert!(err.contains(CODE_BUNDLE_SHA256_MISMATCH), "got: {err}");
        assert_eq!(cache.get("hello-plugin", &bad_digest).unwrap(), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sqlite_bundle_cache_persists_across_reopen_and_drops_tampered_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("bundles.db");
        let bytes = b"authentic-client-bundle".to_vec();
        let digest = compute_sha256_hex(&bytes);

        {
            let store = SqlitePluginBundleStore::open(&db_path).expect("open sqlite");
            let cache = PluginBundleCacheCore::new(Box::new(store));
            cache
                .put(
                    "panel-plugin",
                    &digest,
                    bytes.clone(),
                    Some("1.2.0".to_owned()),
                    500,
                )
                .expect("put ok");
            let listed = cache.cached_client_bundles().expect("list ok");
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].plugin_id, "panel-plugin");
            assert_eq!(listed[0].sha256, digest);
        }

        // Tamper directly with the SQLite BLOB to simulate on-disk corruption/tampering.
        {
            let conn = rusqlite::Connection::open(&db_path).expect("reopen raw sqlite");
            conn.execute(
                "UPDATE plugin_client_bundles SET bytes = ?1 WHERE plugin_id = ?2",
                rusqlite::params![b"evil-tampered-bytes".to_vec(), "panel-plugin"],
            )
            .expect("tamper row");
        }

        // Reopen via PluginBundleCacheCore: get must drop the entry and return bundle_sha256_mismatch.
        let store = SqlitePluginBundleStore::open(&db_path).expect("reopen sqlite");
        let cache = PluginBundleCacheCore::new(Box::new(store));
        let err = cache
            .get("panel-plugin", &digest)
            .expect_err("tampered row must fail");
        assert!(err.contains(CODE_BUNDLE_SHA256_MISMATCH), "got: {err}");
        assert!(
            cache
                .cached_client_bundles()
                .expect("list after drop")
                .is_empty(),
            "corrupt entry must be dropped immediately"
        );
    }

    #[test]
    fn rejects_invalid_sha256_format_and_empty_plugin_id() {
        let cache = PluginBundleCacheCore::new(Box::new(MemoryPluginBundleStore::new()));
        let err = cache
            .put("", &"a".repeat(64), b"x".to_vec(), None, 1)
            .expect_err("empty plugin id");
        assert!(err.contains(CODE_INVALID_ARGUMENT));

        let err = cache
            .put("p1", "not-a-sha", b"x".to_vec(), None, 1)
            .expect_err("bad sha256");
        assert!(err.contains(CODE_INVALID_ARGUMENT));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn data_dir_slot_isolates_dirs_rebinds_and_releases_old_sqlite_handle() {
        let slot = PluginBundleCacheSlot::new();
        let bytes_a = b"bundle-from-dir-a".to_vec();
        let digest_a = compute_sha256_hex(&bytes_a);
        let bytes_b = b"bundle-from-dir-b".to_vec();
        let digest_b = compute_sha256_hex(&bytes_b);

        // None uses in-memory fallback and stays pointer-stable.
        let mem_1 = slot.get_for_dir(None);
        let mem_2 = slot.get_for_dir(None);
        assert!(Arc::ptr_eq(&mem_1, &mem_2));
        mem_1
            .put("mem-plugin", &digest_a, bytes_a.clone(), None, 1)
            .expect("mem put");

        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        let cache_a1 = slot.get_for_dir(Some(dir_a.path()));
        let cache_a2 = slot.get_for_dir(Some(dir_a.path()));
        assert!(Arc::ptr_eq(&cache_a1, &cache_a2));
        assert!(cache_a1.cached_client_bundles().unwrap().is_empty());
        cache_a1
            .put(
                "p-a",
                &digest_a,
                bytes_a.clone(),
                Some("1.0.0".to_owned()),
                10,
            )
            .expect("put a");
        assert!(dir_a.path().join("lyrel-plugin-bundles.db").exists());
        drop(cache_a1);
        drop(cache_a2);

        // Rebinding to dir_b isolates from dir_a and releases dir_a's SQLite handle.
        let cache_b = slot.get_for_dir(Some(dir_b.path()));
        assert!(cache_b.cached_client_bundles().unwrap().is_empty());
        cache_b
            .put(
                "p-b",
                &digest_b,
                bytes_b.clone(),
                Some("2.0.0".to_owned()),
                20,
            )
            .expect("put b");

        // Cleanup dir_a safely without disturbing dir_b.
        drop(dir_a);
        let (_, loaded_b) = cache_b
            .get("p-b", &digest_b)
            .expect("get b")
            .expect("entry b present");
        assert_eq!(loaded_b, bytes_b);

        // Rebind to fresh dir_c and confirm clean isolation.
        let dir_c = tempfile::tempdir().expect("tempdir c");
        let cache_c = slot.get_for_dir(Some(dir_c.path()));
        assert!(cache_c.cached_client_bundles().unwrap().is_empty());
    }
}
