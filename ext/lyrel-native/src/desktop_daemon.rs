//! Desktop local daemon probing, lifecycle supervision, attach-only protection,
//! version-mismatch replacement, exit policy, and log tail reading.
//!
//! Strictly gated to non-`wasm32` targets. On Web (`wasm32`), every method returns
//! `Err("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: ...")`.

use nsh_core::prelude::*;

#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{CODE_DAEMON_MANAGER_ERROR, CODE_EXTERNAL_DAEMON_ATTACH_ONLY, coded_error};

/// Exit policy applied when the desktop shell exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum DaemonExitPolicy {
    /// Leave the daemon running in the background.
    KeepRunning,
    /// Stop only a `desktopManaged: true` daemon; never stop an external daemon.
    StopManaged,
    /// Stop a `desktopManaged: true` daemon while keeping detached terminal workers alive.
    StopKeepTerminals,
}

/// Result of probing a local `$LYREL_HOME/lyrel.pid` lock file.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct LocalDaemonProbeDto {
    /// Whether a lock record was found.
    pub found: bool,
    /// Whether the daemon is currently managed by the desktop app (`false` for external daemons).
    pub desktop_managed: bool,
    /// Whether the desktop client must treat this daemon strictly as attach-only.
    pub attach_only: bool,
    /// Supervisor PID when `found` is `true`.
    pub pid: Option<u32>,
    /// Active TCP/WS listen address (`host:port`), if ready.
    pub listen: Option<String>,
    /// Persisted `serverId`, if initialized.
    pub server_id: Option<String>,
    /// Private local owner IPC endpoint (UDS path or Windows Named Pipe).
    pub owner_endpoint: Option<String>,
    /// Reported version if available from control status / probe.
    pub version: Option<String>,
}

/// Configuration for launching a `desktopManaged: true` local daemon process.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct StartManagedDaemonInputDto {
    /// Isolated `$LYREL_HOME` directory (never defaults to `~/.paseo`).
    pub home: String,
    /// Path to the `lyrel-daemon` executable (`shell: false`).
    pub executable: String,
    /// Listen address (e.g. `127.0.0.1:6789` or `127.0.0.1:0`).
    pub listen: String,
    /// Optional startup timeout in milliseconds (defaults to `10_000`).
    pub timeout_ms: Option<u64>,
}

/// Result of a version-mismatch check and optional safe replacement.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct VersionReplaceResultDto {
    /// Action taken: `"none"`, `"replaced"`, or `"attachOnlyRefused"`.
    pub action: String,
    /// Whether the discovered daemon is external attach-only.
    pub attach_only: bool,
    /// Human-readable status explanation.
    pub message: String,
}

/// Result of resolving the bundled single `lyrel` sidecar binary and checking version parity.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SidecarResolutionDto {
    /// Whether a candidate `lyrel` sidecar executable was located on disk.
    pub found: bool,
    /// Resolved filesystem path to the sidecar binary, if found.
    pub path: Option<String>,
    /// Platform-expected binary filename (`"lyrel.exe"` on Windows, `"lyrel"` elsewhere).
    pub binary_name: String,
    /// Resolution source: `"explicit"`, `"env"`, `"bundled"`, `"adjacent"`, or `"none"`.
    pub source: String,
    /// Version reported by `lyrel --version`, if available.
    pub reported_version: Option<String>,
    /// Expected application/sidecar version supplied by the caller.
    pub expected_version: String,
    /// Whether `reportedVersion` matches `expectedVersion`.
    pub version_matches: bool,
    /// Actionable guidance describing parity or mismatch remediation.
    pub guidance: String,
}

/// Metadata for a single versioned `$LYREL_HOME/terminal-worker/<ver>-<hash>/` copy directory.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalWorkerCopyDto {
    /// Directory name (`<version>-<hash>`).
    pub dir_name: String,
    /// Full path to the versioned copy directory.
    pub path: String,
    /// Whether a copied `lyrel` or `lyrel-terminal-worker` binary exists inside the directory.
    pub executable_exists: bool,
    /// Whether a copied `shell-integration/` subdirectory is present.
    pub has_shell_integration: bool,
    /// Whether at least one active (non-closing) worker record references this copy directory.
    pub referenced_by_record: bool,
}

/// Full desktop sidecar update and `terminal-worker` lock-avoidance coordination snapshot.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SidecarUpdateCoordinationDto {
    /// Resolved bundled `lyrel` sidecar binary and version parity status.
    pub sidecar: SidecarResolutionDto,
    /// Current probe state of `$LYREL_HOME/lyrel.pid`.
    pub running_daemon: LocalDaemonProbeDto,
    /// Recommended action: `"ready"`, `"startRequired"`, `"replaceManaged"`, `"attachOnlyWarning"`, `"sidecarMissing"`, or `"sidecarMismatch"`.
    pub action: String,
    /// Whether updating the app/sidecar binary will avoid locking running terminal worker executables.
    pub update_safe_without_locking: bool,
    /// Path to `$LYREL_HOME/terminal-worker`.
    pub terminal_worker_root: String,
    /// Versioned `<ver>-<hash>` directories discovered under `$LYREL_HOME/terminal-worker/`.
    pub active_worker_copies: Vec<TerminalWorkerCopyDto>,
    /// Number of discovered `<ver>-<hash>` copy directories no longer referenced by active records.
    pub stale_worker_copy_count: u32,
    /// Whether all active worker records (if any) run from detached self-copied versioned directories.
    pub uses_detached_launcher: bool,
    /// Human-readable coordination summary and remediation guidance.
    pub guidance: String,
}

/// Result of inspecting or mutating the user-level `lyrel` CLI install (`~/.local/bin/lyrel`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CliInstallStatusDto {
    /// Whether a file or symlink exists at the target install path.
    pub installed: bool,
    /// Whether the target install path points to this app's CLI binary (safe to uninstall).
    pub owned_by_app: bool,
    /// Whether a runnable `lyrel` CLI source binary was located on disk.
    pub available: bool,
    /// Target filesystem path (`~/.local/bin/lyrel` or `lyrel.cmd` on Windows).
    pub target_path: String,
    /// Resolved source CLI binary path, if located.
    pub source_path: Option<String>,
    /// Whether the shell startup file was updated with `~/.local/bin` on this call.
    pub shell_updated: bool,
}

/// Desktop local daemon manager exposed to TSX as `DesktopDaemon`.
#[module]
pub struct DesktopDaemon;

#[module]
impl DesktopDaemon {
    /// Probes `$LYREL_HOME/lyrel.pid` and strictly classifies `desktopManaged` vs attach-only.
    pub fn probe(home: String) -> Result<LocalDaemonProbeDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = home;
            Err(feature_unavailable_error(
                "DesktopDaemon.probe",
                "local daemon probing is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            probe_local_daemon(std::path::Path::new(&home))
        }
    }

