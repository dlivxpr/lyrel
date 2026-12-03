//! End-to-end OSC 7577 program resume protocol and TOML trust rules through
//! real `lyrel-server --daemon` processes and real PTYs.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::client::PaneClient;
use lyrel_core::core::program_resume::{RESUME_RULES_FILENAME, StoredResumeRecord};
use lyrel_core::daemon::protocol::{
    ClientMsg, DaemonMsg, DaemonVersion, FEATURE_PROGRAM_RESUME, RestoreFrom, ShellSpec, WinSize,
};
use lyrel_core::daemon::transport;

const READY_WITHIN: Duration = Duration::from_secs(30);
const STREAM_WITHIN: Duration = Duration::from_secs(20);
const STOP_WITHIN: Duration = Duration::from_secs(30);

struct Instance {
    dir: tempfile::TempDir,
}

impl Instance {
    fn new() -> Self {
        Self {
            dir: tempfile::TempDir::new().unwrap(),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn endpoint(&self) -> PathBuf {
        #[cfg(unix)]
        let name = "daemon.sock";
        #[cfg(windows)]
        let name = "daemon.port";
        self.dir.path().join(name)
    }

    fn panes(&self) -> PaneClient {
        PaneClient::at(self.endpoint())
    }

    fn write_rules(&self, toml: &str) {
        std::fs::write(self.dir.path().join(RESUME_RULES_FILENAME), toml).unwrap();
    }

    fn resume_record_path(&self, pane_id: u64) -> PathBuf {
        self.dir
            .path()
            .join("resume")
            .join(format!("{pane_id}.json"))
    }

    fn read_resume_record(&self, pane_id: u64) -> Option<StoredResumeRecord> {
        let raw = std::fs::read(self.resume_record_path(pane_id)).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    fn start(&self) -> Running {
        self.start_with_extra_path(None)
    }

    fn start_with_extra_path(&self, extra_bin: Option<&Path>) -> Running {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-server"));
        cmd.arg("--daemon")
            .arg("--config-dir")
            .arg(self.path())
            .env("LYREL_DATA_DIR", self.path())
            .env("LYREL_CONTROL_SOCK", self.path().join("control.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(bin) = extra_bin {
            let current = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![bin.to_path_buf()];
            paths.extend(std::env::split_paths(&current));
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
        let child = cmd.spawn().expect("start lyrel-server --daemon");
        let running = Running {
            child,
            stopped: false,
        };
        let deadline = Instant::now() + READY_WITHIN;
        loop {
            if self.panes().version().is_ok() {
                return running;
            }
            assert!(
                Instant::now() < deadline,
                "the daemon did not open its pane endpoint within {READY_WITHIN:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&self, mut running: Running) {
        let mut stream =
            transport::connect_endpoint_at(&self.endpoint()).expect("connect to ask for shutdown");
        ClientMsg::Shutdown
            .encode(&mut stream)
            .expect("send Shutdown");
        stream.flush().ok();
        drop(stream);

        let deadline = Instant::now() + STOP_WITHIN;
        loop {
            match running.child.try_wait() {
                Ok(Some(_)) => {
                    running.stopped = true;
                    return;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => panic!("the daemon did not exit within {STOP_WITHIN:?}"),
                Err(e) => panic!("waiting for the daemon failed: {e}"),
            }
        }
    }

    fn spawn_pane(
        &self,
        cwd: Option<PathBuf>,
        shell: Option<ShellSpec>,
        restore: Option<RestoreFrom>,
    ) -> (u64, transport::Stream) {
        let mut stream =
            transport::connect_endpoint_at(&self.endpoint()).expect("connect to spawn");
        lyrel_core::daemon::protocol::negotiate_pane(&mut stream).expect("matching pane protocol");
        ClientMsg::Spawn {
            cwd,
            size: size(),
            shell,
            owner: None,
            workspace: None,
            restore,
            allow_remote_clipboard_write: false,
            await_claim: false,
        }
        .encode(&mut stream)
        .expect("send Spawn");
        let pane_id = match DaemonMsg::read(&mut stream) {
            Ok(DaemonMsg::Spawned { pane_id }) => pane_id,
            other => panic!("expected Spawned, got {other:?}"),
        };
        (pane_id, stream)
    }
}

struct Running {
    child: Child,
    stopped: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn size() -> WinSize {
    WinSize {
        cols: 120,
        rows: 30,
        cell_w: 8,
        cell_h: 16,
    }
}

fn node_exe() -> String {
    let out = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .expect("node must be available in PATH for OSC 7577 integration tests");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn interactive_shell() -> ShellSpec {
    #[cfg(windows)]
    {
        ShellSpec {
            program: "cmd.exe".to_owned(),
            args: vec!["/K".to_owned(), "echo SHELL_FALLBACK_ALIVE".to_owned()],
            args_are_lyrel_defaults: false,
        }
    }
    #[cfg(unix)]
    {
        ShellSpec {
            program: "/bin/sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                "echo SHELL_FALLBACK_ALIVE; sleep 5".to_owned(),
            ],
            args_are_lyrel_defaults: false,
        }
    }
}

fn read_until_contains(stream: &mut transport::Stream, needle: &str, timeout: Duration) -> String {
    let mut collected = Vec::new();
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let _ = stream.set_read_timeout(Some(remaining.min(Duration::from_millis(250))));
        match DaemonMsg::read(stream) {
            Ok(DaemonMsg::Snapshot(b)) | Ok(DaemonMsg::Output(b)) => {
                collected.extend_from_slice(&b);
                let text = String::from_utf8_lossy(&collected);
                if text.contains(needle) {
                    return text.into_owned();
                }
            }
            Ok(DaemonMsg::Exited { .. }) => break,
            Ok(_) => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&collected).into_owned()
}

/// Shared Node helper script that signs OSC 7577 using `LYREL_RESUME_TOKEN`
/// (or an overridden token for negative tests) and emits it on stdout.
fn write_osc_7577_helper_js(dir: &Path) -> PathBuf {
    let path = dir.join("osc7577_helper.mjs");
    let script = r#"
import { createHmac } from "node:crypto";

function u32be(n) {
  const b = Buffer.allocUnsafe(4);
  b.writeUInt32BE(n >>> 0, 0);
  return b;
}
function u64be(n) {
  const b = Buffer.allocUnsafe(8);
  b.writeBigUInt64BE(BigInt(n), 0);
  return b;
}
function emit(token, op, cwd, argv) {
  const pid = process.pid;
  const ts = Math.floor(Date.now() / 1000);
  const effectiveCwd = op === "set" && cwd ? cwd : undefined;
  const effectiveArgv = op === "set" ? argv : [];
  const h = createHmac("sha256", Buffer.from(token, "utf8"));
  h.update(Buffer.from("lyrel-osc-7577-v1\0", "utf8"));
  h.update(Buffer.from(op === "set" ? "set\0" : "clear\0", "utf8"));
  h.update(u32be(pid));
  h.update(u64be(ts));
  if (effectiveCwd !== undefined) {
    const cb = Buffer.from(effectiveCwd, "utf8");
    h.update(Buffer.from([1]));
    h.update(u32be(cb.length));
    h.update(cb);
  } else {
    h.update(Buffer.from([0]));
  }
  h.update(u32be(effectiveArgv.length));
  for (const a of effectiveArgv) {
    const ab = Buffer.from(a, "utf8");
    h.update(u32be(ab.length));
    h.update(ab);
  }
  const mac = h.digest("hex");
  const payload = op === "set"
    ? { v: 1, op: "set", argv: effectiveArgv, ...(effectiveCwd ? { cwd: effectiveCwd } : {}), pid, ts, mac }
    : { v: 1, op: "clear", pid, ts, mac };
  process.stdout.write(`\x1b]7577;${JSON.stringify(payload)}\x07`);
}

const mode = process.argv[2];
if (mode === "report") {
  const cwd = process.argv[3];
  const argv = JSON.parse(process.argv[4]);
  const token = process.argv[5] === "USE_ENV" ? process.env.LYREL_RESUME_TOKEN : process.argv[5];
  emit(token, "set", cwd, argv);
  process.stdout.write("REPORT_EMITTED_MARKER\n");
  setTimeout(() => {}, 10000);
} else if (mode === "report-then-clear") {
  const cwd = process.argv[3];
  const argv = JSON.parse(process.argv[4]);
  const token = process.env.LYREL_RESUME_TOKEN;
  emit(token, "set", cwd, argv);
  emit(token, "clear", undefined, []);
  process.stdout.write("CLEARED_EMITTED_MARKER\n");
  setTimeout(() => {}, 10000);
} else if (mode === "resumed") {
  const rest = process.argv.slice(3);
  process.stdout.write(`RESUMED_OK CWD=${process.cwd()} ARGS=${JSON.stringify(rest)}\n`);
  setTimeout(() => {}, 10000);
}
"#;
    std::fs::write(&path, script).unwrap();
    path
}

fn toml_escaped(path: &Path) -> String {
    path.display().to_string().replace('\\', "\\\\")
}

#[test]
fn osc_7577_resumes_trusted_program_drops_sensitive_arg_strips_output_and_enforces_one_shot() {
    assert!(
        DaemonVersion::current().has_feature(FEATURE_PROGRAM_RESUME),
        "daemon must advertise program-resume feature"
    );

    let inst = Instance::new();
    let project_dir = inst.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let helper = write_osc_7577_helper_js(inst.path());
    let node = node_exe();

    inst.write_rules(&format!(
        r#"
version = 1

[[rule]]
program = "node"
allowed_dirs = ["{}"]
default_arg_action = "keep"

[[rule.args]]
flag = "--api-key"
takes_value = true
action = "drop"
sensitive = true
"#,
        toml_escaped(&project_dir)
    ));

    let daemon1 = inst.start();
    let resume_argv = vec![
        node.clone(),
        helper.display().to_string(),
        "resumed".to_owned(),
        "arg with spaces".to_owned(),
        "--api-key".to_owned(),
        "super-secret-value-999".to_owned(),
    ];
    let (pane_id, mut stream1) = inst.spawn_pane(
        Some(project_dir.clone()),
        Some(ShellSpec {
            program: node.clone(),
            args: vec![
                helper.display().to_string(),
                "report".to_owned(),
                project_dir.display().to_string(),
                serde_json::to_string(&resume_argv).unwrap(),
                "USE_ENV".to_owned(),
            ],
            args_are_lyrel_defaults: false,
        }),
        None,
    );

    let out1 = read_until_contains(&mut stream1, "REPORT_EMITTED_MARKER", STREAM_WITHIN);
    assert!(
        out1.contains("REPORT_EMITTED_MARKER"),
        "expected report marker, got: {out1:?}"
    );
    assert!(
        !out1.contains("7577;"),
        "OSC 7577 sequence must be stripped from broadcast output: {out1:?}"
    );
    assert!(
        !out1.contains("super-secret-value-999"),
        "sensitive arguments in OSC 7577 must not leak into broadcast output: {out1:?}"
    );

    // Wait briefly for disk persistence to complete, then verify stored record has no token/MAC.
    let deadline = Instant::now() + Duration::from_secs(5);
    while inst.read_resume_record(pane_id).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let stored_raw =
        std::fs::read_to_string(inst.resume_record_path(pane_id)).expect("resume record persisted");
    assert!(
        !stored_raw.contains("\"mac\""),
        "persisted resume record must not store MAC"
    );
    let stored = inst.read_resume_record(pane_id).unwrap();
    assert!(!stored.attempted);

    drop(stream1);
    inst.stop(daemon1);

    // Restart daemon and restore predecessor pane -> resumed program runs!
    let daemon2 = inst.start();
    let (_new_id, mut stream2) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id,
            banner: Some("restored".to_owned()),
        }),
    );
    let out2 = read_until_contains(&mut stream2, "RESUMED_OK", STREAM_WITHIN);
    assert!(
        out2.contains("RESUMED_OK"),
        "trusted program should resume after restart, got: {out2:?}"
    );
    assert!(
        out2.contains("[\"arg with spaces\"]"),
        "argv boundaries must be preserved and --api-key dropped, got: {out2:?}"
    );
    assert!(
        !out2.contains("super-secret-value-999"),
        "dropped sensitive arg must not be passed to resumed process: {out2:?}"
    );
    drop(stream2);

    // Second restore of the same predecessor record must refuse (one-shot auto-attempt).
    let (_third_id, mut stream3) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id,
            banner: Some("restored-again".to_owned()),
        }),
    );
    let out3 = read_until_contains(&mut stream3, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(
        out3.contains("already attempted"),
        "second auto-attempt must explain refusal, got: {out3:?}"
    );
    assert!(
        out3.contains("SHELL_FALLBACK_ALIVE"),
        "refused second attempt must fall back to shell, got: {out3:?}"
    );
    drop(stream3);
    inst.stop(daemon2);
}

#[test]
fn osc_7577_clear_invalid_token_revoked_rule_missing_dir_incomplete_config_and_launch_failure() {
    let inst = Instance::new();
    let project_dir = inst.path().join("project");
    let removable_dir = inst.path().join("removable");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::create_dir_all(&removable_dir).unwrap();
    let helper = write_osc_7577_helper_js(inst.path());
    let node = node_exe();

    inst.write_rules(&format!(
        r#"
version = 1

[[rule]]
program = "node"
allowed_dirs = ["{}", "{}"]

[[rule]]
program = "definitely-nonexistent-resume-bin-xyz"
allowed_dirs = ["{}"]
"#,
        toml_escaped(&project_dir),
        toml_escaped(&removable_dir),
        toml_escaped(&project_dir),
    ));

    let daemon1 = inst.start();
    let resume_argv = vec![
        node.clone(),
        helper.display().to_string(),
        "resumed".to_owned(),
    ];

    // 1) Clear record
    let (cleared_pane, mut s_clear) = inst.spawn_pane(
        Some(project_dir.clone()),
        Some(ShellSpec {
            program: node.clone(),
            args: vec![
                helper.display().to_string(),
                "report-then-clear".to_owned(),
                project_dir.display().to_string(),
                serde_json::to_string(&resume_argv).unwrap(),
            ],
            args_are_lyrel_defaults: false,
        }),
        None,
    );
    let _ = read_until_contains(&mut s_clear, "CLEARED_EMITTED_MARKER", STREAM_WITHIN);
    drop(s_clear);

    // 2) Invalid token
    let (bad_tok_pane, mut s_bad) = inst.spawn_pane(
        Some(project_dir.clone()),
        Some(ShellSpec {
            program: node.clone(),
            args: vec![
                helper.display().to_string(),
                "report".to_owned(),
                project_dir.display().to_string(),
                serde_json::to_string(&resume_argv).unwrap(),
                "wrong-forged-token".to_owned(),
            ],
            args_are_lyrel_defaults: false,
        }),
        None,
    );
    let bad_out = read_until_contains(&mut s_bad, "REPORT_EMITTED_MARKER", STREAM_WITHIN);
    assert!(
        !bad_out.contains("7577;"),
        "rejected OSC 7577 must still be stripped from output"
    );
    drop(s_bad);

    // 3) Valid report for revoked-rule test
    let (revoked_pane, mut s_rev) = inst.spawn_pane(
        Some(project_dir.clone()),
        Some(ShellSpec {
            program: node.clone(),
            args: vec![
                helper.display().to_string(),
                "report".to_owned(),
                project_dir.display().to_string(),
                serde_json::to_string(&resume_argv).unwrap(),
                "USE_ENV".to_owned(),
            ],
            args_are_lyrel_defaults: false,
        }),
        None,
    );
    let _ = read_until_contains(&mut s_rev, "REPORT_EMITTED_MARKER", STREAM_WITHIN);
    drop(s_rev);

    // 4) Valid report in directory that will be removed before restore
    let (missing_dir_pane, mut s_dir) = inst.spawn_pane(
        Some(removable_dir.clone()),
        Some(ShellSpec {
            program: node.clone(),
            args: vec![
                helper.display().to_string(),
                "report".to_owned(),
                removable_dir.display().to_string(),
                serde_json::to_string(&resume_argv).unwrap(),
                "USE_ENV".to_owned(),
            ],
            args_are_lyrel_defaults: false,
        }),
        None,
    );
    let _ = read_until_contains(&mut s_dir, "REPORT_EMITTED_MARKER", STREAM_WITHIN);
    drop(s_dir);

    // 5) Valid report for missing binary launch failure
    let missing_bin_argv = vec!["definitely-nonexistent-resume-bin-xyz".to_owned()];
    let (launch_fail_pane, mut s_fail) = inst.spawn_pane(
        Some(project_dir.clone()),
        Some(ShellSpec {
            program: node.clone(),
            args: vec![
                helper.display().to_string(),
                "report".to_owned(),
                project_dir.display().to_string(),
                serde_json::to_string(&missing_bin_argv).unwrap(),
                "USE_ENV".to_owned(),
            ],
            args_are_lyrel_defaults: false,
        }),
        None,
    );
    let _ = read_until_contains(&mut s_fail, "REPORT_EMITTED_MARKER", STREAM_WITHIN);
    drop(s_fail);

    // Ensure valid records landed before stopping daemon1
    let deadline = Instant::now() + Duration::from_secs(5);
    while (inst.read_resume_record(revoked_pane).is_none()
        || inst.read_resume_record(missing_dir_pane).is_none()
        || inst.read_resume_record(launch_fail_pane).is_none())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(inst.read_resume_record(cleared_pane).is_none());
    assert!(inst.read_resume_record(bad_tok_pane).is_none());

    inst.stop(daemon1);
    std::fs::remove_dir_all(&removable_dir).unwrap();

    let daemon2 = inst.start();

    // (a) Cleared record -> clean shell fallback
    let (_, mut st) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id: cleared_pane,
            banner: None,
        }),
    );
    let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(out.contains("SHELL_FALLBACK_ALIVE"));
    assert!(!out.contains("Program resume skipped"));
    drop(st);

    // (b) Invalid token -> clean shell fallback (no record was stored)
    let (_, mut st) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id: bad_tok_pane,
            banner: None,
        }),
    );
    let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(out.contains("SHELL_FALLBACK_ALIVE"));
    drop(st);

    // (c) Missing directory -> explains reason and falls back to shell
    let (_, mut st) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id: missing_dir_pane,
            banner: None,
        }),
    );
    let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(
        out.contains("does not exist"),
        "expected missing directory reason, got: {out:?}"
    );
    assert!(out.contains("SHELL_FALLBACK_ALIVE"));
    drop(st);

    // (d) Launch failure -> explains reason and falls back to shell
    let (_, mut st) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id: launch_fail_pane,
            banner: None,
        }),
    );
    let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(
        out.contains("failed to launch"),
        "expected launch failure reason, got: {out:?}"
    );
    assert!(out.contains("SHELL_FALLBACK_ALIVE"));
    drop(st);

    // (e) Revoked trust rule at restore time -> explains reason and falls back to shell
    inst.write_rules("version = 1\n");
    let (_, mut st) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id: revoked_pane,
            banner: None,
        }),
    );
    let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(
        out.contains("not permitted"),
        "expected revoked trust rule reason, got: {out:?}"
    );
    assert!(out.contains("SHELL_FALLBACK_ALIVE"));
    drop(st);

    // (f) Incomplete TOML config -> explains reason and falls back to shell
    inst.write_rules("version = 1\n[[rule]]\nprogram = \"node\"\n");
    let (_, mut st) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id: revoked_pane,
            banner: None,
        }),
    );
    let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
    assert!(
        out.contains("incomplete resume trust config"),
        "expected incomplete config reason, got: {out:?}"
    );
    assert!(out.contains("SHELL_FALLBACK_ALIVE"));
    drop(st);

    inst.stop(daemon2);
}

