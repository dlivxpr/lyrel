//! **Provider instances** (`extends`): persistence across SQLite (`provider_instances`,
//! `provider_instance_secrets`) and atomic private metadata config (`provider-instances.json`),
//! optional isolated credentials directories, and [`ProviderInstanceAdapter`] delegation.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{SecondsFormat, Utc};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::agents::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentProviderError, AgentSession,
    AgentSessionConfig, BinaryFingerprint, BoxFuture, CatalogRefreshPolicy, LaunchWrap,
    ProviderCatalog, ProviderClient, ProviderInstallationHooks, convert_legacy_options,
    normalize_provider_id,
};
use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_json_atomic};
use crate::database::{DaemonDatabase, DatabaseError};
use crate::paths::{provider_instances_config_path, provider_instances_dir};
use crate::providers::acp_providers::CustomAcpProviderConfig;

/// Persisted configuration for one derived **Provider instance** (`extends`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstanceRecord {
    pub instance_id: String,
    /// Parent provider identifier that this instance inherits behavior from.
    pub extends: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_dir: Option<String>,
    /// True when Lyrel created and owns `credentials_dir` and may delete it on instance removal.
    pub owns_directory: bool,
    pub deletion_pending: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Input for creating a new **Provider instance**.
#[derive(Debug, Clone)]
pub struct CreateProviderInstanceInput {
    pub instance_id: String,
    pub extends: String,
    pub display_name: String,
    pub config: BTreeMap<String, Value>,
    /// Explicit external credentials dir (never deleted by Lyrel).
    pub credentials_dir: Option<String>,
    /// When `true` and `credentials_dir` is `None`, allocates an isolated private directory under
    /// `$LYREL_HOME/provider-instances/<instance_id>/credentials`.
    pub isolate_credentials: bool,
}

/// Patch input for updating an existing **Provider instance**.
#[derive(Debug, Clone, Default)]
pub struct UpdateProviderInstanceInput {
    pub display_name: Option<String>,
    pub config: Option<BTreeMap<String, Value>>,
    pub credentials_dir: Option<Option<String>>,
    pub isolate_credentials: Option<bool>,
}

/// Errors produced by [`ProviderInstanceStore`].
#[derive(Debug, Error)]
pub enum ProviderInstanceError {
    #[error("Invalid provider instance id '{0}'")]
    InvalidId(String),
    #[error("Provider instance '{0}' already exists")]
    AlreadyExists(String),
    #[error("Provider instance '{0}' not found")]
    NotFound(String),
    #[error("Parent provider '{0}' not found")]
    ParentNotFound(String),
    #[error("Provider instance '{0}' cannot extend another provider instance")]
    NestedExtends(String),
    #[error("Parent provider '{0}' does not support multiple instances")]
    MultiInstanceUnsupported(String),
    #[error("Invalid credentials directory '{0}'")]
    InvalidCredentialsDir(String),
    #[error("Invalid custom ACP provider config: {0}")]
    InvalidCustomConfig(String),
    #[error("Corrupt provider instances config at '{path}': {reason}")]
    CorruptConfig { path: String, reason: String },
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error(transparent)]
    Atomic(#[from] crate::atomic_fs::AtomicFsError),
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

impl ProviderInstanceError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidId(_) => "invalid_provider_instance_id",
            Self::AlreadyExists(_) => "provider_instance_exists",
            Self::NotFound(_) => "provider_instance_not_found",
            Self::ParentNotFound(_) => "parent_provider_not_found",
            Self::NestedExtends(_) => "nested_provider_instance_forbidden",
            Self::MultiInstanceUnsupported(_) => "provider_multi_instance_unsupported",
            Self::InvalidCredentialsDir(_) => "invalid_credentials_dir",
            Self::InvalidCustomConfig(_) => "invalid_custom_provider_config",
            Self::CorruptConfig { .. } => "corrupt_provider_instances_config",
            Self::Database(_) => "provider_instance_database_error",
            Self::Atomic(_) | Self::Io(_) => "provider_instance_io_error",
        }
    }
}

