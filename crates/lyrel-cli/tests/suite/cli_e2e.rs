//! Real-process end-to-end tests for #628 (M4b-4):
//! - Migrated subcommands: `status`, `doctor`, `server`, `ws`/`ls`/`new`/`tab`/`pane`/`split`,
//!   `cp` (local & `-m` Next v4 RPC/BULK), `forward`, `preview`, `worktree`, `skill`, `agents`,
//!   `launch` (`GuiOpen` callback routing), and `-m` remote targeting.
//! - Zero dependency on legacy `lyrel-protocol`, `lyrel-core`, or `rio-vt`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::push::WorkspaceEvent;
use lyrel_wire::terminal::ClientRequest;
use serde_json::Value;
use tempfile::TempDir;

fn lyrel_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel"))
}

fn sibling_bin(name: &str) -> PathBuf {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let candidate = lyrel_bin().with_file_name(&exe);
    assert!(
        candidate.exists(),
        "expected {name} binary at {} (build with `-p lyrel-runtime -p lyrel-holder -p lyrel-cli` first)",
        candidate.display()
    );
    candidate
}

struct LiveRuntime {
    child: Child,
    state: PathBuf,
}

impl LiveRuntime {
    fn start(root: &Path, name: &str, host_id: &str) -> Self {
        let state = root.join(name);
        let runtime_bin = sibling_bin("lyrel-runtime");
        let holder_bin = sibling_bin("lyrel-holder");
        let child = Command::new(&runtime_bin)
            .arg(&state)
            .arg(&holder_bin)
            .env("LYREL_RUNTIME_HOST_ID", host_id)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.join("runtime-endpoint.json").exists() {
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint at {}",
                state.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { child, state }
    }
}

impl Drop for LiveRuntime {
    fn drop(&mut self) {
        if let Ok(mut client) = PushClient::connect(&self.state) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_lyrel(runtime_dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(lyrel_bin());
    cmd.arg("--runtime-dir")
        .arg(runtime_dir)
        .args(args)
        .env_remove("LYREL_CONFIG_DIR")
        .env_remove("LYREL_WS")
        .env_remove("LYREL_PANE")
        .env_remove("LYREL_BLOCK_ID");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("run lyrel")
}

fn run_json(runtime_dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let out = run_lyrel(runtime_dir, &full, extra_env);
    assert!(
        out.status.success(),
        "lyrel {:?} failed (code {:?}):\nstdout: {}\nstderr: {}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from lyrel {:?}: {e}\nstdout: {}",
            args,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

#[test]
fn status_doctor_and_converged_ws_tab_pane_commands_work_against_runtime() {
    let tmp = TempDir::new().unwrap();
    let rt = LiveRuntime::start(tmp.path(), "local-rt", "cli-v4-local");

    // 1. status & doctor & runtime status (plus hidden `server` compatibility alias)
    let status = run_json(&rt.state, &["status"], &[]);
    assert_eq!(status["host_id"], "cli-v4-local");
    assert_eq!(status["protocol_version"], 4);

    let rt_status = run_json(&rt.state, &["runtime", "status"], &[]);
    assert_eq!(rt_status["host_id"], "cli-v4-local");
    assert_eq!(rt_status["pid"], status["pid"]);

    let srv_status = run_json(&rt.state, &["server", "status"], &[]);
    assert_eq!(srv_status["host_id"], "cli-v4-local");
    assert_eq!(srv_status["pid"], status["pid"]);

    let doc = run_json(&rt.state, &["doctor"], &[]);
    assert_eq!(doc["runtime"]["reachable"], true);
    assert_eq!(doc["runtime"]["protocol_version"], 4);

    // 2. Converged ws / ls / tab / pane / split onto Next block/layout
    let created = run_json(&rt.state, &["ws", "new"], &[]);
    let ws_id = created["workspace_id"].as_str().unwrap().to_owned();
    let first_block = created["block_id"].as_str().unwrap().to_owned();

    let ls = run_json(&rt.state, &["ls"], &[]);
    let workspaces = ls["workspaces"].as_array().unwrap();
    assert!(
        workspaces
            .iter()
            .any(|w| w["workspace_id"].as_str() == Some(ws_id.as_str()))
    );

    let tab_added = run_json(&rt.state, &["tab", "new", &ws_id], &[]);
    let second_block = tab_added["block_id"].as_str().unwrap().to_owned();

    let tabs = run_json(&rt.state, &["tab", "ls", &ws_id], &[]);
    assert_eq!(tabs["tabs"].as_array().unwrap().len(), 2);

    let split = run_json(&rt.state, &["split", &first_block, "--vertical"], &[]);
    let third_block = split["block_id"].as_str().unwrap().to_owned();
    assert_eq!(split["axis"], "vertical");

    let panes = run_json(&rt.state, &["pane", "ls", &ws_id], &[]);
    assert_eq!(panes["panes"].as_array().unwrap().len(), 3);

    // Close one pane and one tab, then clean up workspace.
    let _ = run_json(&rt.state, &["pane", "close", &third_block], &[]);
    let _ = run_json(&rt.state, &["tab", "close", &second_block], &[]);
    let _ = run_json(&rt.state, &["ws", "rm", &ws_id], &[]);

    let agents = run_json(&rt.state, &["agents"], &[]);
    assert!(agents["agents"].is_array());
}

#[test]
fn cp_remote_m_targeting_preview_forward_launch_skill_and_worktree_run_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let local_rt = LiveRuntime::start(tmp.path(), "local-rt", "local-host");
    let remote_rt = LiveRuntime::start(tmp.path(), "remote-rt", "remote-box");
    let remote_dir_str = remote_rt.state.to_string_lossy().into_owned();
    let env_remote = [("LYREL_RUNTIME_MACHINE_DIR_DEVBOX", remote_dir_str.as_str())];

    // 1. `-m devbox status` targets the remote Lyrel runtime.
    let remote_status = run_json(&local_rt.state, &["-m", "devbox", "status"], &env_remote);
    assert_eq!(remote_status["host_id"], "remote-box");

    // 2. `lyrel cp` copies local -> remote (Next v4 Host RPC + BULK) and remote -> local!
    let src_file = tmp.path().join("hello.txt");
    let payload = "hello from next v4 bulk transfer!\n".repeat(1200); // > 16 KiB to exercise BULK chunking
    std::fs::write(&src_file, &payload).unwrap();
    let remote_dest = tmp.path().join("remote-copy.txt");
    let remote_dest_arg = format!("devbox:{}", remote_dest.display());
    let cp_up = run_json(
        &local_rt.state,
        &["cp", src_file.to_str().unwrap(), &remote_dest_arg],
        &env_remote,
    );
    assert_eq!(cp_up["ok"], true);
    assert_eq!(std::fs::read_to_string(&remote_dest).unwrap(), payload);

    let downloaded = tmp.path().join("downloaded.txt");
    let cp_down = run_json(
        &local_rt.state,
        &["cp", &remote_dest_arg, downloaded.to_str().unwrap()],
        &env_remote,
    );
    assert_eq!(cp_down["ok"], true);
    assert_eq!(std::fs::read_to_string(&downloaded).unwrap(), payload);

    // 3. `preview`, `forward open`, and `launch` (`GuiOpen`) route through `lyrel-runtime` app callbacks!
    let mut desktop = PushClient::connect(&local_rt.state).unwrap();
    desktop.subscribe_app_events().unwrap();

    let preview_res = run_json(
        &local_rt.state,
        &["preview", "http://localhost:5173/app"],
        &[],
    );
    assert_eq!(preview_res["delivered"], true);

    let fwd_open = run_json(&local_rt.state, &["forward", "open", "3000"], &[]);
    assert_eq!(fwd_open["opened"], true);
    assert_eq!(fwd_open["url"], "http://localhost:3000");

    let fwd_url_only = run_json(
        &local_rt.state,
        &["forward", "open", "8080", "--url-only"],
        &[],
    );
    assert_eq!(fwd_url_only["url"], "http://localhost:8080");
    assert_eq!(fwd_url_only["opened"], false);

    let open_dir = tmp.path().join("open-target");
    std::fs::create_dir_all(&open_dir).unwrap();
    let launch_res = run_json(&local_rt.state, &[open_dir.to_str().unwrap()], &[]);
    assert_eq!(launch_res["delivered"], true);
    assert_eq!(launch_res["launched"], false);

    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while events.len() < 3 && Instant::now() < deadline {
        if let Some(PushNotice::WorkspaceEvent(ev)) =
            desktop.next(Duration::from_millis(100)).unwrap()
        {
            events.push(ev);
        }
    }
    assert_eq!(events.len(), 3);
    assert!(matches!(
        &events[0],
        WorkspaceEvent::Preview { url, .. } if url == "http://localhost:5173/app"
    ));
    assert!(matches!(
        &events[1],
        WorkspaceEvent::BrowserOpen { url, .. } if url == "http://localhost:3000"
    ));
    assert!(matches!(
        &events[2],
        WorkspaceEvent::GuiOpen { path: Some(p), .. } if p == &open_dir.to_string_lossy()
    ));
    drop(desktop);

    // 4. `skill` subcommands work against a temp project directory.
    let project_dir = tmp.path().join("skill-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let show = run_json(&local_rt.state, &["skill", "show"], &[]);
    assert!(show["content"].as_str().unwrap().contains("lyrel"));
    let setup = run_json(
        &local_rt.state,
        &["skill", "setup", "--project", project_dir.to_str().unwrap()],
        &[],
    );
    assert_eq!(setup["action"], "installed");
    let status = run_json(
        &local_rt.state,
        &[
            "skill",
            "status",
            "--project",
            project_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(status["status"], "installed");
    let removed = run_json(
        &local_rt.state,
        &[
            "skill",
            "remove",
            "--project",
            project_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(removed["action"], "removed");

    // 5. `worktree` subcommands (`ls`, `new`, `rm`) work against a real temporary Git repository.
    let repo_dir = tmp.path().join("git-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo_dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@lyrel.dev"]);
    git(&["config", "user.name", "Lyrel Test"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    let wt_ls = run_json(
        &local_rt.state,
        &["worktree", "ls", "--repo", repo_dir.to_str().unwrap()],
        &[],
    );
    assert_eq!(wt_ls["worktrees"].as_array().unwrap().len(), 1);

    let wt_new = run_json(
        &local_rt.state,
        &[
            "worktree",
            "new",
            "feat-one",
            "--from",
            "main",
            "--no-setup",
            "--repo",
            repo_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(wt_new["name"], "feat-one");
    assert!(Path::new(wt_new["path"].as_str().unwrap()).is_dir());

    let wt_rm = run_json(
        &local_rt.state,
        &[
            "worktree",
            "rm",
            "feat-one",
            "--force",
            "--close-panes",
            "--repo",
            repo_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(wt_rm["removed"], true);
}

#[test]
fn worktree_rm_close_panes_preserves_unrelated_terminals_and_cli_enables_disk_history_by_default() {
    let tmp = TempDir::new().unwrap();
    let rt = LiveRuntime::start(tmp.path(), "wt-rt", "local-host");

    // 1. Open an unrelated terminal outside any worktree via production CLI `ws new`.
    let outside_dir = tmp.path().join("unrelated-project");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let ws_new = run_json(&rt.state, &["new", outside_dir.to_str().unwrap()], &[]);
    assert!(ws_new["workspace_id"].as_str().is_some());

    // Verify production CLI opened the terminal with `disk_history = true` by default!
    let mut client = PushClient::connect(&rt.state).unwrap();
    let (infos, _) = client
        .host_rpc(lyrel_wire::host::HostRequest::TerminalListInfo)
        .unwrap()
        .unwrap();
    let lyrel_wire::host::HostResponse::TerminalListInfo(arr) = infos else {
        panic!("expected TerminalListInfo response, got {infos:?}");
    };
    assert_eq!(arr.len(), 1);
    assert!(
        arr[0].disk_history,
        "production CLI must open terminals with disk_history=true by default"
    );
    let unrelated_id = arr[0].id;

    // 2. Create a real Git repo and worktree.
    let repo_dir = tmp.path().join("git-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo_dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@lyrel.dev"]);
    git(&["config", "user.name", "Lyrel Test"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "initial"]);

    // Invalid `--agent` MUST fail before creating any worktree.
    let bad_agent = run_lyrel(
        &rt.state,
        &[
            "--json",
            "worktree",
            "new",
            "bad-wt",
            "--agent",
            "nonexistent-agent-slug",
            "--repo",
            repo_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert!(!bad_agent.status.success(), "unknown --agent must fail");

    // Create a real worktree (spawns a terminal with cwd inside the worktree).
    let wt_new = run_json(
        &rt.state,
        &[
            "worktree",
            "new",
            "feat-isolated",
            "--from",
            "main",
            "--no-setup",
            "--repo",
            repo_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(wt_new["name"], "feat-isolated");

    // Now there should be 2 live terminals: the unrelated one + the worktree one.
    let (infos_before, _) = client
        .host_rpc(lyrel_wire::host::HostRequest::TerminalListInfo)
        .unwrap()
        .unwrap();
    let lyrel_wire::host::HostResponse::TerminalListInfo(before_arr) = infos_before else {
        panic!("expected TerminalListInfo response, got {infos_before:?}");
    };
    assert_eq!(before_arr.len(), 2);

    // 3. Remove the worktree with `--close-panes` -> MUST close ONLY the worktree
    //    terminal and keep the unrelated terminal 100% alive!
    let wt_rm = run_json(
        &rt.state,
        &[
            "worktree",
            "rm",
            "feat-isolated",
            "--force",
            "--close-panes",
            "--repo",
            repo_dir.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(wt_rm["removed"], true);
    assert_eq!(wt_rm["closed_terminals"], 1);

    let (infos_after, _) = client
        .host_rpc(lyrel_wire::host::HostRequest::TerminalListInfo)
        .unwrap()
        .unwrap();
    let lyrel_wire::host::HostResponse::TerminalListInfo(after_arr) = infos_after else {
        panic!("expected TerminalListInfo response, got {infos_after:?}");
    };
    let alive_remaining: Vec<_> = after_arr.iter().filter(|item| item.alive).collect();
    assert_eq!(
        alive_remaining.len(),
        1,
        "only the unrelated terminal outside the worktree MUST remain alive, got: {after_arr:?}"
    );
    assert_eq!(alive_remaining[0].id, unrelated_id);
}
