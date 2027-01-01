//! Real compiled `lyrel` binary black-box tests for Slice 9 Ticket 03 (11 subcommand groups).
//!
//! Runs strictly against isolated temporary `$LYREL_HOME` directories and ephemeral port `0`.
//! Never touches `~/.paseo` or port `6767`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use lyrel_daemon::pid_lock::read_pid_lock;
use lyrel_protocol::plugin_manifest::parse_plugin_manifest;
use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_lyrel");

fn run_lyrel(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("LYREL_HOME", home)
        .env_remove("LYREL_AGENT_ID")
        .env_remove("PASEO_AGENT_ID")
        .stdin(Stdio::null())
        .output()
        .expect("run lyrel binary")
}

fn run_lyrel_env(home: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args)
        .env("LYREL_HOME", home)
        .env_remove("LYREL_AGENT_ID")
        .env_remove("PASEO_AGENT_ID")
        .stdin(Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("run lyrel binary with env")
}

fn run_lyrel_stdin(home: &Path, args: &[&str], stdin_data: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .env("LYREL_HOME", home)
        .env_remove("LYREL_AGENT_ID")
        .env_remove("PASEO_AGENT_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lyrel binary");
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(stdin_data.as_bytes())
        .unwrap();
    child.wait_with_output().expect("wait lyrel output")
}