/// Persisted config document saved atomically at `$LYREL_HOME/provider-instances.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstancesConfigFile {
    instances: Vec<ProviderInstanceRecord>,
}

/// Persistent store combining SQLite `provider_instances` + `provider_instance_secrets` with
/// atomic private `provider-instances.json` metadata.
pub struct ProviderInstanceStore {
    home: PathBuf,
    db: Arc<DaemonDatabase>,
}

impl ProviderInstanceStore {
    pub fn new(home: PathBuf, db: Arc<DaemonDatabase>) -> Self {
        Self { home, db }
    }

    /// Validates an instance identifier (`[a-z0-9][a-z0-9_-]{0,63}`).
    pub fn validate_instance_id(id: &str) -> Result<(), ProviderInstanceError> {
        let trimmed = id.trim();
        let valid = !trimmed.is_empty()
            && trimmed.len() <= 64
            && trimmed
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !valid {
            return Err(ProviderInstanceError::InvalidId(id.to_owned()));
        }
        Ok(())
    }

    /// Lists all active provider instances sorted by `instance_id`.
    pub fn list(&self) -> Result<Vec<ProviderInstanceRecord>, ProviderInstanceError> {
        let mut records = self.load_config_file()?.instances;
        records.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
        Ok(records)
    }

    /// Retrieves one provider instance by ID.
    pub fn get(
        &self,
        instance_id: &str,
    ) -> Result<Option<ProviderInstanceRecord>, ProviderInstanceError> {
        Ok(self
            .load_config_file()?
            .instances
            .into_iter()
            .find(|r| r.instance_id == instance_id))
    }

    /// Creates a new provider instance, persisting ownership state in SQLite `provider_instances`
    /// and metadata in `provider-instances.json`.
    pub fn create(
        &self,
        input: CreateProviderInstanceInput,
        existing_parent: Option<&Arc<dyn ProviderClient>>,
    ) -> Result<ProviderInstanceRecord, ProviderInstanceError> {
        Self::validate_instance_id(&input.instance_id)?;
        let normalized_extends = input.extends.trim();
        let is_custom_acp = normalized_extends == "acp";
        let resolved_extends = if is_custom_acp {
            custom_acp_config_from_parts(&input.instance_id, &input.display_name, &input.config)?;
            "acp".to_owned()
        } else {
            let parent = existing_parent
                .ok_or_else(|| ProviderInstanceError::ParentNotFound(input.extends.clone()))?;
            if parent.parent_provider_id().is_some() {
                return Err(ProviderInstanceError::NestedExtends(input.extends));
            }
            if !parent.supports_multi_instance() {
                return Err(ProviderInstanceError::MultiInstanceUnsupported(
                    input.extends,
                ));
            }
            normalize_provider_id(normalized_extends).to_owned()
        };

        let mut file = self.load_config_file()?;
        if file
            .instances
            .iter()
            .any(|r| r.instance_id == input.instance_id)
        {
            return Err(ProviderInstanceError::AlreadyExists(input.instance_id));
        }

        let (credentials_dir, owns_directory) = if let Some(explicit) = input
            .credentials_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_external_credentials_dir(explicit)?;
            (Some(explicit.to_owned()), false)
        } else if input.isolate_credentials {
            let owned_dir = self.owned_credentials_dir(&input.instance_id);
            ensure_private_dir(&owned_dir)?;
            (Some(owned_dir.to_string_lossy().into_owned()), true)
        } else {
            (None, false)
        };

        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let display_name = if input.display_name.trim().is_empty() {
            input.instance_id.clone()
        } else {
            input.display_name.trim().to_owned()
        };
        let record = ProviderInstanceRecord {
            instance_id: input.instance_id.clone(),
            extends: resolved_extends,
            display_name,
            config: input.config,
            credentials_dir,
            owns_directory,
            deletion_pending: false,
            created_at: now.clone(),
            updated_at: now,
        };

