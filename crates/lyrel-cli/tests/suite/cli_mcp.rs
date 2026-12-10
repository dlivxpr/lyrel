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
use uuid::Uuid;

fn lyrel_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel"))
}

fn sibling_bin(name: &str) -> PathBuf {
    let bin_dir =
        lyrel_test_support::sibling_bins::ensure_sibling_bins(&["lyrel-runtime", "lyrel-holder"]);
    bin_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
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
        while !state.join("runtime-endpoint.json").exists() {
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
fn cli_core_commands_operate_end_to_end_against_runtime() {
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

    // 2. `lyrel run` executes a command in Lyrel runtime, captures exit code & output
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

    // Wait briefly until shell prints READY_SHELL, then verify `lyrel capture`
    // (always rendered grid text) shows it.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut captured_ready = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", block_id]);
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

    // Verify echoed output appears in `lyrel capture`
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut saw_echo = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", block_id]);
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

    // 8. `lyrel exec` against the live block with authorized PTY token: the
    //    echo shell emits no TurnCompleted, so the wait runs the full
    //    --timeout and the exit code is 124 (the `timeout(1)` convention).
    let exec_out = run_cli(
        &rt.state,
        &[
            "--json",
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
    assert_eq!(
        exec_out.status.code(),
        Some(124),
        "exec must exit 124 on timeout: {}",
        String::from_utf8_lossy(&exec_out.stderr)
    );
    let exec_res: Value = serde_json::from_slice(&exec_out.stdout).unwrap();
    assert_eq!(exec_res["timed_out"], true);
    assert_eq!(exec_res["submitted"], true);
    assert_eq!(exec_res["block_id"], json!(block_id));

    // The echoed line still lands in the pane while the wait runs.
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut saw_exec_echo = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", block_id]);
        if cap["text"]
            .as_str()
            .unwrap_or("")
            .contains("ECHO:exec_probe_42")
        {
            saw_exec_echo = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        saw_exec_echo,
        "expected ECHO:exec_probe_42 in `lyrel capture`"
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

    // Default scopes MUST NOT expose mutate_workspace or inject_pty tools,
    // and `patch.apply` MUST NEVER be exposed regardless of scopes (ADR-0016).
    assert!(!tool_names.contains(&"workspace.split_block"));
    assert!(!tool_names.contains(&"workspace.move_block"));
    assert!(!tool_names.contains(&"workspace.close_block_leaf"));
    assert!(!tool_names.contains(&"terminal.open"));
    assert!(!tool_names.contains(&"agent.pty_token.grant"));
    assert!(!tool_names.contains(&"agent.pty_token.revoke"));
    assert!(!tool_names.contains(&"agent.pty_confirm.respond"));
    assert!(!tool_names.contains(&"patch.apply"));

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
    assert!(full_names.contains(&"workspace.update_block"));
    assert!(full_names.contains(&"workspace.resize_split"));
    assert!(full_names.contains(&"terminal.open"));
    assert!(full_names.contains(&"agent.pty_token.grant"));
    assert!(!full_names.contains(&"patch.apply"));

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

/// Derive structurally valid (not necessarily semantically meaningful) tool
/// arguments from a method's declared `params_schema` so the exhaustive
/// contract test can invoke every MCP-exposed method.
fn schema_derived_args(entry: &lyrel_wire::methods::MethodEntry) -> Value {
    fn value_for(schema: &Value) -> Value {
        if let Some(values) = schema.get("enum").and_then(Value::as_array) {
            return values.first().cloned().unwrap_or(Value::Null);
        }
        let types = schema
            .get("type")
            .map(|t| {
                if let Some(arr) = t.as_array() {
                    arr.iter().filter_map(Value::as_str).collect::<Vec<_>>()
                } else {
                    vec![t.as_str().unwrap_or_default()]
                }
            })
            .unwrap_or_default();
        let ty = types
            .iter()
            .find(|t| **t != "null")
            .copied()
            .unwrap_or("string");
        match ty {
            "string" => {
                if schema.get("format").and_then(Value::as_str) == Some("uuid") {
                    json!("22222222-2222-4222-8222-222222222222")
                } else {
                    json!("probe")
                }
            }
            "integer" => json!(schema.get("minimum").and_then(Value::as_u64).unwrap_or(1)),
            "boolean" => json!(true),
            "array" => json!([]),
            "object" => {
                let mut obj = serde_json::Map::new();
                if let Some(props) = schema.get("properties").and_then(Value::as_object)
                    && let Some(required) = schema.get("required").and_then(Value::as_array)
                {
                    for field in required {
                        let Some(name) = field.as_str() else { continue };
                        let Some(field_schema) = props.get(name) else {
                            continue;
                        };
                        obj.insert(name.to_string(), value_for(field_schema));
                    }
                }
                Value::Object(obj)
            }
            _ => Value::Null,
        }
    }
    let schema = (entry.params_schema)();
    value_for(&schema)
}

#[test]
fn mcp_methods_contract_is_exhaustive_over_the_canonical_table() {
    use std::collections::HashSet as StdHashSet;
    let dir = TempDir::new().unwrap();
    let rt = LiveRuntime::start(dir.path());

    let mut mcp = McpProcess::start(
        &rt.state,
        &[
            "--scopes",
            "read_status,deliver_inbox,mutate_workspace,inject_pty",
        ],
    );
    let _ = mcp.call(1, "initialize", json!({}));

    // 1. `tools/list` exposes EXACTLY the mcp_exposed methods — no more, no less.
    let tools = mcp.call(2, "tools/list", json!({}));
    let names: StdHashSet<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let expected: StdHashSet<&str> = lyrel_wire::methods::METHODS
        .iter()
        .filter(|entry| entry.mcp_exposed)
        .map(|entry| entry.name)
        .collect();
    assert_eq!(
        names, expected,
        "tools/list must mirror mcp_exposed exactly"
    );

    // 2. Every mcp_exposed method has a real dispatch branch: invoking it may
    //    fail with domain errors, but never with UnknownMethod / NotMcpExposed.
    for (seq, entry) in lyrel_wire::methods::METHODS
        .iter()
        .filter(|entry| entry.mcp_exposed)
        .enumerate()
    {
        let response = mcp.call(
            10 + seq as u64,
            "tools/call",
            json!({
                "name": entry.name,
                "arguments": schema_derived_args(entry),
            }),
        );
        let text = response.to_string();
        assert!(
            !text.contains("UnknownMethod") && !text.contains("NotMcpExposed"),
            "{} must dispatch over MCP, got: {text}",
            entry.name
        );
    }

    // 3. `patch.apply` is rejected at the MCP boundary even with full scopes.
    let patch = mcp.call(
        99,
        "tools/call",
        json!({
            "name": "patch.apply",
            "arguments": {
                "op_id": "33333333-3333-4333-8333-333333333333",
                "surface_id": "probe",
                "node_id": "probe",
                "patch_sha256": "00".repeat(32),
                "files": []
            }
        }),
    );
    assert_eq!(
        patch["error"]["data"]["code"], "NotMcpExposed",
        "patch.apply must never dispatch over MCP: {patch}"
    );

    // 4. Positive dispatch for the two H2-wired workspace mutations.
    let ws_id = "44444444-4444-4444-8444-444444444444";
    let block_id = "55555555-5555-4555-8555-555555555555";
    let second_block = "66666666-6666-4666-8666-666666666666";
    let unknown_block = |kind: &str| {
        json!({
            "type": "unknown", "kind": kind, "raw_payload": "{}"
        })
    };
    let split_root = mcp.call(
        100,
        "tools/call",
        json!({
            "name": "workspace.split_block",
            "arguments": {
                "workspace_id": ws_id,
                "op_id": "33333333-3333-4333-8333-333333333333",
                "expected_layout_rev": 0,
                "new_block_id": block_id,
                "block": unknown_block("mcp.contract"),
                "axis": "horizontal",
                "first": false
            }
        }),
    );
    assert_eq!(split_root["result"]["isError"], false, "{split_root}");

    let split_pair = mcp.call(
        101,
        "tools/call",
        json!({
            "name": "workspace.split_block",
            "arguments": {
                "workspace_id": ws_id,
                "op_id": "33333333-3333-4333-8333-333333333334",
                "expected_layout_rev": 1,
                "anchor": block_id,
                "new_block_id": second_block,
                "block": unknown_block("mcp.contract.second"),
                "axis": "vertical",
                "first": false
            }
        }),
    );
    assert_eq!(split_pair["result"]["isError"], false, "{split_pair}");

    let updated = mcp.call(
        102,
        "tools/call",
        json!({
            "name": "workspace.update_block",
            "arguments": {
                "workspace_id": ws_id,
                "op_id": "33333333-3333-4333-8333-333333333335",
                "expected_layout_rev": 2,
                "block_id": block_id,
                "expected_block_rev": null,
                "block": unknown_block("mcp.contract.updated")
            }
        }),
    );
    assert_eq!(updated["result"]["isError"], false, "{updated}");
    assert_eq!(
        updated["result"]["structuredContent"]["layout_rev"], 3,
        "update_block must commit a new layout rev: {updated}"
    );

    let resized = mcp.call(
        103,
        "tools/call",
        json!({
            "name": "workspace.resize_split",
            "arguments": {
                "workspace_id": ws_id,
                "op_id": "33333333-3333-4333-8333-333333333336",
                "expected_layout_rev": 3,
                "path": [],
                "ratio_bps": 3000
            }
        }),
    );
    assert_eq!(resized["result"]["isError"], false, "{resized}");

    let snapshot = mcp.call(
        104,
        "tools/call",
        json!({
            "name": "workspace.snapshot",
            "arguments": { "workspace_id": ws_id }
        }),
    );
    let root = &snapshot["result"]["structuredContent"]["root"];
    assert_eq!(root["node"], "split", "{snapshot}");
    assert_eq!(
        root["ratio_bps"], 3000,
        "resize_split must stick: {snapshot}"
    );
    assert_eq!(
        snapshot["result"]["structuredContent"]["blocks"][block_id]["kind"], "mcp.contract.updated",
        "update_block must replace the payload: {snapshot}"
    );
}

#[test]
fn mcp_reconnects_and_reapplies_scopes_after_runtime_restart() {
    let dir = TempDir::new().unwrap();
    let mut rt = LiveRuntime::start(dir.path());

    // Default scopes on purpose: PermissionDenied after reconnect proves the
    // session's exact scope set was re-applied, never widened.
    let mut mcp = McpProcess::start(&rt.state, &[]);
    let init = mcp.call(1, "initialize", json!({}));
    assert_eq!(init["result"]["serverInfo"]["name"], "lyrel-mcp");
    let listed = mcp.call(2, "tools/list", json!({}));
    assert!(listed["result"]["tools"].as_array().unwrap().len() >= 8);

    // Kill the runtime under the live MCP session.
    let _ = rt.child.kill();
    let _ = rt.child.wait();

    let failed = mcp.call(
        3,
        "tools/call",
        json!({
            "name": "inbox.deliver",
            "arguments": {
                "target_block": "55555555-5555-4555-8555-555555555555",
                "body": "while runtime is down"
            }
        }),
    );
    assert_eq!(
        failed["result"]["isError"], true,
        "dead runtime must fail: {failed}"
    );

    // Restart the runtime on the same state directory.
    let _rt2 = LiveRuntime::start(dir.path());

    // Subsequent tool calls transparently reconnect...
    let mut recovered = Value::Null;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let attempt = mcp.call(
            4,
            "tools/call",
            json!({
                "name": "api.list",
                "arguments": {}
            }),
        );
        if attempt["result"]["isError"] == false {
            recovered = attempt;
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(
        recovered["result"]["isError"], false,
        "tools/call must recover after runtime restart"
    );

    // ...with the configured scopes still restricted: mutate_workspace stays denied.
    let denied = mcp.call(
        5,
        "tools/call",
        json!({
            "name": "workspace.split_block",
            "arguments": {
                "workspace_id": "44444444-4444-4444-8444-444444444444",
                "op_id": "33333333-3333-4333-8333-333333333333",
                "expected_layout_rev": 0,
                "new_block_id": "55555555-5555-4555-8555-555555555555",
                "block": { "type": "unknown", "kind": "mcp.test", "raw_payload": "{}" },
                "axis": "horizontal",
                "first": false
            }
        }),
    );
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("PermissionDenied"),
        "scopes must be re-applied after reconnect, got: {denied}"
    );
}

#[test]
fn mcp_long_wait_crosses_the_transport_timeout_without_frame_misalignment() {
    let dir = TempDir::new().unwrap();
    let rt = LiveRuntime::start(dir.path());

    let mut mcp = McpProcess::start(&rt.state, &[]);
    let _ = mcp.call(1, "initialize", json!({}));

    // 13 s > 12 s transport reply timeout: chunked slices must carry the wait,
    // and the very next tool call on the same stdio session must still align.
    let quiet_block = "77777777-7777-4777-8777-777777777777";
    let started = Instant::now();
    let waited = mcp.call(
        2,
        "tools/call",
        json!({
            "name": "agent.wait",
            "arguments": {
                "block_id": quiet_block,
                "timeout_ms": 13000
            }
        }),
    );
    let elapsed = started.elapsed();
    assert_eq!(waited["result"]["isError"], false, "{waited}");
    assert_eq!(
        waited["result"]["structuredContent"]["timed_out"], true,
        "a quiet block must time out: {waited}"
    );
    assert!(
        elapsed >= Duration::from_secs(12),
        "the wait must run past the 12s transport timeout, took {elapsed:?}"
    );

    let after = mcp.call(
        3,
        "tools/call",
        json!({
            "name": "inbox.deliver",
            "arguments": {
                "target_block": quiet_block,
                "body": "after the long wait"
            }
        }),
    );
    assert_eq!(
        after["result"]["isError"], false,
        "late frames must not misalign the next call: {after}"
    );
    assert_eq!(
        after["result"]["structuredContent"]["message_id"], 1,
        "{after}"
    );
}

#[test]
fn cli_v4_wait_exec_send_pane_split_and_doctor_contracts() {
    let dir = TempDir::new().unwrap();
    let rt = LiveRuntime::start(dir.path());

    let created = run_cli_json(&rt.state, &["ws", "new"]);
    let ws_id = created["workspace_id"].as_str().unwrap().to_owned();
    let first_block = created["block_id"].as_str().unwrap().to_owned();

    // 1. `pane split` honors --ratio (basis points) and prints the bare new
    //    Block UUID for scripts.
    let split = run_cli(
        &rt.state,
        &["pane", "split", &first_block, "--h", "--ratio", "3000"],
    );
    assert!(
        split.status.success(),
        "pane split failed: {}",
        String::from_utf8_lossy(&split.stderr)
    );
    let new_block = String::from_utf8_lossy(&split.stdout).trim().to_owned();
    assert!(
        Uuid::parse_str(&new_block).is_ok(),
        "non-JSON pane split stdout must be the bare new Block UUID, got: {new_block:?}"
    );
    let layout = run_cli_json(&rt.state, &["layout", "show", &ws_id]);
    assert_eq!(
        layout["root"]["ratio_bps"], 3000,
        "--ratio must reach the layout: {layout}"
    );

    // 2. A retired `%42` pane address is rejected by `pane split` and `send`.
    let bad_split = run_cli(&rt.state, &["pane", "split", "%42", "--h"]);
    assert!(!bad_split.status.success(), "%42 split must fail");
    let bad_send = run_cli(&rt.state, &["send", "%42", "hello"]);
    assert!(!bad_send.status.success(), "%42 send must fail");
    let stderr = String::from_utf8_lossy(&bad_send.stderr);
    assert!(
        stderr.contains("retired") || stderr.contains("Block UUID"),
        "error must explain the retired address: {stderr}"
    );

    // 3. `lyrel wait` exits 124 on timeout — with and without --since-cursor.
    for extra in [&[][..], &["--since-cursor", "0"][..]] {
        let mut args = vec!["wait", &new_block, "--timeout", "1"];
        args.extend_from_slice(extra);
        let out = run_cli(&rt.state, &args);
        assert_eq!(
            out.status.code(),
            Some(124),
            "lyrel wait {:?} must exit 124 on timeout (stdout: {})",
            args,
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // 4. `lyrel wait` without --timeout blocks until a lifecycle event arrives.
    let mut waiting = Command::new(lyrel_bin())
        .arg("--runtime-dir")
        .arg(&rt.state)
        .args(["wait", &new_block])
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn indefinite lyrel wait");
    std::thread::sleep(Duration::from_millis(700));
    let mut direct = lyrel_client::PushClient::connect(&rt.state).unwrap();
    direct
        .report_hook(
            Uuid::parse_str(&new_block).unwrap(),
            lyrel_wire::agent::BlockActivityState::Working,
            Some("turn started".to_string()),
            None,
            false,
        )
        .unwrap();
    let status = waiting.wait().expect("wait for indefinite lyrel wait");
    assert!(
        status.success(),
        "indefinite lyrel wait must exit 0 once an event arrives"
    );

    // 5. Ghost flags and the removed `ws rename` are usage errors (exit 2).
    for ghost in [
        vec!["wait", "--until", "done"],
        vec!["wait", "--changed"],
        vec!["wait", "--interval", "500"],
        vec!["capture", "--plain"],
        vec!["exec", "--raw", "--", "echo", "hi"],
        vec!["run", "--ws", &ws_id, "--", "echo", "hi"],
        vec!["split", "--horizontal", "--focus"],
        vec!["ws", "rename", "a", "b"],
    ] {
        let out = run_cli(&rt.state, &ghost);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{ghost:?} must be a usage error"
        );
    }

    // 6. An echo shell, filed into the workspace, gives observable keystroke
    //    and paste effects.
    let shell_cmd = interactive_shell_cmd();
    let mut run_args = vec!["run", "--wait=false", "--keep", "--"];
    let shell_refs: Vec<&str> = shell_cmd.iter().map(String::as_str).collect();
    run_args.extend_from_slice(&shell_refs);
    let spawned = run_cli_json(&rt.state, &run_args);
    let echo_term_id = spawned["terminal"]["id"].as_str().unwrap().to_owned();
    let echo_term_gen = spawned["terminal"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let layout = run_cli_json(&rt.state, &["layout", "show", &ws_id]);
    let rev = layout["layout_rev"].as_u64().unwrap();
    let echo_block = Uuid::new_v4().to_string();
    let echo_op = Uuid::new_v4().to_string();
    let term_spec = format!("{echo_term_id}:{echo_term_gen}");
    let filed = run_cli_json(
        &rt.state,
        &[
            "block",
            "split",
            &ws_id,
            "--anchor",
            &first_block,
            "--block-id",
            &echo_block,
            "--op-id",
            &echo_op,
            "--expected-rev",
            &rev.to_string(),
            "--horizontal",
            "--terminal",
            &term_spec,
        ],
    );
    assert_eq!(filed["layout_rev"], rev + 1, "echo block filed: {filed}");
    // Wait for the fixture to reach its echo loop.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut ready = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", &echo_block]);
        if cap["text"].as_str().unwrap_or("").contains("READY_SHELL") {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "echo fixture must print READY_SHELL");

    // 7. `lyrel exec` waits the full timeout (never truncated at ~500 ms) and
    //    exits 124 when the turn never completes.
    let grant = run_cli_json(
        &rt.state,
        &[
            "block",
            "pty-token",
            "grant",
            "--block",
            &echo_block,
            "--ttl",
            "120",
        ],
    );
    let secret = grant["secret"].as_str().unwrap().to_owned();
    let started = Instant::now();
    let exec = run_cli(
        &rt.state,
        &[
            "--json",
            "exec",
            &echo_block,
            "--pty-token",
            &secret,
            "--timeout",
            "2",
            "--",
            "exec_slow_probe",
        ],
    );
    let exec_elapsed = started.elapsed();
    assert_eq!(
        exec.status.code(),
        Some(124),
        "exec on a turn-less shell must time out with 124: {}",
        String::from_utf8_lossy(&exec.stderr)
    );
    assert!(
        exec_elapsed >= Duration::from_secs(2),
        "exec must wait the full timeout, took {exec_elapsed:?}"
    );

    // 8. `send --key` is fail-closed: unauthorized injection is refused and
    //    nothing lands in the Inbox.
    let unauth = run_cli(&rt.state, &["send", &echo_block, "--key", "enter"]);
    assert!(!unauth.status.success(), "unauthorized --key must fail");
    let unauth_stderr = String::from_utf8_lossy(&unauth.stderr);
    assert!(
        unauth_stderr.contains("PtyInjectionDenied"),
        "expected PtyInjectionDenied, got: {unauth_stderr}"
    );
    let inbox = run_cli_json(&rt.state, &["inbox", "read", &echo_block]);
    assert_eq!(
        inbox["messages"].as_array().unwrap().len(),
        0,
        "fail-closed --key must never fall back to the Inbox: {inbox}"
    );

    // 9. Authorized `--key enter` injects a real keystroke: the echo shell
    //    answers with one more `ECHO:` line than before.
    let count_echo_lines = |text: &str| text.matches("ECHO:").count();
    let before_text = run_cli_json(&rt.state, &["capture", &echo_block])["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let before_count = count_echo_lines(&before_text);
    let authed = run_cli_json(
        &rt.state,
        &[
            "send",
            &echo_block,
            "--key",
            "enter",
            "--pty-token",
            &secret,
        ],
    );
    assert_eq!(authed["outcome"], "pty_injected", "{authed}");
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut saw_key = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", &echo_block]);
        let text = cap["text"].as_str().unwrap_or("");
        if count_echo_lines(text) > before_count {
            saw_key = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_key, "authorized --key enter must reach the terminal");

    // 10. Authorized `--paste` delivers the payload to the terminal.
    let pasted = run_cli_json(
        &rt.state,
        &[
            "send",
            &echo_block,
            "paste_probe_alpha",
            "--paste",
            "--pty-token",
            &secret,
        ],
    );
    assert_eq!(pasted["outcome"], "pty_injected", "{pasted}");
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut saw_paste = false;
    while Instant::now() < deadline {
        let cap = run_cli_json(&rt.state, &["capture", &echo_block]);
        if cap["text"]
            .as_str()
            .unwrap_or("")
            .contains("paste_probe_alpha")
        {
            saw_paste = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_paste, "authorized --paste must reach the terminal");

    // 11. `doctor` reports the canonical restart command.
    let doctor = run_cli_json(&rt.state, &["doctor"]);
    let restart = doctor["runtime"]["restart_command"]
        .as_str()
        .unwrap_or_default();
    assert!(
        restart.contains("runtime restart") && !restart.contains("server restart"),
        "doctor must recommend `lyrel runtime restart`, got: {restart}"
    );
}
