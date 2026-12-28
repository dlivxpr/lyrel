//! **Terminal profiles** (bash, zsh, fish, PowerShell, plus user-defined templates) and
//! persistent terminal daemon settings (`enableTerminalAgentHooks`, default `false`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};

/// Default built-in profile IDs.
pub const PROFILE_BASH: &str = "bash";
pub const PROFILE_ZSH: &str = "zsh";
pub const PROFILE_FISH: &str = "fish";
pub const PROFILE_POWERSHELL: &str = "powershell";

/// Persistent terminal configuration stored under `$LYREL_HOME/terminal-config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(Default)]
pub struct TerminalDaemonConfig {
    /// Opt-in flag enabling shell integration & agent hook env injection inside managed terminals.
    /// Defaults strictly to `false`.
    #[serde(default)]
    pub enable_terminal_agent_hooks: bool,
}

/// Named launch template for spawning a managed terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalProfile {
    /// Stable profile identifier (`[a-zA-Z0-9._-]+`).
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Executable path or command name (`shell: false`).
    pub command: String,
    /// Default startup arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Additional environment variables merged into the spawned terminal.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Optional default working directory when caller omits one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Shell family tag (`"bash"`, `"zsh"`, `"fish"`, `"powershell"`, or `"custom"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Whether this profile ships built-in with Lyrel.
    #[serde(default)]
    pub builtin: bool,
}

/// Resolved executable launch specification after applying any selected profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTerminalLaunch {
    /// Profile ID that contributed defaults, if any.
    pub profile_id: Option<String>,
    /// Executable command to pass to `lyrel-terminal-worker`.
    pub command: Option<String>,
    /// Arguments passed to `command`.
    pub args: Vec<String>,
    /// Extra environment variables contributed by the profile.
    pub env: BTreeMap<String, String>,
    /// Effective working directory (caller cwd overrides profile cwd).
    pub cwd: Option<String>,
    /// Optional default display name derived from profile label.
    pub title: Option<String>,
}

/// Errors produced by [`TerminalProfileStore`].
#[derive(Debug, Error)]
pub enum TerminalProfileError {
    /// Invalid profile ID, label, command, or argument containing NUL bytes.
    #[error("invalid terminal profile: {0}")]
    InvalidProfile(String),
    /// Requested profile does not exist.
    #[error("terminal profile not found: {0}")]
    NotFound(String),
    /// Attempted to delete a built-in profile.
    #[error("cannot delete built-in terminal profile: {0}")]
    CannotDeleteBuiltin(String),
    /// Filesystem persistence error.
    #[error("terminal profile storage error: {0}")]
    Storage(#[from] AtomicFsError),
    /// IO error.
    #[error("terminal profile IO error: {0}")]
    Io(#[from] io::Error),
    /// JSON error.
    #[error("terminal profile JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl TerminalProfileError {
    /// Returns the stable machine-readable error code for RPC responses.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidProfile(_) => "invalid_terminal_profile",
            Self::NotFound(_) => "terminal_profile_not_found",
            Self::CannotDeleteBuiltin(_) => "cannot_delete_builtin_profile",
            Self::Storage(_) | Self::Io(_) | Self::Json(_) => "terminal_profile_storage_error",
        }
    }
}

/// Built-in cross-platform **Terminal profiles** covering bash, zsh, fish, and PowerShell.
pub fn builtin_terminal_profiles() -> Vec<TerminalProfile> {
    let ps_cmd = if cfg!(windows) {
        "powershell.exe"
    } else {
        "pwsh"
    };
    vec![
        TerminalProfile {
            id: PROFILE_BASH.to_owned(),
            label: "Bash".to_owned(),
            command: "bash".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            shell: Some(PROFILE_BASH.to_owned()),
            builtin: true,
        },
        TerminalProfile {
            id: PROFILE_ZSH.to_owned(),
            label: "Zsh".to_owned(),
            command: "zsh".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            shell: Some(PROFILE_ZSH.to_owned()),
            builtin: true,
        },
        TerminalProfile {
            id: PROFILE_FISH.to_owned(),
            label: "Fish".to_owned(),
            command: "fish".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            shell: Some(PROFILE_FISH.to_owned()),
            builtin: true,
        },
        TerminalProfile {
            id: PROFILE_POWERSHELL.to_owned(),
            label: "PowerShell".to_owned(),
            command: ps_cmd.to_owned(),
            args: vec!["-NoLogo".to_owned()],
            env: BTreeMap::new(),
            cwd: None,
            shell: Some(PROFILE_POWERSHELL.to_owned()),
            builtin: true,
        },
    ]
}