        let db_id = record.instance_id.clone();
        let db_parent = record.extends.clone();
        let db_owns = i64::from(record.owns_directory);
        self.db.write(move |tx| {
            tx.execute(
                "INSERT INTO provider_instances (instance_id, owner_provider, owns_directory, deletion_pending)
                 VALUES (?1, ?2, ?3, 0)",
                params![db_id, db_parent, db_owns],
            )?;
            Ok(())
        })?;

        file.instances.push(record.clone());
        if let Err(err) = self.save_config_file(&file) {
            // Roll back SQLite row on config write failure.
            let id_rb = record.instance_id.clone();
            let _ = self.db.write(move |tx| {
                tx.execute(
                    "DELETE FROM provider_instances WHERE instance_id = ?1",
                    params![id_rb],
                )?;
                Ok(())
            });
            return Err(err);
        }
        Ok(record)
    }

    /// Updates an existing provider instance's display name, config, or credentials dir.
    pub fn update(
        &self,
        instance_id: &str,
        patch: UpdateProviderInstanceInput,
    ) -> Result<ProviderInstanceRecord, ProviderInstanceError> {
        let mut file = self.load_config_file()?;
        let Some(rec) = file
            .instances
            .iter_mut()
            .find(|r| r.instance_id == instance_id)
        else {
            return Err(ProviderInstanceError::NotFound(instance_id.to_owned()));
        };

        if let Some(name) = patch.display_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                rec.display_name = trimmed.to_owned();
            }
        }
        if let Some(config) = patch.config {
            if rec.extends == "acp" {
                custom_acp_config_from_parts(&rec.instance_id, &rec.display_name, &config)?;
            }
            rec.config = config;
        }
        if let Some(next_dir) = patch.credentials_dir {
            match next_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(explicit) => {
                    validate_external_credentials_dir(explicit)?;
                    rec.credentials_dir = Some(explicit.to_owned());
                    rec.owns_directory = false;
                }
                None => {
                    rec.credentials_dir = None;
                    rec.owns_directory = false;
                }
            }
        } else if patch.isolate_credentials == Some(true) && rec.credentials_dir.is_none() {
            let owned_dir = self.owned_credentials_dir(instance_id);
            ensure_private_dir(&owned_dir)?;
            rec.credentials_dir = Some(owned_dir.to_string_lossy().into_owned());
            rec.owns_directory = true;
        }

        rec.updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let updated = rec.clone();
        let db_id = updated.instance_id.clone();
        let db_owns = i64::from(updated.owns_directory);
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE provider_instances SET owns_directory = ?2 WHERE instance_id = ?1",
                params![db_id, db_owns],
            )?;
            Ok(())
        })?;
        self.save_config_file(&file)?;
        Ok(updated)
    }

    /// Deletes a provider instance, removing its owned credentials directory ONLY if
    /// `owns_directory == true` (external credentials dirs are never removed).
    pub fn delete(&self, instance_id: &str) -> Result<bool, ProviderInstanceError> {
        let mut file = self.load_config_file()?;
        let Some(pos) = file
            .instances
            .iter()
            .position(|r| r.instance_id == instance_id)
        else {
            return Ok(false);
        };
        let removed = file.instances.remove(pos);

        let id_pending = instance_id.to_owned();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE provider_instances SET deletion_pending = 1 WHERE instance_id = ?1",
                params![id_pending],
            )?;
            Ok(())
        })?;

        if removed.owns_directory {
            let instance_root = provider_instances_dir(&self.home).join(&removed.instance_id);
            if instance_root.exists() {
                let meta = fs::symlink_metadata(&instance_root)?;
                if !meta.file_type().is_symlink() {
                    let _ = fs::remove_dir_all(&instance_root);
                }
            }
        }

        self.save_config_file(&file)?;
        let id_del = instance_id.to_owned();
        self.db.write(move |tx| {
            tx.execute(
                "DELETE FROM provider_instances WHERE instance_id = ?1",
                params![id_del],
            )?;
            Ok(())
        })?;
        Ok(true)
    }

    /// Persists or clears secrets in SQLite `provider_instance_secrets` (`null` deletes key).
    pub fn set_secrets(
        &self,
        instance_id: &str,
        secrets: &serde_json::Map<String, Value>,
    ) -> Result<Vec<String>, ProviderInstanceError> {
        if self.get(instance_id)?.is_none() {
            return Err(ProviderInstanceError::NotFound(instance_id.to_owned()));
        }
        let id = instance_id.to_owned();
        let pairs: Vec<(String, Option<String>)> = secrets
            .iter()
            .map(|(k, v)| {
                let val = match v {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    other => Some(other.to_string()),
                };
                (k.clone(), val)
            })
            .collect();
        self.db.write(move |tx| {
            for (key, value) in pairs {
                match value {
                    Some(v) => {
                        tx.execute(
                            "INSERT INTO provider_instance_secrets (instance_id, secret_key, secret_value)
                             VALUES (?1, ?2, ?3)
                             ON CONFLICT (instance_id, secret_key) DO UPDATE SET
                               secret_value = excluded.secret_value",
                            params![id, key, v],
                        )?;
                    }
                    None => {
                        tx.execute(
                            "DELETE FROM provider_instance_secrets WHERE instance_id = ?1 AND secret_key = ?2",
                            params![id, key],
                        )?;
                    }
                }
            }
            Ok(())
        })?;
        self.list_secret_keys(instance_id)
    }

    /// Lists secret key names (never returning raw secret values) for an instance.
    pub fn list_secret_keys(
        &self,
        instance_id: &str,
    ) -> Result<Vec<String>, ProviderInstanceError> {
        let id = instance_id.to_owned();
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT secret_key FROM provider_instance_secrets WHERE instance_id = ?1 ORDER BY secret_key",
            )?;
            let rows = stmt
                .query_map(params![id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })?)
    }

    fn owned_credentials_dir(&self, instance_id: &str) -> PathBuf {
        provider_instances_dir(&self.home)
            .join(instance_id)
            .join("credentials")
    }

    fn config_path(&self) -> PathBuf {
        provider_instances_config_path(&self.home)
    }

    fn load_config_file(&self) -> Result<InstancesConfigFile, ProviderInstanceError> {
        let path = self.config_path();
        if !path.exists() {
            return Ok(InstancesConfigFile::default());
        }
        let bytes = read_file_with_retry(&path)?;
        let parsed =
            serde_json::from_slice(&bytes).map_err(|err| ProviderInstanceError::CorruptConfig {
                path: path.display().to_string(),
                reason: err.to_string(),
            })?;
        Ok(parsed)
    }

    fn save_config_file(&self, file: &InstancesConfigFile) -> Result<(), ProviderInstanceError> {
        write_json_atomic(&self.config_path(), file)?;
        Ok(())
    }
}

