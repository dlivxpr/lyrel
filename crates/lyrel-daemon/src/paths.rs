//! Isolated `$LYREL_HOME` layout, default port constants, and Unix socket path budgeting.

use std::path::{Path, PathBuf};

use lyrel_protocol::limits::{
    DEFAULT_LYREL_DB_NAME, DEFAULT_LYREL_HOME_DIR_NAME, DEFAULT_LYREL_PORT, LYREL_HOME_ENV,
};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// macOS `sockaddr_un.sun_path` limit excluding trailing NUL (104 - 1).
pub const MACOS_MAX_UNIX_SOCKET_PATH_BYTES: usize = 103;

/// Linux `sockaddr_un.sun_path` limit excluding trailing NUL (108 - 1).
pub const LINUX_MAX_UNIX_SOCKET_PATH_BYTES: usize = 107;

/// Errors raised while resolving daemon paths or local IPC socket locations.
#[derive(Debug, Error)]
pub enum PathError {
    /// Neither `$LYREL_HOME` nor a user home directory was available.
    #[error("Cannot determine LYREL_HOME: neither {LYREL_HOME_ENV} nor home directory is set")]
    MissingHomeDir,
    /// Even the `/tmp` fallback Unix socket path exceeds the platform `sun_path` byte budget.
    #[error(
        "Unix owner socket path '{path}' ({len} bytes) exceeds sun_path budget of {budget} bytes"
    )]
    SocketPathTooLong {
        /// Candidate path that exceeded the byte budget.
        path: String,
        /// UTF-8/OS byte length of `path`.
        len: usize,
        /// Platform `sun_path` byte budget excluding trailing NUL.
        budget: usize,
    },
}

/// Resolved Unix domain socket directory and path under the platform `sun_path` budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUnixSocket {
    /// Private user-owned runtime directory (must be secured to `0700`).
    pub directory: PathBuf,
    /// Socket file path inside `directory` (must be secured to `0600`).
    pub socket_path: PathBuf,
    /// Owning user ID.
    pub uid: u32,
}

/// Returns Lyrel's isolated default daemon listening port (`6789`, never Paseo's `6767`).
pub const fn default_port() -> u16 {
    DEFAULT_LYREL_PORT
}

/// Resolves `$LYREL_HOME` from the current process environment, defaulting to `~/.lyrel`.
pub fn resolve_lyrel_home() -> Result<PathBuf, PathError> {
    let explicit = std::env::var(LYREL_HOME_ENV).ok();
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    resolve_lyrel_home_from_env(explicit.as_deref(), user_home.as_deref())
}

/// Pure helper resolving `$LYREL_HOME` from an optional override and optional user home directory.
pub fn resolve_lyrel_home_from_env(
    lyrel_home_env: Option<&str>,
    user_home: Option<&Path>,
) -> Result<PathBuf, PathError> {
    if let Some(trimmed) = lyrel_home_env.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(trimmed));
    }
    let home = user_home.ok_or(PathError::MissingHomeDir)?;
    Ok(home.join(DEFAULT_LYREL_HOME_DIR_NAME))
}

/// Path to the daemon SQLite database (`$LYREL_HOME/lyrel.db`).
pub fn db_path(home: &Path) -> PathBuf {
    home.join(DEFAULT_LYREL_DB_NAME)
}

/// Path to the supervisor PID lock file (`$LYREL_HOME/lyrel.pid`).
pub fn pid_file_path(home: &Path) -> PathBuf {
    home.join("lyrel.pid")
}

/// Path to the persisted daemon server ID (`$LYREL_HOME/server-id`).
pub fn server_id_path(home: &Path) -> PathBuf {
    home.join("server-id")
}

/// Path to the daemon lifecycle log file (`$LYREL_HOME/daemon.log`).
pub fn daemon_log_path(home: &Path) -> PathBuf {
    home.join("daemon.log")
}

/// Path to the persisted daemon configuration file (`$LYREL_HOME/lyrel.json`).
pub fn daemon_config_path(home: &Path) -> PathBuf {
    home.join("lyrel.json")
}

/// Legacy read-only fallback path (`$LYREL_HOME/paseo.json`) consulted only for missing keys.
pub fn legacy_daemon_config_path(home: &Path) -> PathBuf {
    home.join("paseo.json")
}

/// Directory storing managed child process ledger records (`$LYREL_HOME/runtime/managed-processes`).
pub fn managed_processes_dir(home: &Path) -> PathBuf {
    home.join("runtime").join("managed-processes")
}

