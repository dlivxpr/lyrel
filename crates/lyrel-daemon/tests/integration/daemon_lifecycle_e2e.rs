use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_daemon::ipc::{ControlRequest, ControlResponse, send_control_request};
use lyrel_daemon::pid_lock::{PidLockInfo, read_pid_lock};

const BIN: &str = env!("CARGO_BIN_EXE_lyrel-daemon");

fn spawn_supervisor(home: &Path, desktop_managed: bool, extra_env: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new(BIN);
    cmd.args([
        "daemon",
        "--home",
        home.to_str().unwrap(),
        "--listen",
        "127.0.0.1:0",
    ]);
    if desktop_managed {
        cmd.arg("--desktop-managed");
    }
    cmd.env("LYREL_HOME", home);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lyrel-daemon supervisor")
}

fn wait_for_ready_lock(home: &Path, timeout: Duration) -> PidLockInfo {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(lock)) = read_pid_lock(home)
            && lock.listen.is_some()
            && lock.owner_endpoint.is_some()
            && lock.server_id.is_some()
        {
            return lock;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ready lyrel.pid in {}",
            home.display()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn http_get_healthz(addr: &str) -> serde_json::Value {
    let mut stream = TcpStream::connect(addr).expect("connect to worker health endpoint");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    assert!(
        raw.starts_with("HTTP/1.1 200 OK"),
        "unexpected response: {raw}"
    );
    let body = raw.split("\r\n\r\n").nth(1).expect("HTTP body");
    serde_json::from_str(body).expect("JSON healthz body")
}

#[test]
fn black_box_start_health_reload_refuse_external_replace_and_stop_keep_terminals() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();

    let mut child = spawn_supervisor(
        home,
        false,
        &[(
            "HTTPS_PROXY",
            "socks5://alice:SUPER_SECRET_PW@bad-proxy:1080",
        )],
    );
    let supervisor_pid = child.id();

    let lock = wait_for_ready_lock(home, Duration::from_secs(10));
    assert_eq!(lock.pid, supervisor_pid);
    assert_eq!(lock.desktop_managed, Some(false));
    assert_eq!(lock.heartbeat, Some(true));
    let endpoint = lock.owner_endpoint.clone().unwrap();
    let server_id = lock.server_id.clone().unwrap();
    let listen = lock.listen.clone().unwrap();

    // Verify worker responds on /healthz and differs from supervisor PID.
    let health1 = http_get_healthz(&listen);
    let worker_pid_1 = health1["pid"].as_u64().unwrap() as u32;
    assert_ne!(worker_pid_1, supervisor_pid);
    assert_eq!(health1["serverId"].as_str(), Some(server_id.as_str()));

    // Verify worker enforces DNS-rebinding Host check and /mcp Origin hard-reject.
    {
        let mut s = TcpStream::connect(&listen).unwrap();
        s.write_all(b"GET /healthz HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        assert!(
            raw.starts_with("HTTP/1.1 403"),
            "expected 403 on evil Host, got: {raw}"
        );
    }
    {
        let mut s = TcpStream::connect(&listen).unwrap();
        s.write_all(
            b"POST /mcp/agents HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        assert!(
            raw.starts_with("HTTP/1.1 403"),
            "expected 403 on /mcp/agents Origin, got: {raw}"
        );
    }

    // Verify local Owner IPC grants `owner` directly (all 9 permissions).
    let owner_auth = send_control_request(
        &endpoint,
        &ControlRequest::OwnerAuth,
        Duration::from_secs(5),
    )
    .unwrap();
    match owner_auth {
        ControlResponse::OwnerAuthorized {
            account_id,
            permissions,
            server_id: auth_sid,
            ..
        } => {
            assert_eq!(account_id, "owner");
            assert_eq!(permissions.len(), 9);
            assert_eq!(auth_sid, server_id);
        }
        other => panic!("expected OwnerAuthorized, got {other:?}"),
    }

    // Verify invalid proxy var was logged redacted (never leaking secret password).
    let log_text = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(log_text.to_lowercase().contains("https_proxy"));
    assert!(!log_text.contains("SUPER_SECRET_PW"));

    // Refuse desktopManaged replacement against an external attach-only daemon.
    let refused = send_control_request(
        &endpoint,
        &ControlRequest::ReplaceDesktopManaged {
            force: false,
            keep_terminals: true,
            reason: Some("test_replace".to_owned()),
        },
        Duration::from_secs(5),
    )
    .unwrap();
    match refused {
        ControlResponse::Error { code, .. } => assert_eq!(code, "NOT_DESKTOP_MANAGED"),
        other => panic!("expected NOT_DESKTOP_MANAGED, got {other:?}"),
    }

    // Hot reload replaces worker PID while keeping supervisor PID and serverId stable.
    let reloaded = send_control_request(
        &endpoint,
        &ControlRequest::Reload {
            reason: Some("config_change".to_owned()),
            keep_terminals: true,
        },
        Duration::from_secs(10),
    )
    .unwrap();
    let worker_pid_2 = match reloaded {
        ControlResponse::Ok {
            status,
            worker_pid,
            reload_count,
            keep_terminals,
            ..
        } => {
            assert_eq!(status, "reloaded");
            assert_eq!(reload_count, 1);
            assert_eq!(keep_terminals, Some(true));
            worker_pid.unwrap()
        }
        other => panic!("expected Ok reloaded, got {other:?}"),
    };
    assert_ne!(worker_pid_2, worker_pid_1);
    let lock_after_reload = wait_for_ready_lock(home, Duration::from_secs(5));
    assert_eq!(lock_after_reload.pid, supervisor_pid);
    assert_eq!(
        lock_after_reload.server_id.as_deref(),
        Some(server_id.as_str())
    );

    // stop --keep-terminals shuts down cleanly and removes lyrel.pid.
    let stopped = send_control_request(
        &endpoint,
        &ControlRequest::Stop {
            keep_terminals: true,
            reason: Some("test_stop_keep".to_owned()),
        },
        Duration::from_secs(10),
    )
    .unwrap();
    match stopped {
        ControlResponse::Ok {
            status,
            keep_terminals,
            ..
        } => {
            assert_eq!(status, "stopping");
            assert_eq!(keep_terminals, Some(true));
        }
        other => panic!("expected Ok stopping, got {other:?}"),
    }
    let exit = child.wait().unwrap();
    assert!(exit.success(), "supervisor exited with {exit}");
    assert!(!home.join("lyrel.pid").exists());

    let final_log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(final_log.contains("\"keepTerminals\":true"));
}

