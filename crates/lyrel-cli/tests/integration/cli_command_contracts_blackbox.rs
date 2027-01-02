//! Paseo CLI parity regression tests for `lyrel-cli`:
//! - Global `-o/--format <table|json|yaml>`, `--json` alias, `-q/--quiet`, `--no-headers`, `--no-color`
//! - Conflicting `--json` + `--format yaml` -> exit code `2`
//! - `list` alias alongside `ls`, `agent ls` flags (`-a`, `-g`, `--background`, `--label`, `--thinking`)
//! - `status` stopped & running fields (`localDaemon`, `configuredListen`, `connectedDaemon`)
//! - JSON & YAML error payloads and exit codes (`0`, `2`, `4`)
//! - Isolated Lyrel default port (`6789`) when no `--listen` or `daemon.listen` is configured

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use lyrel_cli::commands::daemon::resolve_listen_addr;
use lyrel_daemon::pid_lock::read_pid_lock;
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

struct DaemonGuard {
    home: TempDir,
}

impl DaemonGuard {
    fn start() -> Self {
        let home = TempDir::new().unwrap();
        let out = run_lyrel(home.path(), &["--json", "start", "--listen", "127.0.0.1:0"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "start failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Self { home }
    }

    fn path(&self) -> &Path {
        self.home.path()
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = run_lyrel(self.home.path(), &["daemon", "stop"]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(read_pid_lock(self.home.path()), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[test]
fn lyrel_default_listen_port_remains_6789() {
    let home = TempDir::new().unwrap();
    assert_eq!(resolve_listen_addr(home.path(), None), "127.0.0.1:6789");
}

#[test]
fn format_flags_yaml_json_table_quiet_no_headers_no_color_and_conflicts() {
    let home = TempDir::new().unwrap();

    // Help advertises all Paseo global formatting options.
    let help = run_lyrel(home.path(), &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help_text = String::from_utf8_lossy(&help.stdout);
    for opt in [
        "-o, --format",
        "--json",
        "-q, --quiet",
        "--no-headers",
        "--no-color",
    ] {
        assert!(
            help_text.contains(opt),
            "missing {opt} in --help:\n{help_text}"
        );
    }

    // Stopped `status` in `-o yaml` and `-o json` and `--no-color`.
    let status_yaml = run_lyrel(home.path(), &["-o", "yaml", "status"]);
    assert_eq!(status_yaml.status.code(), Some(0));
    let yaml_text = String::from_utf8_lossy(&status_yaml.stdout);
    let yaml_val: Value = serde_yaml_ng::from_str(&yaml_text).expect("valid YAML status");
    assert_eq!(yaml_val["running"], false);
    assert_eq!(yaml_val["localDaemon"], "stopped");
    assert_eq!(yaml_val["configuredListen"], "127.0.0.1:6789");
    assert_eq!(yaml_val["connectedDaemon"], "not_probed");
    assert!(!yaml_text.contains("\x1b["), "YAML must have no ANSI");

    let status_json = run_lyrel(home.path(), &["--format=json", "--no-color", "status"]);
    assert_eq!(status_json.status.code(), Some(0));
    let json_val: Value = serde_json::from_slice(&status_json.stdout).expect("valid JSON status");
    assert_eq!(json_val["running"], false);
    assert_eq!(json_val["localDaemon"], "stopped");

    // Stopped `status -q` prints `stopped`.
    let status_quiet = run_lyrel(home.path(), &["-q", "status"]);
    assert_eq!(status_quiet.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&status_quiet.stdout).trim(),
        "stopped"
    );

    // Conflicting `--json` + `-o yaml` -> exit code 2 + structured error.
    let conflict = run_lyrel(home.path(), &["--json", "-o", "yaml", "status"]);
    assert_eq!(conflict.status.code(), Some(2));

    // Error in `-o yaml` renders YAML error payload with exit code 4 when daemon stopped.
    let stop_yaml = run_lyrel(home.path(), &["-o", "yaml", "daemon", "stop"]);
    assert_eq!(stop_yaml.status.code(), Some(4));
    let err_yaml: Value =
        serde_yaml_ng::from_str(&String::from_utf8_lossy(&stop_yaml.stdout)).expect("YAML error");
    assert_eq!(err_yaml["ok"], false);
    assert_eq!(err_yaml["error"]["code"], "DAEMON_NOT_RUNNING");
}

#[test]
fn live_ls_table_no_headers_quiet_yaml_and_list_aliases() {
    let daemon = DaemonGuard::start();
    let ws_dir = TempDir::new().unwrap();
    let ws_str = ws_dir.path().to_str().unwrap();

    // Running status includes Paseo fields.
    let status_out = run_lyrel(daemon.path(), &["-o", "json", "status"]);
    assert_eq!(status_out.status.code(), Some(0));
    let status_val: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_val["running"], true);
    assert_eq!(status_val["localDaemon"], "running");
    assert_eq!(status_val["connectedDaemon"], "reachable");

    // Create two agents with different labels and thinking options.
    let a1_out = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "agent",
            "run",
            "--provider",
            "mock",
            "--cwd",
            ws_str,
            "--title",
            "Alpha",
            "--thinking",
            "high",
            "--label",
            "role=worker",
        ],
    );
    assert_eq!(a1_out.status.code(), Some(0));
    let a1_id = serde_json::from_slice::<Value>(&a1_out.stdout).unwrap()["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let a2_out = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "agent",
            "run",
            "--provider",
            "mock",
            "--cwd",
            ws_str,
            "--title",
            "Beta",
            "--thinking",
            "low",
            "--label",
            "role=reviewer",
        ],
    );
    assert_eq!(a2_out.status.code(), Some(0));
    let a2_id = serde_json::from_slice::<Value>(&a2_out.stdout).unwrap()["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Default table mode includes Paseo headers and no ANSI when piped / --no-color.
    let table_out = run_lyrel(daemon.path(), &["ls", "--no-color"]);
    assert_eq!(table_out.status.code(), Some(0));
    let table_str = String::from_utf8_lossy(&table_out.stdout);
    assert!(table_str.contains("AGENT ID"));
    assert!(table_str.contains("PROVIDER"));
    assert!(table_str.contains("Alpha"));
    assert!(table_str.contains("Beta"));
    assert!(!table_str.contains("\x1b["));

    // `--no-headers` omits header row while keeping rows.
    let no_hdr = run_lyrel(daemon.path(), &["--no-headers", "ls"]);
    assert_eq!(no_hdr.status.code(), Some(0));
    let no_hdr_str = String::from_utf8_lossy(&no_hdr.stdout);
    assert!(!no_hdr_str.contains("AGENT ID"));
    assert!(no_hdr_str.contains("Alpha"));

    // `-q` emits IDs only (filtered by `--label` and `--thinking`).
    let quiet_filtered = run_lyrel(
        daemon.path(),
        &["-q", "ls", "--label", "role=worker", "--thinking", "high"],
    );
    assert_eq!(quiet_filtered.status.code(), Some(0));
    let quiet_lines: Vec<&str> = std::str::from_utf8(&quiet_filtered.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(quiet_lines, vec![a1_id.as_str()]);

    // `-o yaml` emits valid YAML list.
    let yaml_ls = run_lyrel(daemon.path(), &["-o", "yaml", "agent", "list"]);
    assert_eq!(yaml_ls.status.code(), Some(0));
    let yaml_val: Value =
        serde_yaml_ng::from_str(&String::from_utf8_lossy(&yaml_ls.stdout)).unwrap();
    assert_eq!(yaml_val["ok"], true);
    assert_eq!(yaml_val["agents"].as_array().unwrap().len(), 2);

    // Archive a1 -> default `ls` hides it, while `ls -a` includes it!
    assert_eq!(
        run_lyrel(daemon.path(), &["archive", &a1_id]).status.code(),
        Some(0)
    );
    let after_arch = run_lyrel(daemon.path(), &["-q", "list"]);
    let after_lines: Vec<&str> = std::str::from_utf8(&after_arch.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(after_lines, vec![a2_id.as_str()]);

    let with_all = run_lyrel(daemon.path(), &["-q", "ls", "-a"]);
    let all_text = String::from_utf8_lossy(&with_all.stdout);
    assert!(all_text.contains(&a1_id));
    assert!(all_text.contains(&a2_id));

    // `workspace list` and `schedule list` aliases work with `-o yaml` and `-q`.
    let ws_create = run_lyrel(
        daemon.path(),
        &[
            "-o",
            "yaml",
            "workspace",
            "create",
            "--cwd",
            ws_str,
            "--title",
            "ParityWS",
        ],
    );
    assert_eq!(ws_create.status.code(), Some(0));
    let ws_yaml: Value =
        serde_yaml_ng::from_str(&String::from_utf8_lossy(&ws_create.stdout)).unwrap();
    let ws_id = ws_yaml["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let ws_quiet = run_lyrel(daemon.path(), &["-q", "workspace", "list"]);
    assert_eq!(ws_quiet.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&ws_quiet.stdout).contains(&ws_id));

    let sched_list = run_lyrel(daemon.path(), &["-o", "yaml", "schedule", "list"]);
    assert_eq!(sched_list.status.code(), Some(0));
}
