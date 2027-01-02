//! Real compiled `lyrel` binary black-box tests for CLI workflow commands:
//! - `agent` (all 16 subcommands) + 11 top-level aliases
//! - `workspace` (`setup`, `create`, `ls`, `rename`, `archive`) + hidden COMPAT `worktree`
//! - `project` (`create`, `ls`, `rename`, `delete`)
//! - `terminal` (`ls`, `create`, `send-keys`, `capture`, `kill`)
//! - `script` (`ls`, `start`, `stop`)
//! - `clone` (offline local bare Git repo, `shell: false`, registers Workspace)
//! - implicit `<dir>` `open-project` wakeup (`LYREL_OPEN_PROJECT_DRY_RUN=1`)
//! - `--json`, exit code `4` (not found), exit code `3` (auth/permission denied), exit code `2` (usage)

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use lyrel_daemon::pid_lock::read_pid_lock;
use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_lyrel");

struct DaemonGuard {
    home: TempDir,
    listen: String,
}

impl DaemonGuard {
    fn start() -> Self {
        let home = TempDir::new().expect("create temp LYREL_HOME");
        let out = run_lyrel(home.path(), &["--json", "start", "--listen", "127.0.0.1:0"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "daemon start failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let body = parse_json_stdout(&out);
        let listen = body["listen"].as_str().expect("listen addr").to_owned();
        Self { home, listen }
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

fn run_lyrel(home: &Path, args: &[&str]) -> Output {
    run_lyrel_env(home, args, &[])
}

fn run_lyrel_env(home: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args)
        .env("LYREL_HOME", home)
        .env_remove("LYREL_PASSWORD")
        .env_remove("LYREL_INVITE")
        .stdin(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("run lyrel binary")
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

fn resolved_git() -> &'static str {
    #[cfg(windows)]
    {
        static GIT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        GIT.get_or_init(|| {
            if let Ok(out) = Command::new("where").arg("git").output()
                && out.status.success()
            {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let p = Path::new(line.trim());
                    if p.to_string_lossy()
                        .to_ascii_lowercase()
                        .contains("scoop\\shims")
                        && let Some(scoop_root) = p.parent().and_then(Path::parent)
                    {
                        for rel in [
                            "apps\\git\\current\\ucrt64\\bin\\git.exe",
                            "apps\\git\\current\\mingw64\\bin\\git.exe",
                        ] {
                            let cand = scoop_root.join(rel);
                            if cand.is_file() {
                                return cand.to_string_lossy().into_owned();
                            }
                        }
                    }
                }
            }
            "git".to_owned()
        })
        .as_str()
    }
    #[cfg(not(windows))]
    {
        "git"
    }
}

fn git_ok(cwd: &Path, args: &[&str]) {
    let out = Command::new(resolved_git())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_local_bare_repo() -> (TempDir, std::path::PathBuf) {
    let root = TempDir::new().expect("temp repo root");
    let work = root.path().join("seed");
    let bare = root.path().join("origin.git");
    fs::create_dir_all(&work).unwrap();
    git_ok(&work, &["init", "-b", "main"]);
    git_ok(&work, &["config", "user.email", "test@lyrel.local"]);
    git_ok(&work, &["config", "user.name", "Lyrel Test"]);
    fs::write(work.join("README.md"), "# Lyrel Offline Fixture\n").unwrap();
    git_ok(&work, &["add", "README.md"]);
    git_ok(&work, &["commit", "-m", "initial commit"]);
    git_ok(
        root.path(),
        &[
            "clone",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    (root, bare)
}

#[test]
fn agent_all_16_subcommands_and_11_top_level_aliases_work_end_to_end() {
    let daemon = DaemonGuard::start();
    let cwd = TempDir::new().unwrap();
    let cwd_str = cwd.path().to_str().unwrap();

    // 1. agent run (with mock provider, fast model) + --json
    let run_out = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "agent",
            "run",
            "--provider",
            "mock",
            "--model",
            "e2e-fast-stream",
            "--cwd",
            cwd_str,
            "--title",
            "Initial Title",
            "--label",
            "team=cli",
        ],
    );
    assert_eq!(run_out.status.code(), Some(0), "{run_out:?}");
    let run_body = parse_json_stdout(&run_out);
    let agent_id = run_body["agent"]["id"].as_str().unwrap().to_owned();
    assert_eq!(run_body["agent"]["title"], "Initial Title");
    assert_eq!(run_body["agent"]["labels"]["team"], "cli");

    // 2. agent ls & alias ls
    let ls1 = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "agent", "ls"]));
    assert!(
        ls1["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == agent_id)
    );
    let ls2 = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "ls"]));
    assert!(
        ls2["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == agent_id)
    );

    // 3. agent mode --list & mode set
    let modes = parse_json_stdout(&run_lyrel(
        daemon.path(),
        &["--json", "agent", "mode", &agent_id, "--list"],
    ));
    assert!(!modes["modes"].as_array().unwrap().is_empty());
    let mode_set = run_lyrel(
        daemon.path(),
        &["--json", "agent", "mode", &agent_id, "load-test"],
    );
    assert_eq!(mode_set.status.code(), Some(0), "{mode_set:?}");

    // 4. agent update (--name, --thinking, --label)
    let upd = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "agent",
            "update",
            &agent_id,
            "--name",
            "Renamed Agent",
            "--thinking",
            "high",
            "--label",
            "env=test",
        ],
    );
    assert_eq!(upd.status.code(), Some(0), "{upd:?}");
    let upd_body = parse_json_stdout(&upd);
    assert_eq!(upd_body["agent"]["title"], "Renamed Agent");
    assert_eq!(upd_body["agent"]["thinking"], "high");
    assert_eq!(upd_body["agent"]["labels"]["env"], "test");

    // 5. send & alias send + wait & alias wait
    let send_out = run_lyrel(
        daemon.path(),
        &["--json", "send", &agent_id, "hello", "cli"],
    );
    assert_eq!(send_out.status.code(), Some(0), "{send_out:?}");

    let wait_out = run_lyrel(
        daemon.path(),
        &["--json", "wait", &agent_id, "--timeout-secs", "15"],
    );
    assert_eq!(wait_out.status.code(), Some(0), "{wait_out:?}");
    assert_eq!(parse_json_stdout(&wait_out)["agent"]["status"], "idle");

    // 6. stop & alias stop
    let stop_out = run_lyrel(daemon.path(), &["--json", "stop", &agent_id]);
    assert_eq!(stop_out.status.code(), Some(0), "{stop_out:?}");

    // 7. logs & alias logs
    let logs_out = run_lyrel(daemon.path(), &["--json", "logs", &agent_id]);
    assert_eq!(logs_out.status.code(), Some(0), "{logs_out:?}");
    assert!(
        !parse_json_stdout(&logs_out)["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 8. attach & alias attach
    let attach_out = run_lyrel(daemon.path(), &["--json", "attach", &agent_id]);
    assert_eq!(attach_out.status.code(), Some(0), "{attach_out:?}");
    assert_eq!(parse_json_stdout(&attach_out)["agent"]["id"], agent_id);

    // 9. inspect & alias inspect
    let inspect_out = run_lyrel(daemon.path(), &["--json", "inspect", &agent_id]);
    assert_eq!(inspect_out.status.code(), Some(0), "{inspect_out:?}");
    assert_eq!(parse_json_stdout(&inspect_out)["agent"]["id"], agent_id);

    // 10. agent open (dry-run wakeup seam)
    let open_out = run_lyrel_env(
        daemon.path(),
        &["--json", "agent", "open", &agent_id],
        &[("LYREL_OPEN_PROJECT_DRY_RUN", "1")],
    );
    assert_eq!(open_out.status.code(), Some(0), "{open_out:?}");
    assert_eq!(parse_json_stdout(&open_out)["action"], "open-project");

    // 11. agent reload & agent detach
    let reload_out = run_lyrel(daemon.path(), &["--json", "agent", "reload", &agent_id]);
    assert_eq!(reload_out.status.code(), Some(0), "{reload_out:?}");
    let detach_out = run_lyrel(daemon.path(), &["--json", "agent", "detach", &agent_id]);
    assert_eq!(detach_out.status.code(), Some(0), "{detach_out:?}");

    // 12. archive & alias archive
    let arch_out = run_lyrel(daemon.path(), &["--json", "archive", &agent_id]);
    assert_eq!(arch_out.status.code(), Some(0), "{arch_out:?}");

    // 13. import & alias import (real provider resume_session handle)
    let imp_out = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "import",
            "--provider",
            "mock",
            "--session",
            "mock_ext_sess_42",
            "--cwd",
            cwd_str,
            "--title",
            "Imported Agent",
        ],
    );
    assert_eq!(imp_out.status.code(), Some(0), "{imp_out:?}");
    let imported_id = parse_json_stdout(&imp_out)["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 14. delete & alias delete
    let del1 = run_lyrel(daemon.path(), &["--json", "delete", &agent_id]);
    assert_eq!(del1.status.code(), Some(0), "{del1:?}");
    let del2 = run_lyrel(daemon.path(), &["--json", "agent", "delete", &imported_id]);
    assert_eq!(del2.status.code(), Some(0), "{del2:?}");

    // 15. top-level `run` alias
    let alias_run = run_lyrel(
        daemon.path(),
        &["--json", "run", "--provider", "mock", "--cwd", cwd_str],
    );
    assert_eq!(alias_run.status.code(), Some(0), "{alias_run:?}");

    // 16. Missing agent returns exit code 4 across inspect/delete/archive/reload
    for args in [
        vec!["--json", "inspect", "agent_missing_xyz"],
        vec!["--json", "delete", "agent_missing_xyz"],
        vec!["--json", "agent", "reload", "agent_missing_xyz"],
        vec!["--json", "archive", "agent_missing_xyz"],
    ] {
        let missing = run_lyrel(daemon.path(), &args);
        assert_eq!(missing.status.code(), Some(4), "args {args:?}: {missing:?}");
    }
}

