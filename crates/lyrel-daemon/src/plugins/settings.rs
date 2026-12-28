//! Plugin settings registration, validation state machine (`ready` vs `invalid`), persistence
//! inside `<LYREL_HOME>/plugin-data/<pluginId>/settings.json`, and change subscription stream.
//!
//! Guarantees:
//! - Clearly distinguishes `PluginSettingsState::Ready { revision, values }` from
//!   `PluginSettingsState::Invalid { revision, errors }`.
//! - Monotonic per-plugin `revision` advances on every accepted or rejected settings update.
//! - Invalid updates never overwrite previously valid persisted values on disk (so callers can
//!   always inspect the validation errors while recovering cleanly on the next valid update).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lyrel_plugin_sdk::protocol::{PluginSettingError, PluginSettingsState};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_json_atomic};
use crate::paths::plugin_data_dir;

/// Settings filename persisted under `<LYREL_HOME>/plugin-data/<pluginId>/`.
pub const PLUGIN_SETTINGS_FILENAME: &str = "settings.json";

/// Broadcast channel capacity for plugin settings state transitions.
const SETTINGS_CHANNEL_CAPACITY: usize = 64;

struct PluginSettingsEntry {
    schema: Option<Value>,
    state: PluginSettingsState,
    revision: u64,
}

impl Default for PluginSettingsEntry {
    fn default() -> Self {
        Self {
            schema: None,
            state: PluginSettingsState::Ready {
                revision: 0,
                values: json!({}),
            },
            revision: 0,
        }
    }
}

/// Thread-safe registry of plugin settings schemas, validated state snapshots, and subscribers.
pub struct PluginSettingsStore {
    lyrel_home: PathBuf,
    entries: Mutex<HashMap<String, PluginSettingsEntry>>,
    tx: broadcast::Sender<(String, PluginSettingsState)>,
}

impl PluginSettingsStore {
    /// Creates a new settings store rooted at `lyrel_home`.
    pub fn new(lyrel_home: PathBuf) -> Self {
        let (tx, _) = broadcast::channel(SETTINGS_CHANNEL_CAPACITY);
        Self {
            lyrel_home,
            entries: Mutex::new(HashMap::new()),
            tx,
        }
    }

    /// Returns the settings file path for `plugin_id` (`<LYREL_HOME>/plugin-data/<id>/settings.json`).
    pub fn settings_path(&self, plugin_id: &str) -> PathBuf {
        plugin_data_dir(&self.lyrel_home, plugin_id).join(PLUGIN_SETTINGS_FILENAME)
    }

    /// Subscribes to live `(plugin_id, PluginSettingsState)` transition events.
    pub fn subscribe(&self) -> broadcast::Receiver<(String, PluginSettingsState)> {
        self.tx.subscribe()
    }

