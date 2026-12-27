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
                return Ok(existing);
            }
            let mut cmd = std::process::Command::new(&config.executable);
            cmd.args([
                "daemon",
                "--home",
                &config.home,
                "--listen",
                &config.listen,
                "--desktop-managed",
            ]);
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            cmd.spawn().map_err(|err| {
                coded_error(
                    CODE_DAEMON_MANAGER_ERROR,
                    format!("failed to spawn managed daemon: {err}"),
                    false,
                )
            })?;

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
                timer(std::time::Duration::from_millis(50)).await;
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

    /// Safely replaces a `desktopManaged: true` daemon on version mismatch; refuses external daemons.
    pub fn check_version_and_replace(
        home: String,
        running_version: String,
        expected_version: String,
        force: Option<bool>,
    ) -> Result<VersionReplaceResultDto, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (home, running_version, expected_version, force);
            Err(feature_unavailable_error(
                "DesktopDaemon.checkVersionAndReplace",
                "daemon replacement is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            replace_on_version_mismatch(
                std::path::Path::new(&home),
                &running_version,
                &expected_version,
                force.unwrap_or(false),
            )
        }
    }

    /// Applies the desktop exit policy, strictly skipping external attach-only daemons.
    pub fn apply_exit_policy(home: String, policy: DaemonExitPolicy) -> Result<String, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (home, policy);
            Err(feature_unavailable_error(
                "DesktopDaemon.applyExitPolicy",
                "exit policy is unavailable on web",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            apply_daemon_exit_policy(std::path::Path::new(&home), policy)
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
    let req = serde_json::json!({
        "type": "stop",
        "keep_terminals": keep_terminals,
        "reason": reason,
    });
    let resp = crate::transport::send_local_ipc_json(&endpoint, &req)?;
    let status = resp
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("stopping")
        .to_owned();
    Ok(status)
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

#[cfg(not(target_arch = "wasm32"))]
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
}