/// Path to the persisted provider snapshot disk cache (`$LYREL_HOME/runtime/provider-snapshots-cache.json`).
pub fn provider_snapshots_cache_path(home: &Path) -> PathBuf {
    home.join("runtime").join("provider-snapshots-cache.json")
}

/// Path to the persisted provider instances registry (`$LYREL_HOME/provider-instances.json`).
pub fn provider_instances_config_path(home: &Path) -> PathBuf {
    home.join("provider-instances.json")
}

/// Base directory storing owned isolated provider instance credentials (`$LYREL_HOME/provider-instances`).
pub fn provider_instances_dir(home: &Path) -> PathBuf {
    home.join("provider-instances")
}

/// Default directory for bundled orchestration skills (`$LYREL_HOME/skills`).
pub fn orchestration_skills_dir(home: &Path) -> PathBuf {
    home.join("skills")
}

/// Directory storing local `sherpa-onnx` speech models (`$LYREL_HOME/speech/models`).
pub fn speech_models_dir(home: &Path) -> PathBuf {
    home.join("speech").join("models")
}

/// Directory storing installed plugins and registry metadata (`$LYREL_HOME/plugins`).
pub fn plugins_dir(home: &Path) -> PathBuf {
    home.join("plugins")
}

/// Path to the persisted plugin registry file (`$LYREL_HOME/plugins/registry.json`).
pub fn plugins_registry_path(home: &Path) -> PathBuf {
    plugins_dir(home).join("registry.json")
}

/// Persistent per-plugin data directory retained across `reload`, `disable`, and `remove`
/// (`$LYREL_HOME/plugin-data/<pluginId>`).
pub fn plugin_data_dir(home: &Path, plugin_id: &str) -> PathBuf {
    home.join("plugin-data").join(plugin_id)
}

/// Platform `sockaddr_un.sun_path` byte budget excluding trailing NUL.
pub const fn platform_unix_socket_max_bytes() -> usize {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    {
        MACOS_MAX_UNIX_SOCKET_PATH_BYTES
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    {
        LINUX_MAX_UNIX_SOCKET_PATH_BYTES
    }
}

/// Resolves a deterministic private Unix socket path for `home` within `max_bytes`.
///
/// Prefers `$XDG_RUNTIME_DIR/lyrel` (when absolute) or `<tmp_dir>/lyrel-<uid>`, falling back to
/// `/tmp/lyrel-<uid>` if the preferred path exceeds `max_bytes`.
pub fn resolve_unix_owner_socket_path(
    home: &Path,
    xdg_runtime_dir: Option<&str>,
    tmp_dir: &Path,
    uid: u32,
    max_bytes: usize,
) -> Result<ResolvedUnixSocket, PathError> {
    let hash = short_home_hash(home);
    let file_name = format!("owner-{hash}.sock");

    let preferred_dir = match xdg_runtime_dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(xdg) if is_posix_absolute(xdg) => {
            PathBuf::from(format!("{}/lyrel", trim_trailing_slash(xdg)))
        }
        _ => PathBuf::from(format!(
            "{}/lyrel-{uid}",
            trim_trailing_slash(&tmp_dir.to_string_lossy())
        )),
    };
    let preferred_path = PathBuf::from(format!("{}/{file_name}", preferred_dir.to_string_lossy()));
    if path_byte_len(&preferred_path) <= max_bytes {
        return Ok(ResolvedUnixSocket {
            directory: preferred_dir,
            socket_path: preferred_path,
            uid,
        });
    }

    let fallback_dir = PathBuf::from(format!("/tmp/lyrel-{uid}"));
    let fallback_path = PathBuf::from(format!("/tmp/lyrel-{uid}/{file_name}"));
    let fallback_len = path_byte_len(&fallback_path);
    if fallback_len <= max_bytes {
        return Ok(ResolvedUnixSocket {
            directory: fallback_dir,
            socket_path: fallback_path,
            uid,
        });
    }

    Err(PathError::SocketPathTooLong {
        path: fallback_path.to_string_lossy().into_owned(),
        len: fallback_len,
        budget: max_bytes,
    })
}

/// Computes a stable 16-hex-character SHA-256 prefix for a daemon home path.
pub fn short_home_hash(home: &Path) -> String {
    let canonical = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn is_posix_absolute(path: &str) -> bool {
    path.starts_with('/')
}

fn trim_trailing_slash(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() { "/" } else { trimmed }
}

fn path_byte_len(path: &Path) -> usize {
    path.to_string_lossy().len()
}
