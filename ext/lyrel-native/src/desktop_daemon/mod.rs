//! Desktop local daemon probing, lifecycle supervision, attach-only protection,
//! version-mismatch replacement, exit policy, and log tail reading.
//!
//! Strictly gated to non-`wasm32` targets. On Web (`wasm32`), every method returns
//! `Err("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: ...")`.

mod managed_process;
mod shell_cli_installer;
mod sidecar_locator;
mod terminal_worker_staging;

use nsh_core::prelude::*;

#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{CODE_DAEMON_MANAGER_ERROR, coded_error};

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
            managed_process::probe_local_daemon(std::path::Path::new(&home))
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
            managed_process::default_home_dir()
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
            managed_process::local_hostname()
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
            managed_process::is_daemon_alive(std::path::Path::new(&home))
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
            managed_process::is_test_runner()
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
            sidecar_locator::resolve_local_daemon_executable_path()
                .map(|p| p.to_string_lossy().into_owned())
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
            managed_process::start_managed_daemon(config).await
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
            managed_process::stop_managed_daemon(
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
            managed_process::read_daemon_log_tail(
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
            terminal_worker_staging::inspect_sidecar_update_coordination(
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
            terminal_worker_staging::prepare_managed_sidecar_update(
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
            managed_process::build_full_daemon_status_text(std::path::Path::new(&home))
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
            let home = shell_cli_installer::user_home_dir()?;
            let source = shell_cli_installer::resolve_cli_source_executable_path();
            Ok(shell_cli_installer::get_cli_install_status_in_home(
                &home,
                source.as_deref(),
            ))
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
            let home = shell_cli_installer::user_home_dir()?;
            let source =
                shell_cli_installer::resolve_cli_source_executable_path().ok_or_else(|| {
                    coded_error(
                        CODE_DAEMON_MANAGER_ERROR,
                        "Lyrel CLI executable not found on disk; build lyrel-cli or bundle the sidecar",
                        false,
                    )
                })?;
            let shell_env = std::env::var("SHELL").ok();
            let path_env = std::env::var("PATH").ok();
            shell_cli_installer::install_cli_in_home(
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
            let home = shell_cli_installer::user_home_dir()?;
            let source = shell_cli_installer::resolve_cli_source_executable_path();
            shell_cli_installer::uninstall_cli_in_home(&home, source.as_deref())
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::managed_process::{
        apply_daemon_exit_policy, build_full_daemon_status_text, format_full_daemon_status_text,
        managed_daemon_spawn_args, probe_local_daemon, read_daemon_log_tail,
        replace_on_version_mismatch, stop_managed_daemon, windows_managed_daemon_flag_attempts,
    };
    #[cfg(not(windows))]
    use super::shell_cli_installer::{
        cli_target_path, get_cli_install_status_in_home, install_cli_in_home, uninstall_cli_in_home,
    };
    use super::sidecar_locator::{
        SidecarPlatform, is_same_executable, parse_sidecar_version_output,
        resolve_local_daemon_executable_path_for_platform,
        resolve_local_daemon_executable_path_with_exe, resolve_sidecar_binary,
        resolve_sidecar_binary_for_platform, resolve_sidecar_binary_with_exe, sidecar_binary_name,
    };
    use super::terminal_worker_staging::{
        inspect_sidecar_update_coordination, prepare_managed_sidecar_update,
    };
    use super::*;
    use crate::error::CODE_EXTERNAL_DAEMON_ATTACH_ONLY;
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
