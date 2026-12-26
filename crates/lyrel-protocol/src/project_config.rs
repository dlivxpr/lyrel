//! Dual-layer project configuration model (`lyrel.json` preferred, `paseo.json` fallback).
//!
//! [`ProjectConfigWire`] preserves the raw JSON shape losslessly — including unknown keys
//! and [`StringOrVec`] lifecycle commands — so editor round-trips never drop user fields.
//! [`ProjectConfigWire::normalize`] produces a typed [`ProjectConfigNormalized`] alongside
//! structured [`ConfigWarning`] entries, soft-degrading individual corrupt fields without
//! rejecting the whole project config.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Preferred Lyrel project configuration filename.
pub const PROJECT_CONFIG_FILENAME: &str = "lyrel.json";

/// Legacy Paseo project configuration filename used as fallback when `lyrel.json` is absent.
pub const LEGACY_PROJECT_CONFIG_FILENAME: &str = "paseo.json";

/// Maximum project configuration file size in bytes (`256 KiB`).
pub const MAX_PROJECT_CONFIG_BYTES: usize = 256 * 1024;

/// Maximum safe timer delay in milliseconds (`2^31 - 1`), matching Paseo's `teardownTimeoutMs` cap.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Returns candidate project configuration filenames in precedence order.
pub const fn project_config_filenames() -> [&'static str; 2] {
    [PROJECT_CONFIG_FILENAME, LEGACY_PROJECT_CONFIG_FILENAME]
}

/// Structured warning emitted when [`ProjectConfigWire::normalize`] soft-degrades a corrupt field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWarning {
    /// Dot/index path of the degraded field (e.g. `"worktree.teardownTimeoutMs"`).
    pub path: String,
    /// Human-readable reason explaining why the field was skipped or defaulted.
    pub reason: String,
}

impl ConfigWarning {
    fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
        }
    }
}

/// Raw lifecycle command value preserving either a single string or an array of strings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum StringOrVec {
    /// Single command string.
    String(String),
    /// Ordered list of command strings.
    Vec(Vec<String>),
    /// Unrecognized raw JSON value preserved losslessly until normalization.
    Other(Value),
}

impl<'de> Deserialize<'de> for StringOrVec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(s) => Ok(Self::String(s)),
            Value::Array(items) => {
                if let Some(strings) = items
                    .iter()
                    .map(Value::as_str)
                    .collect::<Option<Vec<&str>>>()
                {
                    Ok(Self::Vec(strings.into_iter().map(str::to_owned).collect()))
                } else {
                    Ok(Self::Other(Value::Array(items)))
                }
            }
            other => Ok(Self::Other(other)),
        }
    }
}

impl StringOrVec {
    fn normalize_into(&self, path: &str, warnings: &mut Vec<ConfigWarning>) -> Vec<String> {
        match self {
            Self::String(s) => {
                if s.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![s.clone()]
                }
            }
            Self::Vec(items) => items
                .iter()
                .filter(|item| !item.trim().is_empty())
                .cloned()
                .collect(),
            Self::Other(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    match item {
                        Value::String(s) => {
                            if !s.trim().is_empty() {
                                out.push(s.clone());
                            }
                        }
                        _ => warnings.push(ConfigWarning::new(
                            format!("{path}[{index}]"),
                            "expected command string",
                        )),
                    }
                }
                out
            }
            Self::Other(_) => {
                warnings.push(ConfigWarning::new(
                    path,
                    "expected string or array of strings",
                ));
                Vec::new()
            }
        }
    }
}

/// Validated `worktree.servicePorts` allocation rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicePortAllocation {
    /// Inclusive TCP port range formatted as `"start-end"` within `1..=65535`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    /// Optional executable script path returning an allocated port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_script: Option<String>,
}