#[test]
fn workspace_hidden_worktree_project_script_and_setup_work_end_to_end() {
    let daemon = DaemonGuard::start();
    let dir = TempDir::new().unwrap();
    let dir_str = dir.path().to_str().unwrap();

    // Configure worktree.setup, a short script, and a long-running service in project `lyrel.json`.
    let sleeper_cmd = if cfg!(windows) {
        "ping -n 30 127.0.0.1"
    } else {
        "sleep 30"
    };
    let project_cfg = serde_json::json!({
        "worktree": {
            "setup": ["git --version"]
        },
        "scripts": {
            "check-git": {
                "kind": "script",
                "command": "git --version"
            },
            "dev-svc": {
                "kind": "service",
                "command": sleeper_cmd
            }
        }
    });
    fs::write(
        dir.path().join("lyrel.json"),
        serde_json::to_string_pretty(&project_cfg).unwrap(),
    )
    .unwrap();

    // Hidden `worktree` alias must NOT appear in top-level `--help`.
    let help = run_lyrel(daemon.path(), &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(
        !help_text.contains("\n  worktree "),
        "worktree alias must remain hidden in --help:\n{help_text}"
    );

    // Project create / ls / rename / delete
    let p_create = run_lyrel(daemon.path(), &["--json", "project", "create", dir_str]);
    assert_eq!(p_create.status.code(), Some(0), "{p_create:?}");
    let project_id = parse_json_stdout(&p_create)["project"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();

    let p_ls = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "project", "ls"]));
    assert!(
        p_ls["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["projectId"] == project_id)
    );

    let p_ren = run_lyrel(
        daemon.path(),
        &["--json", "project", "rename", &project_id, "My Project"],
    );
    assert_eq!(p_ren.status.code(), Some(0), "{p_ren:?}");
    assert_eq!(
        parse_json_stdout(&p_ren)["project"]["customName"],
        "My Project"
    );

    // Workspace create / ls / rename / setup
    let ws_create = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "workspace",
            "create",
            "--cwd",
            dir_str,
            "--title",
            "WS One",
            "--project",
            &project_id,
        ],
    );
    assert_eq!(ws_create.status.code(), Some(0), "{ws_create:?}");
    let ws_id = parse_json_stdout(&ws_create)["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let ws_ls = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "workspace", "ls"]));
    assert!(
        ws_ls["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["workspaceId"] == ws_id)
    );

    let ws_ren = run_lyrel(
        daemon.path(),
        &["--json", "workspace", "rename", &ws_id, "WS Renamed"],
    );
    assert_eq!(ws_ren.status.code(), Some(0), "{ws_ren:?}");
    assert_eq!(
        parse_json_stdout(&ws_ren)["workspace"]["title"],
        "WS Renamed"
    );

    let ws_setup = run_lyrel(daemon.path(), &["--json", "workspace", "setup", &ws_id]);
    assert_eq!(ws_setup.status.code(), Some(0), "{ws_setup:?}");
    let setup_body = parse_json_stdout(&ws_setup);
    assert_eq!(setup_body["results"].as_array().unwrap().len(), 1);
    assert_eq!(setup_body["results"][0]["ok"], true);

    // Script ls / start / stop + missing script exit code 4
    let sc_ls = run_lyrel(
        daemon.path(),
        &["--json", "script", "ls", "--workspace", &ws_id],
    );
    assert_eq!(sc_ls.status.code(), Some(0), "{sc_ls:?}");
    assert!(
        parse_json_stdout(&sc_ls)["scripts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "check-git")
    );

    let sc_start = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "script",
            "start",
            "check-git",
            "--workspace",
            &ws_id,
        ],
    );
    assert_eq!(sc_start.status.code(), Some(0), "{sc_start:?}");

    let svc_start = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "script",
            "start",
            "dev-svc",
            "--workspace",
            &ws_id,
        ],
    );
    assert_eq!(svc_start.status.code(), Some(0), "{svc_start:?}");

    let svc_stop = run_lyrel(
        daemon.path(),
        &["--json", "script", "stop", "dev-svc", "--workspace", &ws_id],
    );
    assert_eq!(svc_stop.status.code(), Some(0), "{svc_stop:?}");

    let sc_missing = run_lyrel(
        daemon.path(),
        &["--json", "script", "start", "nope", "--workspace", &ws_id],
    );
    assert_eq!(sc_missing.status.code(), Some(4), "{sc_missing:?}");

    // Hidden COMPAT `worktree` ls / create / archive mapped to workspace semantics
    let wt_ls = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "worktree", "ls"]));
    assert!(
        wt_ls["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["workspaceId"] == ws_id)
    );
    let dir2 = TempDir::new().unwrap();
    let wt_create = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "worktree",
            "create",
            "--cwd",
            dir2.path().to_str().unwrap(),
            "--title",
            "WT Compat",
        ],
    );
    assert_eq!(wt_create.status.code(), Some(0), "{wt_create:?}");
    let wt_id = parse_json_stdout(&wt_create)["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let wt_arch = run_lyrel(daemon.path(), &["--json", "worktree", "archive", &wt_id]);
    assert_eq!(wt_arch.status.code(), Some(0), "{wt_arch:?}");

    // Workspace archive + missing exit code 4
    let ws_arch = run_lyrel(daemon.path(), &["--json", "workspace", "archive", &ws_id]);
    assert_eq!(ws_arch.status.code(), Some(0), "{ws_arch:?}");
    let ws_missing = run_lyrel(daemon.path(), &["--json", "workspace", "setup", "ws_nope"]);
    assert_eq!(ws_missing.status.code(), Some(4), "{ws_missing:?}");

    // Project delete + missing exit code 4
    let p_del = run_lyrel(daemon.path(), &["--json", "project", "delete", &project_id]);
    assert_eq!(p_del.status.code(), Some(0), "{p_del:?}");
    let p_missing = run_lyrel(daemon.path(), &["--json", "project", "delete", "proj_nope"]);
    assert_eq!(p_missing.status.code(), Some(4), "{p_missing:?}");
}

