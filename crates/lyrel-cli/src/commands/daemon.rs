//! Handlers for `daemon` subcommands, 5 top-level shortcuts, and `onboard`.

use std::io::{self, BufRead, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, InvitationTarget, NoopSignInPluginHook,
};
use lyrel_daemon::atomic_fs::{ensure_private_dir, write_json_atomic};
use lyrel_daemon::daemon_config::DaemonConfigStore;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::ipc::{ControlRequest, ControlResponse, send_control_request};
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::paths::{db_path, default_port};
use lyrel_daemon::pid_lock::{PidLockInfo, is_lock_owner_running, read_pid_lock};
use lyrel_daemon::supervisor::{SupervisorConfig, ensure_server_id, run_supervisor};
use lyrel_protocol::invite_links::{DirectEndpoint, compose_invite_links};
use serde_json::{Map, Value, json};

use crate::cli::{
    DaemonConfigCommand, DaemonPairArgs, DaemonReloadArgs, DaemonRestartArgs, DaemonRunArgs,
    DaemonSetPasswordArgs, DaemonStartArgs, DaemonStopArgs, OnboardArgs,
};
use crate::exit_code::CliError;
use crate::host_keys::{load_or_create_host_keypair, normalize_host_target};
use crate::output::OutputContext;
use crate::signal::is_interrupted;

const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(15);
const DAEMON_STOP_TIMEOUT: Duration = Duration::from_secs(15);
const IPC_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

const MIN_INVITE_TTL_SECS: i64 = 60;
const MAX_INVITE_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Resolves the effective listen address (`--listen` > `lyrel.json` `daemon.listen` > `127.0.0.1:6789`).
pub fn resolve_listen_addr(home: &Path, explicit: Option<&str>) -> String {
    if let Some(addr) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return addr.to_owned();
    }
    let store = DaemonConfigStore::open(home);
    let cfg = store.get();
    if let Some(addr) = cfg
        .get("daemon")
        .and_then(|d| d.get("listen"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return addr.to_owned();
    }
    format!("127.0.0.1:{}", default_port())
}

/// Runs the foreground supervisor (`daemon run`).
pub fn cmd_daemon_run(home: &Path, args: &DaemonRunArgs) -> Result<(), CliError> {
    let listen = resolve_listen_addr(home, args.listen.as_deref());
    let cfg = SupervisorConfig::new(home.to_path_buf(), listen, args.desktop_managed)
        .map_err(|err| CliError::runtime("DAEMON_INIT_FAILED", err.to_string()))?
        .with_static_dir(args.web_dir.clone());
    run_supervisor(cfg).map_err(|err| CliError::runtime("DAEMON_RUN_FAILED", err.to_string()))?;
    if is_interrupted() {
        return Err(CliError::interrupted());
    }
    Ok(())
}

/// Starts the daemon detached in the background (or returns current status if already running).
pub fn cmd_daemon_start(
    home: &Path,
    args: &DaemonStartArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = start_daemon_inner(home, args)?;
    let listen = payload["listen"].as_str().unwrap_or("unknown");
    let pid = payload["pid"].as_u64().unwrap_or(0);
    let already = payload["alreadyRunning"].as_bool().unwrap_or(false);
    let msg = if already {
        format!("Daemon already running (PID {pid}, listen {listen})")
    } else {
        format!("Daemon started (PID {pid}, listen {listen})")
    };
    let quiet_id = payload["serverId"].as_str().or(Some(listen));
    out.emit_single(&payload, quiet_id, &msg);
    Ok(())
}

