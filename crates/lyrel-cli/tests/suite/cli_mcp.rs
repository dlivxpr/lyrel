//! End-to-end real-process integration tests for M3c #618:
//! 1. `lyrel-cli` core commands (`api`, `block`, `layout`, `inbox`, `send`, `wait`,
//!    `agents`, `capture`, `run`, `exec`) operating end-to-end against a live Next
//!    `lyrel-runtime` v3 process.
//! 2. Four-permission stdio `lyrel mcp` JSON-RPC 2.0 server:
//!    - Default scopes `read_status,deliver_inbox` filter `tools/list` to authorized
//!      `methods!` entries only.
//!    - Unauthorized `mutate_workspace` and `inject_pty` calls are rejected at both
//!      the MCP layer and `lyrel-runtime`.
//!    - Explicit scope grants expose the corresponding `methods!` tools and enforce
//!      the exact same runtime error codes, `op_id` idempotency, and PTY injection
//!      authorization rules as `lyrel-cli`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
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
    fn start(root: &Path) -> Self {
        let state = root.join("next-state");
        let runtime_bin = sibling_bin("lyrel-runtime");
        let holder_bin = sibling_bin("lyrel-holder");
        let mut child = Command::new(&runtime_bin)
            .arg(&state)
            .arg(&holder_bin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.join("terminal-runtime-v2.json").exists() {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("lyrel-runtime exited prematurely with {status}");
            }
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child, state }
    }
}