fn validate_port_range(range: &str) -> Result<String, &'static str> {
    let trimmed = range.trim();
    let Some((start_str, end_str)) = trimmed.split_once('-') else {
        return Err("expected TCP port range formatted as 'start-end'");
    };
    if start_str.is_empty()
        || end_str.is_empty()
        || start_str.len() > 5
        || end_str.len() > 5
        || !start_str.bytes().all(|b| b.is_ascii_digit())
        || !end_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("expected TCP port range formatted as 'start-end'");
    }
    let start: u32 = start_str
        .parse()
        .map_err(|_| "invalid start port in range")?;
    let end: u32 = end_str.parse().map_err(|_| "invalid end port in range")?;
    if start < 1 || end > 65_535 || start > end {
        return Err("expected inclusive TCP port range from 1-65535 with start <= end");
    }
    Ok(trimmed.to_owned())
}

fn normalize_service_ports(
    raw: &Value,
    warnings: &mut Vec<ConfigWarning>,
) -> Option<ServicePortAllocation> {
    let Some(obj) = raw.as_object() else {
        warnings.push(ConfigWarning::new(
            "worktree.servicePorts",
            "expected object with 'range' or 'portScript'",
        ));
        return None;
    };

    let range = match obj.get("range") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match validate_port_range(s) {
            Ok(valid) => Some(valid),
            Err(reason) => {
                warnings.push(ConfigWarning::new("worktree.servicePorts", reason));
                return None;
            }
        },
        Some(_) => {
            warnings.push(ConfigWarning::new(
                "worktree.servicePorts",
                "expected string for 'range'",
            ));
            return None;
        }
    };

    let port_script = match obj.get("portScript") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                warnings.push(ConfigWarning::new(
                    "worktree.servicePorts",
                    "expected non-empty string for 'portScript'",
                ));
                return None;
            }
            Some(trimmed.to_owned())
        }
        Some(_) => {
            warnings.push(ConfigWarning::new(
                "worktree.servicePorts",
                "expected string for 'portScript'",
            ));
            return None;
        }
    };

    if range.is_none() && port_script.is_none() {
        warnings.push(ConfigWarning::new(
            "worktree.servicePorts",
            "expected 'range' or 'portScript'",
        ));
        return None;
    }

    Some(ServicePortAllocation { range, port_script })
}

/// Raw worktree configuration object preserving unknown fields and raw command shapes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeConfigRaw {
    /// Raw setup command(s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<StringOrVec>,
    /// Raw teardown command(s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teardown: Option<StringOrVec>,
    /// Raw teardown timeout value validated during normalization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teardown_timeout_ms: Option<Value>,
    /// Raw terminal startup definitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals: Option<Value>,
    /// Raw service port allocation rule validated during normalization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_ports: Option<Value>,
    /// Unknown keys preserved losslessly across editor round-trips.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Wrapper preserving either a parsed [`WorktreeConfigRaw`] or an invalid raw JSON value.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum WorktreeConfigField {
    /// Valid JSON object representation.
    Object(WorktreeConfigRaw),
    /// Non-object JSON value preserved losslessly and soft-degraded during normalization.
    Invalid(Value),
}