fn start_daemon_inner(home: &Path, args: &DaemonStartArgs) -> Result<Value, CliError> {
    if let Some(lock) = read_live_lock(home)?
        && let Some(endpoint) = lock.owner_endpoint.as_deref()
        && let Ok(ControlResponse::Ok {
            status,
            worker_pid,
            listen,
            server_id,
            desktop_managed,
            reload_count,
            ..
        }) = send_control_request(endpoint, &ControlRequest::Status, IPC_TIMEOUT)
    {
        return Ok(json!({
            "running": true,
            "alreadyRunning": true,
            "status": status,
            "pid": lock.pid,
            "workerPid": worker_pid,
            "listen": listen,
            "serverId": server_id,
            "desktopManaged": desktop_managed,
            "reloadCount": reload_count,
            "home": home.to_string_lossy(),
        }));
    }

    ensure_private_dir(home)
        .map_err(|err| CliError::runtime("HOME_CREATE_FAILED", err.to_string()))?;
    let listen = resolve_listen_addr(home, args.listen.as_deref());
    let mut child =
        spawn_detached_supervisor(home, &listen, args.desktop_managed, args.web_dir.as_deref())?;
    let lock = wait_for_ready_lock(home, &mut child, DAEMON_START_TIMEOUT)?;
    let status_info = query_lock_status(home, &lock)?;
    let mut obj = status_info.as_object().cloned().unwrap_or_default();
    obj.insert("alreadyRunning".to_owned(), json!(false));
    Ok(Value::Object(obj))
}

enum SpawnedSupervisor {
    #[cfg(not(windows))]
    Child(Child),
    #[cfg(windows)]
    WinPid(u32),
}

impl SpawnedSupervisor {
    fn exited_status(&mut self) -> Option<String> {
        match self {
            #[cfg(not(windows))]
            Self::Child(child) => child.try_wait().ok().flatten().map(|s| s.to_string()),
            #[cfg(windows)]
            Self::WinPid(pid) => {
                use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
                use windows_sys::Win32::System::Threading::{
                    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                };
                // SAFETY: Queries exit status of the spawned supervisor PID with minimal rights.
                let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, *pid) };
                if handle.is_null() {
                    return None;
                }
                let mut code: u32 = 0;
                let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
                unsafe {
                    CloseHandle(handle);
                }
                if ok != 0 && code != STILL_ACTIVE as u32 {
                    Some(format!("exit code {code}"))
                } else {
                    None
                }
            }
        }
    }
}

fn spawn_detached_supervisor(
    home: &Path,
    listen: &str,
    desktop_managed: bool,
    web_dir: Option<&Path>,
) -> Result<SpawnedSupervisor, CliError> {
    let exe = std::env::current_exe()
        .map_err(|err| CliError::runtime("EXE_RESOLVE_FAILED", err.to_string()))?;
    let mut args = vec![
        "--daemon".to_owned(),
        "--home".to_owned(),
        home.to_string_lossy().into_owned(),
        "--listen".to_owned(),
        listen.to_owned(),
    ];
    if desktop_managed {
        args.push("--desktop-managed".to_owned());
    }
    if let Some(dir) = web_dir {
        args.push("--web-dir".to_owned());
        args.push(dir.to_string_lossy().into_owned());
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(exe);
        cmd.args(&args)
            .env("LYREL_HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let child = cmd
            .spawn()
            .map_err(|err| CliError::runtime("DAEMON_SPAWN_FAILED", err.to_string()))?;
        Ok(SpawnedSupervisor::Child(child))
    }
    #[cfg(windows)]
    {
        let pid = spawn_windows_detached_no_inherit(&exe, &args, home)?;
        Ok(SpawnedSupervisor::WinPid(pid))
    }
}

#[cfg(windows)]
fn spawn_windows_detached_no_inherit(
    exe: &Path,
    args: &[String],
    home: &Path,
) -> Result<u32, CliError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    fn quote_win_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
            return arg.to_owned();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            } else {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
        out.extend(std::iter::repeat_n('\\', backslashes * 2));
        out.push('"');
        out
    }

    let mut cmd_line = quote_win_arg(&exe.to_string_lossy());
    for arg in args {
        cmd_line.push(' ');
        cmd_line.push_str(&quote_win_arg(arg));
    }
    let mut cmd_wide: Vec<u16> = OsStr::new(&cmd_line)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let app_wide: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Ensure the detached supervisor inherits the isolated LYREL_HOME without mutating env globally.
    let mut env_pairs: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("LYREL_HOME"))
        .collect();
    env_pairs.push(("LYREL_HOME".to_owned(), home.to_string_lossy().into_owned()));
    env_pairs.sort_by_key(|a| a.0.to_ascii_uppercase());
    let mut env_block: Vec<u16> = Vec::new();
    for (k, v) in &env_pairs {
        env_block.extend(OsStr::new(&format!("{k}={v}")).encode_wide());
        env_block.push(0);
    }
    env_block.push(0);

    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // `bInheritHandles = 0` is essential so the daemon NEVER holds the caller's stdout/stderr pipes.
    let flags = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | 0x0000_0400; // CREATE_UNICODE_ENVIRONMENT
    // SAFETY: All pointers reference valid NUL-terminated UTF-16 buffers alive for this call.
    let ok = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmd_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            flags,
            env_block.as_ptr().cast(),
            ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        return Err(CliError::runtime("DAEMON_SPAWN_FAILED", err.to_string()));
    }
    let pid = pi.dwProcessId;
    // SAFETY: Both returned handles are owned and no longer needed after capturing PID.
    unsafe {
        if !pi.hThread.is_null() {
            CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            CloseHandle(pi.hProcess);
        }
    }
    Ok(pid)
}