impl Drop for LiveRuntime {
    fn drop(&mut self) {
        if let Ok(mut client) = lyrel_client::PushClient::connect(&self.state) {
            let _ = client.request(lyrel_wire::terminal::ClientRequest::Shutdown);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_cli(state: &Path, args: &[&str]) -> Output {
    Command::new(lyrel_bin())
        .arg("--runtime-dir")
        .arg(state)
        .args(args)
        .output()
        .expect("run lyrel cli")
}

fn run_cli_json(state: &Path, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let out = run_cli(state, &full);
    assert!(
        out.status.success(),
        "lyrel {args:?} failed (code {:?}):\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from lyrel {args:?}: {e}\nraw stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn echo_shell_cmd(marker: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![
            "pwsh.exe".into(),
            "-NoProfile".into(),
            "-Command".into(),
            format!("Write-Output '{marker}'; exit 0"),
        ]
    }
    #[cfg(not(windows))]
    {
        vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("printf '{marker}\\n'; exit 0"),
        ]
    }
}

fn interactive_shell_cmd() -> Vec<String> {
    #[cfg(windows)]
    {
        vec![
            "pwsh.exe".into(),
            "-NoProfile".into(),
            "-Command".into(),
            "Write-Output 'READY_SHELL'; while ($null -ne ($line = [Console]::ReadLine())) { if ($line -eq 'exit') { break }; Write-Output \"ECHO:$line\" }".into(),
        ]
    }
    #[cfg(not(windows))]
    {
        vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'READY_SHELL\\n'; while IFS= read -r line; do if [ \"$line\" = exit ]; then break; fi; printf 'ECHO:%s\\n' \"$line\"; done".into(),
        ]
    }
}

#[test]
fn cli_core_commands_operate_end_to_end_against_next_v3_runtime() {
    let dir = TempDir::new().unwrap();
    let rt = LiveRuntime::start(dir.path());

    // 1. `lyrel api list` & `lyrel api describe`
    let catalog = run_cli_json(&rt.state, &["api", "list"]);
    assert_eq!(catalog["protocol_version"], lyrel_wire::push::VERSION);
    let methods = catalog["methods"].as_array().unwrap();
    assert!(methods.iter().any(|m| m["name"] == "workspace.split_block"));
    assert!(methods.iter().any(|m| m["name"] == "inbox.deliver"));
    assert!(methods.iter().any(|m| m["name"] == "agent.wait"));

    let desc = run_cli_json(&rt.state, &["api", "describe", "workspace.split_block"]);
    assert_eq!(desc["method"]["idempotency"], "op_id");

    // 2. `lyrel run` executes a command in Next runtime, captures exit code & output
    let run_cmd = echo_shell_cmd("NEXT_V3_RUN_OK");
    let mut run_args = vec!["run", "--"];
    let run_refs: Vec<&str> = run_cmd.iter().map(String::as_str).collect();
    run_args.extend_from_slice(&run_refs);
    let run_res = run_cli_json(&rt.state, &run_args);
    assert_eq!(run_res["exit"], 0);
    assert_eq!(run_res["exit_code_known"], true);

    // 3. Start a kept interactive terminal via `lyrel run --wait=false --keep`
    let shell_cmd = interactive_shell_cmd();
    let mut spawn_args = vec!["run", "--wait=false", "--keep", "--"];
    let shell_refs: Vec<&str> = shell_cmd.iter().map(String::as_str).collect();
    spawn_args.extend_from_slice(&shell_refs);
    let spawned = run_cli_json(&rt.state, &spawn_args);
    let term_id = spawned["terminal"]["id"].as_str().unwrap().to_owned();
    let term_gen = spawned["terminal"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();

    // 4. `lyrel block split` with explicit op_id -> idempotent replay + `lyrel layout show` + `receipt`
    let ws_id = "11111111-1111-4111-8111-111111111111";
    let block_id = "22222222-2222-4222-8222-222222222222";
    let op_id = "33333333-3333-4333-8333-333333333333";
    let term_spec = format!("{term_id}:{term_gen}");

    let first_receipt = run_cli_json(
        &rt.state,
        &[
            "block",
            "split",
            ws_id,
            "--block-id",
            block_id,
            "--op-id",
            op_id,
            "--expected-rev",
            "0",
            "--horizontal",
            "--terminal",
            &term_spec,
        ],
    );
    assert_eq!(first_receipt["layout_rev"], 1);

    // Replaying the same op_id returns the exact same receipt idempotently.
    let replay_receipt = run_cli_json(
        &rt.state,
        &[
            "block",
            "split",
            ws_id,
            "--block-id",
            block_id,
            "--op-id",
            op_id,
            "--expected-rev",
            "0",
            "--horizontal",
            "--terminal",
            &term_spec,
        ],
    );
    assert_eq!(first_receipt, replay_receipt);

    let layout = run_cli_json(&rt.state, &["layout", "show", ws_id]);
    assert_eq!(layout["layout_rev"], 1);
    assert!(layout["blocks"].get(block_id).is_some());

    let stored_receipt = run_cli_json(&rt.state, &["layout", "receipt", ws_id, op_id]);
    assert_eq!(stored_receipt["op_id"], op_id);

    // 5. `lyrel send` defaults to Inbox-first delivery; `lyrel inbox read` & `ack` consume cleanly.
    let sent = run_cli_json(&rt.state, &["send", block_id, "build green"]);
    assert_eq!(sent["outcome"], "inbox_delivered");
    assert_eq!(sent["message_id"], 1);

    let inbox_peek = run_cli_json(&rt.state, &["inbox", "read", block_id]);
    assert_eq!(inbox_peek["messages"].as_array().unwrap().len(), 1);
    assert_eq!(inbox_peek["messages"][0]["body"], "build green");

    let acked = run_cli_json(&rt.state, &["inbox", "ack", block_id, "--up-to", "1"]);
    assert_eq!(acked["acked"], 1);
    assert_eq!(acked["remaining"], 0);

    // 6. Fail-closed `--inject-pty`: unauthorized injection is rejected with PtyInjectionUnauthorized.
    let unauth = run_cli(
        &rt.state,
        &["--json", "send", block_id, "hello", "--inject-pty"],
    );
    assert!(!unauth.status.success());
    let stderr = String::from_utf8_lossy(&unauth.stderr);
    assert!(
        stderr.contains("PtyInjectionDenied"),
        "expected PtyInjectionDenied, got: {stderr}"
    );

    // 7. Grant a revocable PTY token via `lyrel block pty-token grant`, then `--inject-pty --submit` succeeds!
    let token_grant = run_cli_json(
        &rt.state,
        &[
            "block",
            "pty-token",
            "grant",
            "--block",
            block_id,
            "--ttl",
            "60",
        ],
    );
    let secret = token_grant["secret"].as_str().unwrap().to_owned();

    // Wait briefly until shell prints READY_SHELL, then verify `lyrel capture --plain`
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut captured_ready = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", block_id, "--plain"]);
        if cap["text"].as_str().unwrap_or("").contains("READY_SHELL") {
            captured_ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(captured_ready, "expected READY_SHELL in `lyrel capture`");

    // Authorized PTY inject + submit
    let injected = run_cli_json(
        &rt.state,
        &[
            "send",
            block_id,
            "ping_from_cli",
            "--inject-pty",
            "--submit",
            "--pty-token",
            &secret,
            "--draft-wait-ms",
            "50",
        ],
    );
    assert_eq!(injected["outcome"], "pty_injected");
    assert_eq!(injected["submitted"], true);

    // Verify echoed output appears in `lyrel capture --plain`
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut saw_echo = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", block_id, "--plain"]);
        if cap["text"]
            .as_str()
            .unwrap_or("")
            .contains("ECHO:ping_from_cli")
        {
            saw_echo = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_echo, "expected ECHO:ping_from_cli in `lyrel capture`");

    // 8. `lyrel exec` against the live Next block with authorized PTY token
    let exec_res = run_cli_json(
        &rt.state,
        &[
            "exec",
            block_id,
            "--pty-token",
            &secret,
            "--timeout",
            "2",
            "--",
            "exec_probe_42",
        ],
    );
    assert!(
        exec_res["output"]
            .as_str()
            .unwrap_or("")
            .contains("ECHO:exec_probe_42")
            || exec_res["submitted"] == true
    );

    // 9. `lyrel wait` returns atomic snapshot + cursor & `lyrel agents` lists the block
    let wait_res = run_cli_json(&rt.state, &["wait", block_id, "--timeout", "0"]);
    assert_eq!(wait_res["snapshot"]["block_id"], block_id);
    assert!(wait_res["cursor"].is_u64());

    let agents_res = run_cli_json(&rt.state, &["agents"]);
    let agents = agents_res["agents"].as_array().unwrap();
    assert!(agents.iter().any(|a| a["block_id"] == block_id));
}

struct McpProcess {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl McpProcess {
    fn start(state: &Path, extra_args: &[&str]) -> Self {
        let mut child = Command::new(lyrel_bin())
            .arg("--runtime-dir")
            .arg(state)
            .arg("mcp")
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lyrel mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        writeln!(self.stdin, "{req}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "lyrel mcp closed stdout unexpectedly");
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("invalid JSON-RPC response: {e}\nline: {line}"))
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn lyrel_mcp_enforces_four_way_permissions_default_filtering_and_explicit_scope_grants() {
    let dir = TempDir::new().unwrap();
    let rt = LiveRuntime::start(dir.path());

    let ws_id = "44444444-4444-4444-8444-444444444444";
    let block_id = "55555555-5555-4555-8555-555555555555";
    let op_id = "66666666-6666-4666-8666-666666666666";

    // 1. Default `lyrel mcp` (no --scopes): defaults to `read_status,deliver_inbox`.
    let mut default_mcp = McpProcess::start(&rt.state, &[]);

    let init = default_mcp.call(1, "initialize", json!({}));
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "lyrel-mcp");

    let tools_resp = default_mcp.call(2, "tools/list", json!({}));
    let tools = tools_resp["result"]["tools"].as_array().unwrap();
    let tool_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();

    // Default scopes MUST expose read_status & deliver_inbox tools:
    assert!(tool_names.contains(&"api.list"));
    assert!(tool_names.contains(&"inbox.deliver"));
    assert!(tool_names.contains(&"inbox.read"));
    assert!(tool_names.contains(&"agent.wait"));
    assert!(tool_names.contains(&"agent.send"));

    // Default scopes MUST NOT expose mutate_workspace or inject_pty tools:
    assert!(!tool_names.contains(&"workspace.split_block"));
    assert!(!tool_names.contains(&"workspace.move_block"));
    assert!(!tool_names.contains(&"workspace.close_block_leaf"));
    assert!(!tool_names.contains(&"terminal.open"));
    assert!(!tool_names.contains(&"agent.pty_token.grant"));
    assert!(!tool_names.contains(&"agent.pty_token.revoke"));
    assert!(!tool_names.contains(&"agent.pty_confirm.respond"));

    // Calling unauthorized mutate_workspace tool directly must fail with PermissionDenied.
    let denied_mutate = default_mcp.call(
        3,
        "tools/call",
        json!({
            "name": "workspace.split_block",
            "arguments": {
                "workspace_id": ws_id,
                "op_id": op_id,
                "expected_layout_rev": 0,
                "new_block_id": block_id,
                "block": { "type": "unknown", "kind": "mcp.test", "raw_payload": "{}" },
                "axis": "horizontal",
                "first": false
            }
        }),
    );
    assert!(
        denied_mutate["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("PermissionDenied"),
        "expected PermissionDenied for workspace.split_block, got: {denied_mutate}"
    );

    // Calling unauthorized inject_pty tool must fail with PermissionDenied.
    let denied_pty = default_mcp.call(
        4,
        "tools/call",
        json!({
            "name": "agent.pty_token.grant",
            "arguments": {
                "scope": { "scope": "block", "block_id": block_id }
            }
        }),
    );
    assert!(
        denied_pty["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("PermissionDenied"),
        "expected PermissionDenied for agent.pty_token.grant, got: {denied_pty}"
    );

    // Calling `agent.send` with mode=inject_pty must ALSO fail with PermissionDenied!
    let denied_send_pty = default_mcp.call(
        5,
        "tools/call",
        json!({
            "name": "agent.send",
            "arguments": {
                "target_block": block_id,
                "text": "rm -rf /",
                "mode": { "mode": "inject_pty", "submit": true }
            }
        }),
    );
    assert!(
        denied_send_pty["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("PermissionDenied"),
        "expected PermissionDenied for agent.send inject_pty, got: {denied_send_pty}"
    );

    // Authorized default call: inbox.deliver + inbox.read succeeds.
    let delivered = default_mcp.call(
        6,
        "tools/call",
        json!({
            "name": "inbox.deliver",
            "arguments": {
                "target_block": block_id,
                "body": "report via mcp",
                "kind": "status"
            }
        }),
    );
    assert_eq!(delivered["result"]["isError"], false);
    assert_eq!(delivered["result"]["structuredContent"]["message_id"], 1);

    drop(default_mcp);

    // 2. Explicit scopes: grant all four scopes -> exposes full methods! set, enforces
    //    op_id idempotency and exact runtime PTY injection authorization rules.
    let mut full_mcp = McpProcess::start(
        &rt.state,
        &[
            "--scopes",
            "read_status,deliver_inbox,mutate_workspace,inject_pty",
        ],
    );
    let _ = full_mcp.call(1, "initialize", json!({}));
    let full_tools = full_mcp.call(2, "tools/list", json!({}));
    let full_names: Vec<&str> = full_tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(full_names.contains(&"workspace.split_block"));
    assert!(full_names.contains(&"terminal.open"));
    assert!(full_names.contains(&"agent.pty_token.grant"));

    // Open a real terminal via MCP `terminal.open`
    let shell_cmd = interactive_shell_cmd();
    let opened = full_mcp.call(
        3,
        "tools/call",
        json!({
            "name": "terminal.open",
            "arguments": {
                "argv": shell_cmd,
                "size": { "cols": 80, "rows": 24 }
            }
        }),
    );
    assert_eq!(opened["result"]["isError"], false);
    let term_obj = opened["result"]["structuredContent"].clone();

    // `workspace.split_block` twice with the same `op_id` -> identical idempotent receipt!
    let split_args = json!({
        "name": "workspace.split_block",
        "arguments": {
            "workspace_id": ws_id,
            "op_id": op_id,
            "expected_layout_rev": 0,
            "new_block_id": block_id,
            "block": { "type": "terminal", "terminal": term_obj },
            "axis": "horizontal",
            "first": false
        }
    });
    let r1 = full_mcp.call(4, "tools/call", split_args.clone());
    assert_eq!(r1["result"]["isError"], false);
    let r2 = full_mcp.call(5, "tools/call", split_args);
    assert_eq!(r2["result"]["isError"], false);
    assert_eq!(
        r1["result"]["structuredContent"],
        r2["result"]["structuredContent"]
    );

    // With inject_pty scope granted, `agent.send` mode=inject_pty STILL enforces runtime
    // fail-closed PTY token authorization (`PtyInjectionUnauthorized`)!
    let no_token = full_mcp.call(
        6,
        "tools/call",
        json!({
            "name": "agent.send",
            "arguments": {
                "target_block": block_id,
                "text": "hello",
                "mode": { "mode": "inject_pty", "submit": false }
            }
        }),
    );
    assert_eq!(no_token["result"]["isError"], true);
    assert!(
        no_token["result"]["structuredContent"]["code"]
            .as_str()
            .unwrap_or("")
            .contains("PtyInjectionDenied"),
        "expected PtyInjectionDenied from runtime, got: {no_token}"
    );

    // Grant PTY token via MCP, then inject_pty succeeds!
    let grant = full_mcp.call(
        7,
        "tools/call",
        json!({
            "name": "agent.pty_token.grant",
            "arguments": {
                "scope": { "scope": "block", "block_id": block_id },
                "ttl_secs": 60
            }
        }),
    );
    assert_eq!(grant["result"]["isError"], false);
    let secret = grant["result"]["structuredContent"]["secret"]
        .as_str()
        .unwrap()
        .to_owned();

    let ok_inject = full_mcp.call(
        8,
        "tools/call",
        json!({
            "name": "agent.send",
            "arguments": {
                "target_block": block_id,
                "text": "hello_from_mcp",
                "mode": {
                    "mode": "inject_pty",
                    "submit": false,
                    "token": secret
                }
            }
        }),
    );
    assert_eq!(ok_inject["result"]["isError"], false);
    assert_eq!(
        ok_inject["result"]["structuredContent"]["outcome"],
        "pty_injected"
    );
}