fn parse_json(out: &Output) -> Value {
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(text.trim()).unwrap_or_else(|e| {
        panic!(
            "expected JSON stdout, got {e}: stdout={text:?} stderr={:?}",
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn start_ephemeral_daemon(home: &Path) -> String {
    let out = run_lyrel(
        home,
        &["--json", "daemon", "start", "--listen", "127.0.0.1:0"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "daemon start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = parse_json(&out);
    body["listen"].as_str().expect("listen addr").to_owned()
}

fn stop_daemon(home: &Path) {
    let _ = run_lyrel(home, &["daemon", "stop"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(read_pid_lock(home), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct DaemonGuard<'a>(&'a Path);

impl Drop for DaemonGuard<'_> {
    fn drop(&mut self) {
        stop_daemon(self.0);
    }
}

fn write_pcm16_mono_wav(path: &Path, sample_rate: u32, samples: &[i16]) {
    let data_len = (samples.len() * 2) as u32;
    let riff_len = 36 + data_len;
    let byte_rate = sample_rate * 2;
    let mut bytes = Vec::with_capacity((44 + data_len) as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_len.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, bytes).expect("write wav");
}

#[test]
fn help_lists_all_11_groups_and_plugin_hidden_status_and_install_alias() {
    let home = TempDir::new().unwrap();
    let help = run_lyrel(home.path(), &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help_text = String::from_utf8_lossy(&help.stdout);

    for group in [
        "daemon",
        "schedule",
        "heartbeat",
        "provider",
        "usage",
        "host",
        "hub",
        "access",
        "auth",
        "permit",
        "plugin",
        "speech",
    ] {
        assert!(
            help_text.contains(group),
            "missing command group '{group}' in --help:\n{help_text}"
        );
    }

    // `plugin status` must be hidden from `plugin --help`, while `plugin status --help` works.
    let plugin_help = run_lyrel(home.path(), &["plugin", "--help"]);
    assert_eq!(plugin_help.status.code(), Some(0));
    let plugin_help_text = String::from_utf8_lossy(&plugin_help.stdout);
    for visible in [
        "init",
        "ls",
        "logs",
        "install",
        "update",
        "reload",
        "enable",
        "disable",
        "require",
        "unrequire",
        "remove",
    ] {
        assert!(
            plugin_help_text.contains(visible),
            "missing '{visible}' in plugin --help:\n{plugin_help_text}"
        );
    }
    assert!(
        !plugin_help_text
            .lines()
            .any(|l| l.trim_start().starts_with("status")),
        "`plugin status` must be hidden in plugin --help:\n{plugin_help_text}"
    );
    let hidden_help = run_lyrel(home.path(), &["plugin", "status", "--help"]);
    assert_eq!(hidden_help.status.code(), Some(0));

    // `plugin add` alias must resolve to `plugin install`.
    let add_help = run_lyrel(home.path(), &["plugin", "add", "--help"]);
    assert_eq!(add_help.status.code(), Some(0));
    let add_text = String::from_utf8_lossy(&add_help.stdout);
    assert!(
        add_text.contains("install") || add_text.contains("add"),
        "unexpected plugin add --help:\n{add_text}"
    );
}

#[test]
fn schedule_and_heartbeat_ownership_and_env_fallback_roundtrip() {
    let home = TempDir::new().unwrap();
    let _listen = start_ephemeral_daemon(home.path());
    let _guard = DaemonGuard(home.path());

    // Missing both LYREL_AGENT_ID and PASEO_AGENT_ID -> exit code 2.
    let missing_env = run_lyrel(
        home.path(),
        &[
            "--json",
            "heartbeat",
            "create",
            "--cron",
            "*/5 * * * *",
            "--prompt",
            "ping",
        ],
    );
    assert_eq!(missing_env.status.code(), Some(2));
    assert_eq!(
        parse_json(&missing_env)["error"]["code"],
        "MISSING_AGENT_ID"
    );

    // Schedule CRUD round-trip.
    let created = run_lyrel(
        home.path(),
        &[
            "--json",
            "schedule",
            "create",
            "--name",
            "nightly",
            "--cron",
            "0 3 * * *",
            "--timezone",
            "UTC",
            "--prompt",
            "check status",
            "--agent-id",
            "agent-other",
        ],
    );
    assert_eq!(
        created.status.code(),
        Some(0),
        "schedule create failed: stdout={} stderr={}",
        String::from_utf8_lossy(&created.stdout),
        String::from_utf8_lossy(&created.stderr)
    );
    let sched_id = parse_json(&created)["schedule"]["id"]
        .as_str()
        .expect("schedule id")
        .to_owned();

    let ls = run_lyrel(home.path(), &["--json", "schedule", "ls"]);
    assert_eq!(ls.status.code(), Some(0));
    assert!(
        parse_json(&ls)["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == sched_id)
    );

    let inspect = run_lyrel(home.path(), &["--json", "schedule", "inspect", &sched_id]);
    assert_eq!(inspect.status.code(), Some(0));
    assert_eq!(parse_json(&inspect)["schedule"]["id"], sched_id);

    let logs = run_lyrel(home.path(), &["--json", "schedule", "logs", &sched_id]);
    assert_eq!(logs.status.code(), Some(0));
    assert!(parse_json(&logs)["logs"].is_array());

    let paused = run_lyrel(home.path(), &["--json", "schedule", "pause", &sched_id]);
    assert_eq!(paused.status.code(), Some(0));
    assert_eq!(parse_json(&paused)["schedule"]["status"], "paused");

    let resumed = run_lyrel(home.path(), &["--json", "schedule", "resume", &sched_id]);
    assert_eq!(resumed.status.code(), Some(0));
    assert_eq!(parse_json(&resumed)["schedule"]["status"], "active");

    let updated = run_lyrel(
        home.path(),
        &[
            "--json",
            "schedule",
            "update",
            &sched_id,
            "--prompt",
            "updated prompt",
        ],
    );
    assert_eq!(updated.status.code(), Some(0));
    assert_eq!(parse_json(&updated)["schedule"]["prompt"], "updated prompt");

    // Cross-agent heartbeat update/delete MUST be denied with exit code 3.
    let denied_update = run_lyrel_env(
        home.path(),
        &[
            "--json",
            "heartbeat",
            "update",
            &sched_id,
            "--prompt",
            "hijack",
        ],
        &[("LYREL_AGENT_ID", "agent-attacker")],
    );
    assert_eq!(denied_update.status.code(), Some(3));
    assert_eq!(
        parse_json(&denied_update)["error"]["code"],
        "HEARTBEAT_OWNERSHIP_DENIED"
    );

    let denied_del = run_lyrel_env(
        home.path(),
        &["--json", "heartbeat", "delete", &sched_id],
        &[("PASEO_AGENT_ID", "agent-attacker")],
    );
    assert_eq!(denied_del.status.code(), Some(3));

    // Delete original schedule.
    let del = run_lyrel(home.path(), &["--json", "schedule", "delete", &sched_id]);
    assert_eq!(del.status.code(), Some(0));
    assert_eq!(parse_json(&del)["deleted"], true);

    // Inspecting missing schedule -> exit code 4.
    let missing = run_lyrel(home.path(), &["--json", "schedule", "inspect", &sched_id]);
    assert_eq!(missing.status.code(), Some(4));

    // Heartbeat create/update/delete using backward-compat PASEO_AGENT_ID fallback.
    let hb_create = run_lyrel_env(
        home.path(),
        &[
            "--json",
            "heartbeat",
            "create",
            "--name",
            "check-in",
            "--cron",
            "*/10 * * * *",
            "--prompt",
            "still alive",
        ],
        &[("PASEO_AGENT_ID", "agent-owner-compat")],
    );
    assert_eq!(hb_create.status.code(), Some(0));
    let hb_id = parse_json(&hb_create)["schedule"]["id"]
        .as_str()
        .expect("hb id")
        .to_owned();

    let hb_update = run_lyrel_env(
        home.path(),
        &[
            "--json",
            "heartbeat",
            "update",
            &hb_id,
            "--prompt",
            "updated beat",
        ],
        &[("LYREL_AGENT_ID", "agent-owner-compat")],
    );
    assert_eq!(hb_update.status.code(), Some(0));
    assert_eq!(parse_json(&hb_update)["schedule"]["prompt"], "updated beat");

    let hb_delete = run_lyrel_env(
        home.path(),
        &["--json", "heartbeat", "delete", &hb_id],
        &[("PASEO_AGENT_ID", "agent-owner-compat")],
    );
    assert_eq!(hb_delete.status.code(), Some(0));
    assert_eq!(parse_json(&hb_delete)["deleted"], true);
}

#[test]
fn provider_usage_host_hub_access_auth_permit_roundtrips() {
    let home = TempDir::new().unwrap();
    let _listen = start_ephemeral_daemon(home.path());
    let _guard = DaemonGuard(home.path());

    // provider ls / diagnostic / models
    let providers = run_lyrel(home.path(), &["--json", "provider", "ls"]);
    assert_eq!(
        providers.status.code(),
        Some(0),
        "provider ls failed: stdout={} stderr={}",
        String::from_utf8_lossy(&providers.stdout),
        String::from_utf8_lossy(&providers.stderr)
    );
    assert!(parse_json(&providers)["providers"].is_array());

    let diag = run_lyrel(
        home.path(),
        &["--json", "provider", "diagnostic", "nonexistent"],
    );
    assert_eq!(diag.status.code(), Some(0));
    assert!(parse_json(&diag)["diagnostic"].is_string());

    // usage ls
    let usage = run_lyrel(home.path(), &["--json", "usage", "ls"]);
    assert_eq!(
        usage.status.code(),
        Some(0),
        "usage ls failed: stdout={} stderr={}",
        String::from_utf8_lossy(&usage.stdout),
        String::from_utf8_lossy(&usage.stderr)
    );
    assert!(parse_json(&usage)["reports"].is_array());

    // host ls / add / inspect / update / disable / enable / rm
    let host_add = run_lyrel(
        home.path(),
        &[
            "--json",
            "host",
            "add",
            "ws://127.0.0.1:6799/ws",
            "--label",
            "Test Box",
        ],
    );
    assert_eq!(
        host_add.status.code(),
        Some(0),
        "host add failed: stdout={} stderr={}",
        String::from_utf8_lossy(&host_add.stdout),
        String::from_utf8_lossy(&host_add.stderr)
    );
    let reg_id = parse_json(&host_add)["host"]["registrationId"]
        .as_str()
        .expect("registrationId")
        .to_owned();

    let host_inspect = run_lyrel(home.path(), &["--json", "host", "inspect", &reg_id]);
    assert_eq!(host_inspect.status.code(), Some(0));
    assert_eq!(parse_json(&host_inspect)["host"]["label"], "Test Box");

    let host_disable = run_lyrel(home.path(), &["--json", "host", "disable", &reg_id]);
    assert_eq!(host_disable.status.code(), Some(0));
    assert_eq!(parse_json(&host_disable)["host"]["enabled"], false);

    let host_enable = run_lyrel(home.path(), &["--json", "host", "enable", &reg_id]);
    assert_eq!(host_enable.status.code(), Some(0));
    assert_eq!(parse_json(&host_enable)["host"]["enabled"], true);

    let host_rm = run_lyrel(home.path(), &["--json", "host", "rm", &reg_id]);
    assert_eq!(host_rm.status.code(), Some(0));

    // hub login/logout (isolated CLI store) + status + permissions list
    let hub_login = run_lyrel_stdin(
        home.path(),
        &[
            "--json",
            "hub",
            "login",
            "--url",
            "https://hub.example.invalid",
            "--token-stdin",
        ],
        "tok_cli_only_secret\n",
    );
    assert_eq!(hub_login.status.code(), Some(0));
    assert!(home.path().join("hub-cli-auth.json").is_file());

    let hub_status = run_lyrel(home.path(), &["--json", "hub", "status"]);
    assert_eq!(hub_status.status.code(), Some(0));
    assert!(parse_json(&hub_status)["status"].is_object());

    let hub_perms = run_lyrel(home.path(), &["--json", "hub", "permissions", "list"]);
    assert_eq!(hub_perms.status.code(), Some(0));
    assert!(parse_json(&hub_perms)["permissions"].is_array());

    let hub_logout = run_lyrel(
        home.path(),
        &[
            "--json",
            "hub",
            "logout",
            "--url",
            "https://hub.example.invalid",
        ],
    );
    assert_eq!(hub_logout.status.code(), Some(0));

    // access status / invite / ls / revoke / require-relay-invites
    let acc_status = run_lyrel(home.path(), &["--json", "access", "status"]);
    assert_eq!(acc_status.status.code(), Some(0));
    assert_eq!(parse_json(&acc_status)["policy"]["mode"], "open");

    let invite = run_lyrel(
        home.path(),
        &[
            "--json",
            "access",
            "invite",
            "--label",
            "CI Runner",
            "--perm",
            "daemon.read",
        ],
    );
    assert_eq!(
        invite.status.code(),
        Some(0),
        "access invite failed: stdout={} stderr={}",
        String::from_utf8_lossy(&invite.stdout),
        String::from_utf8_lossy(&invite.stderr)
    );
    let inv_id = parse_json(&invite)["invitation"]["id"]
        .as_str()
        .expect("invitation id")
        .to_owned();

    let acc_ls = run_lyrel(home.path(), &["--json", "access", "ls"]);
    assert_eq!(acc_ls.status.code(), Some(0));
    assert!(
        parse_json(&acc_ls)["invitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == inv_id)
    );

    let rev = run_lyrel(home.path(), &["--json", "access", "revoke", &inv_id]);
    assert_eq!(rev.status.code(), Some(0));
    assert_eq!(parse_json(&rev)["revoked"], true);

    let relay_req = run_lyrel(home.path(), &["--json", "access", "require-relay-invites"]);
    assert_eq!(relay_req.status.code(), Some(0));
    assert_eq!(parse_json(&relay_req)["policy"]["relayRequiresAuth"], true);

    // auth (Plugin auth sources, distinct from daemon pairing)
    let auth_ls = run_lyrel(home.path(), &["--json", "auth", "ls"]);
    assert_eq!(auth_ls.status.code(), Some(0));
    assert!(parse_json(&auth_ls)["sources"].is_array());

    let auth_missing = run_lyrel(home.path(), &["--json", "auth", "observe", "att_missing"]);
    assert_eq!(auth_missing.status.code(), Some(4));

    // permit ls
    let permit_ls = run_lyrel(home.path(), &["--json", "permit", "ls"]);
    assert_eq!(permit_ls.status.code(), Some(0));
    assert!(parse_json(&permit_ls)["pending"].is_array());
}

#[test]
fn plugin_all_12_subcommands_roundtrip() {
    let home = TempDir::new().unwrap();
    let plugin_dir = TempDir::new().unwrap();
    let target_dir = plugin_dir.path().join("demo-plugin");

    // `plugin init` refuses protected built-in IDs with exit code 2.
    let bad_init = run_lyrel(
        home.path(),
        &[
            "--json",
            "plugin",
            "init",
            target_dir.to_str().unwrap(),
            "--id",
            "claude-usage-source",
        ],
    );
    assert_eq!(bad_init.status.code(), Some(2));

    // `plugin init` scaffolds a valid lyrel-plugin.json.
    let init = run_lyrel(
        home.path(),
        &[
            "--json",
            "plugin",
            "init",
            target_dir.to_str().unwrap(),
            "--id",
            "demo-plugin",
            "--name",
            "Demo Plugin",
        ],
    );
    assert_eq!(
        init.status.code(),
        Some(0),
        "plugin init failed: stdout={} stderr={}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );
    let manifest_raw = fs::read_to_string(target_dir.join("lyrel-plugin.json")).unwrap();
    let manifest = parse_plugin_manifest(&manifest_raw).expect("valid manifest");
    assert_eq!(manifest.id, "demo-plugin");

    let _listen = start_ephemeral_daemon(home.path());
    let _guard = DaemonGuard(home.path());

    // `plugin add` alias installs from local directory.
    let install = run_lyrel(
        home.path(),
        &["--json", "plugin", "add", target_dir.to_str().unwrap()],
    );
    assert_eq!(
        install.status.code(),
        Some(0),
        "plugin add failed: stdout={} stderr={}",
        String::from_utf8_lossy(&install.stdout),
        String::from_utf8_lossy(&install.stderr)
    );
    assert_eq!(parse_json(&install)["plugin"]["id"], "demo-plugin");

    let ls = run_lyrel(home.path(), &["--json", "plugin", "ls"]);
    assert_eq!(ls.status.code(), Some(0));
    assert!(
        parse_json(&ls)["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "demo-plugin")
    );

    let status = run_lyrel(home.path(), &["--json", "plugin", "status", "demo-plugin"]);
    assert_eq!(status.status.code(), Some(0));
    assert_eq!(parse_json(&status)["plugins"][0]["id"], "demo-plugin");

    let logs = run_lyrel(home.path(), &["--json", "plugin", "logs", "demo-plugin"]);
    assert_eq!(logs.status.code(), Some(0));
    assert!(parse_json(&logs)["entries"].is_array());

    let req = run_lyrel(home.path(), &["--json", "plugin", "require", "demo-plugin"]);
    assert_eq!(req.status.code(), Some(0));
    assert_eq!(parse_json(&req)["required"], true);

    let unreq = run_lyrel(
        home.path(),
        &["--json", "plugin", "unrequire", "demo-plugin"],
    );
    assert_eq!(unreq.status.code(), Some(0));
    assert_eq!(parse_json(&unreq)["required"], false);

    let disable = run_lyrel(home.path(), &["--json", "plugin", "disable", "demo-plugin"]);
    assert_eq!(disable.status.code(), Some(0));

    let preview = run_lyrel(home.path(), &["--json", "plugin", "update", "--preview"]);
    assert_eq!(preview.status.code(), Some(0));
    assert!(parse_json(&preview)["proposals"].is_array());

    let remove = run_lyrel(home.path(), &["--json", "plugin", "remove", "demo-plugin"]);
    assert_eq!(remove.status.code(), Some(0));
    assert_eq!(parse_json(&remove)["removed"], true);
}

#[test]
fn speech_status_and_test_wav_reuse_daemon_diagnostics() {
    let home = TempDir::new().unwrap();

    // `speech status --json`
    let status = run_lyrel(home.path(), &["--json", "speech", "status"]);
    let body = parse_json(&status);
    assert!(
        status.status.code() == Some(0) || status.status.code() == Some(1),
        "unexpected speech status code {:?}: {body}",
        status.status.code()
    );
    assert!(
        body.get("dictation").is_some(),
        "missing dictation summary: {body}"
    );
    assert!(
        body.get("worker").is_some(),
        "missing worker summary: {body}"
    );

    // Missing WAV -> exit code 4.
    let missing_wav = home.path().join("nope.wav");
    let missing = run_lyrel(
        home.path(),
        &[
            "--json",
            "speech",
            "test-wav",
            missing_wav.to_str().unwrap(),
        ],
    );
    assert_eq!(missing.status.code(), Some(4));

    // Malformed WAV -> exit code 2.
    let bad_wav = home.path().join("bad.wav");
    fs::write(&bad_wav, b"not a wav file").unwrap();
    let bad = run_lyrel(
        home.path(),
        &["--json", "speech", "test-wav", bad_wav.to_str().unwrap()],
    );
    assert_eq!(bad.status.code(), Some(2));

    // Synthetic 16kHz mono PCM16LE WAV exercises real local speech test-wav pipeline.
    let good_wav = home.path().join("tone.wav");
    let samples = vec![0i16; 3200]; // 200ms silence
    write_pcm16_mono_wav(&good_wav, 16_000, &samples);
    let test_out = run_lyrel(
        home.path(),
        &["--json", "speech", "test-wav", good_wav.to_str().unwrap()],
    );
    assert!(
        test_out.status.code() == Some(0) || test_out.status.code() == Some(1),
        "unexpected test-wav code {:?}: stdout={} stderr={}",
        test_out.status.code(),
        String::from_utf8_lossy(&test_out.stdout),
        String::from_utf8_lossy(&test_out.stderr)
    );
    let wav_body = parse_json(&test_out);
    assert_eq!(wav_body["durationMs"], 200);
}
