//! Real compiled `lyrel` binary black-box tests in isolated temp `$LYREL_HOME` with port `0`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use lyrel_cli::host_keys::{host_key_path, legacy_key_path, load_or_create_host_keypair};
use lyrel_daemon::file_guard::DaemonStateGuard;
use lyrel_daemon::file_transfer::FileTransferStore;
use lyrel_daemon::pid_lock::{PidLockInfo, read_pid_lock};
use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_lyrel");

fn run_lyrel(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("LYREL_HOME", home)
        .stdin(Stdio::null())
        .output()
        .expect("run lyrel binary")
}

fn run_lyrel_with_stdin(home: &Path, args: &[&str], stdin_data: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .env("LYREL_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lyrel binary");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(stdin_data.as_bytes())
        .unwrap();
    child.wait_with_output().expect("wait lyrel output")
}

fn parse_json_stdout(out: &Output) -> Value {
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(text.trim()).unwrap_or_else(|e| {
        panic!(
            "expected JSON stdout, got error {e}: {text:?} (stderr: {})",
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn wait_for_pid_lock_gone(home: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(read_pid_lock(home), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "timed out waiting for lyrel.pid removal in {}",
        home.display()
    );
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

fn http_get(addr: &str, path: &str) -> (String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect daemon HTTP");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let mut parts = raw.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or("").to_owned();
    let body = parts.next().unwrap_or("").to_owned();
    (head, body)
}

fn stop_daemon_best_effort(home: &Path) {
    let _ = run_lyrel(home, &["daemon", "stop"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(read_pid_lock(home), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn version_flags_and_ambiguous_host_and_usage_exit_codes() {
    let home = TempDir::new().unwrap();

    for flag in ["-v", "--version"] {
        let out = run_lyrel(home.path(), &[flag]);
        assert_eq!(out.status.code(), Some(0), "flag {flag} failed: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("lyrel"),
            "unexpected version stdout: {stdout}"
        );
        assert!(
            !stdout.contains("\x1b["),
            "pipe output must not contain ANSI"
        );
    }

    // Duplicate and conflicting --host must fail immediately with TARGET_AMBIGUOUS and exit code 2.
    for args in [
        vec![
            "--host",
            "127.0.0.1:6789",
            "--host",
            "127.0.0.1:6790",
            "--json",
            "status",
        ],
        vec![
            "--host",
            "127.0.0.1:6789",
            "--json",
            "status",
            "--host",
            "127.0.0.1:6789",
        ],
    ] {
        let out = run_lyrel(home.path(), &args);
        assert_eq!(out.status.code(), Some(2), "args {args:?}: {out:?}");
        let body = parse_json_stdout(&out);
        assert_eq!(body["error"]["code"], "TARGET_AMBIGUOUS");
    }

    // Unknown subcommand must exit 2.
    let bad = run_lyrel(home.path(), &["no-such-command"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn hooks_fast_path_is_fail_open_and_silent() {
    let home = TempDir::new().unwrap();

    // Missing env vars, bad event, unreachable daemon URL -> always exit 0 silently.
    for args in [
        vec!["hooks", "claude", "working"],
        vec!["hooks", "codex", "not-a-real-event"],
        vec!["hooks"],
        vec!["--hook", "--event", "idle"],
    ] {
        let mut cmd = Command::new(BIN);
        cmd.args(&args)
            .env("LYREL_HOME", home.path())
            .env("LYREL_TERMINAL_ID", "term-1")
            .env("LYREL_ACTIVITY_TOKEN", "tok-1")
            .env(
                "LYREL_TERMINAL_ACTIVITY_URL",
                "http://127.0.0.1:1/api/terminal-activity",
            )
            .stdin(Stdio::null());
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "hook args {args:?} failed");
        assert!(out.stdout.is_empty(), "hook stdout must be empty");
        assert!(out.stderr.is_empty(), "hook stderr must be empty");
    }
}

#[test]
fn speech_worker_role_answers_health_and_shutdown() {
    let home = TempDir::new().unwrap();
    let mut child: Child = Command::new(BIN)
        .args(["--speech-worker", "--home", home.path().to_str().unwrap()])
        .env("LYREL_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lyrel --speech-worker");

    let stdin = child.stdin.as_mut().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    writeln!(stdin, r#"{{"type":"health","id":"h1"}}"#).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let resp: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(resp["status"], "ok");
    assert_eq!(resp["id"], "h1");

    writeln!(stdin, r#"{{"type":"shutdown","id":"s1"}}"#).unwrap();
    stdin.flush().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
}

#[test]
fn terminal_worker_role_rejects_bad_usage_cleanly() {
    let home = TempDir::new().unwrap();
    let out = run_lyrel(home.path(), &["--terminal-worker"]);
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--launch") || stderr.contains("--serve"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn per_host_keys_isolated_atomic_legacy_readonly_and_file_guard_refused() {
    let home = TempDir::new().unwrap();

    // Create two distinct per-host keys.
    let k1 = load_or_create_host_keypair(home.path(), "http://127.0.0.1:6789").unwrap();
    let k1_again = load_or_create_host_keypair(home.path(), "127.0.0.1:6789/").unwrap();
    let k2 = load_or_create_host_keypair(home.path(), "http://127.0.0.1:6790").unwrap();
    assert_eq!(k1.public_key_b64, k1_again.public_key_b64);
    assert_ne!(k1.public_key_b64, k2.public_key_b64);

    let p1 = host_key_path(home.path(), &k1.target);
    assert!(p1.starts_with(home.path().join("client-keypair.json.hosts")));
    assert!(p1.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&p1).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "per-host keypair must have 0600 mode");
    }

    // Verify daemon file_guard and file_transfer hard-refuse client-keypair.json* even for owner.
    let guard = DaemonStateGuard::new(home.path().to_path_buf());
    let rel_host_key = p1
        .strip_prefix(home.path())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(guard.is_refused(home.path(), Some(&rel_host_key), true));
    assert!(guard.is_refused(home.path(), Some("client-keypair.json.hosts"), true));
    assert!(guard.is_refused(home.path(), Some("client-keypair.json"), true));

    let transfer = FileTransferStore::new(home.path().to_path_buf(), guard.clone());
    assert!(transfer.issue_download_token(&p1).is_err());

    // Legacy single-file fallback is strictly read-only (never mutated or deleted).
    let legacy_home = TempDir::new().unwrap();
    let legacy_file = legacy_key_path(legacy_home.path());
    let seed_b64 = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
    let legacy_seed = [1u8; 32];
    let expected_pub = lyrel_crypto::device_auth::ed25519_public_key_b64(&legacy_seed);
    let legacy_json = format!(r#"{{"seedB64":"{seed_b64}","publicKeyB64":"{expected_pub}"}}"#);
    fs::write(&legacy_file, &legacy_json).unwrap();

    let loaded =
        load_or_create_host_keypair(legacy_home.path(), "http://example.com:6789").unwrap();
    assert_eq!(loaded.public_key_b64, expected_pub);
    assert_eq!(fs::read_to_string(&legacy_file).unwrap(), legacy_json);
    assert!(
        !legacy_home
            .path()
            .join("client-keypair.json.hosts")
            .exists()
    );
}

#[test]
fn daemon_lifecycle_shortcuts_web_dir_and_not_running_exit_code_4() {
    let home = TempDir::new().unwrap();
    let web_dir = TempDir::new().unwrap();
    fs::write(
        web_dir.path().join("index.html"),
        "<html><body>LYREL-SPA-OK</body></html>",
    )
    .unwrap();

    // stop/reload when daemon is not running -> exit code 4.
    let stop_idle = run_lyrel(home.path(), &["--json", "daemon", "stop"]);
    assert_eq!(stop_idle.status.code(), Some(4));
    let reload_idle = run_lyrel(home.path(), &["--json", "reload"]);
    assert_eq!(reload_idle.status.code(), Some(4));

    // status when stopped reports running: false without ANSI.
    let status_idle = run_lyrel(home.path(), &["--json", "status"]);
    assert_eq!(status_idle.status.code(), Some(0));
    let s = parse_json_stdout(&status_idle);
    assert_eq!(s["running"], false);

    // Start via top-level shortcut with dynamic port 0 and --web-dir.
    let start_out = run_lyrel(
        home.path(),
        &[
            "--json",
            "start",
            "--listen",
            "127.0.0.1:0",
            "--web-dir",
            web_dir.path().to_str().unwrap(),
        ],
    );
    assert_eq!(
        start_out.status.code(),
        Some(0),
        "start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&start_out.stdout),
        String::from_utf8_lossy(&start_out.stderr)
    );
    let started = parse_json_stdout(&start_out);
    assert_eq!(started["running"], true);
    let listen = started["listen"].as_str().unwrap().to_owned();
    let worker_pid_1 = started["workerPid"].as_u64().unwrap();

    // Serve SPA from --web-dir and verify /healthz.
    let (head, body) = http_get(&listen, "/");
    assert!(head.starts_with("HTTP/1.1 200"), "unexpected head: {head}");
    assert!(body.contains("LYREL-SPA-OK"), "unexpected body: {body}");
    let (hhead, hbody) = http_get(&listen, "/healthz");
    assert!(
        hhead.starts_with("HTTP/1.1 200"),
        "unexpected health head: {hhead}"
    );
    let health: Value = serde_json::from_str(&hbody).unwrap();
    assert_eq!(health["serverId"], started["serverId"]);

    // Reload via top-level shortcut rotates worker PID while keeping supervisor PID.
    let reload_out = run_lyrel(home.path(), &["--json", "reload"]);
    assert_eq!(reload_out.status.code(), Some(0));
    let reloaded = parse_json_stdout(&reload_out);
    let worker_pid_2 = reloaded["workerPid"].as_u64().unwrap();
    assert_ne!(worker_pid_1, worker_pid_2);

    // Pair via top-level shortcut issues a real invitation token.
    let pair_out = run_lyrel(home.path(), &["--json", "pair", "--no-relay"]);
    assert_eq!(
        pair_out.status.code(),
        Some(0),
        "pair failed: stdout={} stderr={}",
        String::from_utf8_lossy(&pair_out.stdout),
        String::from_utf8_lossy(&pair_out.stderr)
    );
    let paired = parse_json_stdout(&pair_out);
    assert!(paired["invitationId"].as_str().unwrap().starts_with("inv_"));
    assert!(!paired["token"].as_str().unwrap().is_empty());

    // Restart via top-level shortcut.
    let restart_out = run_lyrel(
        home.path(),
        &["--json", "restart", "--listen", "127.0.0.1:0"],
    );
    assert_eq!(restart_out.status.code(), Some(0));
    let restarted = parse_json_stdout(&restart_out);
    assert_eq!(restarted["running"], true);

    // Stop cleanly and confirm pid lock is removed.
    let stop_out = run_lyrel(home.path(), &["--json", "daemon", "stop"]);
    assert_eq!(stop_out.status.code(), Some(0));
    wait_for_pid_lock_gone(home.path(), Duration::from_secs(5));
}

#[test]
fn daemon_config_crud_and_set_password_non_tty() {
    let home = TempDir::new().unwrap();

    // Missing key -> exit code 4.
    let missing = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "get", "daemon.missing"],
    );
    assert_eq!(missing.status.code(), Some(4));

    // Set typed values and preserve sibling keys.
    let set1 = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "set", "daemon.port", "6791"],
    );
    assert_eq!(set1.status.code(), Some(0));
    let set2 = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "set", "custom.flag", "true"],
    );
    assert_eq!(set2.status.code(), Some(0));

    let get1 = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "get", "daemon.port"],
    );
    assert_eq!(get1.status.code(), Some(0));
    let g = parse_json_stdout(&get1);
    assert_eq!(g["value"], 6791);

    let unset1 = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "unset", "daemon.port"],
    );
    assert_eq!(unset1.status.code(), Some(0));
    let get_after = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "get", "daemon.port"],
    );
    assert_eq!(get_after.status.code(), Some(4));
    let get_sibling = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "get", "custom.flag"],
    );
    assert_eq!(get_sibling.status.code(), Some(0));
    assert_eq!(parse_json_stdout(&get_sibling)["value"], true);

    // Invalid empty segment path -> exit code 2.
    let bad_path = run_lyrel(
        home.path(),
        &["--json", "daemon", "config", "set", "a..b", "1"],
    );
    assert_eq!(bad_path.status.code(), Some(2));

    // set-password in non-TTY with empty stdin fails fast with exit code 2 (never blocks).
    let no_pw = run_lyrel(home.path(), &["--json", "daemon", "set-password"]);
    assert_eq!(no_pw.status.code(), Some(2));

    // set-password with --password-stdin persists host-password.json and --remove clears it.
    let set_pw = run_lyrel_with_stdin(
        home.path(),
        &["--json", "daemon", "set-password", "--password-stdin"],
        "super-secret-pw\n",
    );
    assert_eq!(
        set_pw.status.code(),
        Some(0),
        "set-password failed: stdout={} stderr={}",
        String::from_utf8_lossy(&set_pw.stdout),
        String::from_utf8_lossy(&set_pw.stderr)
    );
    assert_eq!(parse_json_stdout(&set_pw)["passwordSet"], true);
    let pw_file: Value =
        serde_json::from_slice(&fs::read(home.path().join("host-password.json")).unwrap()).unwrap();
    assert!(pw_file["hash"].as_str().is_some());

    let rm_pw = run_lyrel(
        home.path(),
        &["--json", "daemon", "set-password", "--remove"],
    );
    assert_eq!(rm_pw.status.code(), Some(0));
    assert_eq!(parse_json_stdout(&rm_pw)["passwordSet"], false);
}

