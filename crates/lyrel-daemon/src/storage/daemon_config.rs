//! Atomic persisted daemon configuration (`$LYREL_HOME/lyrel.json`).
//!
//! Reads missing top-level/nested keys from a sibling `paseo.json` on load without ever
//! modifying that legacy file. Unknown JSON keys are preserved across writes so sibling
//! subsystems (such as `daemon.mcpServer`) can share the same file cleanly.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio::sync::broadcast;

use crate::agents::normalize_provider_id;
use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};
use crate::paths::{daemon_config_path, legacy_daemon_config_path};

/// Per-provider user preferences persisted in `$LYREL_HOME/lyrel.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreferenceEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_thinking: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_options: BTreeMap<String, Value>,
}

/// Persisted provider ordering and per-provider overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreferences {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, ProviderPreferenceEntry>,
}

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
    /// (`providerPreferences.overrides.<id>.enabled` or legacy `providers.<id>.enabled`), or `None` when unset.
    pub fn provider_enabled(&self, provider_id: &str) -> Option<bool> {
        let canonical = normalize_provider_id(provider_id);
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(enabled) = guard
            .get("providerPreferences")
            .and_then(|p| p.get("overrides"))
            .and_then(|o| o.get(canonical).or_else(|| o.get(provider_id)))
            .and_then(|entry| entry.get("enabled"))
            .and_then(Value::as_bool)
        {
            return Some(enabled);
        }
        guard
            .get("providers")
            .and_then(|p| p.get(canonical).or_else(|| p.get(provider_id)))
            .and_then(|entry| entry.get("enabled"))
            .and_then(Value::as_bool)
    }

    /// Persists the opt-in enablement toggle for a built-in provider under
    /// `providerPreferences.overrides.<id>.enabled` and `providers.<id>.enabled` in `$LYREL_HOME/lyrel.json`.
    pub fn set_provider_enabled(
        &self,
        provider_id: &str,
        enabled: bool,
    ) -> Result<Value, DaemonConfigError> {
        let canonical = normalize_provider_id(provider_id).to_owned();
        self.apply_patch(&json!({
            "providers": {
                &canonical: {
                    "enabled": enabled
                }
            },
            "providerPreferences": {
                "overrides": {
                    &canonical: {
                        "enabled": enabled
                    }
                }
            }
        }))
    }

    /// Returns the full persisted [`ProviderPreferences`] snapshot (`order` + `overrides`).
    pub fn provider_preferences(&self) -> ProviderPreferences {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        provider_preferences_from_value(&guard)
    }

    /// Replaces the persisted preferences for a single provider ID, syncing `providers.<id>.enabled`
    /// when `enabled` is specified.
    pub fn set_provider_preference(
        &self,
        provider_id: &str,
        entry: ProviderPreferenceEntry,
    ) -> Result<ProviderPreferences, DaemonConfigError> {
        let canonical = normalize_provider_id(provider_id).to_owned();
        let updated = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = guard.clone();
            if !next.is_object() {
                next = Value::Object(Map::new());
            }
            let mut prefs = provider_preferences_from_value(&next);
            if entry == ProviderPreferenceEntry::default() {
                prefs.overrides.remove(&canonical);
            } else {
                prefs.overrides.insert(canonical.clone(), entry.clone());
            }
            write_provider_preferences_to_value(&mut next, &prefs);
            if let Some(enabled) = entry.enabled {
                deep_merge(
                    &mut next,
                    &json!({ "providers": { &canonical: { "enabled": enabled } } }),
                );
            }
            write_json_atomic(&self.path, &next)?;
            *guard = next.clone();
            next
        };
        let _ = self.changes_tx.send(updated.clone());
        Ok(provider_preferences_from_value(&updated))
    }

    /// Replaces the full [`ProviderPreferences`] object atomically.
    pub fn set_provider_preferences(
        &self,
        mut prefs: ProviderPreferences,
    ) -> Result<ProviderPreferences, DaemonConfigError> {
        prefs.order = normalize_order(prefs.order);
        let mut normalized_overrides = BTreeMap::new();
        for (id, entry) in prefs.overrides {
            let canonical = normalize_provider_id(&id).to_owned();
            if !canonical.is_empty() {
                normalized_overrides.insert(canonical, entry);
            }
        }
        prefs.overrides = normalized_overrides;
        let updated = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = guard.clone();
            if !next.is_object() {
                next = Value::Object(Map::new());
            }
            write_provider_preferences_to_value(&mut next, &prefs);
            for (id, entry) in &prefs.overrides {
                if let Some(enabled) = entry.enabled {
                    deep_merge(
                        &mut next,
                        &json!({ "providers": { id: { "enabled": enabled } } }),
                    );
                }
            }
            write_json_atomic(&self.path, &next)?;
            *guard = next.clone();
            next
        };
        let _ = self.changes_tx.send(updated.clone());
        Ok(provider_preferences_from_value(&updated))
    }

    /// Replaces the persisted provider display ordering (`providerPreferences.order`).
    pub fn set_provider_order(
        &self,
        order: Vec<String>,
    ) -> Result<ProviderPreferences, DaemonConfigError> {
        let mut prefs = self.provider_preferences();
        prefs.order = normalize_order(order);
        self.set_provider_preferences(prefs)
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

fn normalize_order(order: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(order.len());
    for raw in order {
        let id = normalize_provider_id(&raw).to_owned();
        if !id.is_empty() && seen.insert(id.clone()) {
            out.push(id);
        }
    }
    out
}

fn provider_preferences_from_value(value: &Value) -> ProviderPreferences {
    let mut prefs = value
        .get("providerPreferences")
        .and_then(|v| serde_json::from_value::<ProviderPreferences>(v.clone()).ok())
        .unwrap_or_default();
    prefs.order = normalize_order(prefs.order);
    let mut normalized = BTreeMap::new();
    for (id, entry) in prefs.overrides {
        let canonical = normalize_provider_id(&id).to_owned();
        if !canonical.is_empty() {
            normalized.insert(canonical, entry);
        }
    }
    // Fold legacy `providers.<id>.enabled` when not already specified in `providerPreferences`.
    if let Some(providers_obj) = value.get("providers").and_then(Value::as_object) {
        for (id, raw_entry) in providers_obj {
            if matches!(id.as_str(), "local" | "openai") {
                continue;
            }
            if let Some(enabled) = raw_entry.get("enabled").and_then(Value::as_bool) {
                let canonical = normalize_provider_id(id).to_owned();
                let entry = normalized.entry(canonical).or_default();
                if entry.enabled.is_none() {
                    entry.enabled = Some(enabled);
                }
            }
        }
    }
    prefs.overrides = normalized;
    prefs
}

fn write_provider_preferences_to_value(root: &mut Value, prefs: &ProviderPreferences) {
    if let Some(obj) = root.as_object_mut() {
        let serialized = serde_json::to_value(prefs).unwrap_or_else(|_| json!({}));
        obj.insert("providerPreferences".to_owned(), serialized);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn provider_preferences_roundtrip_normalizes_aliases_and_syncs_enabled() {
        let tmp = TempDir::new().expect("temp dir");
        let store = DaemonConfigStore::open(tmp.path());

        store
            .set_provider_order(vec![
                "kimi".to_owned(),
                "traecli".to_owned(),
                "muse".to_owned(),
                "kimi".to_owned(),
            ])
            .expect("set order");

        let prefs = store
            .set_provider_preference(
                "muse",
                ProviderPreferenceEntry {
                    enabled: Some(false),
                    custom_args: vec!["--fast".to_owned()],
                    default_model: Some("muse-1".to_owned()),
                    default_mode: Some("auto".to_owned()),
                    default_thinking: Some("high".to_owned()),
                    ..Default::default()
                },
            )
            .expect("set preference");

        assert_eq!(prefs.order, vec!["kimi", "trae", "muse-code"]);
        let entry = prefs.overrides.get("muse-code").expect("canonical key");
        assert_eq!(entry.enabled, Some(false));
        assert_eq!(entry.custom_args, vec!["--fast".to_owned()]);
        assert_eq!(entry.default_model.as_deref(), Some("muse-1"));
        assert_eq!(store.provider_enabled("muse-code"), Some(false));
        assert_eq!(store.provider_enabled("muse"), Some(false));
        assert_eq!(store.provider_enabled("kimi"), None);

        store
            .set_provider_enabled("traecli", false)
            .expect("disable via legacy helper");
        assert_eq!(store.provider_enabled("trae"), Some(false));
        let reloaded = DaemonConfigStore::open(tmp.path()).provider_preferences();
        assert_eq!(
            reloaded.overrides.get("trae").and_then(|e| e.enabled),
            Some(false)
        );
    }
}