fn validate_external_credentials_dir(dir: &str) -> Result<(), ProviderInstanceError> {
    if dir.contains('\0') {
        return Err(ProviderInstanceError::InvalidCredentialsDir(dir.to_owned()));
    }
    let path = Path::new(dir);
    if !path.is_absolute() {
        return Err(ProviderInstanceError::InvalidCredentialsDir(dir.to_owned()));
    }
    Ok(())
}

const RESERVED_CUSTOM_ACP_IDS: &[&str] = &[
    "acp",
    "claude",
    "codex",
    "copilot",
    "opencode",
    "pi",
    "omp",
    "cursor",
    "kimi",
    "kiro",
    "trae",
    "traecli",
    "antigravity",
    "mistral-vibe",
    "fx",
    "goose",
    "hermes",
    "hoplite",
    "muse",
    "muse-code",
    "mock",
    "mock-slow",
];

/// Validates a custom ACP (`extends: "acp"`) configuration map and extracts [`CustomAcpProviderConfig`].
pub fn custom_acp_config_from_parts(
    instance_id: &str,
    display_name: &str,
    config: &BTreeMap<String, Value>,
) -> Result<CustomAcpProviderConfig, ProviderInstanceError> {
    ProviderInstanceStore::validate_instance_id(instance_id)?;
    let trimmed_id = instance_id.trim();
    if RESERVED_CUSTOM_ACP_IDS.contains(&trimmed_id) {
        return Err(ProviderInstanceError::InvalidCustomConfig(format!(
            "Custom provider id '{trimmed_id}' is reserved"
        )));
    }

    let (command, mut args) = match config.get("command") {
        Some(Value::String(s)) => {
            let cmd = s.trim();
            if cmd.is_empty() || cmd.contains('\0') {
                return Err(ProviderInstanceError::InvalidCustomConfig(
                    "command must be a non-empty string without null bytes".to_owned(),
                ));
            }
            (cmd.to_owned(), Vec::new())
        }
        Some(Value::Array(arr)) if !arr.is_empty() => {
            let mut strs = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().map(str::trim).ok_or_else(|| {
                    ProviderInstanceError::InvalidCustomConfig(
                        "command array entries must be strings".to_owned(),
                    )
                })?;
                if s.is_empty() || s.contains('\0') {
                    return Err(ProviderInstanceError::InvalidCustomConfig(
                        "command array entries must be non-empty strings without null bytes"
                            .to_owned(),
                    ));
                }
                strs.push(s.to_owned());
            }
            let cmd = strs.remove(0);
            (cmd, strs)
        }
        _ => {
            return Err(ProviderInstanceError::InvalidCustomConfig(
                "config.command is required for extends='acp' and must be a non-empty string or string array".to_owned(),
            ));
        }
    };

    if let Some(raw_args) = config.get("args") {
        let arr = raw_args.as_array().ok_or_else(|| {
            ProviderInstanceError::InvalidCustomConfig(
                "config.args must be an array of strings".to_owned(),
            )
        })?;
        for item in arr {
            let s = item.as_str().ok_or_else(|| {
                ProviderInstanceError::InvalidCustomConfig(
                    "config.args entries must be strings".to_owned(),
                )
            })?;
            if s.contains('\0') {
                return Err(ProviderInstanceError::InvalidCustomConfig(
                    "config.args entries must not contain null bytes".to_owned(),
                ));
            }
            args.push(s.to_owned());
        }
    }

    let mut env = BTreeMap::new();
    if let Some(raw_env) = config.get("env") {
        let obj = raw_env.as_object().ok_or_else(|| {
            ProviderInstanceError::InvalidCustomConfig(
                "config.env must be a string-to-string object".to_owned(),
            )
        })?;
        for (k, v) in obj {
            if k.trim().is_empty() || k.contains('=') || k.contains('\0') {
                return Err(ProviderInstanceError::InvalidCustomConfig(format!(
                    "invalid environment variable name '{k}'"
                )));
            }
            let val = v.as_str().ok_or_else(|| {
                ProviderInstanceError::InvalidCustomConfig(format!(
                    "config.env['{k}'] must be a string"
                ))
            })?;
            if val.contains('\0') {
                return Err(ProviderInstanceError::InvalidCustomConfig(format!(
                    "config.env['{k}'] must not contain null bytes"
                )));
            }
            env.insert(k.clone(), val.to_owned());
        }
    }

    let credentials_dir_env = match config.get("credentialsDirEnv") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.contains('=') || trimmed.contains('\0') {
                return Err(ProviderInstanceError::InvalidCustomConfig(
                    "config.credentialsDirEnv must be a valid env var name".to_owned(),
                ));
            }
            Some(trimmed.to_owned())
        }
        Some(_) => {
            return Err(ProviderInstanceError::InvalidCustomConfig(
                "config.credentialsDirEnv must be a string".to_owned(),
            ));
        }
    };

    let workspace_only_catalog = match config.get("workspaceOnlyCatalog") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(ProviderInstanceError::InvalidCustomConfig(
                "config.workspaceOnlyCatalog must be a boolean".to_owned(),
            ));
        }
    };

    let label = if display_name.trim().is_empty() {
        None
    } else {
        Some(display_name.trim().to_owned())
    };

    Ok(CustomAcpProviderConfig {
        id: trimmed_id.to_owned(),
        display_name: label,
        extends: "acp".to_owned(),
        command,
        args,
        env,
        credentials_dir_env,
        workspace_only_catalog,
        launch_wrap: None,
    })
}

