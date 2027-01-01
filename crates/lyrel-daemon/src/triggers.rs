//! Triggers-as-Code domain service reusing `lyrel-workflows`.
//!
//! Scans `<project>/.lyrel/triggers/` (falling back to `<project>/.paseo/triggers/`
//! when `.lyrel/triggers/` is absent), validates declarative YAML triggers using
//! `lyrel-workflows`'s zero-closure IR compiler and bounded-cycle validator, and
//! provides safe atomic deploy and export operations usable by UI/RPC and CLI.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use lyrel_protocol::compat::validate_lyrel_extension_tag;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_workflows::validator::Diagnostic;
use lyrel_workflows::yaml::compile_workflow_yaml;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::atomic_fs::{AtomicFsError, write_file_atomic};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::file_guard::{
    CODE_PATH_FORBIDDEN, DaemonStateGuard, relative_inside_root, resolve_best_effort,
};
use crate::http_server::SharedDaemonState;
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Primary project-local Triggers-as-Code directory relative to project root.
pub const TRIGGERS_DIR: &str = ".lyrel/triggers";

/// Legacy Paseo-compatible Triggers-as-Code directory used when `.lyrel/triggers/` is absent.
pub const COMPAT_TRIGGERS_DIR: &str = ".paseo/triggers";

/// Maximum YAML file size accepted for a single trigger (`1 MiB`).
pub const MAX_TRIGGER_YAML_BYTES: usize = 1024 * 1024;

/// Which triggers directory supplied a read/validation/export result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerSourceDir {
    /// `<project>/.lyrel/triggers/`
    Lyrel,
    /// `<project>/.paseo/triggers/` compatibility fallback.
    PaseoCompat,
}

impl TriggerSourceDir {
    /// Relative directory path within the project root.
    pub const fn relative_path(self) -> &'static str {
        match self {
            Self::Lyrel => TRIGGERS_DIR,
            Self::PaseoCompat => COMPAT_TRIGGERS_DIR,
        }
    }
}

/// Errors produced by Triggers-as-Code validation, deploy, and export operations.
#[derive(Debug, Error)]
pub enum TriggerError {
    /// Invalid or unsafe trigger filename (e.g. path traversal, symlink, wrong extension).
    #[error("Invalid trigger path: {0}")]
    InvalidPath(String),
    /// Trigger YAML exceeded size limits.
    #[error("Trigger YAML exceeds maximum size of {MAX_TRIGGER_YAML_BYTES} bytes")]
    TooLarge,
    /// Trigger YAML failed `lyrel-workflows` compilation or static cycle/schema validation.
    #[error("Trigger validation failed with {count} error(s)")]
    ValidationFailed {
        /// Number of error diagnostics.
        count: usize,
        /// Structured diagnostics from `lyrel-workflows`.
        diagnostics: Vec<Diagnostic>,
    },
    /// Requested trigger file was not found.
    #[error("Trigger '{0}' not found")]
    NotFound(String),
    /// Underlying filesystem error.
    #[error("Trigger filesystem error: {0}")]
    Io(#[from] io::Error),
    /// Atomic write error.
    #[error("Trigger atomic write error: {0}")]
    Atomic(#[from] AtomicFsError),
}

impl TriggerError {
    /// Stable wire/CLI error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidPath(_) => "invalid_trigger_path",
            Self::TooLarge => "trigger_too_large",
            Self::ValidationFailed { .. } => "trigger_validation_failed",
            Self::NotFound(_) => "trigger_not_found",
            Self::Io(_) | Self::Atomic(_) => "trigger_io_error",
        }
    }
}

/// Validation result for a single declarative trigger YAML file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerValidationResult {
    /// File name (e.g. `daily-summary.yaml`).
    pub file_name: String,
    /// Compiled workflow/trigger identifier when valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    /// Whether compilation and static checks succeeded without errors.
    pub valid: bool,
    /// Error diagnostics (empty when valid).
    pub errors: Vec<Diagnostic>,
    /// Non-fatal warnings from `lyrel-workflows`.
    pub warnings: Vec<Diagnostic>,
}