fn wait_for_ready_lock(
    home: &Path,
    child: &mut SpawnedSupervisor,
    timeout: Duration,
) -> Result<PidLockInfo, CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        if is_interrupted() {
            return Err(CliError::interrupted());
        }
        if let Ok(Some(lock)) = read_pid_lock(home)
            && lock.listen.is_some()
            && lock.owner_endpoint.is_some()
            && lock.server_id.is_some()
            && is_lock_owner_running(&lock)
        {
            return Ok(lock);
        }
        if let Some(status) = child.exited_status() {
            return Err(CliError::runtime(
                "DAEMON_EXITED_EARLY",
                format!("daemon supervisor exited before becoming ready ({status})"),
            ));
        }
        if Instant::now() >= deadline {
            return Err(CliError::runtime(
                "DAEMON_START_TIMEOUT",
                format!(
                    "timed out waiting for daemon readiness in {}",
                    home.display()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Queries local daemon status or probes a remote host's `/healthz` endpoint.
pub fn cmd_daemon_status(
    home: &Path,
    host_override: Option<&str>,
    out: &OutputContext,
) -> Result<(), CliError> {
    let configured_listen = resolve_listen_addr(home, None);
    let payload = if let Some(host) = host_override {
        probe_remote_health(host)?
    } else {
        match read_live_lock(home)? {
            Some(lock) => {
                let mut st = query_lock_status(home, &lock)?;
                if let Some(obj) = st.as_object_mut() {
                    obj.insert("configuredListen".to_owned(), json!(configured_listen));
                    obj.insert("localDaemon".to_owned(), json!("running"));
                    obj.insert("connectedDaemon".to_owned(), json!("reachable"));
                }
                st
            }
            None => json!({
                "running": false,
                "status": "stopped",
                "home": home.to_string_lossy(),
                "configuredListen": configured_listen,
                "localDaemon": "stopped",
                "connectedDaemon": "not_probed",
            }),
        }
    };

    let human = if payload["running"].as_bool() == Some(true) {
        let listen = payload["listen"].as_str().unwrap_or("unknown");
        let server_id = payload["serverId"].as_str().unwrap_or("unknown");
        format!("running ({listen}, serverId: {server_id})")
    } else {
        "stopped".to_owned()
    };
    let quiet_id = payload["serverId"]
        .as_str()
        .or_else(|| payload["status"].as_str());
    out.emit_single(&payload, quiet_id, &human);
    Ok(())
}

/// Stops the running daemon gracefully. Returns exit code `4` if not running.
pub fn cmd_daemon_stop(
    home: &Path,
    args: &DaemonStopArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = stop_daemon_inner(home, args.keep_terminals)?;
    let quiet_id = payload["serverId"].as_str();
    out.emit_single(&payload, quiet_id, "Daemon stopped");
    Ok(())
}

fn stop_daemon_inner(home: &Path, keep_terminals: bool) -> Result<Value, CliError> {
    let lock = require_live_lock(home)?;
    let endpoint = lock.owner_endpoint.as_deref().ok_or_else(|| {
        CliError::runtime("DAEMON_NO_IPC", "daemon lock has no ownerEndpoint yet")
    })?;
    let resp = send_control_request(
        endpoint,
        &ControlRequest::Stop {
            keep_terminals,
            reason: Some("cli_stop".to_owned()),
        },
        IPC_TIMEOUT,
    )
    .map_err(|err| CliError::runtime("IPC_ERROR", err.to_string()))?;
    match resp {
        ControlResponse::Ok {
            status,
            worker_pid,
            listen,
            server_id,
            desktop_managed,
            reload_count,
            ..
        } => {
            wait_for_lock_removal(home, DAEMON_STOP_TIMEOUT)?;
            Ok(json!({
                "ok": true,
                "status": status,
                "pid": lock.pid,
                "workerPid": worker_pid,
                "listen": listen,
                "serverId": server_id,
                "desktopManaged": desktop_managed,
                "keepTerminals": keep_terminals,
                "reloadCount": reload_count,
            }))
        }
        ControlResponse::Error { code, message } => Err(CliError::from_daemon_code(code, message)),
        ControlResponse::OwnerAuthorized { .. } => Err(CliError::runtime(
            "UNEXPECTED_IPC_RESPONSE",
            "unexpected reply",
        )),
    }
}

fn wait_for_lock_removal(home: &Path, timeout: Duration) -> Result<(), CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        if is_interrupted() {
            return Err(CliError::interrupted());
        }
        match read_pid_lock(home) {
            Ok(None) => return Ok(()),
            Ok(Some(lock)) if !is_lock_owner_running(&lock) => return Ok(()),
            Ok(Some(_)) => {}
            Err(_) => return Ok(()),
        }
        if Instant::now() >= deadline {
            return Err(CliError::runtime(
                "DAEMON_STOP_TIMEOUT",
                "timed out waiting for daemon shutdown",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Gracefully reloads the daemon worker process while keeping the supervisor alive.
pub fn cmd_daemon_reload(
    home: &Path,
    args: &DaemonReloadArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = reload_daemon_inner(home, args.keep_terminals, "cli_reload")?;
    let worker_pid = payload["workerPid"].as_u64().unwrap_or(0);
    let quiet_id = payload["serverId"].as_str();
    out.emit_single(
        &payload,
        quiet_id,
        &format!("Daemon reloaded (worker PID {worker_pid})"),
    );
    Ok(())
}

fn reload_daemon_inner(home: &Path, keep_terminals: bool, reason: &str) -> Result<Value, CliError> {
    let lock = require_live_lock(home)?;
    let endpoint = lock.owner_endpoint.as_deref().ok_or_else(|| {
        CliError::runtime("DAEMON_NO_IPC", "daemon lock has no ownerEndpoint yet")
    })?;
    let resp = send_control_request(
        endpoint,
        &ControlRequest::Reload {
            reason: Some(reason.to_owned()),
            keep_terminals,
        },
        IPC_TIMEOUT,
    )
    .map_err(|err| CliError::runtime("IPC_ERROR", err.to_string()))?;
    match resp {
        ControlResponse::Ok {
            status,
            worker_pid,
            listen,
            server_id,
            desktop_managed,
            reload_count,
            ..
        } => Ok(json!({
            "ok": true,
            "status": status,
            "pid": lock.pid,
            "workerPid": worker_pid,
            "listen": listen,
            "serverId": server_id,
            "desktopManaged": desktop_managed,
            "keepTerminals": keep_terminals,
            "reloadCount": reload_count,
        })),
        ControlResponse::Error { code, message } => Err(CliError::from_daemon_code(code, message)),
        ControlResponse::OwnerAuthorized { .. } => Err(CliError::runtime(
            "UNEXPECTED_IPC_RESPONSE",
            "unexpected reply",
        )),
    }
}

/// Restarts the daemon (stops if running, then starts a fresh detached supervisor).
pub fn cmd_daemon_restart(
    home: &Path,
    args: &DaemonRestartArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    if read_live_lock(home)?.is_some() {
        let _ = stop_daemon_inner(home, args.keep_terminals)?;
    }
    let start_args = DaemonStartArgs {
        listen: args.listen.clone(),
        desktop_managed: args.desktop_managed,
        web_dir: args.web_dir.clone(),
    };
    let payload = start_daemon_inner(home, &start_args)?;
    let listen = payload["listen"].as_str().unwrap_or("unknown");
    let pid = payload["pid"].as_u64().unwrap_or(0);
    let quiet_id = payload["serverId"].as_str();
    out.emit_single(
        &payload,
        quiet_id,
        &format!("Daemon restarted (PID {pid}, listen {listen})"),
    );
    Ok(())
}

/// Issues a pairing invitation and invite links for the running local daemon.
pub fn cmd_daemon_pair(
    home: &Path,
    args: &DaemonPairArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = pair_daemon_inner(home, args)?;
    let id = payload["invitationId"].as_str().unwrap_or("");
    let token = payload["token"].as_str().unwrap_or("");
    let listen = payload["listen"].as_str().unwrap_or("");
    let expires = payload["expiresAt"].as_str().unwrap_or("");
    out.emit_single(
        &payload,
        Some(id),
        &format!("Invitation: {id}\nListen: {listen}\nExpires: {expires}\nToken: {token}"),
    );
    Ok(())
}

fn pair_daemon_inner(home: &Path, args: &DaemonPairArgs) -> Result<Value, CliError> {
    if !(MIN_INVITE_TTL_SECS..=MAX_INVITE_TTL_SECS).contains(&args.ttl) {
        return Err(CliError::usage(
            "INVALID_TTL",
            format!(
                "--ttl must be between {MIN_INVITE_TTL_SECS} and {MAX_INVITE_TTL_SECS} seconds"
            ),
        ));
    }
    let lock = require_live_lock(home)?;
    let listen = lock.listen.clone().unwrap_or_default();
    let server_id = lock
        .server_id
        .clone()
        .unwrap_or_else(|| ensure_server_id(home).unwrap_or_default());

    let db = Arc::new(
        DaemonDatabase::open(&db_path(home))
            .map_err(|err| CliError::runtime("DATABASE_ERROR", err.to_string()))?,
    );
    let keypair = DaemonKeyPair::load_or_generate(home)
        .map_err(|err| CliError::runtime("KEYPAIR_ERROR", err.to_string()))?;
    let daemon_pub = keypair.public_key_b64().to_owned();
    let access = AccessService::new(
        Arc::clone(&db),
        home.to_path_buf(),
        server_id.clone(),
        keypair,
        Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        )),
        Arc::new(NoopSignInPluginHook),
    );
    let expires_at = Utc::now() + ChronoDuration::seconds(args.ttl);
    let created = access
        .create_invitation(
            InvitationTarget::ExistingAccount {
                account_id: "owner".to_owned(),
            },
            expires_at,
            "owner",
        )
        .map_err(|err| CliError::from_daemon_code(err.code(), err.to_string()))?;

    let direct_ep = args
        .direct
        .as_deref()
        .or(if listen.is_empty() {
            None
        } else {
            Some(listen.as_str())
        })
        .map(|hp| DirectEndpoint {
            host_port: hp.to_owned(),
            use_tls: false,
        });
    let links = compose_invite_links(&created.token, None, direct_ep.as_ref()).ok();
    let relay_requested = args.relay && !args.no_relay;
    let _ = &args.label;

    Ok(json!({
        "invitationId": created.id,
        "token": created.token,
        "expiresAt": created.expires_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "serverId": server_id,
        "listen": listen,
        "daemonPublicKeyB64": daemon_pub,
        "relayRequested": relay_requested,
        "links": links,
    }))
}

/// Manages `$LYREL_HOME/lyrel.json` configuration via `get`/`set`/`unset`.
pub fn cmd_daemon_config(
    home: &Path,
    command: &DaemonConfigCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let store = DaemonConfigStore::open(home);
    match command {
        DaemonConfigCommand::Get { path } => {
            let cfg = store.get();
            match path {
                None => {
                    let payload = json!({ "ok": true, "config": cfg });
                    let human =
                        serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{}".to_owned());
                    out.emit_single(&payload, None, &human);
                    Ok(())
                }
                Some(raw_path) => {
                    let segments = parse_config_path(raw_path)?;
                    let Some(value) = lookup_path(&cfg, &segments) else {
                        return Err(CliError::not_found(
                            "CONFIG_KEY_NOT_FOUND",
                            format!("configuration key '{raw_path}' not found"),
                        ));
                    };
                    let payload = json!({
                        "ok": true,
                        "path": raw_path,
                        "value": value,
                    });
                    let human = if let Some(s) = value.as_str() {
                        s.to_owned()
                    } else {
                        value.to_string()
                    };
                    out.emit_single(&payload, Some(&human), &human);
                    Ok(())
                }
            }
        }
        DaemonConfigCommand::Set { path, value } => {
            let segments = parse_config_path(path)?;
            let parsed_value = parse_cli_config_value(value);
            let patch = build_nested_patch(&segments, parsed_value.clone());
            let updated = store
                .apply_patch(&patch)
                .map_err(|err| CliError::from_daemon_code(err.code(), err.to_string()))?;
            let payload = json!({
                "ok": true,
                "path": path,
                "value": parsed_value,
                "config": updated,
            });
            out.emit_single(
                &payload,
                Some(path),
                &format!("Set {path} = {parsed_value}"),
            );
            Ok(())
        }
        DaemonConfigCommand::Unset { path } => {
            let segments = parse_config_path(path)?;
            let mut cfg = store.get();
            if !remove_path(&mut cfg, &segments) {
                return Err(CliError::not_found(
                    "CONFIG_KEY_NOT_FOUND",
                    format!("configuration key '{path}' not found"),
                ));
            }
            write_json_atomic(store.path(), &cfg)
                .map_err(|err| CliError::runtime("CONFIG_WRITE_ERROR", err.to_string()))?;
            let payload = json!({
                "ok": true,
                "path": path,
                "unset": true,
            });
            out.emit_single(&payload, Some(path), &format!("Unset {path}"));
            Ok(())
        }
    }
}

/// Sets or removes the daemon host password without blocking in non-TTY environments.
pub fn cmd_daemon_set_password(
    home: &Path,
    args: &DaemonSetPasswordArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let new_password = if args.remove {
        None
    } else {
        Some(read_password_input(args.password_stdin, out)?)
    };

    ensure_private_dir(home)
        .map_err(|err| CliError::runtime("HOME_CREATE_FAILED", err.to_string()))?;
    let server_id = ensure_server_id(home)
        .map_err(|err| CliError::runtime("SERVER_ID_ERROR", err.to_string()))?;
    let db = Arc::new(
        DaemonDatabase::open(&db_path(home))
            .map_err(|err| CliError::runtime("DATABASE_ERROR", err.to_string()))?,
    );
    let keypair = DaemonKeyPair::load_or_generate(home)
        .map_err(|err| CliError::runtime("KEYPAIR_ERROR", err.to_string()))?;
    let access = AccessService::new(
        db,
        home.to_path_buf(),
        server_id,
        keypair,
        Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        )),
        Arc::new(NoopSignInPluginHook),
    );
    let active_sessions = ActiveSessionRegistry::new();

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|err| CliError::runtime("RUNTIME_INIT_FAILED", err.to_string()))?;
    rt.block_on(access.set_host_password(true, None, new_password.as_deref(), &active_sessions))
        .map_err(|err| CliError::from_daemon_code(err.code(), err.to_string()))?;

    let reloaded = if read_live_lock(home)?.is_some() {
        reload_daemon_inner(home, true, "cli_set_password").is_ok()
    } else {
        false
    };

    let password_set = new_password.is_some();
    let payload = json!({
        "ok": true,
        "passwordSet": password_set,
        "daemonReloaded": reloaded,
    });
    let human = if password_set {
        "Host password updated"
    } else {
        "Host password removed"
    };
    out.emit_single(&payload, None, human);
    Ok(())
}

fn read_password_input(password_stdin: bool, out: &OutputContext) -> Result<String, CliError> {
    if !password_stdin && out.is_interactive() {
        let mut stderr = io::stderr().lock();
        let _ = write!(stderr, "New host password: ");
        let _ = stderr.flush();
    }
    let mut line = String::new();
    let n = io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|err| CliError::runtime("STDIN_READ_ERROR", err.to_string()))?;
    if n == 0 {
        return Err(CliError::usage(
            "PASSWORD_REQUIRED",
            "password input is required (pass --password-stdin or pipe a password line, or use --remove)",
        ));
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err(CliError::usage(
            "PASSWORD_REQUIRED",
            "host password must not be empty",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Initializes `$LYREL_HOME`, starts the daemon, ensures a per-host CLI keypair, and outputs pairing info.
pub fn cmd_onboard(home: &Path, args: &OnboardArgs, out: &OutputContext) -> Result<(), CliError> {
    ensure_private_dir(home)
        .map_err(|err| CliError::runtime("HOME_CREATE_FAILED", err.to_string()))?;
    let _server_id = ensure_server_id(home)
        .map_err(|err| CliError::runtime("SERVER_ID_ERROR", err.to_string()))?;
    let _daemon_key = DaemonKeyPair::load_or_generate(home)
        .map_err(|err| CliError::runtime("KEYPAIR_ERROR", err.to_string()))?;

    let daemon_info = start_daemon_inner(
        home,
        &DaemonStartArgs {
            listen: args.listen.clone(),
            desktop_managed: false,
            web_dir: args.web_dir.clone(),
        },
    )?;

    let listen = daemon_info["listen"].as_str().unwrap_or("127.0.0.1:6789");
    let cli_key = load_or_create_host_keypair(home, listen)?;
    let pair_info = pair_daemon_inner(
        home,
        &DaemonPairArgs {
            ttl: 86_400,
            label: "CLI onboard".to_owned(),
            relay: args.relay,
            no_relay: args.no_relay,
            direct: None,
        },
    )?;

    let relay_requested = args.relay && !args.no_relay;
    let payload = json!({
        "ok": true,
        "mode": "onboard",
        "home": home.to_string_lossy(),
        "relayRequested": relay_requested,
        "cliKeypairPath": cli_key.path.to_string_lossy(),
        "cliPublicKeyB64": cli_key.public_key_b64,
        "daemon": daemon_info,
        "pairing": pair_info,
    });
    let token = pair_info["token"].as_str().unwrap_or("");
    let inv = pair_info["invitationId"].as_str().unwrap_or("");
    out.emit_single(
        &payload,
        Some(inv),
        &format!(
            "{}\nHome: {}\nListen: {listen}\nInvitation: {inv}\nToken: {token}\nRelay requested: {relay_requested}",
            out.bold("Lyrel onboard complete"),
            home.display()
        ),
    );
    Ok(())
}

fn read_live_lock(home: &Path) -> Result<Option<PidLockInfo>, CliError> {
    let lock =
        read_pid_lock(home).map_err(|err| CliError::runtime("PID_LOCK_ERROR", err.to_string()))?;
    Ok(lock.filter(is_lock_owner_running))
}

fn require_live_lock(home: &Path) -> Result<PidLockInfo, CliError> {
    read_live_lock(home)?.ok_or_else(|| {
        CliError::not_found(
            "DAEMON_NOT_RUNNING",
            format!("no running Lyrel daemon found in {}", home.display()),
        )
    })
}

fn query_lock_status(home: &Path, lock: &PidLockInfo) -> Result<Value, CliError> {
    let Some(endpoint) = lock.owner_endpoint.as_deref() else {
        return Ok(json!({
            "running": true,
            "status": "starting",
            "pid": lock.pid,
            "listen": lock.listen,
            "serverId": lock.server_id,
            "desktopManaged": lock.desktop_managed,
            "home": home.to_string_lossy(),
        }));
    };
    let resp = send_control_request(endpoint, &ControlRequest::Status, IPC_TIMEOUT)
        .map_err(|err| CliError::runtime("IPC_ERROR", err.to_string()))?;
    match resp {
        ControlResponse::Ok {
            status,
            worker_pid,
            listen,
            server_id,
            desktop_managed,
            reload_count,
            ..
        } => Ok(json!({
            "running": true,
            "status": status,
            "pid": lock.pid,
            "workerPid": worker_pid,
            "listen": listen,
            "serverId": server_id,
            "desktopManaged": desktop_managed,
            "reloadCount": reload_count,
            "home": home.to_string_lossy(),
        })),
        ControlResponse::Error { code, message } => Err(CliError::from_daemon_code(code, message)),
        ControlResponse::OwnerAuthorized { .. } => Err(CliError::runtime(
            "UNEXPECTED_IPC_RESPONSE",
            "unexpected reply",
        )),
    }
}

fn probe_remote_health(raw_host: &str) -> Result<Value, CliError> {
    let target = normalize_host_target(raw_host)?;
    let addr = target
        .to_socket_addrs()
        .map_err(|err| CliError::runtime("CONNECT_FAILED", format!("resolve '{target}': {err}")))?
        .next()
        .ok_or_else(|| CliError::runtime("CONNECT_FAILED", format!("no address for '{target}'")))?;
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_PROBE_TIMEOUT)
        .map_err(|err| CliError::runtime("CONNECT_FAILED", format!("connect '{target}': {err}")))?;
    let _ = stream.set_read_timeout(Some(HTTP_PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_PROBE_TIMEOUT));
    let req = format!("GET /healthz HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|err| CliError::runtime("CONNECT_FAILED", err.to_string()))?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|err| CliError::runtime("CONNECT_FAILED", err.to_string()))?;
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        return Err(CliError::runtime(
            "INVALID_RESPONSE",
            "malformed HTTP response from remote host",
        ));
    };
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        let code = if head.contains("401") || head.contains("403") {
            "UNAUTHORIZED"
        } else {
            "REMOTE_ERROR"
        };
        return Err(CliError::from_daemon_code(
            code,
            format!("remote host returned {}", head.lines().next().unwrap_or("")),
        ));
    }
    let parsed: Value = serde_json::from_str(body.trim()).unwrap_or_else(|_| json!({}));
    Ok(json!({
        "running": true,
        "status": "running",
        "listen": target,
        "serverId": parsed.get("serverId").cloned().unwrap_or(Value::Null),
        "remote": true,
        "health": parsed,
    }))
}

fn parse_config_path(raw: &str) -> Result<Vec<String>, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "config path must be non-empty and contain no NUL bytes",
        ));
    }
    let segments: Vec<String> = trimmed.split('.').map(ToOwned::to_owned).collect();
    if segments.iter().any(|s| s.is_empty()) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            format!("invalid config path '{raw}': empty segment"),
        ));
    }
    Ok(segments)
}