/// Validates a [`TerminalProfile`] before persisting or launching it.
pub fn validate_profile(profile: &TerminalProfile) -> Result<(), TerminalProfileError> {
    let id = profile.id.trim();
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(TerminalProfileError::InvalidProfile(
            "id must match [a-zA-Z0-9._-]{1,64}".to_owned(),
        ));
    }
    if profile.label.trim().is_empty() || profile.label.contains('\0') {
        return Err(TerminalProfileError::InvalidProfile(
            "label must be non-empty without NUL bytes".to_owned(),
        ));
    }
    if profile.command.trim().is_empty() || profile.command.contains('\0') {
        return Err(TerminalProfileError::InvalidProfile(
            "command must be non-empty without NUL bytes".to_owned(),
        ));
    }
    for arg in &profile.args {
        if arg.contains('\0') {
            return Err(TerminalProfileError::InvalidProfile(
                "args must not contain NUL bytes".to_owned(),
            ));
        }
    }
    for (k, v) in &profile.env {
        if k.trim().is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
            return Err(TerminalProfileError::InvalidProfile(format!(
                "invalid env entry '{k}'"
            )));
        }
    }
    if let Some(ref cwd) = profile.cwd
        && cwd.contains('\0')
    {
        return Err(TerminalProfileError::InvalidProfile(
            "cwd must not contain NUL bytes".to_owned(),
        ));
    }
    Ok(())
}

/// Persisted store managing built-in and custom terminal profiles under `$LYREL_HOME`.
pub struct TerminalProfileStore {
    profiles_path: PathBuf,
    config_path: PathBuf,
    custom: Mutex<BTreeMap<String, TerminalProfile>>,
    config: Mutex<TerminalDaemonConfig>,
}

