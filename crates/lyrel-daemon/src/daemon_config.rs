//! Atomic persisted daemon configuration (`$LYREL_HOME/lyrel.json`).
//!
//! Reads missing top-level/nested keys from a sibling `paseo.json` on load without ever
//! modifying that legacy file. Unknown JSON keys are preserved across writes so sibling
//! subsystems (such as `daemon.mcpServer`) can share the same file cleanly.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio::sync::broadcast;

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};
use crate::paths::{daemon_config_path, legacy_daemon_config_path};

/// Errors produced when loading or persisting daemon configuration.
#[derive(Debug, Error)]
pub enum DaemonConfigError {
    /// Patch payload must be a JSON object.
    #[error("daemon config patch must be a JSON object")]
    InvalidPatch,
    /// Atomic write or read error.
    #[error(transparent)]
    Atomic(#[from] AtomicFsError),
}

impl DaemonConfigError {
    /// Stable RPC error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidPatch => "invalid_config",
            Self::Atomic(_) => "daemon_config_io_error",
        }
    }
}

/// Thread-safe store backing `get_daemon_config_request` / `set_daemon_config_request`.
pub struct DaemonConfigStore {
    path: PathBuf,
    current: Mutex<Value>,
    changes_tx: broadcast::Sender<Value>,
}

impl DaemonConfigStore {
    /// Opens `$LYREL_HOME/lyrel.json`, overlaying missing keys from `$LYREL_HOME/paseo.json`.
    pub fn open(home: &Path) -> Self {
        let path = daemon_config_path(home);
        let legacy_path = legacy_daemon_config_path(home);
        let initial = load_merged_config(&path, &legacy_path);
        let (changes_tx, _) = broadcast::channel(64);
        Self {
            path,
            current: Mutex::new(initial),
            changes_tx,
        }
    }

    /// Returns a cloned snapshot of the current daemon configuration object.
    pub fn get(&self) -> Value {
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the effective host-wide **Check usage** toggle (`usage.enabled`), defaulting to `true`.
    pub fn usage_enabled(&self) -> bool {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        usage_enabled_in_value(&guard)
    }

    /// Returns the effective host-wide browser-tools toggle (`browserTools.enabled` /
    /// `daemon.browserTools.enabled`), defaulting to `true`.
    pub fn browser_tools_enabled(&self) -> bool {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        browser_tools_enabled_in_value(&guard)
    }

    /// Returns the effective host-wide third-party **Plugin** trust gate (`pluginsEnabled` /
    /// `daemon.pluginsEnabled`), defaulting to `false` (fail-closed).
    pub fn plugins_enabled(&self) -> bool {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        plugins_enabled_in_value(&guard)
    }

    /// Returns the persisted opt-in enablement override for a built-in provider
    /// (`providers.<provider_id>.enabled`), or `None` when unset.
    pub fn provider_enabled(&self, provider_id: &str) -> Option<bool> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get("providers")
            .and_then(|p| p.get(provider_id))
            .and_then(|entry| entry.get("enabled"))
            .and_then(Value::as_bool)
    }

    /// Persists the opt-in enablement toggle for a built-in provider under
    /// `providers.<provider_id>.enabled` in `$LYREL_HOME/lyrel.json`.
    pub fn set_provider_enabled(
        &self,
        provider_id: &str,
        enabled: bool,
    ) -> Result<Value, DaemonConfigError> {
        self.apply_patch(&json!({
            "providers": {
                provider_id: {
                    "enabled": enabled
                }
            }
        }))
    }

    /// Returns configured additional allowed hostnames (`hostnames` / `daemon.hostnames`).
    pub fn allowed_hostnames(&self) -> HashSet<String> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let mut hosts = HashSet::new();
        for list in [
            guard.get("hostnames").and_then(Value::as_array),
            guard
                .get("daemon")
                .and_then(|d| d.get("hostnames"))
                .and_then(Value::as_array),
        ]
        .into_iter()
        .flatten()
        {
            for item in list {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    hosts.insert(s.to_owned());
                }
            }
        }
        hosts
    }

    /// Deep-merges `patch` into the current configuration, writes atomically to `lyrel.json`,
    /// and notifies subscribers. Preserves unknown sibling keys.
    pub fn apply_patch(&self, patch: &Value) -> Result<Value, DaemonConfigError> {
        if !patch.is_object() {
            return Err(DaemonConfigError::InvalidPatch);
        }
        let updated = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = guard.clone();
            if !next.is_object() {
                next = Value::Object(Map::new());
            }
            deep_merge(&mut next, patch);
            write_json_atomic(&self.path, &next)?;
            *guard = next.clone();
            next
        };
        let _ = self.changes_tx.send(updated.clone());
        Ok(updated)
    }

    /// Subscribes to live configuration snapshots after each persisted update.
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.changes_tx.subscribe()
    }

    /// Path to the primary configuration file (`$LYREL_HOME/lyrel.json`).
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn load_merged_config(primary: &Path, legacy: &Path) -> Value {
    let mut base = read_json_object(legacy).unwrap_or_else(|| json!({}));
    if let Some(primary_obj) = read_json_object(primary) {
        deep_merge(&mut base, &primary_obj);
    }
    base
}

fn read_json_object(path: &Path) -> Option<Value> {
    let bytes = match read_file_with_retry(path) {
        Ok(b) => b,
        Err(AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return None,
        Err(_) => return None,
    };
    let parsed: Value = serde_json::from_slice(&bytes).ok()?;
    parsed.is_object().then_some(parsed)
}

fn deep_merge(target: &mut Value, patch: &Value) {
    let (Some(target_map), Some(patch_map)) = (target.as_object_mut(), patch.as_object()) else {
        return;
    };
    for (key, value) in patch_map {
        if value.is_object() {
            let entry = target_map
                .entry(key.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            deep_merge(entry, value);
        } else {
            target_map.insert(key.clone(), value.clone());
        }
    }
}

fn usage_enabled_in_value(value: &Value) -> bool {
    if let Some(enabled) = value
        .get("usage")
        .and_then(|u| u.get("enabled"))
        .and_then(Value::as_bool)
    {
        return enabled;
    }
    if let Some(enabled) = value
        .get("daemon")
        .and_then(|d| d.get("usage"))
        .and_then(|u| u.get("enabled"))
        .and_then(Value::as_bool)
    {
        return enabled;
    }
    true
}

fn browser_tools_enabled_in_value(value: &Value) -> bool {
    if let Some(enabled) = value.get("browserTools").and_then(|b| {
        b.as_bool()
            .or_else(|| b.get("enabled").and_then(Value::as_bool))
    }) {
        return enabled;
    }
    if let Some(enabled) = value
        .get("daemon")
        .and_then(|d| d.get("browserTools"))
        .and_then(|b| {
            b.as_bool()
                .or_else(|| b.get("enabled").and_then(Value::as_bool))
        })
    {
        return enabled;
    }
    true
}

fn plugins_enabled_in_value(value: &Value) -> bool {
    if let Some(enabled) = value.get("pluginsEnabled").and_then(Value::as_bool) {
        return enabled;
    }
    if let Some(enabled) = value
        .get("daemon")
        .and_then(|d| d.get("pluginsEnabled"))
        .and_then(Value::as_bool)
    {
        return enabled;
    }
    false
}
