use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use lyrel_terminal_worker::client::{IncomingFrame, WorkerClient};
use lyrel_terminal_worker::framing::ControlMessage;
use lyrel_terminal_worker::launcher::worker_log_path;
use lyrel_terminal_worker::records::{
    active_record_path, closing_from_active, closing_record_path, read_active_record,
    read_closing_record, write_closing_record,
};
use lyrel_terminal_worker::{ERR_TERMINAL_WORKER_DRAINING, TERMINAL_WORKER_PROTOCOL_VERSION};

const WORKER_BIN: &str = env!("CARGO_BIN_EXE_lyrel-terminal-worker");

struct WorkerGuard {
    home: PathBuf,
    pid: u32,
    socket_path: String,
    secret: String,
    disarmed: bool,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Ok((mut c, _)) = WorkerClient::connect_and_hello(
            &self.socket_path,
            &self.secret,
            TERMINAL_WORKER_PROTOCOL_VERSION,
            Duration::from_secs(2),
        ) {
            let _ = c.shutdown(Some("test_cleanup"));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while lyrel_terminal_worker::records::is_pid_running(self.pid) && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(25));
        }
        let _ = fs::remove_file(active_record_path(&self.home, self.pid));
    }
}

fn wait_for_active_record(home: &Path, pid: u32) -> lyrel_terminal_worker::records::WorkerRecord {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let last_err = match read_active_record(home, pid) {
            Ok(Some(rec)) => return rec,
            Ok(None) => "file missing".to_owned(),
            Err(err) => err.to_string(),
        };
        assert!(
            Instant::now() < deadline,
            "timed out waiting for active record for pid {pid} at {:?}: {last_err}",
            active_record_path(home, pid)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_exit(pid: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while lyrel_terminal_worker::records::is_pid_running(pid) {
        assert!(
            Instant::now() < deadline,
            "worker pid {pid} did not exit within {timeout:?}"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn launch_via_cli(home: &Path, extra_args: &[&str]) -> (u32, String) {
    let mut cmd = Command::new(WORKER_BIN);
    cmd.arg("--launch")
        .arg("--home")
        .arg(home)
        .args(extra_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = cmd.output().expect("run --launch");
    assert!(
        output.status.success(),
        "--launch failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse launcher JSON");
    let pid = parsed["pid"].as_u64().expect("pid u64") as u32;
    let socket_path = parsed["socketPath"]
        .as_str()
        .expect("socketPath string")
        .to_owned();
    (pid, socket_path)
}

fn shell_echo_command(marker: &str) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        (
            "cmd.exe".to_owned(),
            vec!["/K".to_owned(), format!("echo {marker}")],
        )
    }
    #[cfg(not(windows))]
    {
        (
            "/bin/sh".to_owned(),
            vec!["-c".to_owned(), format!("echo {marker}; exec /bin/sh")],
        )
    }
}

fn send_shell_line(client: &mut WorkerClient, slot: u32, line: &str) {
    #[cfg(windows)]
    let bytes = format!("{line}\r\n");
    #[cfg(not(windows))]
    let bytes = format!("{line}\n");
    client
        .send_pty_input(slot, bytes.as_bytes())
        .expect("send pty input");
}

fn wait_for_pty_output(
    client: &mut WorkerClient,
    slot: u32,
    needle: &str,
    timeout: Duration,
) -> u64 {
    client
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("set timeout");
    let deadline = Instant::now() + timeout;
    let mut collected = String::new();
    let mut last_rev = 0u64;
    while Instant::now() < deadline {
        match client.read_next() {
            Ok(IncomingFrame::Pty(frame)) if frame.terminal_slot == slot => {
                assert!(
                    frame.revision > last_rev,
                    "PTY revision must be strictly monotonic: {} <= {last_rev}",
                    frame.revision
                );
                last_rev = frame.revision;
                collected.push_str(&String::from_utf8_lossy(&frame.data));
                if collected.contains(needle) {
                    return last_rev;
                }
            }
            Ok(_) => continue,
            Err(_) => continue,
        }
    }
    panic!("timed out waiting for PTY marker {needle:?}; collected={collected:?}");
}

#[test]
fn detached_worker_survives_parent_controller_kill_and_reconnects_to_live_pty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("lyrel-home");

    let (pid, socket_path) = launch_via_cli(&home, &[]);
    let rec = wait_for_active_record(&home, pid);
    assert_eq!(rec.socket_path, socket_path);
    assert!(rec.runtime.copied, "self-copy runtime.copied must be true");
    assert!(
        worker_log_path(&home).exists(),
        "stderr log file should be created under $LYREL_HOME"
    );

    let mut guard = WorkerGuard {
        home: home.clone(),
        pid,
        socket_path: socket_path.clone(),
        secret: rec.secret.clone(),
        disarmed: false,
    };

    // Place a physically separated closing record to confirm worker never touches or overwrites it.
    let closing = closing_from_active(&rec, "external_unconfirmed");
    write_closing_record(&home, &closing).expect("write closing marker");
    let closing_path = closing_record_path(&home, &rec.record_id).unwrap();
    assert!(closing_path.exists());

    // Spawn a separate parent-controller subprocess that connects and creates a live PTY,
    // wait until it confirms the terminal is live, then force-kill it abruptly.
    let mut parent_controller = {
        #[cfg(windows)]
        {
            Command::new("ping.exe")
                .args(["-n", "60", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn simulated parent controller")
        }
        #[cfg(not(windows))]
        {
            Command::new("sleep")
                .arg("60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn simulated parent controller")
        }
    };

    let (mut client1, ack1) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect controller 1");
    assert_eq!(ack1.pid, pid);

    let (shell_cmd, shell_args) = shell_echo_command("BOOT_OK_MARKER");
    client1
        .send_control(&ControlMessage::CreateTerminal {
            terminal_id: Some("term-survive".to_owned()),
            command: Some(shell_cmd),
            args: shell_args,
            cwd: None,
            env: Default::default(),
            cols: 80,
            rows: 24,
            title: Some("Initial".to_owned()),
        })
        .expect("send createTerminal");

    let mut early_pty = Vec::new();
    let created = loop {
        match client1.read_next().expect("read create result") {
            IncomingFrame::Control(ControlMessage::CreateTerminalResult { terminal }) => {
                break terminal;
            }
            IncomingFrame::Pty(frame) => {
                early_pty.push(frame);
                continue;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    };
    assert_eq!(created.terminal_id, "term-survive");
    assert!(created.alive);

    let mut early_collected = String::new();
    let mut early_rev = 0u64;
    for frame in early_pty {
        if frame.terminal_slot == created.terminal_slot {
            assert!(
                frame.revision > early_rev,
                "PTY revision must be strictly monotonic: {} <= {early_rev}",
                frame.revision
            );
            early_rev = frame.revision;
            early_collected.push_str(&String::from_utf8_lossy(&frame.data));
        }
    }
    let rev1 = if early_collected.contains("BOOT_OK_MARKER") {
        early_rev
    } else {
        wait_for_pty_output(
            &mut client1,
            created.terminal_slot,
            "BOOT_OK_MARKER",
            Duration::from_secs(10),
        )
    };
    assert!(rev1 >= 1);

    // Abruptly kill simulated parent controller and drop client 1 without shutdown.
    let _ = parent_controller.kill();
    let _ = parent_controller.wait();
    drop(client1);

    // Confirm detached worker process is still alive.
    thread::sleep(Duration::from_millis(200));
    assert!(
        lyrel_terminal_worker::records::is_pid_running(pid),
        "detached worker must survive controller kill"
    );

    // Reconnect from a brand-new controller using `<pid>.json` credentials.
    let rec2 = read_active_record(&home, pid)
        .expect("read record")
        .expect("record still exists");
    let (mut client2, _) = WorkerClient::connect_and_hello(
        &rec2.socket_path,
        &rec2.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("reconnect controller 2");

    let listed = client2.list_terminals().expect("list after reconnect");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].terminal_id, "term-survive");
    assert!(listed[0].alive);

    // Attach and interact with the surviving PTY over `0x02` raw binary frames.
    client2
        .send_control(&ControlMessage::AttachTerminal {
            terminal_id: "term-survive".to_owned(),
        })
        .expect("attach");
    loop {
        match client2.read_next().expect("attach result") {
            IncomingFrame::Control(ControlMessage::AttachTerminalResult { terminal, .. }) => {
                assert_eq!(terminal.terminal_id, "term-survive");
                break;
            }
            IncomingFrame::Pty(_) => continue,
            other => panic!("unexpected frame on attach: {other:?}"),
        }
    }

    send_shell_line(
        &mut client2,
        created.terminal_slot,
        "echo SURVIVED_RECONNECT_OK",
    );
    let rev2 = wait_for_pty_output(
        &mut client2,
        created.terminal_slot,
        "SURVIVED_RECONNECT_OK",
        Duration::from_secs(10),
    );
    assert!(rev2 >= 1);

    // Frozen `setTitle` updates terminal title cleanly.
    let new_title = client2
        .set_title("term-survive", "Renamed")
        .expect("setTitle");
    assert_eq!(new_title, "Renamed");

    // Closing record must remain untouched after all worker writes.
    let closing_after = read_closing_record(&home, &rec.record_id)
        .expect("read closing")
        .expect("closing marker must survive");
    assert_eq!(closing_after.reason, "external_unconfirmed");

    // Graceful shutdown removes `<pid>.json` but leaves `closing-<recordId>.json` untouched.
    client2.shutdown(Some("test_complete")).expect("shutdown");
    wait_for_exit(pid, Duration::from_secs(5));
    guard.disarmed = true;

    assert!(read_active_record(&home, pid).unwrap().is_none());
    assert!(
        read_closing_record(&home, &rec.record_id)
            .unwrap()
            .is_some()
    );
}

#[test]
fn self_copy_does_not_lock_original_source_executable() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("lyrel-home");
    let orig_dir = tmp.path().join("orig-install");
    fs::create_dir_all(&orig_dir).unwrap();

    let exe_name = std::path::Path::new(WORKER_BIN)
        .file_name()
        .expect("bin filename");
    let orig_exe = orig_dir.join(exe_name);
    fs::copy(WORKER_BIN, &orig_exe).expect("copy worker bin to fake install dir");

    let (pid, socket_path) = launch_via_cli(&home, &["--source-exe", &orig_exe.to_string_lossy()]);
    let rec = wait_for_active_record(&home, pid);
    let mut guard = WorkerGuard {
        home: home.clone(),
        pid,
        socket_path: socket_path.clone(),
        secret: rec.secret.clone(),
        disarmed: false,
    };

    // Removing the original executable succeeds even while the worker is alive (crucial on Windows!).
    fs::remove_file(&orig_exe)
        .expect("original exe must NOT be locked by running self-copied worker");
    assert!(!orig_exe.exists());
    assert!(lyrel_terminal_worker::records::is_pid_running(pid));

    let (mut client, _) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect to copied worker");
    assert!(client.list_terminals().unwrap().is_empty());
    client.shutdown(Some("done")).unwrap();
    wait_for_exit(pid, Duration::from_secs(5));
    guard.disarmed = true;
}

#[test]
fn draining_previous_worker_rejects_new_terminal_creation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("lyrel-home");

    let (pid, socket_path) = launch_via_cli(&home, &["--draining"]);
    let rec = wait_for_active_record(&home, pid);
    let mut guard = WorkerGuard {
        home: home.clone(),
        pid,
        socket_path: socket_path.clone(),
        secret: rec.secret.clone(),
        disarmed: false,
    };

    let (mut client, _) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect draining worker");

    client
        .send_control(&ControlMessage::CreateTerminal {
            terminal_id: Some("should-fail".to_owned()),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            cols: 80,
            rows: 24,
            title: None,
        })
        .expect("send createTerminal");

    match client.read_next().expect("read reply") {
        IncomingFrame::Control(ControlMessage::Error { code, .. }) => {
            assert_eq!(code, ERR_TERMINAL_WORKER_DRAINING);
        }
        other => panic!("expected draining error, got {other:?}"),
    }

    client.shutdown(Some("drain_test_done")).unwrap();
    wait_for_exit(pid, Duration::from_secs(5));
    guard.disarmed = true;
}

#[test]
fn orphan_worker_self_exits_on_first_connect_timeout_and_missing_record() {
    // 1. First-connect timeout.
    let tmp1 = tempfile::tempdir().expect("tempdir1");
    let home1 = tmp1.path().join("home1");
    let (pid1, _) = launch_via_cli(
        &home1,
        &[
            "--first-connect-timeout-ms",
            "250",
            "--orphan-sweep-ms",
            "50",
        ],
    );
    let _ = wait_for_active_record(&home1, pid1);
    wait_for_exit(pid1, Duration::from_secs(5));
    assert!(read_active_record(&home1, pid1).unwrap().is_none());

    // 2. Record file disappearance causes self-exit.
    let tmp2 = tempfile::tempdir().expect("tempdir2");
    let home2 = tmp2.path().join("home2");
    let (pid2, socket_path2) = launch_via_cli(
        &home2,
        &[
            "--first-connect-timeout-ms",
            "30000",
            "--orphan-sweep-ms",
            "50",
        ],
    );
    let rec2 = wait_for_active_record(&home2, pid2);
    let (_client, _) = WorkerClient::connect_and_hello(
        &socket_path2,
        &rec2.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect worker 2");
    fs::remove_file(active_record_path(&home2, pid2)).expect("delete record file");
    wait_for_exit(pid2, Duration::from_secs(5));

    // 3. Last controller disconnects with zero live terminals -> orphan self-exit.
    let tmp3 = tempfile::tempdir().expect("tempdir3");
    let home3 = tmp3.path().join("home3");
    let (pid3, socket_path3) = launch_via_cli(
        &home3,
        &[
            "--first-connect-timeout-ms",
            "30000",
            "--orphan-sweep-ms",
            "50",
        ],
    );
    let rec3 = wait_for_active_record(&home3, pid3);
    let (mut client3, _) = WorkerClient::connect_and_hello(
        &socket_path3,
        &rec3.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect worker 3");
    assert!(client3.list_terminals().unwrap().is_empty());
    drop(client3);
    wait_for_exit(pid3, Duration::from_secs(5));
    assert!(read_active_record(&home3, pid3).unwrap().is_none());
}
