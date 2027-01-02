//! Managed local daemon probing, spawning, stopping, version replacement, and log reading.

#![cfg(not(target_arch = "wasm32"))]

use nsh_core::prelude::timer;

use crate::error::{CODE_DAEMON_MANAGER_ERROR, CODE_EXTERNAL_DAEMON_ATTACH_ONLY, coded_error};

#[cfg(test)]
use super::DaemonExitPolicy;
use super::{LocalDaemonProbeDto, StartManagedDaemonInputDto, VersionReplaceResultDto};

pub(super) fn default_home_dir() -> Result<String, String> {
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

pub(super) fn local_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Local".to_owned())
}

pub(super) fn is_daemon_alive(home: &std::path::Path) -> bool {
    let Ok(probe) = probe_local_daemon(home) else {
        return false;
    };
    if !probe.found {
        return false;
    }
    let Some(endpoint) = probe.owner_endpoint else {
        return false;
    };
    crate::transport::send_local_ipc_json(&endpoint, &serde_json::json!({ "type": "status" }))
        .is_ok()
}

pub(super) fn is_test_runner() -> bool {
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

pub(super) async fn start_managed_daemon(
    config: StartManagedDaemonInputDto,
) -> Result<LocalDaemonProbeDto, String> {
    let home = std::path::PathBuf::from(&config.home);
    let existing = probe_local_daemon(&home)?;
    if existing.found {
        let alive = existing.owner_endpoint.as_deref().is_some_and(|ep| {
            crate::transport::send_local_ipc_json(ep, &serde_json::json!({ "type": "status" }))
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
        if is_test_runner() && std::env::var("LYREL_TEST_ALLOW_HOST_PROBES").as_deref() != Ok("1") {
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
        if is_test_runner() {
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

pub(super) fn format_full_daemon_status_text(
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

pub(super) fn build_full_daemon_status_text(home: &std::path::Path) -> Result<String, String> {
    let probe = probe_local_daemon(home)?;
    let ipc_status = if probe.found {
        probe.owner_endpoint.as_deref().and_then(|ep| {
            crate::transport::send_local_ipc_json(ep, &serde_json::json!({ "type": "status" })).ok()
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
    let is_test = is_test_runner();
    let worker_pid = if is_test {
        crate::transport::send_local_ipc_json(&endpoint, &serde_json::json!({ "type": "status" }))
            .ok()
            .and_then(|val| {
                val.get("worker_pid")
                    .or_else(|| val.get("workerPid"))
                    .cloned()
            })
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

#[cfg(test)]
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

pub(super) fn managed_daemon_spawn_args(executable: &str, home: &str, listen: &str) -> Vec<String> {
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