    /// Returns the default isolated `$LYREL_HOME` directory (never `~/.paseo`).
    pub fn default_home() -> Result<String, String> {
        #[cfg(target_arch = "wasm32")]
        {
            Err(feature_unavailable_error(
                "DesktopDaemon.defaultHome",
                "local daemon home is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Ok(explicit) = std::env::var("LYREL_HOME") {
                let trimmed = explicit.trim();
                if !trimmed.is_empty() {
                    return Ok(trimmed.to_owned());
                }
            }
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .ok_or_else(|| {
                    coded_error(
                        CODE_DAEMON_MANAGER_ERROR,
                        "unable to resolve user home directory for ~/.lyrel",
                        false,
                    )
                })?;
            Ok(std::path::PathBuf::from(home)
                .join(".lyrel")
                .to_string_lossy()
                .into_owned())
        }
    }

    /// Returns the local machine hostname for labeling the auto-connected Local Host.
    pub fn local_hostname() -> String {
        #[cfg(target_arch = "wasm32")]
        {
            "Local".to_owned()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Local".to_owned())
        }
    }

    /// Checks whether the local daemon lock at `home` responds to a live control `status` ping.
    pub fn is_alive(home: String) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = home;
            false
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Ok(probe) = probe_local_daemon(std::path::Path::new(&home)) else {
                return false;
            };
            if !probe.found {
                return false;
            }
            let Some(endpoint) = probe.owner_endpoint else {
                return false;
            };
            crate::transport::send_local_ipc_json(
                &endpoint,
                &serde_json::json!({ "type": "status" }),
            )
            .is_ok()
        }
    }

    /// Returns `true` when running inside an automated test runner or with `LYREL_SKIP_AUTO_DAEMON=1`.
    pub fn is_test_runner() -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if std::env::var("LYREL_SKIP_AUTO_DAEMON").as_deref() == Ok("1") {
                return true;
            }
            if let Ok(exe) = std::env::current_exe()
                && let Some(stem) = exe.file_stem().and_then(|s| s.to_str())
            {
                let lower = stem.to_ascii_lowercase();
                if lower.contains("test") || lower == "nsh" {
                    return true;
                }
            }
            false
        }
    }

    /// Resolves a runnable local daemon executable (`LYREL_DAEMON_EXE`, `LYREL_SIDECAR_EXE`,
    /// bundled/adjacent `lyrel`/`lyrel-daemon`, or dev workspace `target/{debug,release}/lyrel-daemon`).
    pub fn resolve_daemon_executable() -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            resolve_local_daemon_executable_path().map(|p| p.to_string_lossy().into_owned())
        }
    }

    /// Spawns a `desktopManaged: true` daemon process (`shell: false`) and awaits lock readiness.
    pub async fn start_managed(
        config: StartManagedDaemonInputDto,
    ) -> Result<LocalDaemonProbeDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = config;
            Err(feature_unavailable_error(
                "DesktopDaemon.startManaged",
                "spawning a local daemon is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let home = std::path::PathBuf::from(&config.home);
            let existing = probe_local_daemon(&home)?;
            if existing.found {
                let alive = existing.owner_endpoint.as_deref().is_some_and(|ep| {
                    crate::transport::send_local_ipc_json(
                        ep,
                        &serde_json::json!({ "type": "status" }),
                    )
                    .is_ok()
                });
                if alive {
                    return Ok(existing);
                }
                // Stale lock file left behind by an unclean exit: clean it up before respawning.
                let _ = std::fs::remove_file(home.join("lyrel.pid"));
            }
            let spawn_managed_command = |extra_flags: Option<u32>| {
                let mut cmd = std::process::Command::new(&config.executable);
                cmd.args(managed_daemon_spawn_args(
                    &config.executable,
                    &config.home,
                    &config.listen,
                ));
                #[cfg(windows)]
                if let Some(flags) = extra_flags {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(flags);
                }
                #[cfg(not(windows))]
                let _ = extra_flags;
                if Self::is_test_runner()
                    && std::env::var("LYREL_TEST_ALLOW_HOST_PROBES").as_deref() != Ok("1")
                {
                    cmd.env("LYREL_TEST_ISOLATED", "1");
                }
                cmd.stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                cmd.spawn()
            };

            #[cfg(windows)]
            {
                let [primary_flags, fallback_flags] = windows_managed_daemon_flag_attempts();
                // Keep test-spawned daemons inside the test runner's Job Object so they cannot
                // outlive `nsh test` or hold inherited pipes open if a runner exits early.
                if Self::is_test_runner() {
                    spawn_managed_command(Some(fallback_flags)).map_err(|err| {
                        coded_error(
                            CODE_DAEMON_MANAGER_ERROR,
                            format!("failed to spawn managed daemon: {err}"),
                            false,
                        )
                    })?;
                } else {
                    match spawn_managed_command(Some(primary_flags)) {
                        Ok(_) => {}
                        Err(err) if err.raw_os_error() == Some(5 /* ERROR_ACCESS_DENIED */) => {
                            spawn_managed_command(Some(fallback_flags)).map_err(|fallback_err| {
                                coded_error(
                                    CODE_DAEMON_MANAGER_ERROR,
                                    format!("failed to spawn managed daemon: {fallback_err}"),
                                    false,
                                )
                            })?;
                        }
                        Err(err) => {
                            return Err(coded_error(
                                CODE_DAEMON_MANAGER_ERROR,
                                format!("failed to spawn managed daemon: {err}"),
                                false,
                            ));
                        }
                    }
                }
            }
            #[cfg(not(windows))]
            {
                spawn_managed_command(None).map_err(|err| {
                    coded_error(
                        CODE_DAEMON_MANAGER_ERROR,
                        format!("failed to spawn managed daemon: {err}"),
                        false,
                    )
                })?;
            }

            let timeout = std::time::Duration::from_millis(config.timeout_ms.unwrap_or(10_000));
            let deadline = std::time::Instant::now() + timeout;
            loop {
                let probe = probe_local_daemon(&home)?;
                if probe.found && probe.listen.is_some() && probe.owner_endpoint.is_some() {
                    return Ok(probe);
                }
                if std::time::Instant::now() >= deadline {
                    return Err(coded_error(
                        CODE_DAEMON_MANAGER_ERROR,
                        "timed out waiting for managed daemon lyrel.pid readiness",
                        true,
                    ));
                }
                timer(std::time::Duration::from_millis(10)).await;
            }
        }
    }

    /// Stops a `desktopManaged: true` local daemon; refuses to kill an external attach-only daemon.
    pub fn stop(home: String, keep_terminals: Option<bool>) -> Result<String, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (home, keep_terminals);
            Err(feature_unavailable_error(
                "DesktopDaemon.stop",
                "stopping a local daemon is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            stop_managed_daemon(
                std::path::Path::new(&home),
                keep_terminals.unwrap_or(false),
                "desktop_stop",
            )
        }
    }

    /// Reads the trailing lines of `$LYREL_HOME/daemon.log`.
    pub fn read_logs(home: String, max_lines: Option<u32>) -> Result<Vec<String>, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (home, max_lines);
            Err(feature_unavailable_error(
                "DesktopDaemon.readLogs",
                "reading daemon logs is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            read_daemon_log_tail(
                std::path::Path::new(&home),
                max_lines.unwrap_or(200).min(2_000) as usize,
            )
        }
    }

    /// Checks sidecar parity, running daemon state, and versioned `$LYREL_HOME/terminal-worker/<ver>-<hash>/`
    /// coordination so desktop updates (including Windows) never lock running worker binaries.
    pub fn inspect_sidecar_update(
        home: String,
        expected_version: String,
        explicit_sidecar_path: Option<String>,
    ) -> Result<SidecarUpdateCoordinationDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (home, expected_version, explicit_sidecar_path);
            Err(feature_unavailable_error(
                "DesktopDaemon.inspectSidecarUpdate",
                "sidecar update coordination is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            inspect_sidecar_update_coordination(
                std::path::Path::new(&home),
                &expected_version,
                explicit_sidecar_path.as_deref().map(std::path::Path::new),
                None,
            )
        }
    }

    /// Coordinates a safe managed daemon replacement after verifying same-version sidecar parity.
    ///
    /// Preserves detached versioned terminal workers (`keep_terminals: true`) and refuses to
    /// touch external attach-only daemons or replace with a missing/mismatched sidecar.
    pub fn prepare_sidecar_update(
        home: String,
        expected_version: String,
        explicit_sidecar_path: Option<String>,
        force: Option<bool>,
    ) -> Result<VersionReplaceResultDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (home, expected_version, explicit_sidecar_path, force);
            Err(feature_unavailable_error(
                "DesktopDaemon.prepareSidecarUpdate",
                "sidecar update preparation is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            prepare_managed_sidecar_update(
                std::path::Path::new(&home),
                &expected_version,
                explicit_sidecar_path.as_deref().map(std::path::Path::new),
                force.unwrap_or(false),
            )
        }
    }

    /// Returns the filesystem path to `$LYREL_HOME/daemon.log`.
    pub fn log_path(home: String) -> Result<String, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = home;
            Err(feature_unavailable_error(
                "DesktopDaemon.logPath",
                "daemon log path is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Ok(std::path::Path::new(&home)
                .join("daemon.log")
                .to_string_lossy()
                .into_owned())
        }
    }

    /// Returns a formatted multi-line status report for the local daemon at `home`.
    pub fn full_status(home: String) -> Result<String, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = home;
            Err(feature_unavailable_error(
                "DesktopDaemon.fullStatus",
                "daemon status inspection is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            build_full_daemon_status_text(std::path::Path::new(&home))
        }
    }

    /// Inspects whether the `lyrel` CLI is installed under `~/.local/bin`.
    pub fn cli_install_status() -> Result<CliInstallStatusDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            Err(feature_unavailable_error(
                "DesktopDaemon.cliInstallStatus",
                "CLI install inspection is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let home = user_home_dir()?;
            let source = resolve_cli_source_executable_path();
            Ok(get_cli_install_status_in_home(&home, source.as_deref()))
        }
    }

    /// Installs the `lyrel` CLI symlink (or `.cmd` trampoline on Windows) into `~/.local/bin`
    /// and ensures `~/.local/bin` is added to the user's shell rc if missing from `PATH`.
    pub fn install_cli() -> Result<CliInstallStatusDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            Err(feature_unavailable_error(
                "DesktopDaemon.installCli",
                "CLI installation is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let home = user_home_dir()?;
            let source = resolve_cli_source_executable_path().ok_or_else(|| {
                coded_error(
                    CODE_DAEMON_MANAGER_ERROR,
                    "Lyrel CLI executable not found on disk; build lyrel-cli or bundle the sidecar",
                    false,
                )
            })?;
            let shell_env = std::env::var("SHELL").ok();
            let path_env = std::env::var("PATH").ok();
            install_cli_in_home(
                &home,
                &source,
                shell_env.as_deref(),
                path_env.as_deref(),
            )
        }
    }

    /// Uninstalls the `lyrel` CLI from `~/.local/bin` only if it was installed by this app.
    pub fn uninstall_cli() -> Result<CliInstallStatusDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            Err(feature_unavailable_error(
                "DesktopDaemon.uninstallCli",
                "CLI uninstallation is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let home = user_home_dir()?;
            let source = resolve_cli_source_executable_path();
            uninstall_cli_in_home(&home, source.as_deref())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn user_home_dir() -> Result<std::path::PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                "unable to resolve user home directory",
                false,
            )
        })
}

#[cfg(not(target_arch = "wasm32"))]
fn format_full_daemon_status_text(
    home: &std::path::Path,
    probe: &LocalDaemonProbeDto,
    ipc_status: Option<&serde_json::Value>,
) -> String {
    let log_file = home.join("daemon.log");
    let worker_pid = ipc_status
        .and_then(|val| val.get("worker_pid").or_else(|| val.get("workerPid")))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let primary_pid = worker_pid.or(probe.pid);
    let pid_str = primary_pid
        .map(|p| p.to_string())
        .unwrap_or_else(|| "—".to_owned());
    let listen_str = probe.listen.as_deref().unwrap_or("—");
    let server_id_str = probe.server_id.as_deref().unwrap_or("—");
    let version_str = match probe.version.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() && v.starts_with('v') => v.to_owned(),
        Some(v) if !v.is_empty() => format!("v{v}"),
        _ => "—".to_owned(),
    };
    let status_str = if probe.found {
        if ipc_status.is_some() {
            "running"
        } else {
            "not responding"
        }
    } else {
        "not running"
    };
    let ownership_str = if !probe.found {
        "none"
    } else if probe.desktop_managed {
        "desktop-managed"
    } else {
        "external (attach-only)"
    };
    let mut lines = vec![
        format!("Status:     {status_str}"),
        format!("PID:        {pid_str}"),
    ];
    if let (Some(wp), Some(sp)) = (worker_pid, probe.pid)
        && wp != sp
    {
        lines.push(format!("Supervisor: {sp}"));
    }
    lines.extend([
        format!("Ownership:  {ownership_str}"),
        format!("Listen:     {listen_str}"),
        format!("Server ID:  {server_id_str}"),
        format!("Version:    {version_str}"),
        format!("Home:       {}", home.display()),
        format!("Log file:   {}", log_file.display()),
    ]);
    lines.join("\n")
}