/// Extracts and validates [`CustomAcpProviderConfig`] from a persisted [`ProviderInstanceRecord`].
pub fn custom_acp_config_from_record(
    record: &ProviderInstanceRecord,
) -> Result<CustomAcpProviderConfig, ProviderInstanceError> {
    if record.extends != "acp" {
        return Err(ProviderInstanceError::InvalidCustomConfig(format!(
            "instance '{}' has extends='{}', expected 'acp'",
            record.instance_id, record.extends
        )));
    }
    custom_acp_config_from_parts(&record.instance_id, &record.display_name, &record.config)
}

/// Runtime adapter wrapping a parent [`ProviderClient`] for a derived **Provider instance**.
///
/// Inherits parent capabilities, refresh policy, binary fingerprint, native-tool declaration,
/// launch wrapper, and installation hooks while keeping independent `provider_id`, config defaults,
/// optional `credentials_dir`, and snapshot cache key.
pub struct ProviderInstanceAdapter {
    record: ProviderInstanceRecord,
    parent: Arc<dyn ProviderClient>,
}

impl ProviderInstanceAdapter {
    pub fn new(record: ProviderInstanceRecord, parent: Arc<dyn ProviderClient>) -> Self {
        Self { record, parent }
    }

    pub fn record(&self) -> &ProviderInstanceRecord {
        &self.record
    }