#[test]
fn terminal_lifecycle_works_against_real_terminal_worker() {
    let daemon = DaemonGuard::start();
    let dir = TempDir::new().unwrap();

    let created = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "terminal",
            "create",
            "--cwd",
            dir.path().to_str().unwrap(),
            "--name",
            "cli-term",
        ],
    );
    assert_eq!(
        created.status.code(),
        Some(0),
        "terminal create failed: stdout={} stderr={}",
        String::from_utf8_lossy(&created.stdout),
        String::from_utf8_lossy(&created.stderr)
    );
    let term_json = parse_json_stdout(&created);
    let term_cwd = term_json["terminal"]["cwd"].as_str().unwrap_or("");
    assert!(
        !term_cwd.starts_with(r"\\?\"),
        "terminal cwd must not carry Windows verbatim prefix: {term_cwd:?}"
    );
    let term_id = term_json["terminal"]["id"]
        .as_str()
        .or_else(|| term_json["terminal"]["terminalId"].as_str())
        .unwrap()
        .to_owned();

    let ls = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "terminal", "ls"]));
    assert!(ls["terminals"].as_array().unwrap().iter().any(|t| {
        t["id"].as_str() == Some(&term_id) || t["terminalId"].as_str() == Some(&term_id)
    }));

    let sent = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "terminal",
            "send-keys",
            &term_id,
            "--enter",
            "echo",
            "LYREL_TERM_OK",
        ],
    );
    assert_eq!(sent.status.code(), Some(0), "{sent:?}");

    // Wait briefly until PTY output reflects the echoed marker (bounded polling, no blind assert).
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_output = false;
    while Instant::now() < deadline {
        let cap = run_lyrel(daemon.path(), &["--json", "terminal", "capture", &term_id]);
        assert_eq!(cap.status.code(), Some(0), "{cap:?}");
        let body = parse_json_stdout(&cap);
        if body["output"]
            .as_str()
            .unwrap_or("")
            .contains("LYREL_TERM_OK")
        {
            saw_output = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        saw_output,
        "expected terminal capture to include LYREL_TERM_OK"
    );

    let killed = run_lyrel(daemon.path(), &["--json", "terminal", "kill", &term_id]);
    assert_eq!(killed.status.code(), Some(0), "{killed:?}");

    let missing = run_lyrel(
        daemon.path(),
        &["--json", "terminal", "kill", "term_missing"],
    );
    assert_eq!(missing.status.code(), Some(4), "{missing:?}");
}