/// Aggregated validation result across a project's triggers directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTriggersValidation {
    /// Directory scanned (`None` when neither `.lyrel/triggers/` nor `.paseo/triggers/` exists).
    pub source_dir: Option<TriggerSourceDir>,
    /// Per-file validation outcomes in deterministic lexicographical order.
    pub triggers: Vec<TriggerValidationResult>,
}

impl ProjectTriggersValidation {
    /// Returns `true` when every discovered trigger passed validation.
    pub fn all_valid(&self) -> bool {
        self.triggers.iter().all(|t| t.valid)
    }
}

/// Outcome of deploying a validated trigger atomically under `.lyrel/triggers/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployedTrigger {
    /// Validated file name written under `.lyrel/triggers/`.
    pub file_name: String,
    /// Compiled workflow/trigger identifier.
    pub workflow_id: String,
    /// Absolute path written.
    pub path: PathBuf,
    /// Non-fatal warnings emitted by `lyrel-workflows`.
    pub warnings: Vec<Diagnostic>,
}

/// Exported declarative trigger YAML document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedTrigger {
    /// Safe file name within the triggers directory.
    pub file_name: String,
    /// Source directory the trigger was read from.
    pub source_dir: TriggerSourceDir,
    /// Raw YAML document content.
    pub yaml: String,
}

/// Resolves `<project>/.lyrel/triggers/` when present, otherwise falls back to
/// `<project>/.paseo/triggers/`.
pub fn resolve_triggers_dir(project_root: &Path) -> Option<(TriggerSourceDir, PathBuf)> {
    let lyrel_dir = project_root.join(".lyrel").join("triggers");
    if lyrel_dir.exists() {
        return Some((TriggerSourceDir::Lyrel, lyrel_dir));
    }
    let compat_dir = project_root.join(".paseo").join("triggers");
    if compat_dir.exists() {
        return Some((TriggerSourceDir::PaseoCompat, compat_dir));
    }
    None
}

/// Validates a single trigger YAML string using `lyrel-workflows`.
pub fn validate_trigger_yaml(file_name: &str, yaml_source: &str) -> TriggerValidationResult {
    if yaml_source.len() > MAX_TRIGGER_YAML_BYTES {
        return TriggerValidationResult {
            file_name: file_name.to_owned(),
            workflow_id: None,
            valid: false,
            errors: vec![Diagnostic::error(
                "TRIGGER_TOO_LARGE",
                "$",
                format!("trigger YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"),
            )],
            warnings: Vec::new(),
        };
    }

    match compile_workflow_yaml(yaml_source) {
        Ok(compiled) => TriggerValidationResult {
            file_name: file_name.to_owned(),
            workflow_id: Some(compiled.ir.id),
            valid: true,
            errors: Vec::new(),
            warnings: compiled.warnings,
        },
        Err(diagnostics) => TriggerValidationResult {
            file_name: file_name.to_owned(),
            workflow_id: None,
            valid: false,
            errors: diagnostics,
            warnings: Vec::new(),
        },
    }
}

/// Validates every `*.yaml` / `*.yml` trigger under `<project>/.lyrel/triggers/`
/// (or `<project>/.paseo/triggers/` when `.lyrel/triggers/` is absent).
pub fn validate_project_triggers(
    project_root: &Path,
) -> Result<ProjectTriggersValidation, TriggerError> {
    let Some((source_dir, dir_path)) = resolve_triggers_dir(project_root) else {
        return Ok(ProjectTriggersValidation {
            source_dir: None,
            triggers: Vec::new(),
        });
    };
    reject_symlink_dir(project_root, &dir_path)?;
    let files = list_trigger_files(&dir_path)?;
    let mut results = Vec::with_capacity(files.len());
    for (name, path) in files {
        let yaml = read_safe_trigger_file(&path)?;
        results.push(validate_trigger_yaml(&name, &yaml));
    }
    Ok(ProjectTriggersValidation {
        source_dir: Some(source_dir),
        triggers: results,
    })
}