#[test]
fn black_box_desktop_managed_replacement_yields_lock_for_successor() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();

    let mut first = spawn_supervisor(home, true, &[]);
    let first_lock = wait_for_ready_lock(home, Duration::from_secs(10));
    assert_eq!(first_lock.desktop_managed, Some(true));

    let resp = send_control_request(
        first_lock.owner_endpoint.as_deref().unwrap(),
        &ControlRequest::ReplaceDesktopManaged {
            force: false,
            keep_terminals: true,
            reason: Some("version_upgrade".to_owned()),
        },
        Duration::from_secs(10),
    )
    .unwrap();
    match resp {
        ControlResponse::Ok {
            status,
            keep_terminals,
            ..
        } => {
            assert_eq!(status, "replacing");
            assert_eq!(keep_terminals, Some(true));
        }
        other => panic!("expected Ok replacing, got {other:?}"),
    }
    assert!(first.wait().unwrap().success());
    assert!(!home.join("lyrel.pid").exists());

    // Successor supervisor starts cleanly on the same home and preserves serverId.
    let mut second = spawn_supervisor(home, true, &[]);
    let second_lock = wait_for_ready_lock(home, Duration::from_secs(10));
    assert_eq!(second_lock.server_id, first_lock.server_id);
    assert_ne!(second_lock.pid, first_lock.pid);

    let _ = send_control_request(
        second_lock.owner_endpoint.as_deref().unwrap(),
        &ControlRequest::Stop {
            keep_terminals: false,
            reason: Some("cleanup".to_owned()),
        },
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(second.wait().unwrap().success());
}

#[test]
fn black_box_worker_refuses_newer_schema_without_modifying_db_or_creating_wal() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let db_path = home.join("lyrel.db");
    let wal_path = home.join("lyrel.db-wal");
    let shm_path = home.join("lyrel.db-shm");

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE schema_versions (
               module TEXT PRIMARY KEY,
               version INTEGER NOT NULL,
               min_reader_version INTEGER NOT NULL
             );
             INSERT INTO schema_versions (module, version, min_reader_version)
             VALUES ('access', 99, 99);",
        )
        .unwrap();
    }
    let before = std::fs::read(&db_path).unwrap();

    let mut child = spawn_supervisor(home, false, &[]);
    let status = child.wait().unwrap();
    assert!(!status.success(), "daemon must refuse newer schema");

    assert_eq!(std::fs::read(&db_path).unwrap(), before);
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
    assert!(!home.join("lyrel.pid").exists());

    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(log.contains("DATABASE_SCHEMA_TOO_NEW"));
}

#[test]
fn supervisor_returns_worker_fatal_when_worker_exits_before_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();

    // Point worker_executable at a command that exits immediately without touching IPC.
    #[cfg(windows)]
    let failing_exe = std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe");
    #[cfg(unix)]
    let failing_exe = std::path::PathBuf::from("/usr/bin/false");

    let cfg = lyrel_daemon::supervisor::SupervisorConfig {
        home: home.to_path_buf(),
        listen_addr: "127.0.0.1:0".to_owned(),
        desktop_managed: false,
        heartbeat_interval: Duration::from_secs(30),
        stop_timeout: Duration::from_secs(3),
        worker_executable: failing_exe,
        static_dir: None,
    };

    let start = Instant::now();
    let err = lyrel_daemon::supervisor::run_supervisor(cfg).unwrap_err();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "expected fast failure without hanging, took {elapsed:?}"
    );
    match err {
        lyrel_daemon::supervisor::SupervisorError::WorkerFatal { code, .. } => {
            assert_eq!(code.as_deref(), Some("WORKER_EXITED_BEFORE_READY"));
        }
        other => panic!("expected WorkerFatal, got {other:?}"),
    }
    assert!(!home.join("lyrel.pid").exists());
    assert!(home.join("daemon.log").exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.join("daemon.log"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