    fn merge_session_config(
        &self,
        mut config: AgentSessionConfig,
    ) -> Result<AgentSessionConfig, AgentProviderError> {
        let mut merged = self.record.config.clone();
        merged.extend(config.provider_options);
        config.provider_options = convert_legacy_options(self.parent.provider_id(), &merged)?;
        if config.credentials_dir.is_none() {
            config.credentials_dir = self.record.credentials_dir.clone();
        }
        if config.launch_wrap.is_none() {
            config.launch_wrap = self.parent.launch_wrap();
        }
        Ok(config)
    }
}

impl ProviderClient for ProviderInstanceAdapter {
    fn provider_id(&self) -> &str {
        &self.record.instance_id
    }

    fn label(&self) -> &str {
        &self.record.display_name
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        self.parent.capabilities()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        self.parent.catalog_refresh()
    }

    fn supports_native_paseo_tools(&self) -> bool {
        self.parent.supports_native_paseo_tools()
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        self.parent.binary_fingerprint()
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.parent.launch_wrap()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        self.parent.installation()
    }

    fn parent_provider_id(&self) -> Option<&str> {
        Some(self.parent.provider_id())
    }

    fn credentials_dir(&self) -> Option<&str> {
        self.record.credentials_dir.as_deref()
    }

    fn import_session_history(
        &self,
        requested_handle: &str,
        canonical: Option<&crate::agents::AgentPersistenceHandle>,
        credentials_dir: Option<&std::path::Path>,
    ) -> crate::agents::ImportedSessionHistory {
        let effective_cred = self
            .record
            .credentials_dir
            .as_deref()
            .map(std::path::Path::new)
            .or(credentials_dir);
        self.parent
            .import_session_history(requested_handle, canonical, effective_cred)
    }

    fn reduce_initial_replay_items(
        &self,
        raw_items: &[serde_json::Value],
    ) -> crate::agents::ImportedSessionHistory {
        self.parent.reduce_initial_replay_items(raw_items)
    }

    fn declared_capabilities(&self) -> Vec<String> {
        self.parent.declared_capabilities()
    }

    fn requires_configuration(&self) -> bool {
        self.parent.requires_configuration()
    }

    fn supports_multi_instance(&self) -> bool {
        self.parent.supports_multi_instance()
    }

    fn custom_cache_key(&self) -> Option<&str> {
        self.parent.custom_cache_key()
    }