    /// Registers or replaces a plugin's settings JSON schema, loading any persisted values from
    /// disk if not yet loaded, and validating immediately.
    pub fn register_schema(&self, plugin_id: &str, schema: Option<Value>) -> PluginSettingsState {
        let path = self.settings_path(plugin_id);
        let disk_value = read_settings_file(&path);
        let (state, changed) = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let is_new = !guard.contains_key(plugin_id);
            let entry = guard.entry(plugin_id.to_owned()).or_default();
            entry.schema = schema;
            let candidate = if is_new {
                disk_value.unwrap_or_else(|| json!({}))
            } else {
                match &entry.state {
                    PluginSettingsState::Ready { values, .. } => values.clone(),
                    PluginSettingsState::Invalid { .. } => disk_value.unwrap_or_else(|| json!({})),
                }
            };
            let errors = validate_against_schema(&candidate, entry.schema.as_ref());
            let next_state = if errors.is_empty() {
                if !is_new {
                    entry.revision += 1;
                }
                PluginSettingsState::Ready {
                    revision: entry.revision,
                    values: candidate,
                }
            } else {
                if !is_new {
                    entry.revision += 1;
                }
                PluginSettingsState::Invalid {
                    revision: entry.revision,
                    errors,
                }
            };
            let changed = entry.state != next_state;
            entry.state = next_state.clone();
            (next_state, changed)
        };
        if changed {
            let _ = self.tx.send((plugin_id.to_owned(), state.clone()));
        }
        state
    }

    /// Returns the current [`PluginSettingsState`] snapshot for `plugin_id`.
    pub fn get_state(&self, plugin_id: &str) -> PluginSettingsState {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(plugin_id)
            .map(|e| e.state.clone())
            .unwrap_or(PluginSettingsState::Ready {
                revision: 0,
                values: json!({}),
            })
    }

    /// Validates and applies a settings update for `plugin_id`.
    ///
    /// - Valid values persist atomically to `settings.json` and transition to
    ///   `Ready { revision, values }`.
    /// - Invalid values keep the previous valid file untouched on disk and transition to
    ///   `Invalid { revision, errors }`.
    pub fn update_settings(&self, plugin_id: &str, values: Value) -> PluginSettingsState {
        let path = self.settings_path(plugin_id);
        let next_state = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.entry(plugin_id.to_owned()).or_default();
            let errors = validate_against_schema(&values, entry.schema.as_ref());
            entry.revision += 1;
            let state = if errors.is_empty() {
                if let Some(parent) = path.parent() {
                    let _ = ensure_private_dir(parent);
                }
                if let Err(err) = write_json_atomic(&path, &values) {
                    PluginSettingsState::Invalid {
                        revision: entry.revision,
                        errors: vec![PluginSettingError {
                            path: "$".to_owned(),
                            message: format!("failed to persist settings: {err}"),
                        }],
                    }
                } else {
                    PluginSettingsState::Ready {
                        revision: entry.revision,
                        values,
                    }
                }
            } else {
                PluginSettingsState::Invalid {
                    revision: entry.revision,
                    errors,
                }
            };
            entry.state = state.clone();
            state
        };

        let _ = self.tx.send((plugin_id.to_owned(), next_state.clone()));
        next_state
    }
}

fn read_settings_file(path: &Path) -> Option<Value> {
    match read_file_with_retry(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(crate::atomic_fs::AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            None
        }
        Err(_) => None,
    }
}

/// Validates a candidate plugin settings value against an optional declarative JSON Schema object.
pub fn validate_against_schema(value: &Value, schema: Option<&Value>) -> Vec<PluginSettingError> {
    let mut errors = Vec::new();
    let Some(obj) = value.as_object() else {
        errors.push(PluginSettingError {
            path: "$".to_owned(),
            message: "settings value must be a JSON object".to_owned(),
        });
        return errors;
    };

    let Some(schema_obj) = schema.and_then(Value::as_object) else {
        return errors;
    };

    // Check required keys.
    if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
        for req in required {
            if let Some(key) = req.as_str()
                && !obj.contains_key(key)
            {
                errors.push(PluginSettingError {
                    path: key.to_owned(),
                    message: format!("missing required setting '{key}'"),
                });
            }
        }
    }

    let properties = schema_obj.get("properties").and_then(Value::as_object);
    let forbid_additional = schema_obj
        .get("additionalProperties")
        .and_then(Value::as_bool)
        == Some(false);

    if forbid_additional {
        for key in obj.keys() {
            let known = properties.is_some_and(|p| p.contains_key(key));
            if !known {
                errors.push(PluginSettingError {
                    path: key.clone(),
                    message: format!("unexpected setting '{key}'"),
                });
            }
        }
    }

    if let Some(props) = properties {
        for (key, prop_schema) in props {
            let Some(val) = obj.get(key) else {
                continue;
            };
            validate_property(key, val, prop_schema, &mut errors);
        }
    }

    errors
}