/// Validates and atomically deploys a trigger YAML document into `<project>/.lyrel/triggers/`.
///
/// Rejects path traversal, invalid filenames, symlinks/reparse points, oversized payloads,
/// and any YAML failing `lyrel-workflows` compilation or bounded-cycle static checks.
pub fn deploy_trigger(
    project_root: &Path,
    file_name: &str,
    yaml_source: &str,
) -> Result<DeployedTrigger, TriggerError> {
    let safe_name = validate_trigger_file_name(file_name)?;
    if yaml_source.len() > MAX_TRIGGER_YAML_BYTES {
        return Err(TriggerError::TooLarge);
    }

    let validation = validate_trigger_yaml(&safe_name, yaml_source);
    if !validation.valid {
        return Err(TriggerError::ValidationFailed {
            count: validation.errors.len(),
            diagnostics: validation.errors,
        });
    }
    let workflow_id = validation.workflow_id.unwrap_or_default();

    let lyrel_dir = project_root.join(".lyrel").join("triggers");
    reject_symlink_dir(project_root, &lyrel_dir)?;
    let target = lyrel_dir.join(&safe_name);
    if let Ok(meta) = fs::symlink_metadata(&target)
        && is_symlink_or_reparse(&meta)
    {
        return Err(TriggerError::InvalidPath(format!(
            "refusing to overwrite symlink or reparse point '{safe_name}'"
        )));
    }
    write_file_atomic(&target, yaml_source.as_bytes())?;

    Ok(DeployedTrigger {
        file_name: safe_name,
        workflow_id,
        path: target,
        warnings: validation.warnings,
    })
}

/// Exports all declarative trigger YAML files from `<project>/.lyrel/triggers/`
/// (or `<project>/.paseo/triggers/` when `.lyrel/triggers/` is absent).
pub fn export_triggers(project_root: &Path) -> Result<Vec<ExportedTrigger>, TriggerError> {
    let Some((source_dir, dir_path)) = resolve_triggers_dir(project_root) else {
        return Ok(Vec::new());
    };
    reject_symlink_dir(project_root, &dir_path)?;
    let files = list_trigger_files(&dir_path)?;
    let mut exported = Vec::with_capacity(files.len());
    for (file_name, path) in files {
        let yaml = read_safe_trigger_file(&path)?;
        exported.push(ExportedTrigger {
            file_name,
            source_dir,
            yaml,
        });
    }
    Ok(exported)
}

/// Exports a single declarative trigger YAML file by safe file name.
pub fn export_trigger(
    project_root: &Path,
    file_name: &str,
) -> Result<ExportedTrigger, TriggerError> {
    let safe_name = validate_trigger_file_name(file_name)?;
    let Some((source_dir, dir_path)) = resolve_triggers_dir(project_root) else {
        return Err(TriggerError::NotFound(safe_name));
    };
    reject_symlink_dir(project_root, &dir_path)?;
    let target = dir_path.join(&safe_name);
    if !target.exists() {
        return Err(TriggerError::NotFound(safe_name));
    }
    let yaml = read_safe_trigger_file(&target)?;
    Ok(ExportedTrigger {
        file_name: safe_name,
        source_dir,
        yaml,
    })
}