impl WorktreeConfigField {
    /// Returns the parsed object if this field is a JSON object.
    pub const fn as_object(&self) -> Option<&WorktreeConfigRaw> {
        match self {
            Self::Object(obj) => Some(obj),
            Self::Invalid(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for WorktreeConfigField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_object() {
            let obj = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self::Object(obj))
        } else {
            Ok(Self::Invalid(value))
        }
    }
}

/// Raw script entry preserving arbitrary properties losslessly.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptEntryRaw {
    /// Script kind (e.g. `"service"` or `"command"`).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Value>,
    /// Command definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Value>,
    /// Optional port declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<Value>,
    /// Unknown keys preserved losslessly.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Normalized script entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptEntryNormalized {
    /// Script kind if present.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Value>,
    /// Command definition if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Value>,
    /// Optional port declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<Value>,
    /// Unknown keys preserved from wire config.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One metadata generation prompt override entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataGenerationEntry {
    /// Optional custom prompt instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Unknown keys preserved losslessly.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Project-level metadata generation prompt overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataGeneration {
    /// Title generation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<MetadataGenerationEntry>,
    /// Branch name generation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<MetadataGenerationEntry>,
    /// Commit message generation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<MetadataGenerationEntry>,
    /// Pull request description generation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<MetadataGenerationEntry>,
    /// Unknown or legacy keys (e.g. `agentTitle`) preserved losslessly.
    // COMPAT(projectMetadataAgentTitle): added in v0.1.96, remove after 2026-12-16.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Normalized worktree configuration with validated fields.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeConfigNormalized {
    /// Ordered non-empty setup commands.
    pub setup: Vec<String>,
    /// Ordered non-empty teardown commands.
    pub teardown: Vec<String>,
    /// Validated teardown timeout in milliseconds (`1..=MAX_TIMER_DELAY_MS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teardown_timeout_ms: Option<u64>,
    /// Preserved terminal startup definitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals: Option<Value>,
    /// Validated service port allocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_ports: Option<ServicePortAllocation>,
    /// Unknown keys preserved from wire config.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Lossless raw wire representation of `lyrel.json` / `paseo.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectConfigWire {
    /// Optional raw worktree configuration.
    pub worktree: Option<WorktreeConfigField>,
    /// Optional raw scripts map (may contain non-object values preserved losslessly).
    pub scripts: Option<Value>,
    /// Optional metadata generation configuration.
    pub metadata_generation: Option<Value>,
    /// All unrecognized top-level keys preserved losslessly.
    pub extra: BTreeMap<String, Value>,
}

impl Serialize for ProjectConfigWire {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serde_json::Map::new();
        if let Some(worktree) = &self.worktree {
            let value = serde_json::to_value(worktree).map_err(serde::ser::Error::custom)?;
            map.insert("worktree".to_owned(), value);
        }
        if let Some(scripts) = &self.scripts {
            map.insert("scripts".to_owned(), scripts.clone());
        }
        if let Some(meta) = &self.metadata_generation {
            map.insert("metadataGeneration".to_owned(), meta.clone());
        }
        for (key, value) in &self.extra {
            map.insert(key.clone(), value.clone());
        }
        map.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ProjectConfigWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut obj = match Value::deserialize(deserializer)? {
            Value::Object(map) => map,
            _ => {
                return Err(serde::de::Error::custom(
                    "project config root must be a JSON object",
                ));
            }
        };

        let worktree = obj
            .remove("worktree")
            .map(serde_json::from_value)
            .transpose()
            .map_err(serde::de::Error::custom)?;
        let scripts = obj.remove("scripts");
        let metadata_generation = obj.remove("metadataGeneration");
        let extra = obj.into_iter().collect();

        Ok(Self {
            worktree,
            scripts,
            metadata_generation,
            extra,
        })
    }
}