fn validate_property(
    path: &str,
    val: &Value,
    prop_schema: &Value,
    errors: &mut Vec<PluginSettingError>,
) {
    let Some(schema) = prop_schema.as_object() else {
        return;
    };

    if let Some(expected_type) = schema.get("type").and_then(Value::as_str) {
        let type_ok = match expected_type {
            "string" => val.is_string(),
            "boolean" => val.is_boolean(),
            "number" => val.is_number(),
            "integer" => val.is_i64() || val.is_u64(),
            "array" => val.is_array(),
            "object" => val.is_object(),
            "null" => val.is_null(),
            _ => true,
        };
        if !type_ok {
            errors.push(PluginSettingError {
                path: path.to_owned(),
                message: format!("expected type '{expected_type}'"),
            });
            return;
        }
    }

    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(val)
    {
        errors.push(PluginSettingError {
            path: path.to_owned(),
            message: "value is not in allowed enum set".to_owned(),
        });
    }

    if let Some(s) = val.as_str() {
        let len = s.chars().count();
        if let Some(min_len) = schema.get("minLength").and_then(Value::as_u64)
            && (len as u64) < min_len
        {
            errors.push(PluginSettingError {
                path: path.to_owned(),
                message: format!("must have length >= {min_len}"),
            });
        }
        if let Some(max_len) = schema.get("maxLength").and_then(Value::as_u64)
            && (len as u64) > max_len
        {
            errors.push(PluginSettingError {
                path: path.to_owned(),
                message: format!("must have length <= {max_len}"),
            });
        }
    }

    if let Some(num) = val.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
            && num < min
        {
            errors.push(PluginSettingError {
                path: path.to_owned(),
                message: format!("must be >= {min}"),
            });
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
            && num > max
        {
            errors.push(PluginSettingError {
                path: path.to_owned(),
                message: format!("must be <= {max}"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_schema() -> Value {
        json!({
            "type": "object",
            "required": ["greeting"],
            "additionalProperties": false,
            "properties": {
                "greeting": { "type": "string", "minLength": 1, "maxLength": 20 },
                "retries": { "type": "integer", "minimum": 0, "maximum": 5 },
                "mode": { "type": "string", "enum": ["quiet", "loud"] }
            }
        })
    }

    #[test]
    fn transitions_between_ready_and_invalid_with_monotonic_revisions() {
        let tmp = TempDir::new().unwrap();
        let store = PluginSettingsStore::new(tmp.path().to_path_buf());
        let mut rx = store.subscribe();

        // Register schema with missing required `greeting` -> invalid at rev 0.
        let initial = store.register_schema("demo", Some(sample_schema()));
        assert!(matches!(
            initial,
            PluginSettingsState::Invalid { revision: 0, .. }
        ));
        let (pid, evt) = rx.try_recv().unwrap();
        assert_eq!(pid, "demo");
        assert_eq!(evt, initial);

        // Apply valid settings -> ready at rev 1 and persisted on disk.
        let ready = store.update_settings("demo", json!({ "greeting": "hi", "retries": 2 }));
        assert!(matches!(
            ready,
            PluginSettingsState::Ready { revision: 1, ref values } if values["greeting"] == "hi"
        ));
        assert!(store.settings_path("demo").is_file());

        // Apply invalid settings -> invalid at rev 2, persisted file untouched.
        let invalid = store.update_settings(
            "demo",
            json!({ "greeting": "", "retries": 9, "unknown": true }),
        );
        match invalid {
            PluginSettingsState::Invalid { revision, errors } => {
                assert_eq!(revision, 2);
                assert!(errors.iter().any(|e| e.path == "greeting"));
                assert!(errors.iter().any(|e| e.path == "retries"));
                assert!(errors.iter().any(|e| e.path == "unknown"));
            }
            other => panic!("expected invalid state, got {other:?}"),
        }
        let on_disk: Value =
            serde_json::from_slice(&std::fs::read(store.settings_path("demo")).unwrap()).unwrap();
        assert_eq!(on_disk["greeting"], "hi");

        // Recover to ready at rev 3.
        let recovered =
            store.update_settings("demo", json!({ "greeting": "welcome", "mode": "loud" }));
        assert!(matches!(
            recovered,
            PluginSettingsState::Ready { revision: 3, ref values } if values["mode"] == "loud"
        ));
    }

    #[test]
    fn loads_persisted_settings_on_restart_and_rejects_non_object_values() {
        let tmp = TempDir::new().unwrap();
        let store1 = PluginSettingsStore::new(tmp.path().to_path_buf());
        store1.register_schema("demo", Some(sample_schema()));
        store1.update_settings("demo", json!({ "greeting": "persisted" }));

        let store2 = PluginSettingsStore::new(tmp.path().to_path_buf());
        let loaded = store2.register_schema("demo", Some(sample_schema()));
        assert!(matches!(
            loaded,
            PluginSettingsState::Ready { ref values, .. } if values["greeting"] == "persisted"
        ));

        let bad = store2.update_settings("demo", json!(["not", "an", "object"]));
        assert!(matches!(bad, PluginSettingsState::Invalid { .. }));
    }
}