/// Safely removes a single trigger file from `<project>/.lyrel/triggers/` (or `.paseo/triggers/`).
/// Returns `true` if a file was removed, or `false` if it did not exist.
pub fn delete_trigger(project_root: &Path, file_name: &str) -> Result<bool, TriggerError> {
    let safe_name = validate_trigger_file_name(file_name)?;
    let mut removed = false;
    for rel_parent in [".lyrel", ".paseo"] {
        let dir_path = project_root.join(rel_parent).join("triggers");
        if !dir_path.exists() {
            continue;
        }
        reject_symlink_dir(project_root, &dir_path)?;
        let target = dir_path.join(&safe_name);
        match fs::symlink_metadata(&target) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(TriggerError::InvalidPath(format!(
                        "refusing to delete symlink or reparse point '{safe_name}'"
                    )));
                }
                if meta.is_file() {
                    fs::remove_file(&target)?;
                    removed = true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(TriggerError::Io(err)),
        }
    }
    Ok(removed)
}

/// Strictly validates a trigger file name against path traversal and unsafe characters.
pub fn validate_trigger_file_name(raw: &str) -> Result<String, TriggerError> {
    if raw.is_empty() {
        return Err(TriggerError::InvalidPath(
            "file name must not be empty".to_owned(),
        ));
    }
    if raw.contains('\0') {
        return Err(TriggerError::InvalidPath(
            "file name must not contain NUL bytes".to_owned(),
        ));
    }
    if raw.contains('/') || raw.contains('\\') || raw.contains(':') {
        return Err(TriggerError::InvalidPath(
            "file name must not contain path separators or drive prefixes".to_owned(),
        ));
    }
    if raw == "." || raw == ".." || raw.contains("..") {
        return Err(TriggerError::InvalidPath(
            "file name must not contain traversal segments".to_owned(),
        ));
    }
    if raw.starts_with('.') {
        return Err(TriggerError::InvalidPath(
            "file name must not start with '.'".to_owned(),
        ));
    }
    let mut comps = Path::new(raw).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => {
            return Err(TriggerError::InvalidPath(
                "file name must be a single normal path component".to_owned(),
            ));
        }
    }
    let lower = raw.to_ascii_lowercase();
    if !lower.ends_with(".yaml") && !lower.ends_with(".yml") {
        return Err(TriggerError::InvalidPath(
            "trigger file name must end with .yaml or .yml".to_owned(),
        ));
    }
    Ok(raw.to_owned())
}

fn list_trigger_files(dir_path: &Path) -> Result<Vec<(String, PathBuf)>, TriggerError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir_path)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".yaml") && !lower.ends_with(".yml") {
            continue;
        }
        if validate_trigger_file_name(&name).is_ok() {
            entries.push((name, entry.path()));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn read_safe_trigger_file(path: &Path) -> Result<String, TriggerError> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&meta) {
        return Err(TriggerError::InvalidPath(format!(
            "refusing to read symlink or reparse point '{}'",
            path.display()
        )));
    }
    if meta.len() as usize > MAX_TRIGGER_YAML_BYTES {
        return Err(TriggerError::TooLarge);
    }
    let bytes = fs::read(path)?;
    if bytes.len() > MAX_TRIGGER_YAML_BYTES {
        return Err(TriggerError::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|err| {
        TriggerError::InvalidPath(format!("trigger file is not valid UTF-8: {err}"))
    })?;
    Ok(text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned())
}