#[cfg(not(target_arch = "wasm32"))]
fn build_full_daemon_status_text(home: &std::path::Path) -> Result<String, String> {
    let probe = probe_local_daemon(home)?;
    let ipc_status = if probe.found {
        probe.owner_endpoint.as_deref().and_then(|ep| {
            crate::transport::send_local_ipc_json(ep, &serde_json::json!({ "type": "status" }))
                .ok()
        })
    } else {
        None
    };
    Ok(format_full_daemon_status_text(
        home,
        &probe,
        ipc_status.as_ref(),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn cli_local_bin_dir(user_home: &std::path::Path) -> std::path::PathBuf {
    user_home.join(".local").join("bin")
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn cli_target_path(user_home: &std::path::Path) -> std::path::PathBuf {
    let filename = if cfg!(windows) { "lyrel.cmd" } else { "lyrel" };
    cli_local_bin_dir(user_home).join(filename)
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_cli_source_executable_path() -> Option<std::path::PathBuf> {
    let cur_exe = std::env::current_exe().ok();
    resolve_cli_source_executable_for_platform(SidecarPlatform::current(), cur_exe.as_deref())
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_cli_source_executable_for_platform(
    platform: SidecarPlatform,
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let cli_bin = platform.binary_name();
    let not_self = |p: &std::path::Path| current_exe.is_none_or(|cur| !is_same_executable(p, cur));

    for env_key in ["LYREL_CLI_EXE", "LYREL_SIDECAR_EXE"] {
        if let Ok(raw) = std::env::var(env_key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = std::path::PathBuf::from(trimmed);
                if p.is_file() && not_self(&p) {
                    return Some(p);
                }
            }
        }
    }

    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(cur_exe) = current_exe
        && let Some(parent) = cur_exe.parent()
    {
        for candidate in native_asset_exe_candidates(platform, parent, cli_bin) {
            if candidate.is_file() && not_self(&candidate) {
                return Some(candidate);
            }
        }
        for candidate in [
            parent.join("sidecar").join(cli_bin),
            parent.join("bin").join(cli_bin),
            parent.join(cli_bin),
        ] {
            if candidate.is_file() && not_self(&candidate) {
                return Some(candidate);
            }
        }
        if matches!(platform, SidecarPlatform::MacOs)
            && let Some(contents) = parent.parent()
        {
            let c = contents.join("Resources").join(cli_bin);
            if c.is_file() && not_self(&c) {
                return Some(c);
            }
        }
        let mut cursor = Some(parent);
        for _ in 0..6 {
            if let Some(dir) = cursor {
                roots.push(dir.to_path_buf());
                cursor = dir.parent();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    for root in roots {
        for candidate in [
            root.join("target").join("debug").join(cli_bin),
            root.join("target").join("release").join(cli_bin),
        ] {
            if candidate.is_file() && not_self(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(all(not(target_arch = "wasm32"), windows))]
fn build_windows_cmd_trampoline(source: &std::path::Path) -> String {
    let s = source.to_string_lossy();
    [
        "@echo off".to_owned(),
        format!("set \"BUNDLED_CLI={s}\""),
        "if not exist \"%BUNDLED_CLI%\" (".to_owned(),
        "  echo Lyrel CLI not found at %BUNDLED_CLI% — is Lyrel installed? 1>&2".to_owned(),
        "  exit /b 1".to_owned(),
        ")".to_owned(),
        "call \"%BUNDLED_CLI%\" %*".to_owned(),
        "exit /b %errorlevel%".to_owned(),
    ]
    .join("\r\n")
}

#[cfg(not(target_arch = "wasm32"))]
fn path_or_symlink_exists(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

#[cfg(not(target_arch = "wasm32"))]
fn is_own_cli_install(target: &std::path::Path, source: Option<&std::path::Path>) -> bool {
    let Some(src) = source else {
        return false;
    };
    #[cfg(windows)]
    {
        std::fs::read_to_string(target)
            .map(|c| c == build_windows_cmd_trampoline(src))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::read_link(target)
            .map(|linked| linked == src)
            .unwrap_or(false)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn get_cli_install_status_in_home(
    user_home: &std::path::Path,
    source: Option<&std::path::Path>,
) -> CliInstallStatusDto {
    let target = cli_target_path(user_home);
    let installed = path_or_symlink_exists(&target);
    let owned_by_app = installed && is_own_cli_install(&target, source);
    CliInstallStatusDto {
        installed,
        owned_by_app,
        available: source.is_some(),
        target_path: target.to_string_lossy().into_owned(),
        source_path: source.map(|p| p.to_string_lossy().into_owned()),
        shell_updated: false,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_local_bin_in_shell_rc(
    user_home: &std::path::Path,
    shell_env: Option<&str>,
    path_env: Option<&str>,
) -> bool {
    if cfg!(windows) {
        return false;
    }
    let local_bin = cli_local_bin_dir(user_home);
    let local_bin_str = local_bin.to_string_lossy();
    if let Some(pv) = path_env
        && pv
            .split(':')
            .any(|seg| seg == local_bin_str.as_ref() || seg == "~/.local/bin")
    {
        return false;
    }
    let Some(shell) = shell_env.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let shell_name = std::path::Path::new(shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let (rc_file, export_line) = match shell_name {
        "zsh" => (
            user_home.join(".zshrc"),
            "export PATH=\"$HOME/.local/bin:$PATH\"",
        ),
        "bash" => (
            if cfg!(target_os = "macos") {
                user_home.join(".bash_profile")
            } else {
                user_home.join(".bashrc")
            },
            "export PATH=\"$HOME/.local/bin:$PATH\"",
        ),
        "fish" => (
            user_home.join(".config").join("fish").join("config.fish"),
            "fish_add_path $HOME/.local/bin",
        ),
        _ => return false,
    };
    if let Ok(existing) = std::fs::read_to_string(&rc_file)
        && existing.contains(".local/bin")
    {
        return false;
    }
    if let Some(parent) = rc_file.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    use std::io::Write as _;
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&rc_file)
    else {
        return false;
    };
    let snippet = format!("\n# Added by Lyrel\n{export_line}\n");
    file.write_all(snippet.as_bytes()).is_ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn install_cli_in_home(
    user_home: &std::path::Path,
    source: &std::path::Path,
    shell_env: Option<&str>,
    path_env: Option<&str>,
) -> Result<CliInstallStatusDto, String> {
    let bin_dir = cli_local_bin_dir(user_home);
    std::fs::create_dir_all(&bin_dir).map_err(|err| {
        coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            format!("failed to create {}: {err}", bin_dir.display()),
            false,
        )
    })?;
    let target = cli_target_path(user_home);
    if path_or_symlink_exists(&target) {
        std::fs::remove_file(&target).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to replace {}: {err}", target.display()),
                false,
            )
        })?;
    }
    #[cfg(windows)]
    {
        let content = build_windows_cmd_trampoline(source);
        std::fs::write(&target, content).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to write {}: {err}", target.display()),
                false,
            )
        })?;
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(source, &target).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to symlink {}: {err}", target.display()),
                false,
            )
        })?;
    }
    let shell_updated = ensure_local_bin_in_shell_rc(user_home, shell_env, path_env);
    let mut status = get_cli_install_status_in_home(user_home, Some(source));
    status.shell_updated = shell_updated;
    Ok(status)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn uninstall_cli_in_home(
    user_home: &std::path::Path,
    source: Option<&std::path::Path>,
) -> Result<CliInstallStatusDto, String> {
    let target = cli_target_path(user_home);
    if is_own_cli_install(&target, source) {
        std::fs::remove_file(&target).map_err(|err| {
            coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to remove {}: {err}", target.display()),
                false,
            )
        })?;
    }
    Ok(get_cli_install_status_in_home(user_home, source))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn probe_local_daemon(home: &std::path::Path) -> Result<LocalDaemonProbeDto, String> {
    let pid_path = home.join("lyrel.pid");
    let raw = match std::fs::read_to_string(&pid_path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LocalDaemonProbeDto {
                found: false,
                desktop_managed: false,
                attach_only: false,
                pid: None,
                listen: None,
                server_id: None,
                owner_endpoint: None,
                version: None,
            });
        }
        Err(err) => {
            return Err(coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to read lyrel.pid: {err}"),
                false,
            ));
        }
    };

    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            format!("invalid lyrel.pid JSON: {err}"),
            false,
        )
    })?;

    let desktop_managed = val
        .get("desktopManaged")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let pid = val
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let listen = val
        .get("listen")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    let server_id = val
        .get("serverId")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    let owner_endpoint = val
        .get("ownerEndpoint")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    let version = val
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);

    Ok(LocalDaemonProbeDto {
        found: true,
        desktop_managed,
        attach_only: !desktop_managed,
        pid,
        listen,
        server_id,
        owner_endpoint,
        version,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn stop_managed_daemon(
    home: &std::path::Path,
    keep_terminals: bool,
    reason: &str,
) -> Result<String, String> {
    let probe = probe_local_daemon(home)?;
    if !probe.found {
        return Ok("not_running".to_owned());
    }
    if probe.attach_only {
        return Err(coded_error(
            CODE_EXTERNAL_DAEMON_ATTACH_ONLY,
            "refusing to stop an external attach-only daemon (desktopManaged is not true)",
            false,
        ));
    }
    let endpoint = probe.owner_endpoint.ok_or_else(|| {
        coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            "managed daemon lock has no ownerEndpoint",
            false,
        )
    })?;
    let supervisor_pid = probe.pid;
    let is_test = DesktopDaemon::is_test_runner();
    let worker_pid = if is_test {
        crate::transport::send_local_ipc_json(&endpoint, &serde_json::json!({ "type": "status" }))
            .ok()
            .and_then(|val| val.get("worker_pid").or_else(|| val.get("workerPid")).cloned())
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
    } else {
        None
    };

    let req = serde_json::json!({
        "type": "stop",
        "keep_terminals": keep_terminals,
        "reason": reason,
    });
    let ipc_res = crate::transport::send_local_ipc_json(&endpoint, &req);

    if is_test {
        wait_and_ensure_test_daemon_exited(home, supervisor_pid, worker_pid, ipc_res.is_ok());
    }

    let resp = ipc_res?;
    let status = resp
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("stopping")
        .to_owned();
    Ok(status)
}

#[cfg(not(target_arch = "wasm32"))]
fn is_pid_running_os(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        match out {
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout);
                let needle = format!(",\"{pid}\",");
                text.contains(&needle)
            }
            Err(_) => false,
        }
    }
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn force_kill_pid_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn wait_and_ensure_test_daemon_exited(
    home: &std::path::Path,
    supervisor_pid: Option<u32>,
    worker_pid: Option<u32>,
    ipc_ok: bool,
) {
    let pid_path = home.join("lyrel.pid");
    if ipc_ok {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while pid_path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    let mut pids = Vec::new();
    if let Some(sp) = supervisor_pid {
        pids.push(sp);
    }
    if let Some(wp) = worker_pid
        && !pids.contains(&wp)
    {
        pids.push(wp);
    }
    for pid in pids {
        if !is_pid_running_os(pid) {
            continue;
        }
        if ipc_ok {
            let grace = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while is_pid_running_os(pid) && std::time::Instant::now() < grace {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        if is_pid_running_os(pid) {
            force_kill_pid_tree(pid);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn replace_on_version_mismatch(
    home: &std::path::Path,
    running_version: &str,
    expected_version: &str,
    force: bool,
) -> Result<VersionReplaceResultDto, String> {
    let probe = probe_local_daemon(home)?;
    if !probe.found {
        return Ok(VersionReplaceResultDto {
            action: "none".to_owned(),
            attach_only: false,
            message: "no running daemon found".to_owned(),
        });
    }
    if running_version == expected_version {
        return Ok(VersionReplaceResultDto {
            action: "none".to_owned(),
            attach_only: probe.attach_only,
            message: "daemon version matches expected version".to_owned(),
        });
    }
    if probe.attach_only {
        return Ok(VersionReplaceResultDto {
            action: "attachOnlyRefused".to_owned(),
            attach_only: true,
            message: format!(
                "version mismatch ({running_version} != {expected_version}), but daemon is external attach-only; refusing to replace"
            ),
        });
    }
    let endpoint = probe.owner_endpoint.ok_or_else(|| {
        coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            "managed daemon lock has no ownerEndpoint",
            false,
        )
    })?;
    let req = serde_json::json!({
        "type": "replace_desktop_managed",
        "force": force,
        "keep_terminals": true,
        "reason": format!("version_mismatch:{running_version}->{expected_version}"),
    });
    let resp = crate::transport::send_local_ipc_json(&endpoint, &req)?;
    if resp.get("type").and_then(serde_json::Value::as_str) == Some("error") {
        let msg = resp
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("replace failed");
        return Err(coded_error(CODE_DAEMON_MANAGER_ERROR, msg, false));
    }
    Ok(VersionReplaceResultDto {
        action: "replaced".to_owned(),
        attach_only: false,
        message: format!("requested replacement ({running_version} -> {expected_version})"),
    })
}

#[cfg(all(not(target_arch = "wasm32"), test))]
pub(crate) fn apply_daemon_exit_policy(
    home: &std::path::Path,
    policy: DaemonExitPolicy,
) -> Result<String, String> {
    match policy {
        DaemonExitPolicy::KeepRunning => Ok("kept_running".to_owned()),
        DaemonExitPolicy::StopManaged => {
            let probe = probe_local_daemon(home)?;
            if !probe.found {
                return Ok("not_running".to_owned());
            }
            if probe.attach_only {
                return Ok("attach_only_preserved".to_owned());
            }
            stop_managed_daemon(home, false, "desktop_exit_stop_managed")
        }
        DaemonExitPolicy::StopKeepTerminals => {
            let probe = probe_local_daemon(home)?;
            if !probe.found {
                return Ok("not_running".to_owned());
            }
            if probe.attach_only {
                return Ok("attach_only_preserved".to_owned());
            }
            stop_managed_daemon(home, true, "desktop_exit_stop_keep_terminals")
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_daemon_log_tail(
    home: &std::path::Path,
    max_lines: usize,
) -> Result<Vec<String>, String> {
    let path = home.join("daemon.log");
    let raw = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(coded_error(
                CODE_DAEMON_MANAGER_ERROR,
                format!("failed to read daemon.log: {err}"),
                false,
            ));
        }
    };
    let lines: Vec<String> = raw.lines().map(ToOwned::to_owned).collect();
    let start = lines.len().saturating_sub(max_lines);
    Ok(lines[start..].to_vec())
}

#[cfg(not(target_arch = "wasm32"))]
const SIDECAR_VERSION_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(not(target_arch = "wasm32"))]
const TERMINAL_WORKER_RESERVED_SUBDIRS: [&str; 2] = ["records", "sock"];

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidecarPlatform {
    MacOs,
    Windows,
    Linux,
}

#[cfg(not(target_arch = "wasm32"))]
impl SidecarPlatform {
    const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    const fn binary_name(self) -> &'static str {
        match self {
            Self::Windows => "lyrel.exe",
            Self::MacOs | Self::Linux => "lyrel",
        }
    }

    const fn daemon_binary_name(self) -> &'static str {
        match self {
            Self::Windows => "lyrel-daemon.exe",
            Self::MacOs | Self::Linux => "lyrel-daemon",
        }
    }

    const fn asset_subdir(self) -> &'static str {
        match self {
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn native_asset_relative_dir(platform: SidecarPlatform) -> std::path::PathBuf {
    std::path::Path::new("nsh")
        .join("assets")
        .join("sidecar")
        .join(platform.asset_subdir())
}

#[cfg(not(target_arch = "wasm32"))]
fn native_asset_exe_candidates(
    platform: SidecarPlatform,
    exe_parent: &std::path::Path,
    bin_name: &str,
) -> Vec<std::path::PathBuf> {
    let rel = native_asset_relative_dir(platform).join(bin_name);
    match platform {
        SidecarPlatform::MacOs => exe_parent
            .parent()
            .map(|contents| contents.join("Resources").join(rel))
            .into_iter()
            .collect(),
        SidecarPlatform::Windows | SidecarPlatform::Linux => vec![exe_parent.join(rel)],
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn native_asset_bundle_candidates(
    platform: SidecarPlatform,
    bundle_dir: &std::path::Path,
    bin_name: &str,
) -> Vec<std::path::PathBuf> {
    let rel = native_asset_relative_dir(platform).join(bin_name);
    let mut out = Vec::new();
    if matches!(platform, SidecarPlatform::MacOs) {
        out.push(bundle_dir.join("Contents").join("Resources").join(&rel));
    }
    out.push(bundle_dir.join(rel));
    out
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) const fn sidecar_binary_name() -> &'static str {
    SidecarPlatform::current().binary_name()
}

#[cfg(not(target_arch = "wasm32"))]
fn normalize_compare_path(path: &std::path::Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = if cfg!(windows) {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw)
    } else {
        &raw
    };
    if cfg!(windows) {
        stripped.to_ascii_lowercase()
    } else {
        stripped.to_owned()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn managed_daemon_spawn_args(executable: &str, home: &str, listen: &str) -> Vec<String> {
    let file_name = executable.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = if file_name
        .len()
        .checked_sub(4)
        .and_then(|idx| file_name.as_bytes().get(idx..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case(b".exe"))
    {
        &file_name[..file_name.len() - 4]
    } else {
        file_name
    };
    let is_multi_role_cli = stem.eq_ignore_ascii_case("lyrel");
    let role_arg = if is_multi_role_cli {
        "--daemon"
    } else {
        "daemon"
    };
    vec![
        role_arg.to_owned(),
        "--home".to_owned(),
        home.to_owned(),
        "--listen".to_owned(),
        listen.to_owned(),
        "--desktop-managed".to_owned(),
    ]
}

#[cfg(not(target_arch = "wasm32"))]
fn is_same_executable(candidate: &std::path::Path, current_exe: &std::path::Path) -> bool {
    normalize_compare_path(candidate) == normalize_compare_path(current_exe)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_local_daemon_executable_path() -> Option<std::path::PathBuf> {
    let cur_exe = std::env::current_exe().ok();
    resolve_local_daemon_executable_path_with_exe(cur_exe.as_deref())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_local_daemon_executable_path_with_exe(
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    resolve_local_daemon_executable_path_for_platform(SidecarPlatform::current(), current_exe)
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_local_daemon_executable_path_for_platform(
    platform: SidecarPlatform,
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let daemon_bin = platform.daemon_binary_name();
    let cli_bin = platform.binary_name();
    let not_self = |p: &std::path::Path| current_exe.is_none_or(|cur| !is_same_executable(p, cur));

    for env_key in ["LYREL_DAEMON_EXE", "LYREL_SIDECAR_EXE"] {
        if let Ok(raw) = std::env::var(env_key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = std::path::PathBuf::from(trimmed);
                if p.is_file() && not_self(&p) {
                    return Some(p);
                }
            }
        }
    }

    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(cur_exe) = current_exe
        && let Some(parent) = cur_exe.parent()
    {
        // NSH 0.12.0 native per-platform `assets` destinations take highest bundled priority.
        for bin in [cli_bin, daemon_bin] {
            for candidate in native_asset_exe_candidates(platform, parent, bin) {
                if candidate.is_file() && not_self(&candidate) {
                    return Some(candidate);
                }
            }
        }
        // Legacy bundled and adjacent fallbacks (`sidecar/`, `bin/`, adjacent, macOS `Resources/`).
        for bin in [daemon_bin, cli_bin] {
            for candidate in [
                parent.join("sidecar").join(bin),
                parent.join("bin").join(bin),
                parent.join(bin),
            ] {
                if candidate.is_file() && not_self(&candidate) {
                    return Some(candidate);
                }
            }
        }
        if matches!(platform, SidecarPlatform::MacOs)
            && let Some(contents) = parent.parent()
        {
            for bin in [daemon_bin, cli_bin] {
                let c = contents.join("Resources").join(bin);
                if c.is_file() && not_self(&c) {
                    return Some(c);
                }
            }
        }
        // Walk up to 6 ancestors (covers `.nsh/build/...` dev runners back to workspace root).
        let mut cursor = Some(parent);
        for _ in 0..6 {
            if let Some(dir) = cursor {
                roots.push(dir.to_path_buf());
                cursor = dir.parent();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }

    for root in roots {
        for sub in [
            root.join("target").join("debug").join(daemon_bin),
            root.join("target").join("release").join(daemon_bin),
            root.join("target").join("debug").join(cli_bin),
            root.join("target").join("release").join(cli_bin),
        ] {
            if sub.is_file() && not_self(&sub) {
                return Some(sub);
            }
        }
    }
    None
}

/// Extracts a normalized version string (e.g. `"0.1.0"`) from `lyrel --version` output.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn parse_sidecar_version_output(raw: &str) -> Option<String> {
    for line in raw.lines() {
        for token in line.split_whitespace() {
            let trimmed = token.trim_matches(|c: char| {
                matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'')
            });
            let candidate = trimmed.strip_prefix('v').unwrap_or(trimmed);
            let valid_chars = candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
            if valid_chars
                && candidate.contains('.')
                && candidate.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn normalize_version_str(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix('v').unwrap_or(trimmed)
}

#[cfg(any(windows, test))]
pub(crate) fn windows_managed_daemon_flag_attempts() -> [u32; 2] {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    // NOTE: Do NOT combine `DETACHED_PROCESS` with `CREATE_NO_WINDOW` — on Windows those flags
    // are mutually exclusive and leave daemon subprocesses/ConPTY without a hidden console.
    let base = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    [base | CREATE_BREAKAWAY_FROM_JOB, base]
}

#[cfg(not(target_arch = "wasm32"))]
fn probe_sidecar_version(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;

    let deadline = std::time::Instant::now() + SIDECAR_VERSION_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }

    let mut stdout = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(v) = parse_sidecar_version_output(&stdout) {
        return Some(v);
    }
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    parse_sidecar_version_output(&stderr)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_sidecar_binary(
    expected_version: &str,
    explicit_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
) -> SidecarResolutionDto {
    let cur_exe = std::env::current_exe().ok();
    resolve_sidecar_binary_with_exe(
        expected_version,
        explicit_path,
        bundle_dir_override,
        cur_exe.as_deref(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resolve_sidecar_binary_with_exe(
    expected_version: &str,
    explicit_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
    current_exe: Option<&std::path::Path>,
) -> SidecarResolutionDto {
    resolve_sidecar_binary_for_platform(
        SidecarPlatform::current(),
        expected_version,
        explicit_path,
        bundle_dir_override,
        current_exe,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_sidecar_binary_for_platform(
    platform: SidecarPlatform,
    expected_version: &str,
    explicit_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
    current_exe: Option<&std::path::Path>,
) -> SidecarResolutionDto {
    let bin_name = platform.binary_name();
    let expected_norm = normalize_version_str(expected_version).to_owned();
    let not_self = |p: &std::path::Path| current_exe.is_none_or(|cur| !is_same_executable(p, cur));

    let mut candidates: Vec<(&'static str, std::path::PathBuf)> = Vec::new();
    if let Some(p) = explicit_path {
        candidates.push(("explicit", p.to_path_buf()));
    }
    if let Ok(env_path) = std::env::var("LYREL_SIDECAR_EXE") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            candidates.push(("env", std::path::PathBuf::from(trimmed)));
        }
    }
    if let Some(bundle_dir) = bundle_dir_override {
        for p in native_asset_bundle_candidates(platform, bundle_dir, bin_name) {
            candidates.push(("bundled", p));
        }
        candidates.push(("bundled", bundle_dir.join("sidecar").join(bin_name)));
        candidates.push(("bundled", bundle_dir.join("bin").join(bin_name)));
        candidates.push(("bundled", bundle_dir.join(bin_name)));
    } else if let Some(current) = current_exe
        && let Some(parent) = current.parent()
    {
        for p in native_asset_exe_candidates(platform, parent, bin_name) {
            candidates.push(("bundled", p));
        }
        candidates.push(("bundled", parent.join("sidecar").join(bin_name)));
        candidates.push(("bundled", parent.join("bin").join(bin_name)));
        candidates.push(("adjacent", parent.join(bin_name)));
        if matches!(platform, SidecarPlatform::MacOs)
            && let Some(contents_dir) = parent.parent()
        {
            candidates.push(("bundled", contents_dir.join("Resources").join(bin_name)));
        }
    }

    let found_entry = candidates
        .into_iter()
        .find(|(_, path)| path.is_file() && not_self(path));

    let Some((source, path)) = found_entry else {
        return SidecarResolutionDto {
            found: false,
            path: None,
            binary_name: bin_name.to_owned(),
            source: "none".to_owned(),
            reported_version: None,
            expected_version: expected_norm.clone(),
            version_matches: false,
            guidance: format!(
                "Bundled sidecar binary '{bin_name}' (version {expected_norm}) was not found. Reinstall the desktop package or set LYREL_SIDECAR_EXE to a matching '{bin_name}' binary."
            ),
        };
    };

    let reported_version = probe_sidecar_version(&path);
    let version_matches = reported_version
        .as_deref()
        .is_some_and(|v| normalize_version_str(v) == expected_norm);
    let path_str = path.to_string_lossy().into_owned();
    let guidance = match (reported_version.as_deref(), version_matches) {
        (Some(rep), true) => format!(
            "Bundled sidecar '{bin_name}' matches expected version {expected_norm} (reported {rep})."
        ),
        (Some(rep), false) => format!(
            "Sidecar version mismatch: found '{bin_name}' v{rep} at '{path_str}', expected v{expected_norm}. Replace the sidecar binary from the matching desktop release before starting or upgrading."
        ),
        (None, _) => format!(
            "Unable to verify version of '{bin_name}' at '{path_str}' (expected v{expected_norm}). Verify the binary is executable and supports '--version'."
        ),
    };

    SidecarResolutionDto {
        found: true,
        path: Some(path_str),
        binary_name: bin_name.to_owned(),
        source: source.to_owned(),
        reported_version,
        expected_version: expected_norm,
        version_matches,
        guidance,
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct WorkerDirectoryInspection {
    root: std::path::PathBuf,
    copies: Vec<TerminalWorkerCopyDto>,
    stale_count: u32,
    uses_detached_launcher: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn inspect_terminal_worker_dir(home: &std::path::Path) -> WorkerDirectoryInspection {
    use std::collections::BTreeSet;

    let root = home.join("terminal-worker");
    let records_dir = root.join("records");
    let mut referenced_copy_names: BTreeSet<String> = BTreeSet::new();
    let mut active_record_count = 0usize;
    let mut all_active_copied = true;

    if let Ok(rd) = std::fs::read_dir(&records_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") || name.starts_with("closing-") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                active_record_count += 1;
                all_active_copied = false;
                continue;
            };
            active_record_count += 1;
            let copied = val
                .get("runtime")
                .and_then(|r| r.get("copied"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let copy_dir = val
                .get("runtime")
                .and_then(|r| r.get("copyDir"))
                .and_then(serde_json::Value::as_str);
            if !copied {
                all_active_copied = false;
            }
            if let Some(dir_str) = copy_dir
                && let Some(base) = std::path::Path::new(dir_str)
                    .file_name()
                    .and_then(|n| n.to_str())
            {
                referenced_copy_names.insert(base.to_owned());
            } else if copied {
                all_active_copied = false;
            }
        }
    }

    let mut copies = Vec::new();
    let mut stale_count = 0u32;
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    if let Ok(rd) = std::fs::read_dir(&root) {
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            if TERMINAL_WORKER_RESERVED_SUBDIRS.contains(&dir_name.as_str()) {
                continue;
            }
            let dir_path = entry.path();
            let executable_exists = dir_path.join(format!("lyrel{exe_suffix}")).is_file()
                || dir_path
                    .join(format!("lyrel-terminal-worker{exe_suffix}"))
                    .is_file();
            let has_shell_integration = dir_path.join("shell-integration").is_dir();
            let referenced_by_record = referenced_copy_names.contains(&dir_name);
            if !referenced_by_record {
                stale_count = stale_count.saturating_add(1);
            }
            copies.push(TerminalWorkerCopyDto {
                dir_name,
                path: dir_path.to_string_lossy().into_owned(),
                executable_exists,
                has_shell_integration,
                referenced_by_record,
            });
        }
    }
    copies.sort_by(|a, b| a.dir_name.cmp(&b.dir_name));

    let uses_detached_launcher = active_record_count == 0 || all_active_copied;
    WorkerDirectoryInspection {
        root,
        copies,
        stale_count,
        uses_detached_launcher,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn inspect_sidecar_update_coordination(
    home: &std::path::Path,
    expected_version: &str,
    explicit_sidecar_path: Option<&std::path::Path>,
    bundle_dir_override: Option<&std::path::Path>,
) -> Result<SidecarUpdateCoordinationDto, String> {
    let sidecar =
        resolve_sidecar_binary(expected_version, explicit_sidecar_path, bundle_dir_override);
    let running_daemon = probe_local_daemon(home)?;
    let workers = inspect_terminal_worker_dir(home);

    let running_matches = running_daemon
        .version
        .as_deref()
        .is_some_and(|v| normalize_version_str(v) == sidecar.expected_version);

    let (action, guidance) = if !sidecar.found {
        ("sidecarMissing", sidecar.guidance.clone())
    } else if !sidecar.version_matches {
        ("sidecarMismatch", sidecar.guidance.clone())
    } else if !running_daemon.found {
        (
            "startRequired",
            "Matching sidecar is ready and no daemon is running; start the managed daemon."
                .to_owned(),
        )
    } else if running_matches {
        (
            "ready",
            "Sidecar and running daemon match the expected version.".to_owned(),
        )
    } else if running_daemon.attach_only {
        (
            "attachOnlyWarning",
            format!(
                "Running external daemon ({}) differs from expected v{}; refusing automatic replacement. Restart the external daemon manually.",
                running_daemon.version.as_deref().unwrap_or("unknown"),
                sidecar.expected_version
            ),
        )
    } else if workers.uses_detached_launcher {
        (
            "replaceManaged",
            format!(
                "Managed daemon ({}) differs from bundled sidecar v{}; safe to replace with keepTerminals=true using detached versioned terminal workers.",
                running_daemon.version.as_deref().unwrap_or("unknown"),
                sidecar.expected_version
            ),
        )
    } else {
        (
            "replaceManaged",
            format!(
                "Managed daemon ({}) differs from bundled sidecar v{}, but at least one active terminal worker is not executing from a versioned copy; restart may lock or interrupt terminals.",
                running_daemon.version.as_deref().unwrap_or("unknown"),
                sidecar.expected_version
            ),
        )
    };

    let update_safe_without_locking = !running_daemon.found || workers.uses_detached_launcher;

    Ok(SidecarUpdateCoordinationDto {
        sidecar,
        running_daemon,
        action: action.to_owned(),
        update_safe_without_locking,
        terminal_worker_root: workers.root.to_string_lossy().into_owned(),
        active_worker_copies: workers.copies,
        stale_worker_copy_count: workers.stale_count,
        uses_detached_launcher: workers.uses_detached_launcher,
        guidance,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn prepare_managed_sidecar_update(
    home: &std::path::Path,
    expected_version: &str,
    explicit_sidecar_path: Option<&std::path::Path>,
    force: bool,
) -> Result<VersionReplaceResultDto, String> {
    let coord =
        inspect_sidecar_update_coordination(home, expected_version, explicit_sidecar_path, None)?;
    if !coord.sidecar.found {
        return Err(coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            coord.sidecar.guidance,
            false,
        ));
    }
    if !coord.sidecar.version_matches {
        return Err(coded_error(
            CODE_DAEMON_MANAGER_ERROR,
            coord.sidecar.guidance,
            false,
        ));
    }
    if !coord.running_daemon.found {
        return Ok(VersionReplaceResultDto {
            action: "none".to_owned(),
            attach_only: false,
            message: "no running daemon found; matching sidecar ready to start".to_owned(),
        });
    }
    let running_ver = coord.running_daemon.version.as_deref().unwrap_or("unknown");
    replace_on_version_mismatch(home, running_ver, expected_version, force)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn probe_distinguishes_desktop_managed_and_external_attach_only() {
        let dir = TempDir::new().unwrap();
        // Missing lock file.
        let empty = probe_local_daemon(dir.path()).unwrap();
        assert!(!empty.found);

        // External daemon (desktopManaged omitted / false).
        std::fs::write(
            dir.path().join("lyrel.pid"),
            r#"{"pid":1234,"listen":"127.0.0.1:6789","serverId":"srv_ext","desktopManaged":false}"#,
        )
        .unwrap();
        let ext = probe_local_daemon(dir.path()).unwrap();
        assert!(ext.found);
        assert!(!ext.desktop_managed);
        assert!(ext.attach_only);

        // Refuses to stop external daemon.
        let stop_err = stop_managed_daemon(dir.path(), false, "test").unwrap_err();
        assert!(stop_err.contains(CODE_EXTERNAL_DAEMON_ATTACH_ONLY));

        // Refuses to replace external daemon on version mismatch.
        let ver = replace_on_version_mismatch(dir.path(), "0.1.0", "0.2.0", false).unwrap();
        assert_eq!(ver.action, "attachOnlyRefused");
        assert!(ver.attach_only);

        // Exit policy preserves external daemon silently.
        let exit = apply_daemon_exit_policy(dir.path(), DaemonExitPolicy::StopManaged).unwrap();
        assert_eq!(exit, "attach_only_preserved");

        // Desktop-managed daemon recognized accurately.
        std::fs::write(
            dir.path().join("lyrel.pid"),
            r#"{"pid":5678,"listen":"127.0.0.1:6790","serverId":"srv_m","desktopManaged":true}"#,
        )
        .unwrap();
        let managed = probe_local_daemon(dir.path()).unwrap();
        assert!(managed.desktop_managed);
        assert!(!managed.attach_only);
    }

    #[test]
    fn read_daemon_log_tail_limits_line_count() {
        let dir = TempDir::new().unwrap();
        let content = (1..=10)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(dir.path().join("daemon.log"), content).unwrap();
        let tail = read_daemon_log_tail(dir.path(), 3).unwrap();
        assert_eq!(tail, vec!["line-8", "line-9", "line-10"]);
    }

    fn write_fake_sidecar(dir: &std::path::Path, version: &str) -> std::path::PathBuf {
        let path = dir.join(sidecar_binary_name());
        #[cfg(windows)]
        {
            let cmd_path = dir.join("lyrel.cmd");
            std::fs::write(&cmd_path, format!("@echo off\r\necho lyrel {version}\r\n")).unwrap();
            let _ = path;
            cmd_path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&path, format!("#!/bin/sh\necho 'lyrel {version}'\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
    }

    #[test]
    fn sidecar_version_parser_extracts_semver_tokens() {
        assert_eq!(
            parse_sidecar_version_output("lyrel 0.1.0\n"),
            Some("0.1.0".to_owned())
        );
        assert_eq!(
            parse_sidecar_version_output("lyrel-daemon v0.2.3-beta.1\n"),
            Some("0.2.3-beta.1".to_owned())
        );
        assert_eq!(parse_sidecar_version_output("no version here"), None);
    }

    #[test]
    fn sidecar_coordination_checks_parity_and_versioned_terminal_worker_dirs() {
        let home = TempDir::new().unwrap();
        let bundle = TempDir::new().unwrap();
        let sidecar = write_fake_sidecar(bundle.path(), "0.2.0");

        // Prepare versioned worker copies: one active referenced, one stale unreferenced.
        let tw_root = home.path().join("terminal-worker");
        let records = tw_root.join("records");
        let sock = tw_root.join("sock");
        let active_copy = tw_root.join("0.1.0-aaa111bbb222");
        let stale_copy = tw_root.join("0.0.9-ccc333ddd444");
        std::fs::create_dir_all(&records).unwrap();
        std::fs::create_dir_all(&sock).unwrap();
        std::fs::create_dir_all(active_copy.join("shell-integration")).unwrap();
        std::fs::create_dir_all(&stale_copy).unwrap();
        let exe_name = sidecar_binary_name();
        std::fs::write(active_copy.join(exe_name), b"stub").unwrap();
        std::fs::write(stale_copy.join(exe_name), b"old").unwrap();

        let rec_json = serde_json::json!({
            "recordId": "rec-1",
            "pid": 4242,
            "runtime": {
                "copied": true,
                "executablePath": active_copy.join(exe_name),
                "copyDir": active_copy,
                "breakawayApplied": true
            }
        });
        std::fs::write(records.join("4242.json"), rec_json.to_string()).unwrap();

        // Managed daemon running older version -> replaceManaged, update_safe_without_locking=true.
        std::fs::write(
            home.path().join("lyrel.pid"),
            r#"{"pid":9001,"listen":"127.0.0.1:6789","serverId":"srv_m","desktopManaged":true,"version":"0.1.0"}"#,
        )
        .unwrap();

        let ok = inspect_sidecar_update_coordination(home.path(), "0.2.0", Some(&sidecar), None)
            .unwrap();
        assert!(ok.sidecar.found);
        assert!(ok.sidecar.version_matches);
        assert_eq!(ok.sidecar.reported_version.as_deref(), Some("0.2.0"));
        assert_eq!(ok.action, "replaceManaged");
        assert!(ok.uses_detached_launcher);
        assert!(ok.update_safe_without_locking);
        assert_eq!(ok.active_worker_copies.len(), 2);
        assert_eq!(ok.stale_worker_copy_count, 1);
        let active_dto = ok
            .active_worker_copies
            .iter()
            .find(|c| c.dir_name == "0.1.0-aaa111bbb222")
            .unwrap();
        assert!(active_dto.referenced_by_record);
        assert!(active_dto.executable_exists);
        assert!(active_dto.has_shell_integration);

        // Mismatched expected version -> sidecarMismatch & prepare refuses.
        let mismatch =
            inspect_sidecar_update_coordination(home.path(), "0.3.0", Some(&sidecar), None)
                .unwrap();
        assert!(!mismatch.sidecar.version_matches);
        assert_eq!(mismatch.action, "sidecarMismatch");
        assert!(mismatch.guidance.contains("mismatch"));
        let err = prepare_managed_sidecar_update(home.path(), "0.3.0", Some(&sidecar), false)
            .unwrap_err();
        assert!(err.contains(CODE_DAEMON_MANAGER_ERROR));

        // External attach-only daemon -> attachOnlyWarning.
        std::fs::write(
            home.path().join("lyrel.pid"),
            r#"{"pid":9002,"listen":"127.0.0.1:6789","serverId":"srv_e","desktopManaged":false,"version":"0.1.0"}"#,
        )
        .unwrap();
        let ext = inspect_sidecar_update_coordination(home.path(), "0.2.0", Some(&sidecar), None)
            .unwrap();
        assert_eq!(ext.action, "attachOnlyWarning");

        // Uncopied worker record -> update_safe_without_locking=false.
        std::fs::write(
            records.join("4242.json"),
            r#"{"recordId":"rec-1","pid":4242,"runtime":{"copied":false,"executablePath":"C:\\Program Files\\Lyrel\\lyrel.exe"}}"#,
        )
        .unwrap();
        let unsafe_upd =
            inspect_sidecar_update_coordination(home.path(), "0.2.0", Some(&sidecar), None)
                .unwrap();
        assert!(!unsafe_upd.uses_detached_launcher);
        assert!(!unsafe_upd.update_safe_without_locking);
    }

    #[test]
    fn sidecar_missing_reports_guidance() {
        let dir = TempDir::new().unwrap();
        let res = resolve_sidecar_binary("0.1.0", None, Some(dir.path()));
        assert!(!res.found);
        assert_eq!(res.source, "none");
        assert!(!res.version_matches);
        assert!(res.guidance.contains("not found"));
    }

    #[test]
    fn sidecar_resolution_skips_current_exe_and_prefers_sidecar_subdir() {
        let dir = TempDir::new().unwrap();
        let gui_name = if cfg!(windows) { "Lyrel.exe" } else { "Lyrel" };
        let gui_exe = dir.path().join(gui_name);
        std::fs::write(&gui_exe, b"gui").unwrap();

        // Without sidecar/, self-exe must never be picked even on case-insensitive Windows FS.
        let none_res = resolve_sidecar_binary_with_exe("0.1.0", None, None, Some(&gui_exe));
        assert!(!none_res.found);
        assert_eq!(none_res.source, "none");

        // With sidecar/<bin>, both daemon launcher and sidecar inspector must select sidecar/<bin>.
        let sidecar_dir = dir.path().join("sidecar");
        std::fs::create_dir_all(&sidecar_dir).unwrap();
        let sidecar_bin = sidecar_dir.join(sidecar_binary_name());
        std::fs::write(&sidecar_bin, b"sidecar").unwrap();

        let daemon_path = resolve_local_daemon_executable_path_with_exe(Some(&gui_exe)).unwrap();
        assert!(
            is_same_executable(&daemon_path, &sidecar_bin),
            "expected sidecar binary {}, got {}",
            sidecar_bin.display(),
            daemon_path.display()
        );
        let sidecar_res = resolve_sidecar_binary_with_exe("0.1.0", None, None, Some(&gui_exe));
        assert!(sidecar_res.found);
        assert_eq!(sidecar_res.source, "bundled");
        let resolved_path = std::path::PathBuf::from(sidecar_res.path.unwrap());
        assert!(
            is_same_executable(&resolved_path, &sidecar_bin),
            "expected sidecar binary {}, got {}",
            sidecar_bin.display(),
            resolved_path.display()
        );
    }

    #[test]
    fn managed_daemon_spawn_args_uses_daemon_flag_for_lyrel_cli_sidecar() {
        let cli_args = managed_daemon_spawn_args(
            r"C:\Program Files\Lyrel\sidecar\lyrel.exe",
            r"C:\temp\home",
            "127.0.0.1:6789",
        );
        assert_eq!(cli_args[0], "--daemon");
        assert_eq!(
            cli_args[1..],
            [
                "--home",
                r"C:\temp\home",
                "--listen",
                "127.0.0.1:6789",
                "--desktop-managed"
            ]
        );

        let unix_cli_args = managed_daemon_spawn_args(
            "/Applications/Lyrel.app/Contents/MacOS/sidecar/lyrel",
            "/tmp/home",
            "127.0.0.1:6789",
        );
        assert_eq!(unix_cli_args[0], "--daemon");
        assert_eq!(
            unix_cli_args[1..],
            [
                "--home",
                "/tmp/home",
                "--listen",
                "127.0.0.1:6789",
                "--desktop-managed"
            ]
        );

        let daemon_args = managed_daemon_spawn_args(
            r"target\debug\lyrel-daemon.exe",
            r"C:\temp\home",
            "127.0.0.1:0",
        );
        assert_eq!(daemon_args[0], "daemon");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_native_asset_sidecar_takes_priority_over_legacy_paths() {
        let dir = TempDir::new().unwrap();
        let contents = dir.path().join("Lyrel.app").join("Contents");
        let macos_dir = contents.join("MacOS");
        let resources_dir = contents.join("Resources");
        let native_asset_dir = resources_dir
            .join("nsh")
            .join("assets")
            .join("sidecar")
            .join("macos");
        std::fs::create_dir_all(&macos_dir).unwrap();
        std::fs::create_dir_all(macos_dir.join("sidecar")).unwrap();
        std::fs::create_dir_all(macos_dir.join("bin")).unwrap();
        std::fs::create_dir_all(&native_asset_dir).unwrap();

        let gui_exe = macos_dir.join("Lyrel");
        std::fs::write(&gui_exe, b"gui").unwrap();
        let legacy_sidecar = macos_dir.join("sidecar").join("lyrel");
        let legacy_bin = macos_dir.join("bin").join("lyrel");
        let legacy_resources = resources_dir.join("lyrel");
        let native_asset = native_asset_dir.join("lyrel");
        std::fs::write(&legacy_sidecar, b"legacy-sidecar").unwrap();
        std::fs::write(&legacy_bin, b"legacy-bin").unwrap();
        std::fs::write(&legacy_resources, b"legacy-resources").unwrap();
        std::fs::write(&native_asset, b"native-asset").unwrap();

        let daemon_path = resolve_local_daemon_executable_path_with_exe(Some(&gui_exe)).unwrap();
        assert!(
            is_same_executable(&daemon_path, &native_asset),
            "expected native asset {}, got {}",
            native_asset.display(),
            daemon_path.display()
        );

        let sidecar_res = resolve_sidecar_binary_with_exe("0.1.0", None, None, Some(&gui_exe));
        assert!(sidecar_res.found);
        assert_eq!(sidecar_res.source, "bundled");
        let resolved = std::path::PathBuf::from(sidecar_res.path.unwrap());
        assert!(
            is_same_executable(&resolved, &native_asset),
            "expected native asset {}, got {}",
            native_asset.display(),
            resolved.display()
        );
    }

    #[test]
    fn cross_platform_native_asset_priority_and_fallbacks() {
        for platform in [
            SidecarPlatform::MacOs,
            SidecarPlatform::Windows,
            SidecarPlatform::Linux,
        ] {
            let root = TempDir::new().unwrap();
            let bin = platform.binary_name();
            let (exe_dir, gui_exe, native_asset, legacy_resources) = match platform {
                SidecarPlatform::MacOs => {
                    let contents = root.path().join("Lyrel.app").join("Contents");
                    let exe_dir = contents.join("MacOS");
                    let native_asset = contents
                        .join("Resources")
                        .join("nsh")
                        .join("assets")
                        .join("sidecar")
                        .join("macos")
                        .join(bin);
                    let legacy_resources = contents.join("Resources").join(bin);
                    (
                        exe_dir.clone(),
                        exe_dir.join("LyrelApp"),
                        native_asset,
                        Some(legacy_resources),
                    )
                }
                SidecarPlatform::Windows => {
                    let exe_dir = root.path().join("Lyrel");
                    let native_asset = exe_dir
                        .join("nsh")
                        .join("assets")
                        .join("sidecar")
                        .join("windows")
                        .join(bin);
                    (
                        exe_dir.clone(),
                        exe_dir.join("LyrelApp.exe"),
                        native_asset,
                        None,
                    )
                }
                SidecarPlatform::Linux => {
                    let exe_dir = root.path().join("Lyrel");
                    let native_asset = exe_dir
                        .join("nsh")
                        .join("assets")
                        .join("sidecar")
                        .join("linux")
                        .join(bin);
                    (
                        exe_dir.clone(),
                        exe_dir.join("LyrelApp"),
                        native_asset,
                        None,
                    )
                }
            };

            let legacy_sidecar = exe_dir.join("sidecar").join(bin);
            let legacy_bin = exe_dir.join("bin").join(bin);
            let adjacent = exe_dir.join(bin);
            let dev_target = root.path().join("target").join("debug").join(bin);

            for file in [
                &gui_exe,
                &native_asset,
                &legacy_sidecar,
                &legacy_bin,
                &adjacent,
                &dev_target,
            ] {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, b"stub").unwrap();
            }
            if let Some(res_file) = &legacy_resources {
                std::fs::create_dir_all(res_file.parent().unwrap()).unwrap();
                std::fs::write(res_file, b"stub").unwrap();
            }

            // 1. Native asset wins for both launcher and sidecar inspector.
            let daemon =
                resolve_local_daemon_executable_path_for_platform(platform, Some(&gui_exe))
                    .unwrap();
            assert!(
                is_same_executable(&daemon, &native_asset),
                "{platform:?}: expected native asset {}, got {}",
                native_asset.display(),
                daemon.display()
            );
            let sidecar =
                resolve_sidecar_binary_for_platform(platform, "0.1.0", None, None, Some(&gui_exe));
            assert!(sidecar.found);
            assert_eq!(sidecar.source, "bundled");
            assert!(is_same_executable(
                std::path::Path::new(sidecar.path.as_deref().unwrap()),
                &native_asset
            ));

            // 2. Fallback: sidecar/
            std::fs::remove_file(&native_asset).unwrap();
            assert!(is_same_executable(
                &resolve_local_daemon_executable_path_for_platform(platform, Some(&gui_exe))
                    .unwrap(),
                &legacy_sidecar
            ));
            let s2 =
                resolve_sidecar_binary_for_platform(platform, "0.1.0", None, None, Some(&gui_exe));
            assert_eq!(s2.source, "bundled");
            assert!(is_same_executable(
                std::path::Path::new(s2.path.as_deref().unwrap()),
                &legacy_sidecar
            ));

            // 3. Fallback: bin/
            std::fs::remove_file(&legacy_sidecar).unwrap();
            assert!(is_same_executable(
                &resolve_local_daemon_executable_path_for_platform(platform, Some(&gui_exe))
                    .unwrap(),
                &legacy_bin
            ));
            let s3 =
                resolve_sidecar_binary_for_platform(platform, "0.1.0", None, None, Some(&gui_exe));
            assert_eq!(s3.source, "bundled");
            assert!(is_same_executable(
                std::path::Path::new(s3.path.as_deref().unwrap()),
                &legacy_bin
            ));

            // 4. Fallback: adjacent
            std::fs::remove_file(&legacy_bin).unwrap();
            assert!(is_same_executable(
                &resolve_local_daemon_executable_path_for_platform(platform, Some(&gui_exe))
                    .unwrap(),
                &adjacent
            ));
            let s4 =
                resolve_sidecar_binary_for_platform(platform, "0.1.0", None, None, Some(&gui_exe));
            assert_eq!(s4.source, "adjacent");
            assert!(is_same_executable(
                std::path::Path::new(s4.path.as_deref().unwrap()),
                &adjacent
            ));

            // 5. Fallback: macOS legacy Contents/Resources/<bin>
            std::fs::remove_file(&adjacent).unwrap();
            if let Some(res_file) = &legacy_resources {
                assert!(is_same_executable(
                    &resolve_local_daemon_executable_path_for_platform(platform, Some(&gui_exe))
                        .unwrap(),
                    res_file
                ));
                let s5 = resolve_sidecar_binary_for_platform(
                    platform,
                    "0.1.0",
                    None,
                    None,
                    Some(&gui_exe),
                );
                assert_eq!(s5.source, "bundled");
                assert!(is_same_executable(
                    std::path::Path::new(s5.path.as_deref().unwrap()),
                    res_file
                ));
                std::fs::remove_file(res_file).unwrap();
            }

            // 6. Fallback: dev target/ for daemon launcher; none for sidecar inspector.
            assert!(is_same_executable(
                &resolve_local_daemon_executable_path_for_platform(platform, Some(&gui_exe))
                    .unwrap(),
                &dev_target
            ));
            let s_none =
                resolve_sidecar_binary_for_platform(platform, "0.1.0", None, None, Some(&gui_exe));
            assert!(!s_none.found);
            assert_eq!(s_none.source, "none");

            // 7. bundle_dir_override prefers native asset layouts before legacy sidecar/.
            let bundle = TempDir::new().unwrap();
            let b_sidecar = bundle.path().join("sidecar").join(bin);
            let b_native = bundle
                .path()
                .join("nsh")
                .join("assets")
                .join("sidecar")
                .join(platform.asset_subdir())
                .join(bin);
            std::fs::create_dir_all(b_sidecar.parent().unwrap()).unwrap();
            std::fs::create_dir_all(b_native.parent().unwrap()).unwrap();
            std::fs::write(&b_sidecar, b"legacy").unwrap();
            std::fs::write(&b_native, b"native").unwrap();
            let b_res = resolve_sidecar_binary_for_platform(
                platform,
                "0.1.0",
                None,
                Some(bundle.path()),
                Some(&gui_exe),
            );
            assert!(b_res.found);
            assert_eq!(b_res.source, "bundled");
            assert!(is_same_executable(
                std::path::Path::new(b_res.path.as_deref().unwrap()),
                &b_native
            ));

            if matches!(platform, SidecarPlatform::MacOs) {
                let app_native = bundle
                    .path()
                    .join("Contents")
                    .join("Resources")
                    .join("nsh")
                    .join("assets")
                    .join("sidecar")
                    .join("macos")
                    .join(bin);
                std::fs::create_dir_all(app_native.parent().unwrap()).unwrap();
                std::fs::write(&app_native, b"app-native").unwrap();
                let b_mac_res = resolve_sidecar_binary_for_platform(
                    platform,
                    "0.1.0",
                    None,
                    Some(bundle.path()),
                    Some(&gui_exe),
                );
                assert!(is_same_executable(
                    std::path::Path::new(b_mac_res.path.as_deref().unwrap()),
                    &app_native
                ));
            }
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn native_asset_sidecar_verifies_version_parity_and_skips_self() {
        use std::os::unix::fs::PermissionsExt;

        let root = TempDir::new().unwrap();
        let platform = SidecarPlatform::current();
        let bin = platform.binary_name();
        let (gui_exe, native_asset) = match platform {
            SidecarPlatform::MacOs => {
                let contents = root.path().join("Lyrel.app").join("Contents");
                (
                    contents.join("MacOS").join("Lyrel"),
                    contents
                        .join("Resources")
                        .join("nsh")
                        .join("assets")
                        .join("sidecar")
                        .join("macos")
                        .join(bin),
                )
            }
            SidecarPlatform::Linux | SidecarPlatform::Windows => {
                let exe_dir = root.path().join("Lyrel");
                (
                    exe_dir.join("Lyrel"),
                    exe_dir
                        .join("nsh")
                        .join("assets")
                        .join("sidecar")
                        .join(platform.asset_subdir())
                        .join(bin),
                )
            }
        };
        std::fs::create_dir_all(gui_exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(native_asset.parent().unwrap()).unwrap();
        std::fs::write(&gui_exe, b"gui").unwrap();
        std::fs::write(&native_asset, "#!/bin/sh\necho 'lyrel 0.2.0'\n").unwrap();
        std::fs::set_permissions(&native_asset, std::fs::Permissions::from_mode(0o700)).unwrap();

        let matched =
            resolve_sidecar_binary_for_platform(platform, "0.2.0", None, None, Some(&gui_exe));
        assert!(matched.found);
        assert_eq!(matched.source, "bundled");
        assert!(matched.version_matches);
        assert_eq!(matched.reported_version.as_deref(), Some("0.2.0"));

        let mismatched =
            resolve_sidecar_binary_for_platform(platform, "0.3.0", None, None, Some(&gui_exe));
        assert!(mismatched.found);
        assert!(!mismatched.version_matches);
        assert!(mismatched.guidance.contains("mismatch"));

        // Self-reference guard: native asset path equal to current_exe must be skipped.
        let self_res =
            resolve_sidecar_binary_for_platform(platform, "0.2.0", None, None, Some(&native_asset));
        assert!(!self_res.found);
        assert_eq!(self_res.source, "none");
        assert!(
            resolve_local_daemon_executable_path_for_platform(platform, Some(&native_asset))
                .is_none_or(|p| !is_same_executable(&p, &native_asset))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn cli_install_updates_rc_once_and_preserves_foreign_binary() {
        let root = TempDir::new().unwrap();
        let user_home = root.path().join("home");
        let source_cli = root.path().join("lyrel");
        std::fs::create_dir_all(&user_home).unwrap();
        std::fs::write(&source_cli, b"#!/bin/sh\necho lyrel\n").unwrap();

        let before = get_cli_install_status_in_home(&user_home, Some(&source_cli));
        assert!(!before.installed);
        assert!(before.available);
        assert!(!before.owned_by_app);

        let installed =
            install_cli_in_home(&user_home, &source_cli, Some("/bin/zsh"), Some("/usr/bin"))
                .unwrap();
        assert!(installed.installed);
        assert!(installed.owned_by_app);
        assert!(installed.shell_updated);

        let zshrc = std::fs::read_to_string(user_home.join(".zshrc")).unwrap();
        assert_eq!(zshrc.matches(".local/bin").count(), 1);

        // Re-install is idempotent on .zshrc.
        let reinstalled =
            install_cli_in_home(&user_home, &source_cli, Some("/bin/zsh"), Some("/usr/bin"))
                .unwrap();
        assert!(!reinstalled.shell_updated);
        let zshrc_after = std::fs::read_to_string(user_home.join(".zshrc")).unwrap();
        assert_eq!(zshrc_after.matches(".local/bin").count(), 1);

        // Uninstall removes our own symlink.
        let removed = uninstall_cli_in_home(&user_home, Some(&source_cli)).unwrap();
        assert!(!removed.installed);
        assert!(!removed.owned_by_app);

        // Foreign binary at target path must be preserved.
        let target = cli_target_path(&user_home);
        std::fs::write(&target, b"#!/bin/sh\necho foreign\n").unwrap();
        let kept = uninstall_cli_in_home(&user_home, Some(&source_cli)).unwrap();
        assert!(kept.installed);
        assert!(!kept.owned_by_app);
        assert!(target.is_file());
    }

    #[test]
    fn full_daemon_status_reports_pid_and_log_path() {
        let root = TempDir::new().unwrap();
        let text = build_full_daemon_status_text(root.path()).unwrap();
        assert!(text.contains("Status:     not running"));
        assert!(text.contains("PID:        —"));
        assert!(text.contains("daemon.log"));

        std::fs::write(
            root.path().join("lyrel.pid"),
            serde_json::json!({
                "pid": 12345,
                "listen": "127.0.0.1:6789",
                "serverId": "srv_test",
                "desktopManaged": true,
                "version": "0.1.0"
            })
            .to_string(),
        )
        .unwrap();
        let probe = probe_local_daemon(root.path()).unwrap();
        let ipc = serde_json::json!({ "type": "ok", "status": "running", "worker_pid": 12399 });
        let running = format_full_daemon_status_text(root.path(), &probe, Some(&ipc));
        assert!(running.contains("Status:     running"));
        assert!(running.contains("PID:        12399"));
        assert!(running.contains("Supervisor: 12345"));
        assert!(running.contains("Version:    v0.1.0"));
        assert!(running.contains("Server ID:  srv_test"));
    }

    #[test]
    fn windows_managed_daemon_flag_attempts_include_breakaway_with_fallback() {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let [primary, fallback] = windows_managed_daemon_flag_attempts();
        assert_eq!(
            primary,
            CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB
        );
        assert_eq!(fallback, CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}