#[test]
fn clone_offline_bare_repo_registers_workspace_and_rejects_flag_injection() {
    let daemon = DaemonGuard::start();
    let (_fixture, bare_repo) = init_local_bare_repo();
    let dest_parent = TempDir::new().unwrap();
    let dest = dest_parent.path().join("cloned-app");

    // Reject leading `-` flag injection with exit code 2.
    let bad = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "clone",
            "--dir",
            dest.to_str().unwrap(),
            "--",
            "--upload-pack=evil",
        ],
    );
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");

    let out = run_lyrel(
        daemon.path(),
        &[
            "--json",
            "clone",
            bare_repo.to_str().unwrap(),
            "--dir",
            dest.to_str().unwrap(),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "clone failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = parse_json_stdout(&out);
    assert_eq!(body["ok"], true);
    assert!(dest.join("README.md").is_file());
    let ws_id = body["workspace"]["workspaceId"].as_str().unwrap();

    let ls = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "workspace", "ls"]));
    assert!(
        ls["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["workspaceId"] == ws_id)
    );
}

#[test]
fn implicit_directory_routes_to_open_project_wakeup_dry_run() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();

    let out = run_lyrel_env(
        home.path(),
        &["--json", project_dir.path().to_str().unwrap()],
        &[("LYREL_OPEN_PROJECT_DRY_RUN", "1")],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "implicit <dir> failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body = parse_json_stdout(&out);
    assert_eq!(body["action"], "open-project");
    assert_eq!(body["dryRun"], true);
    assert!(
        body["url"]
            .as_str()
            .unwrap()
            .starts_with("lyrel://open-project?dir=")
    );
}