fn parse_cli_config_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

fn lookup_path<'a>(root: &'a Value, segments: &[String]) -> Option<&'a Value> {
    let mut cur = root;
    for seg in segments {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn build_nested_patch(segments: &[String], leaf: Value) -> Value {
    let mut acc = leaf;
    for seg in segments.iter().rev() {
        let mut map = Map::new();
        map.insert(seg.clone(), acc);
        acc = Value::Object(map);
    }
    acc
}

fn remove_path(root: &mut Value, segments: &[String]) -> bool {
    let Some((last, parents)) = segments.split_last() else {
        return false;
    };
    let mut cur = root;
    for seg in parents {
        let Some(next) = cur.as_object_mut().and_then(|m| m.get_mut(seg)) else {
            return false;
        };
        cur = next;
    }
    cur.as_object_mut().and_then(|m| m.remove(last)).is_some()
}

/// Resolves `--home` flag or `$LYREL_HOME` / `~/.lyrel`.
pub fn resolve_home(explicit: Option<PathBuf>) -> Result<PathBuf, CliError> {
    match explicit {
        Some(path) => Ok(path),
        None => lyrel_daemon::paths::resolve_lyrel_home()
            .map_err(|err| CliError::runtime("MISSING_LYREL_HOME", err.to_string())),
    }
}
