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
pub const PROFILE_PWSH: &str = "pwsh";
pub const PROFILE_CMD: &str = "cmd";
pub const PROFILE_GIT_BASH: &str = "git-bash";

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

/// Built-in cross-platform **Terminal profiles** with Windows shell auto-detection
/// (`pwsh.exe`, `powershell.exe`, `cmd.exe`, Git Bash) in fallback priority order.
pub fn builtin_terminal_profiles() -> Vec<TerminalProfile> {
    builtin_terminal_profiles_with(
        cfg!(windows),
        |key| std::env::var_os(key).map(|v| v.to_string_lossy().into_owned()),
        |path| path.is_file(),
    )
}

/// Auto-detects built-in terminal profiles using injected environment and file-existence probes.
pub fn builtin_terminal_profiles_with(
    is_windows: bool,
    get_env: impl Fn(&str) -> Option<String>,
    is_file: impl Fn(&Path) -> bool,
) -> Vec<TerminalProfile> {
    if !is_windows {
        return vec![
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
                command: "pwsh".to_owned(),
                args: vec!["-NoLogo".to_owned()],
                env: BTreeMap::new(),
                cwd: None,
                shell: Some(PROFILE_POWERSHELL.to_owned()),
                builtin: true,
            },
        ];
    }

    let path_entries: Vec<PathBuf> = get_env("PATH")
        .or_else(|| get_env("Path"))
        .map(|raw| {
            raw.split(';')
                .filter(|s| !s.trim().is_empty())
                .map(|s| PathBuf::from(s.trim()))
                .collect()
        })
        .unwrap_or_default();

    let find_on_path = |exe: &str| -> Option<String> {
        for dir in &path_entries {
            let candidate = dir.join(exe);
            if is_file(&candidate) {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
        None
    };

    let first_existing = |candidates: &[Option<PathBuf>]| -> Option<String> {
        for cand in candidates.iter().flatten() {
            if is_file(cand) {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
        None
    };

    let program_files = get_env("ProgramFiles").filter(|s| !s.trim().is_empty());
    let program_files_x86 = get_env("ProgramFiles(x86)").filter(|s| !s.trim().is_empty());
    let local_app_data = get_env("LocalAppData").filter(|s| !s.trim().is_empty());
    let system_root = get_env("SystemRoot")
        .or_else(|| get_env("WINDIR"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| r"C:\Windows".to_owned());

    let mut profiles = Vec::new();

    // 1. PowerShell 7+ (`pwsh.exe`)
    let pwsh_cmd = find_on_path("pwsh.exe").or_else(|| {
        first_existing(&[
            program_files.as_deref().map(|pf| {
                PathBuf::from(pf)
                    .join("PowerShell")
                    .join("7")
                    .join("pwsh.exe")
            }),
            program_files_x86.as_deref().map(|pf| {
                PathBuf::from(pf)
                    .join("PowerShell")
                    .join("7")
                    .join("pwsh.exe")
            }),
            local_app_data.as_deref().map(|lad| {
                PathBuf::from(lad)
                    .join("Microsoft")
                    .join("WindowsApps")
                    .join("pwsh.exe")
            }),
        ])
    });
    if let Some(cmd) = pwsh_cmd {
        profiles.push(TerminalProfile {
            id: PROFILE_PWSH.to_owned(),
            label: "PowerShell 7".to_owned(),
            command: cmd,
            args: vec!["-NoLogo".to_owned()],
            env: BTreeMap::new(),
            cwd: None,
            shell: Some(PROFILE_POWERSHELL.to_owned()),
            builtin: true,
        });
    }

    // 2. Windows PowerShell (`powershell.exe`)
    let win_ps_cmd = first_existing(&[Some(
        PathBuf::from(&system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe"),
    )])
    .or_else(|| find_on_path("powershell.exe"))
    .unwrap_or_else(|| "powershell.exe".to_owned());
    profiles.push(TerminalProfile {
        id: PROFILE_POWERSHELL.to_owned(),
        label: "Windows PowerShell".to_owned(),
        command: win_ps_cmd,
        args: vec!["-NoLogo".to_owned()],
        env: BTreeMap::new(),
        cwd: None,
        shell: Some(PROFILE_POWERSHELL.to_owned()),
        builtin: true,
    });

    // 3. Command Prompt (`cmd.exe`)
    let comspec = get_env("COMSPEC")
        .or_else(|| get_env("ComSpec"))
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let cmd_exe = first_existing(&[
        comspec,
        Some(PathBuf::from(&system_root).join("System32").join("cmd.exe")),
    ])
    .or_else(|| find_on_path("cmd.exe"))
    .unwrap_or_else(|| "cmd.exe".to_owned());
    profiles.push(TerminalProfile {
        id: PROFILE_CMD.to_owned(),
        label: "Command Prompt".to_owned(),
        command: cmd_exe,
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        shell: Some(PROFILE_CMD.to_owned()),
        builtin: true,
    });

    // 4. Git Bash (`bash.exe` under Git for Windows, avoiding WSL `System32\bash.exe`)
    let git_bash_from_git = find_on_path("git.exe").and_then(|git_path| {
        let p = PathBuf::from(git_path);
        let root = p.parent()?.parent()?;
        let bash = root.join("bin").join("bash.exe");
        is_file(&bash).then(|| bash.to_string_lossy().into_owned())
    });
    let git_bash_cmd = first_existing(&[
        program_files
            .as_deref()
            .map(|pf| PathBuf::from(pf).join("Git").join("bin").join("bash.exe")),
        program_files_x86
            .as_deref()
            .map(|pf| PathBuf::from(pf).join("Git").join("bin").join("bash.exe")),
        local_app_data.as_deref().map(|lad| {
            PathBuf::from(lad)
                .join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe")
        }),
    ])
    .or(git_bash_from_git);
    if let Some(ref cmd) = git_bash_cmd {
        profiles.push(TerminalProfile {
            id: PROFILE_GIT_BASH.to_owned(),
            label: "Git Bash".to_owned(),
            command: cmd.clone(),
            args: vec!["--login".to_owned(), "-i".to_owned()],
            env: BTreeMap::new(),
            cwd: None,
            shell: Some(PROFILE_BASH.to_owned()),
            builtin: true,
        });
    }

    // Preserve cross-platform POSIX profile IDs (`bash`, `zsh`, `fish`) for schema parity.
    profiles.push(TerminalProfile {
        id: PROFILE_BASH.to_owned(),
        label: "Bash".to_owned(),
        command: git_bash_cmd.unwrap_or_else(|| "bash".to_owned()),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        shell: Some(PROFILE_BASH.to_owned()),
        builtin: true,
    });
    profiles.push(TerminalProfile {
        id: PROFILE_ZSH.to_owned(),
        label: "Zsh".to_owned(),
        command: "zsh".to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        shell: Some(PROFILE_ZSH.to_owned()),
        builtin: true,
    });
    profiles.push(TerminalProfile {
        id: PROFILE_FISH.to_owned(),
        label: "Fish".to_owned(),
        command: "fish".to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        shell: Some(PROFILE_FISH.to_owned()),
        builtin: true,
    });

    profiles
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

    /// Returns all effective profiles (built-ins in platform priority order overridden by
    /// custom definitions with the same ID, followed by additional custom profiles).
    pub fn list(&self) -> Vec<TerminalProfile> {
        let custom = self.custom.lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for builtin in builtin_terminal_profiles() {
            seen.insert(builtin.id.clone());
            if let Some(overridden) = custom.get(&builtin.id) {
                out.push(overridden.clone());
            } else {
                out.push(builtin);
            }
        }
        for (id, prof) in custom.iter() {
            if !seen.contains(id) {
                out.push(prof.clone());
            }
        }
        out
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
mod explicit_command_and_shell_discovery_tests {
    use super::*;
    use std::collections::BTreeSet;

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

    #[test]
    fn windows_shell_autodetect_orders_pwsh_powershell_cmd_and_git_bash() {
        let existing: BTreeSet<String> = [
            r"C:\Program Files\PowerShell\7\pwsh.exe".to_owned(),
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_owned(),
            r"C:\Windows\System32\cmd.exe".to_owned(),
            r"C:\Program Files\Git\bin\bash.exe".to_owned(),
        ]
        .into_iter()
        .collect();

        let profiles = builtin_terminal_profiles_with(
            true,
            |k| match k {
                "ProgramFiles" => Some(r"C:\Program Files".to_owned()),
                "SystemRoot" => Some(r"C:\Windows".to_owned()),
                "COMSPEC" => Some(r"C:\Windows\System32\cmd.exe".to_owned()),
                _ => None,
            },
            |p| existing.contains(&p.to_string_lossy().into_owned()),
        );

        let ids: Vec<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "pwsh",
                "powershell",
                "cmd",
                "git-bash",
                "bash",
                "zsh",
                "fish"
            ]
        );
        assert_eq!(
            profiles[0].command,
            r"C:\Program Files\PowerShell\7\pwsh.exe"
        );
        assert_eq!(profiles[0].shell.as_deref(), Some("powershell"));
        assert_eq!(profiles[2].shell.as_deref(), Some("cmd"));
        assert_eq!(profiles[3].command, r"C:\Program Files\Git\bin\bash.exe");
        assert_eq!(profiles[3].args, vec!["--login", "-i"]);
        assert_eq!(profiles[3].shell.as_deref(), Some("bash"));
    }

    #[test]
    fn windows_shell_autodetect_falls_back_gracefully_when_pwsh_and_git_bash_absent() {
        let profiles = builtin_terminal_profiles_with(
            true,
            |k| match k {
                "SystemRoot" => Some(r"C:\Windows".to_owned()),
                _ => None,
            },
            |_| false,
        );

        let ids: Vec<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["powershell", "cmd", "bash", "zsh", "fish"]);
        assert_eq!(profiles[0].command, "powershell.exe");
        assert_eq!(profiles[1].command, "cmd.exe");
    }
}