impl TerminalProfileStore {
    /// Opens or initializes profile and terminal daemon config stores under `lyrel_home`.
    pub fn open(lyrel_home: &Path) -> Self {
        let profiles_path = lyrel_home.join("terminal-profiles.json");
        let config_path = lyrel_home.join("terminal-config.json");

        let custom_list: Vec<TerminalProfile> = read_file_with_retry(&profiles_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut custom = BTreeMap::new();
        for mut prof in custom_list {
            prof.builtin = false;
            if validate_profile(&prof).is_ok() {
                custom.insert(prof.id.clone(), prof);
            }
        }

        let config: TerminalDaemonConfig = read_file_with_retry(&config_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();

        Self {
            profiles_path,
            config_path,
            custom: Mutex::new(custom),
            config: Mutex::new(config),
        }
    }

    /// Returns all effective profiles (built-ins overridden by custom definitions with the same ID).
    pub fn list(&self) -> Vec<TerminalProfile> {
        let custom = self.custom.lock().unwrap_or_else(|e| e.into_inner());
        let mut by_id = BTreeMap::new();
        for builtin in builtin_terminal_profiles() {
            by_id.insert(builtin.id.clone(), builtin);
        }
        for (id, prof) in custom.iter() {
            by_id.insert(id.clone(), prof.clone());
        }
        by_id.into_values().collect()
    }

    /// Looks up a single profile by ID.
    pub fn get(&self, id: &str) -> Option<TerminalProfile> {
        let custom = self.custom.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = custom.get(id) {
            return Some(found.clone());
        }
        builtin_terminal_profiles().into_iter().find(|p| p.id == id)
    }

    /// Validates and persists a custom profile (or overrides a built-in profile's launch template).
    pub fn upsert(
        &self,
        mut profile: TerminalProfile,
    ) -> Result<TerminalProfile, TerminalProfileError> {
        profile.id = profile.id.trim().to_owned();
        profile.label = profile.label.trim().to_owned();
        profile.command = profile.command.trim().to_owned();
        profile.builtin = false;
        validate_profile(&profile)?;

        let mut custom = self.custom.lock().unwrap_or_else(|e| e.into_inner());
        custom.insert(profile.id.clone(), profile.clone());
        let list: Vec<&TerminalProfile> = custom.values().collect();
        write_json_atomic(&self.profiles_path, &list)?;
        Ok(profile)
    }

    /// Deletes a custom profile (refuses deleting an un-overridden built-in profile).
    pub fn delete(&self, id: &str) -> Result<bool, TerminalProfileError> {
        let mut custom = self.custom.lock().unwrap_or_else(|e| e.into_inner());
        if custom.remove(id).is_some() {
            let list: Vec<&TerminalProfile> = custom.values().collect();
            write_json_atomic(&self.profiles_path, &list)?;
            return Ok(true);
        }
        if builtin_terminal_profiles().iter().any(|p| p.id == id) {
            return Err(TerminalProfileError::CannotDeleteBuiltin(id.to_owned()));
        }
        Ok(false)
    }

    /// Returns the persisted terminal daemon configuration (`enableTerminalAgentHooks` defaults `false`).
    pub fn config(&self) -> TerminalDaemonConfig {
        self.config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Updates and atomically persists `daemon.enableTerminalAgentHooks`.
    pub fn set_enable_terminal_agent_hooks(
        &self,
        enabled: bool,
    ) -> Result<TerminalDaemonConfig, TerminalProfileError> {
        let mut cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.enable_terminal_agent_hooks = enabled;
        write_json_atomic(&self.config_path, &*cfg)?;
        Ok(cfg.clone())
    }

    /// Resolves launch command/args/env/cwd from an optional profile reference and explicit overrides.
    pub fn resolve_launch(
        &self,
        profile_id: Option<&str>,
        explicit_command: Option<String>,
        explicit_args: Option<Vec<String>>,
        explicit_cwd: Option<String>,
        explicit_title: Option<String>,
    ) -> Result<ResolvedTerminalLaunch, TerminalProfileError> {
        let effective_profile_id =
            profile_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    explicit_command
                        .as_deref()
                        .and_then(|c| c.strip_prefix("profile:"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });

        let Some(pid) = effective_profile_id else {
            return Ok(ResolvedTerminalLaunch {
                profile_id: None,
                command: explicit_command,
                args: explicit_args.unwrap_or_default(),
                env: BTreeMap::new(),
                cwd: explicit_cwd,
                title: explicit_title,
            });
        };

        let profile = self
            .get(pid)
            .ok_or_else(|| TerminalProfileError::NotFound(pid.to_owned()))?;

        let explicit_non_profile_cmd = explicit_command.filter(|c| !c.starts_with("profile:"));
        let has_explicit_cmd = explicit_non_profile_cmd.is_some();
        let command = Some(explicit_non_profile_cmd.unwrap_or_else(|| profile.command.clone()));
        // Never leak shell-profile flags (e.g. PowerShell `-NoLogo`) onto an explicit command override.
        let args = explicit_args.unwrap_or_else(|| {
            if has_explicit_cmd {
                Vec::new()
            } else {
                profile.args.clone()
            }
        });
        let cwd = explicit_cwd.filter(|c| !c.is_empty()).or(profile.cwd);
        let title = explicit_title.or(Some(profile.label));

        Ok(ResolvedTerminalLaunch {
            profile_id: Some(profile.id),
            command,
            args,
            env: profile.env,
            cwd,
            title,
        })
    }
}

#[cfg(test)]
mod j07_tests {
    use super::*;

    #[test]
    fn explicit_command_does_not_inherit_profile_args() {
        let tmp = tempfile::tempdir().unwrap();
        let store = TerminalProfileStore::open(tmp.path());
        let resolved = store
            .resolve_launch(
                Some("powershell"),
                Some("claude".to_owned()),
                None,
                Some("C:\\Temp".to_owned()),
                None,
            )
            .expect("resolve");
        assert_eq!(resolved.command.as_deref(), Some("claude"));
        assert!(
            resolved.args.is_empty(),
            "expected no leaked profile args, got {:?}",
            resolved.args
        );
    }
}