#[test]
fn default_no_args_and_no_relay_run_onboard_without_blocking() {
    let home = TempDir::new().unwrap();

    // Run `lyrel --json --no-relay` with ephemeral listen port in config so we never touch 6789.
    let _ = run_lyrel(
        home.path(),
        &["daemon", "config", "set", "daemon.listen", "127.0.0.1:0"],
    );
    let out = run_lyrel(home.path(), &["--json", "--no-relay"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "onboard default failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = parse_json_stdout(&out);
    assert_eq!(body["mode"], "onboard");
    assert_eq!(body["relayRequested"], false);
    assert_eq!(body["daemon"]["running"], true);
    assert!(
        body["pairing"]["invitationId"]
            .as_str()
            .unwrap()
            .starts_with("inv_")
    );
    assert!(
        body["cliKeypairPath"]
            .as_str()
            .unwrap()
            .contains("client-keypair.json.hosts")
    );

    let _lock = wait_for_ready_lock(home.path(), Duration::from_secs(5));
    stop_daemon_best_effort(home.path());
}

#[test]
fn daemon_flag_role_runs_supervisor_directly() {
    let home = TempDir::new().unwrap();
    let mut child = Command::new(BIN)
        .args([
            "--daemon",
            "--home",
            home.path().to_str().unwrap(),
            "--listen",
            "127.0.0.1:0",
        ])
        .env("LYREL_HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lyrel --daemon");

    let lock = wait_for_ready_lock(home.path(), Duration::from_secs(10));
    let (head, body) = http_get(lock.listen.as_deref().unwrap(), "/healthz");
    assert!(head.starts_with("HTTP/1.1 200"));
    assert!(body.contains(lock.server_id.as_deref().unwrap()));

    stop_daemon_best_effort(home.path());
    let status = child.wait().unwrap();
    assert!(status.success(), "supervisor exited with {status:?}");
}