    fn plugin_owner_id(&self) -> Option<&str> {
        self.parent.plugin_owner_id()
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        self.parent.is_available()
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let parent = Arc::clone(&self.parent);
        let instance_id = self.record.instance_id.clone();
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            let mut catalog = parent.fetch_catalog(cwd_owned.as_deref(), cancel).await?;
            catalog.provider = instance_id.clone();
            for model in &mut catalog.models {
                model.provider = instance_id.clone();
            }
            Ok(catalog)
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let parent = Arc::clone(&self.parent);
        let instance_id = self.record.instance_id.clone();
        let display_name = self.record.display_name.clone();
        let parent_id = self.record.extends.clone();
        let creds = self.record.credentials_dir.clone();
        Box::pin(async move {
            let inner = parent.diagnostic().await;
            format!(
                "instance={instance_id} displayName={display_name} extends={parent_id} credentialsDir={}\n{inner}",
                creds.as_deref().unwrap_or("<inherited>")
            )
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let parent = Arc::clone(&self.parent);
        let merged = self.merge_session_config(config);
        Box::pin(async move {
            let cfg = merged?;
            parent.create_session(cfg).await
        })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        let parent = Arc::clone(&self.parent);
        let merged = self.merge_session_config(config);
        Box::pin(async move {
            let cfg = merged?;
            parent.resume_session(handle, cfg).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn corrupt_config_file_returns_error_without_overwriting() {
        let tmp = TempDir::new().expect("temp dir");
        let db = Arc::new(
            DaemonDatabase::open(&tmp.path().join("daemon.sqlite")).expect("open daemon db"),
        );
        let store = ProviderInstanceStore::new(tmp.path().to_path_buf(), db);
        let cfg_path = provider_instances_config_path(tmp.path());
        if let Some(parent) = cfg_path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        let corrupt_payload = b"{not valid json!!!";
        fs::write(&cfg_path, corrupt_payload).expect("write corrupt file");

        let err = store
            .load_config_file()
            .expect_err("corrupt JSON must return error");
        assert_eq!(err.code(), "corrupt_provider_instances_config");
        let on_disk = fs::read(&cfg_path).expect("read config after error");
        assert_eq!(on_disk, corrupt_payload);
    }

    #[test]
    fn custom_acp_extends_acp_validates_config_and_persists_without_registered_parent() {
        let tmp = TempDir::new().expect("temp dir");
        let db = Arc::new(
            DaemonDatabase::open(&tmp.path().join("daemon.sqlite")).expect("open daemon db"),
        );
        let store = ProviderInstanceStore::new(tmp.path().to_path_buf(), db);

        let missing_cmd = store
            .create(
                CreateProviderInstanceInput {
                    instance_id: "my-acp".to_owned(),
                    extends: "acp".to_owned(),
                    display_name: "My ACP".to_owned(),
                    config: serde_json::from_value(json!({ "args": ["--acp"] })).unwrap(),
                    credentials_dir: None,
                    isolate_credentials: false,
                },
                None,
            )
            .expect_err("extends=acp without config.command must fail");
        assert_eq!(missing_cmd.code(), "invalid_custom_provider_config");

        let created = store
            .create(
                CreateProviderInstanceInput {
                    instance_id: "my-acp".to_owned(),
                    extends: "acp".to_owned(),
                    display_name: "My ACP".to_owned(),
                    config: serde_json::from_value(json!({
                        "command": "node",
                        "args": ["./agent.mjs", "--acp"],
                        "env": { "FOO": "bar" },
                        "credentialsDirEnv": "MY_ACP_HOME",
                        "workspaceOnlyCatalog": true
                    }))
                    .unwrap(),
                    credentials_dir: None,
                    isolate_credentials: true,
                },
                None,
            )
            .expect("extends=acp with valid command must succeed without registered parent");
        assert_eq!(created.extends, "acp");
        assert!(created.owns_directory);
        let acp_cfg = custom_acp_config_from_record(&created).expect("valid custom acp config");
        assert_eq!(acp_cfg.command, "node");
        assert_eq!(acp_cfg.args, vec!["./agent.mjs", "--acp"]);
        assert_eq!(acp_cfg.env.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(acp_cfg.credentials_dir_env.as_deref(), Some("MY_ACP_HOME"));
        assert!(acp_cfg.workspace_only_catalog);
    }
}