#[test]
fn other_five_agents_without_valid_resume_report_fall_back_to_shell() {
    let inst = Instance::new();
    let daemon = inst.start();
    // Predecessor pane IDs representing panes that ran OMP, Kimi Code, OpenCode,
    // Hermes, and Antigravity without an OSC 7577 resume report.
    for (idx, _agent) in ["omp", "kimi", "opencode", "hermes", "antigravity"]
        .iter()
        .enumerate()
    {
        let predecessor = 9000 + idx as u64;
        let (_, mut st) = inst.spawn_pane(
            None,
            Some(interactive_shell()),
            Some(RestoreFrom {
                pane_id: predecessor,
                banner: None,
            }),
        );
        let out = read_until_contains(&mut st, "SHELL_FALLBACK_ALIVE", STREAM_WITHIN);
        assert!(
            out.contains("SHELL_FALLBACK_ALIVE"),
            "agent pane without valid resume report must cleanly fall back to shell, got: {out:?}"
        );
        assert!(!out.contains("Program resume skipped"));
        drop(st);
    }
    inst.stop(daemon);
}

#[test]
fn osc_7577_capable_pi_session_resumes_in_original_dir_after_restart() {
    let inst = Instance::new();
    let project_dir = inst.path().join("pi-project");
    let bin_dir = inst.path().join("bin");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    let session_file = project_dir.join("session-42.jsonl");
    std::fs::write(&session_file, "{\"id\":\"s42\"}\n").unwrap();

    let helper = write_osc_7577_helper_js(inst.path());
    let node = node_exe();

    // Create an OSC 7577-capable `pi` executable in `bin_dir` (cross-platform).
    let pi_js = bin_dir.join("pi-entry.mjs");
    std::fs::write(
        &pi_js,
        format!(
            r#"
import {{ spawnSync }} from "node:child_process";
const args = process.argv.slice(2);
const idx = args.indexOf("--session");
if (idx !== -1 && args[idx + 1]) {{
  process.stdout.write(`PI_RESUMED_OK SESSION=${{args[idx + 1]}} CWD=${{process.cwd()}}\n`);
  setTimeout(() => {{}}, 10000);
}} else {{
  // Initial session: emit signed OSC 7577 for `pi --session <session_file>`
  const argv = ["pi", "--session", {}];
  const r = spawnSync({}, [{}, "report", process.cwd(), JSON.stringify(argv), "USE_ENV"], {{
    stdio: "inherit",
    timeout: 4000,
  }});
  if (r.error && r.error.code !== "ETIMEDOUT") throw r.error;
}}
"#,
            serde_json::to_string(&session_file.display().to_string()).unwrap(),
            serde_json::to_string(&node).unwrap(),
            serde_json::to_string(&helper.display().to_string()).unwrap(),
        ),
    )
    .unwrap();

    #[cfg(windows)]
    let pi_bin = {
        let p = bin_dir.join("pi.cmd");
        std::fs::write(
            &p,
            format!("@echo off\r\n\"{}\" \"{}\" %*\r\n", node, pi_js.display()),
        )
        .unwrap();
        p
    };
    #[cfg(unix)]
    let pi_bin = {
        use std::os::unix::fs::PermissionsExt;
        let p = bin_dir.join("pi");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\nexec \"{}\" \"{}\" \"$@\"\n",
                node,
                pi_js.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).unwrap();
        p
    };

    // On Windows, `launch.rs` refreshes PATH from the registry, so pass `bin_dir`
    // via `config.json` `env.PATH` (just like a user customizes PATH in Lyrel)
    // AND via process PATH so both Unix and Windows resolve bare `pi`.
    let merged_path = {
        let current = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![bin_dir.clone()];
        paths.extend(std::env::split_paths(&current));
        std::env::join_paths(paths)
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    std::fs::write(
        inst.path().join("config.json"),
        serde_json::json!({ "env": { "PATH": merged_path } }).to_string(),
    )
    .unwrap();

    let mut allowed_dirs = vec![format!("\"{}\"", toml_escaped(&project_dir))];
    if let Ok(canon) = std::fs::canonicalize(&project_dir) {
        let canon_str = canon.to_string_lossy();
        let stripped = canon_str.strip_prefix(r"\\?\").unwrap_or(&canon_str);
        let entry = format!("\"{}\"", toml_escaped(std::path::Path::new(stripped)));
        if !allowed_dirs.contains(&entry) {
            allowed_dirs.push(entry);
        }
    }
    inst.write_rules(&format!(
        r#"
version = 1

[[rule]]
program = "pi"
allowed_dirs = [{}]
excluded_subcommands = ["update", "config"]
default_arg_action = "keep"

[[rule.args]]
flag = "--session"
takes_value = true
action = "keep"

[[rule.args]]
flag = "--api-key"
takes_value = true
action = "drop"
sensitive = true
"#,
        allowed_dirs.join(", ")
    ));

    let daemon1 = inst.start_with_extra_path(Some(&bin_dir));
    let (pane_id, mut stream1) = inst.spawn_pane(
        Some(project_dir.clone()),
        Some(ShellSpec {
            program: pi_bin.display().to_string(),
            args: Vec::new(),
            args_are_lyrel_defaults: false,
        }),
        None,
    );
    let out1 = read_until_contains(&mut stream1, "REPORT_EMITTED_MARKER", STREAM_WITHIN);
    assert!(out1.contains("REPORT_EMITTED_MARKER"), "got: {out1:?}");
    assert!(!out1.contains("7577;"));

    let deadline = Instant::now() + Duration::from_secs(5);
    while inst.read_resume_record(pane_id).is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let rec = inst
        .read_resume_record(pane_id)
        .expect("pi resume record saved");
    assert_eq!(rec.argv[0], "pi");
    assert_eq!(rec.argv[1], "--session");

    drop(stream1);
    inst.stop(daemon1);

    let daemon2 = inst.start_with_extra_path(Some(&bin_dir));
    let (_, mut stream2) = inst.spawn_pane(
        None,
        Some(interactive_shell()),
        Some(RestoreFrom {
            pane_id,
            banner: None,
        }),
    );
    let out2 = read_until_contains(&mut stream2, "PI_RESUMED_OK", STREAM_WITHIN);
    assert!(
        out2.contains("PI_RESUMED_OK"),
        "OSC 7577-capable pi session must resume after restart, got: {out2:?}"
    );
    assert!(
        out2.contains("session-42.jsonl"),
        "resumed pi must receive original --session argument, got: {out2:?}"
    );
    assert!(
        out2.to_ascii_lowercase()
            .contains(&project_dir.display().to_string().to_ascii_lowercase()),
        "resumed pi must run in original directory, got: {out2:?}"
    );
    drop(stream2);
    inst.stop(daemon2);
}