#[test]
fn protected_host_password_returns_auth_denied_exit_code_3() {
    let daemon = DaemonGuard::start();

    let set_pw = run_lyrel_with_stdin(
        daemon.path(),
        &["--json", "daemon", "set-password", "--password-stdin"],
        "cli-secret-pw\n",
    );
    assert_eq!(set_pw.status.code(), Some(0), "{set_pw:?}");

    // Worker reload re-binds ephemeral port 0, so query the live listen address.
    let status_after = parse_json_stdout(&run_lyrel(daemon.path(), &["--json", "status"]));
    let live_listen = status_after["listen"]
        .as_str()
        .unwrap_or(&daemon.listen)
        .to_owned();

    // Unauthenticated CLI request MUST fail with exit code 3 (auth denied).
    let denied = run_lyrel(
        daemon.path(),
        &["--json", "--host", &live_listen, "agent", "ls"],
    );
    assert_eq!(
        denied.status.code(),
        Some(3),
        "expected exit code 3 for password-protected daemon: stdout={} stderr={}",
        String::from_utf8_lossy(&denied.stdout),
        String::from_utf8_lossy(&denied.stderr)
    );

    // Providing the matching password via LYREL_PASSWORD succeeds.
    let ok = run_lyrel_env(
        daemon.path(),
        &["--json", "--host", &live_listen, "agent", "ls"],
        &[("LYREL_PASSWORD", "cli-secret-pw")],
    );
    assert_eq!(ok.status.code(), Some(0), "{ok:?}");
}