/// Normalized, soft-degraded project configuration derived from [`ProjectConfigWire`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConfigNormalized {
    /// Normalized worktree configuration when present and shaped as an object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeConfigNormalized>,
    /// Validated script entries keyed by script name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, ScriptEntryNormalized>,
    /// Normalized metadata generation overrides when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_generation: Option<MetadataGeneration>,
    /// Unknown top-level keys preserved from [`ProjectConfigWire`].
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl ProjectConfigWire {
    /// Normalizes this raw wire configuration, soft-degrading individual corrupt fields
    /// and returning structured warnings describing every dropped or defaulted value.
    pub fn normalize(&self) -> (ProjectConfigNormalized, Vec<ConfigWarning>) {
        let mut warnings = Vec::new();

        let worktree = match &self.worktree {
            None => None,
            Some(WorktreeConfigField::Invalid(_)) => {
                warnings.push(ConfigWarning::new("worktree", "expected JSON object"));
                None
            }
            Some(WorktreeConfigField::Object(raw)) => {
                let setup = raw
                    .setup
                    .as_ref()
                    .map(|s| s.normalize_into("worktree.setup", &mut warnings))
                    .unwrap_or_default();
                let teardown = raw
                    .teardown
                    .as_ref()
                    .map(|s| s.normalize_into("worktree.teardown", &mut warnings))
                    .unwrap_or_default();

                let teardown_timeout_ms = match &raw.teardown_timeout_ms {
                    None | Some(Value::Null) => None,
                    Some(Value::Number(n)) => match n.as_u64() {
                        Some(ms) if (1..=MAX_TIMER_DELAY_MS).contains(&ms) => Some(ms),
                        _ => {
                            warnings.push(ConfigWarning::new(
                                "worktree.teardownTimeoutMs",
                                format!("expected positive integer <= {MAX_TIMER_DELAY_MS}"),
                            ));
                            None
                        }
                    },
                    Some(_) => {
                        warnings.push(ConfigWarning::new(
                            "worktree.teardownTimeoutMs",
                            format!("expected positive integer <= {MAX_TIMER_DELAY_MS}"),
                        ));
                        None
                    }
                };

                let service_ports = raw
                    .service_ports
                    .as_ref()
                    .and_then(|value| normalize_service_ports(value, &mut warnings));

                Some(WorktreeConfigNormalized {
                    setup,
                    teardown,
                    teardown_timeout_ms,
                    terminals: raw.terminals.clone(),
                    service_ports,
                    extra: raw.extra.clone(),
                })
            }
        };

        let mut scripts = BTreeMap::new();
        match &self.scripts {
            None | Some(Value::Null) => {}
            Some(Value::Object(map)) => {
                for (name, entry) in map {
                    if !entry.is_object() {
                        warnings.push(ConfigWarning::new(
                            format!("scripts.{name}"),
                            "expected JSON object for script entry",
                        ));
                        continue;
                    }
                    match serde_json::from_value::<ScriptEntryRaw>(entry.clone()) {
                        Ok(raw_entry) => {
                            scripts.insert(
                                name.clone(),
                                ScriptEntryNormalized {
                                    kind: raw_entry.kind,
                                    command: raw_entry.command,
                                    port: raw_entry.port,
                                    extra: raw_entry.extra,
                                },
                            );
                        }
                        Err(err) => {
                            warnings.push(ConfigWarning::new(
                                format!("scripts.{name}"),
                                err.to_string(),
                            ));
                        }
                    }
                }
            }
            Some(_) => {
                warnings.push(ConfigWarning::new("scripts", "expected JSON object"));
            }
        }

        let metadata_generation = match &self.metadata_generation {
            None | Some(Value::Null) => None,
            Some(value) => match serde_json::from_value::<MetadataGeneration>(value.clone()) {
                Ok(meta) => Some(meta),
                Err(err) => {
                    warnings.push(ConfigWarning::new("metadataGeneration", err.to_string()));
                    None
                }
            },
        };

        let normalized = ProjectConfigNormalized {
            worktree,
            scripts,
            metadata_generation,
            extra: self.extra.clone(),
        };

        (normalized, warnings)
    }
}

/// Optimistic concurrency token identifying a project config file version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConfigRevision {
    /// File modification timestamp in epoch milliseconds (may be fractional on some runtimes).
    pub mtime_ms: f64,
    /// File byte length.
    pub size: u64,
}

/// Structured RPC error returned by project configuration read/write endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ProjectConfigRpcError {
    /// Referenced project does not exist on the daemon.
    ProjectNotFound,
    /// Project configuration JSON could not be parsed or failed root validation.
    InvalidProjectConfig,
    /// Optimistic concurrency check failed because the file changed on disk.
    #[serde(rename_all = "camelCase")]
    StaleProjectConfig {
        /// Current revision on disk, or `None` if the file was deleted.
        current_revision: Option<ProjectConfigRevision>,
    },
    /// Daemon failed while writing the project configuration file.
    WriteFailed,
}
