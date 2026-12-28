//! Persisted plugin registry (`$LYREL_HOME/plugins/registry.json`).
//!
//! Stores installed plugin records, `enabled` / `required` flags, install directory paths,
//! source metadata, and validated `lyrel-plugin.json` manifest snapshots. Never deletes
//! `<LYREL_HOME>/plugin-data/<pluginId>`.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use lyrel_protocol::plugin_manifest::PluginManifest;
use lyrel_protocol::session::plugins::PluginSourceKind;
use serde::{Deserialize, Serialize};

use crate::atomic_fs::{
    AtomicFsError, ensure_private_dir, read_file_with_retry, write_json_atomic,
};
use crate::paths::plugins_registry_path;

/// Schema version for `$LYREL_HOME/plugins/registry.json`.
pub const PLUGIN_REGISTRY_SCHEMA_VERSION: u32 = 1;

/// Persisted metadata for one installed plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPluginRecord {
    /// Unique plugin identifier matching `manifest.id`.
    pub id: String,
    /// Directory containing `lyrel-plugin.json` and the server executable entry.
    pub install_dir: PathBuf,
    /// Installation source kind.
    pub source_kind: PluginSourceKind,
    /// Source locator string (directory path, git URL, or registry id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Optional git ref/commit recorded for managed source updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    /// Whether the plugin is enabled for execution when `pluginsEnabled` is true.
    pub enabled: bool,
    /// Whether failure or unexpected exit triggers daemon fail-closed fatal shutdown.
    pub required: bool,
    /// Last validated `lyrel-plugin.json` manifest snapshot.
    pub manifest: PluginManifest,
    /// RFC-3339 installation timestamp.
    pub installed_at: String,
    /// RFC-3339 last-updated timestamp.
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginRegistryFile {
    schema_version: u32,
    plugins: BTreeMap<String, InstalledPluginRecord>,
}

impl Default for PluginRegistryFile {
    fn default() -> Self {
        Self {
            schema_version: PLUGIN_REGISTRY_SCHEMA_VERSION,
            plugins: BTreeMap::new(),
        }
    }
}

/// File-backed registry of installed plugins under `$LYREL_HOME/plugins/registry.json`.
pub struct PluginRegistryStore {
    path: PathBuf,
    plugins: BTreeMap<String, InstalledPluginRecord>,
}

impl PluginRegistryStore {
    /// Loads `$LYREL_HOME/plugins/registry.json`, returning an empty registry if absent.
    pub fn load(home: &Path) -> Self {
        let path = plugins_registry_path(home);
        let plugins = match read_file_with_retry(&path) {
            Ok(bytes) => serde_json::from_slice::<PluginRegistryFile>(&bytes)
                .map(|file| file.plugins)
                .unwrap_or_default(),
            Err(AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => BTreeMap::new(),
        };
        Self { path, plugins }
    }

    /// Persists the current registry atomically with private file permissions.
    pub fn save(&self) -> Result<(), AtomicFsError> {
        if let Some(parent) = self.path.parent() {
            ensure_private_dir(parent)?;
        }
        let file = PluginRegistryFile {
            schema_version: PLUGIN_REGISTRY_SCHEMA_VERSION,
            plugins: self.plugins.clone(),
        };
        write_json_atomic(&self.path, &file)
    }

    /// Returns a cloned snapshot of one installed plugin record.
    pub fn get(&self, plugin_id: &str) -> Option<InstalledPluginRecord> {
        self.plugins.get(plugin_id).cloned()
    }

    /// Returns all installed plugin records ordered deterministically by plugin ID.
    pub fn list(&self) -> Vec<InstalledPluginRecord> {
        self.plugins.values().cloned().collect()
    }

    /// Inserts or replaces a plugin record and persists the registry atomically.
    pub fn upsert(&mut self, mut record: InstalledPluginRecord) -> Result<(), AtomicFsError> {
        let id = record.id.clone();
        record.updated_at = now_rfc3339();
        let prev = self.plugins.insert(id.clone(), record);
        if let Err(err) = self.save() {
            match prev {
                Some(old) => {
                    self.plugins.insert(id, old);
                }
                None => {
                    self.plugins.remove(&id);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    /// Removes a plugin record from the registry and persists atomically.
    ///
    /// Never touches `<LYREL_HOME>/plugin-data/<pluginId>`.
    pub fn remove(
        &mut self,
        plugin_id: &str,
    ) -> Result<Option<InstalledPluginRecord>, AtomicFsError> {
        let removed = self.plugins.remove(plugin_id);
        if removed.is_some()
            && let Err(err) = self.save()
        {
            if let Some(old) = removed {
                self.plugins.insert(old.id.clone(), old);
            }
            return Err(err);
        }
        Ok(removed)
    }
}

/// Returns the current UTC timestamp formatted as RFC-3339 with millisecond precision.
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