fn reject_symlink_dir(project_root: &Path, dir_path: &Path) -> Result<(), TriggerError> {
    let Ok(rel) = dir_path.strip_prefix(project_root) else {
        return Err(TriggerError::InvalidPath(
            "triggers directory escaped project root".to_owned(),
        ));
    };
    let mut cursor = project_root.to_path_buf();
    for comp in rel.components() {
        cursor.push(comp);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if is_symlink_or_reparse(&meta) => {
                return Err(TriggerError::InvalidPath(format!(
                    "refusing symlink or reparse point directory '{}'",
                    cursor.display()
                )));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(TriggerError::InvalidPath(format!(
                    "triggers path component '{}' is not a directory",
                    cursor.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => return Err(TriggerError::Io(err)),
        }
    }
    Ok(())
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn user_paseo_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".paseo"))
}

fn is_path_within_dir(target: &Path, dir: &Path) -> bool {
    if relative_inside_root(dir, target).is_some() {
        return true;
    }
    let resolved_target = resolve_best_effort(target);
    let resolved_dir = resolve_best_effort(dir);
    relative_inside_root(&resolved_dir, &resolved_target).is_some()
}

fn is_managed_worktree_path(rel_to_home: &str) -> bool {
    let mut segs = rel_to_home.split('/').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else {
        return false;
    };
    let Some(project_seg) = segs.next() else {
        return false;
    };
    let Some(worktree_seg) = segs.next() else {
        return false;
    };
    first.eq_ignore_ascii_case("worktrees")
        && project_seg != "."
        && project_seg != ".."
        && worktree_seg != "."
        && worktree_seg != ".."
}

/// Returns `true` when `path` must be refused as a `projectRoot` for trigger validation:
/// rejects anything refused by [`DaemonStateGuard::is_path_refused`] (traversal, NUL,
/// `client-keypair.json*`, symlink escapes, daemon secrets), anything resolving inside
/// `$LYREL_HOME` other than a managed worktree checkout (`$LYREL_HOME/worktrees/<projectId>/<wtId>`),
/// and anything resolving inside `~/.paseo`.
pub fn is_forbidden_trigger_project_root(
    path: &Path,
    file_guard: &DaemonStateGuard,
    lyrel_home: &Path,
    paseo_home: Option<&Path>,
) -> bool {
    if file_guard.is_path_refused(path, false) {
        return true;
    }
    if is_path_within_dir(path, lyrel_home) {
        let resolved_target = resolve_best_effort(path);
        let resolved_home = resolve_best_effort(lyrel_home);
        let allowed_worktree = relative_inside_root(&resolved_home, &resolved_target)
            .is_some_and(|rel| is_managed_worktree_path(&rel));
        if !allowed_worktree {
            return true;
        }
    }
    if let Some(paseo) = paseo_home
        && is_path_within_dir(path, paseo)
    {
        return true;
    }
    false
}

/// Checks and dispatches `lyrel.triggers.*` extension tags before standard protocol decoding.
///
/// Reuses `lyrel-workflows` static validation via [`validate_project_triggers`] and enforces
/// [`is_forbidden_trigger_project_root`] before inspecting the filesystem.
pub fn try_handle_lyrel_triggers_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.triggers.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let allowed = authz
        .allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
        || authz.allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global);
    if !allowed {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "permission_denied",
            "workspace.read or automation.manage permission is required to validate triggers",
        );
        return true;
    }

    match tag {
        "lyrel.triggers.validate.request" => {
            let Some(project_root) = raw_json
                .get("projectRoot")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "projectRoot must be a non-empty path without control characters",
                );
                return true;
            };
            let path = Path::new(project_root);
            let paseo_home = user_paseo_home();
            if is_forbidden_trigger_project_root(
                path,
                &state.file_guard,
                &state.lyrel_home,
                paseo_home.as_deref(),
            ) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    CODE_PATH_FORBIDDEN,
                    "projectRoot path is forbidden",
                );
                return true;
            }
            if !path.is_dir() {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "projectRoot must refer to an existing directory",
                );
                return true;
            }
            match validate_project_triggers(path) {
                Ok(validation) => send_session_json_pub(
                    sender,
                    &json!({
                        "type": "lyrel.triggers.validate.response",
                        "payload": {
                            "requestId": request_id,
                            "validation": validation,
                        }
                    }),
                ),
                Err(err) => {
                    send_rpc_error_pub(sender, &request_id, Some(tag), err.code(), &err.to_string())
                }
            }
        }
        _ => send_rpc_error_pub(
            sender,
            &request_id,
            Some(tag),
            "unknown_message",
            "Unknown lyrel.triggers operation",
        ),
    }
    true
}
