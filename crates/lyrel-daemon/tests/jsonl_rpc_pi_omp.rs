//! Offline Fake Executable contract tests for shared `JsonlRpcProcess`, **Pi**, and **OMP**.
//!
//! Compiles minimal standalone fake binaries with `rustc` into a temporary directory (zero
//! Node.js, zero network, zero `~/.paseo`/port `6767`, dynamic port `0` only).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use lyrel_daemon::access::AccessService;
use lyrel_daemon::agent_manager::{AgentManager, AgentManagerConfig, CreateAgentInput};
use lyrel_daemon::agent_queue::AgentMessageQueueStore;
use lyrel_daemon::agent_types::{
    AgentPersistenceHandle, AgentPromptInput, AgentSessionConfig, AgentStatus, AgentStreamEvent,
    LaunchWrap, PermissionResponse, ProviderClient, QuestionAnswer, RewindResult, RewindScope,
    ToolPolicy, UnmatchedToolPolicy,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::directory_sync::{DirectorySyncService, SyncCollectionService};
use lyrel_daemon::heartbeat::HeartbeatStore;
use lyrel_daemon::http_server::SharedDaemonState;
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::provider_snapshots::ProviderSnapshotManager;
use lyrel_daemon::providers::jsonl_rpc::{
    GracefulSignalScope, JsonlRpcConfig, JsonlRpcError, JsonlRpcEvent, JsonlRpcProcess,
    LedgerRegistration,
};
use lyrel_daemon::providers::omp::{
    OMP_DEFAULT_ENABLED, OMP_HOST_TOOL_LOAD_MODE, OMP_PROVIDER_ID, OmpConfig, OmpProvider,
    build_omp_native_tools, effective_signal_scope, import_omp_session_dir,
};
use lyrel_daemon::providers::pi::{
    PI_EXTENSION_ADAPTER_COUNT, PI_PROVIDER_ID, PiCommandInfo, PiConfig, PiExtensionRegistry,
    PiMcpKind, PiProvider, import_pi_session_jsonl,
};
use lyrel_daemon::tool_catalog::{LyrelToolCatalog, ToolFilter};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::broadcast;

struct FakeBins {
    _dir: TempDir,
    rpc_echo: PathBuf,
    fake_pi: PathBuf,
    fake_omp: PathBuf,
}

fn compile_fake_bin(dir: &Path, name: &str, src: &str) -> PathBuf {
    let src_path = dir.join(format!("{name}.rs"));
    fs::write(&src_path, src).expect("write fake binary source");
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let out_path = dir.join(exe_name);
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(rustc)
        .args(["--edition", "2024", "-O"])
        .arg(&src_path)
        .arg("-o")
        .arg(&out_path)
        .output()
        .expect("invoke rustc to compile fake binary");
    assert!(
        output.status.success(),
        "failed to compile {name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    out_path
}

fn fake_bins() -> &'static FakeBins {
    static BINS: OnceLock<FakeBins> = OnceLock::new();
    BINS.get_or_init(|| {
        let dir = TempDir::new().expect("create fake binaries temp dir");
        let rpc_echo = compile_fake_bin(dir.path(), "fake_rpc_echo", FAKE_RPC_ECHO_SRC);
        let fake_pi = compile_fake_bin(dir.path(), "fake_pi", FAKE_PI_SRC);
        let fake_omp = compile_fake_bin(dir.path(), "fake_omp", FAKE_OMP_SRC);
        FakeBins {
            _dir: dir,
            rpc_echo,
            fake_pi,
            fake_omp,
        }
    })
}

const FAKE_RPC_ECHO_SRC: &str = r#"
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(path) = std::env::var("FAKE_ARGS_FILE") {
        let joined = args.join("\n");
        let _ = std::fs::write(path, joined);
    }
    #[cfg(unix)]
    if let Ok(gc_pid_file) = std::env::var("FAKE_GRANDCHILD_PID_FILE") {
        if let Ok(child) = std::process::Command::new("sleep").arg("60").spawn() {
            let _ = std::fs::write(gc_pid_file, child.id().to_string());
        }
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() { continue; }
        if t.contains("\"type\":\"echo\"") || t.contains("\"type\": \"echo\"") {
            let id = extract_id(t).unwrap_or_else(|| "0".into());
            let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"argsCount\":{}}}}}", args.len());
            let _ = out.flush();
        } else if t.contains("\"type\":\"stall_forever\"") || t.contains("\"type\": \"stall_forever\"") {
            // Intentionally never respond so control timeout fires.
        } else if t.contains("\"type\":\"long_turn\"") || t.contains("\"type\": \"long_turn\"") {
            thread::sleep(Duration::from_millis(260));
            let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
            let _ = out.flush();
        } else if t.contains("\"type\":\"ignore_eof_sleep\"") || t.contains("\"type\": \"ignore_eof_sleep\"") {
            thread::sleep(Duration::from_secs(30));
        }
    }
}

fn extract_id(s: &str) -> Option<String> {
    let idx = s.find("\"id\"")?;
    let rest = s[idx + 4..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
"#;

const FAKE_PI_SRC: &str = r#"
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

fn log_line(path: &Option<String>, content: &str) {
    if let Some(p) = path {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{content}");
        }
    }
}

fn extract_str(s: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => { depth += 1; i += 1; }
            b'}' | b']' => { depth -= 1; i += 1; }
            b'"' => {
                if depth == 1 && s[i..].starts_with(&needle) {
                    let rest = s[i + needle.len()..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let val_start = after_colon.trim_start();
                        if let Some(str_body) = val_start.strip_prefix('"') {
                            let mut out = String::new();
                            let mut e = false;
                            for c in str_body.chars() {
                                if e {
                                    match c {
                                        'n' => out.push('\n'),
                                        'r' => out.push('\r'),
                                        't' => out.push('\t'),
                                        '"' => out.push('"'),
                                        '\\' => out.push('\\'),
                                        other => out.push(other),
                                    }
                                    e = false;
                                } else if c == '\\' {
                                    e = true;
                                } else if c == '"' {
                                    return Some(out);
                                } else {
                                    out.push(c);
                                }
                            }
                            return None;
                        }
                    }
                }
                in_str = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log_path = std::env::var("FAKE_PI_CMD_LOG").ok();
    let args_path = std::env::var("FAKE_PI_ARGS_LOG").ok();
    let ext_copy_path = std::env::var("FAKE_PI_EXT_COPY").ok();
    let mcp_mode = std::env::var("FAKE_PI_MCP_MODE").unwrap_or_else(|_| "none".into());
    let session_file = std::env::var("FAKE_PI_SESSION_FILE").unwrap_or_else(|_| "/tmp/pi-sess.jsonl".into());

    if let Some(ref p) = args_path {
        let _ = std::fs::write(p, args.join("\n"));
    }
    for i in 0..args.len() {
        if args[i] == "--extension" && i + 1 < args.len() {
            if let (Ok(content), Some(dst)) = (std::fs::read_to_string(&args[i + 1]), ext_copy_path.as_ref()) {
                let _ = std::fs::write(dst, content);
            }
        }
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() { continue; }
        log_line(&log_path, t);
        let cmd = extract_str(t, "type").unwrap_or_default();
        let id = extract_str(t, "id").unwrap_or_else(|| "0".into());

        match cmd.as_str() {
            "get_commands" => {
                let commands = match mcp_mode.as_str() {
                    "builtin:mcp" => "[{\"name\":\"mcp:list\",\"description\":\"List MCP tools\",\"source\":\"builtin:mcp\"}]",
                    "pi-mcp-adapter" => "[{\"name\":\"mcp\",\"description\":\"MCP adapter\",\"extension\":\"pi-mcp-adapter\"}]",
                    _ => "[{\"name\":\"help\",\"description\":\"Help\",\"source\":\"builtin\"}]",
                };
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"commands\":{commands}}}}}");
            }
            "get_available_models" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"models\":[{{\"id\":\"text-only\",\"label\":\"Text Only\",\"input\":[\"text\"]}},{{\"id\":\"vision-model\",\"label\":\"Vision Model\",\"input\":[\"text\",\"image\"]}}]}}}}");
            }
            "get_state" => {
                let sf = session_file.replace('\\', "\\\\").replace('"', "\\\"");
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"sessionId\":\"pi-sess-001\",\"sessionFile\":\"{sf}\"}}}}");
            }
            "set_model" => {
                let model = extract_str(t, "modelId").unwrap_or_default();
                let supports = model == "vision-model";
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"modelId\":\"{model}\",\"supportsImages\":{supports}}}}}");
            }
            "clear_queue" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"cleared\":[\"queued-steer-1\"]}}}}");
            }
            "abort" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{}}}}");
                let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":true}}");
            }
            "prompt" => {
                let message = extract_str(t, "message").unwrap_or_default();
                if message.contains("trigger:confirm") {
                    let _ = writeln!(out, "{{\"type\":\"extension_ui_request\",\"id\":\"ui-confirm-1\",\"method\":\"confirm\",\"title\":\"Approve?\",\"message\":\"Run command\"}}");
                    let _ = out.flush();
                } else if message.contains("trigger:select") {
                    let _ = writeln!(out, "{{\"type\":\"extension_ui_request\",\"id\":\"ui-select-1\",\"method\":\"select\",\"title\":\"Choose\",\"message\":\"Pick one\",\"options\":[\"Alpha\",\"Beta\"]}}");
                    let _ = out.flush();
                } else if message.contains("trigger:slow_turn") {
                    thread::sleep(Duration::from_millis(260));
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
                } else if message.contains("trigger:wait_interrupt") {
                    let _ = writeln!(out, "{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"working...\"}}}}");
                    let _ = out.flush();
                } else {
                    let _ = writeln!(out, "{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"ok\"}}}}");
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
                }
            }
            "extension_ui_response" => {
                let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
            }
            _ => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{}}}}");
            }
        }
        let _ = out.flush();
    }
}
"#;

const FAKE_OMP_SRC: &str = r#"
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_line(path: &Option<String>, content: &str) {
    if let Some(p) = path {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{content}");
        }
    }
}

fn extract_str(s: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => { depth += 1; i += 1; }
            b'}' | b']' => { depth -= 1; i += 1; }
            b'"' => {
                if depth == 1 && s[i..].starts_with(&needle) {
                    let rest = s[i + needle.len()..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let val_start = after_colon.trim_start();
                        if let Some(str_body) = val_start.strip_prefix('"') {
                            let mut out = String::new();
                            let mut e = false;
                            for c in str_body.chars() {
                                if e {
                                    match c {
                                        'n' => out.push('\n'),
                                        'r' => out.push('\r'),
                                        't' => out.push('\t'),
                                        '"' => out.push('"'),
                                        '\\' => out.push('\\'),
                                        other => out.push(other),
                                    }
                                    e = false;
                                } else if c == '\\' {
                                    e = true;
                                } else if c == '"' {
                                    return Some(out);
                                } else {
                                    out.push(c);
                                }
                            }
                            return None;
                        }
                    }
                }
                in_str = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log_path = std::env::var("FAKE_OMP_CMD_LOG").ok();
    let args_path = std::env::var("FAKE_OMP_ARGS_LOG").ok();
    let session_file = std::env::var("FAKE_OMP_SESSION_FILE").unwrap_or_default();

    if let Some(ref p) = args_path {
        let _ = std::fs::write(p, args.join("\n"));
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() { continue; }
        log_line(&log_path, t);
        let cmd = extract_str(t, "type").unwrap_or_default();
        let id = extract_str(t, "id").unwrap_or_else(|| "0".into());

        match cmd.as_str() {
            "register_host_tools" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"registered\":true}}}}");
            }
            "get_state" => {
                let sf = session_file.replace('\\', "\\\\").replace('"', "\\\"");
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"sessionId\":\"omp-sess-001\",\"sessionFile\":\"{sf}\",\"fastModeEnabled\":false,\"fastModeActive\":false,\"thinkingLevel\":\"high\"}}}}");
            }
            "get_available_models" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"models\":[{{\"id\":\"k3.1-pro\",\"provider\":\"kimi-code\",\"name\":\"K3.1 Pro\",\"reasoning\":true,\"thinking\":{{\"efforts\":[\"low\",\"high\",\"max\"],\"defaultLevel\":\"high\"}}}}]}}}}");
            }
            "get_commands" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"commands\":[{{\"name\":\"status\",\"description\":\"Status\"}}]}}}}");
            }
            "switch_session" => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"switched\":true}}}}");
            }
            "prompt" => {
                let msg = extract_str(t, "message").unwrap_or_default();
                if let Some(tool) = msg.strip_prefix("trigger:host_tool:") {
                    let _ = writeln!(out, "{{\"type\":\"host_tool_call\",\"id\":\"tc-1\",\"name\":\"{tool}\",\"arguments\":{{\"text\":\"hello\"}}}}");
                } else if msg.contains("trigger:child_session") {
                    let _ = writeln!(out, "{{\"type\":\"child_session_started\",\"childSessionId\":\"sub-42\",\"title\":\"Research child\"}}");
                    let _ = writeln!(out, "{{\"type\":\"child_session_event\",\"childSessionId\":\"sub-42\",\"item\":{{\"text\":\"scanning\"}}}}");
                    let _ = writeln!(out, "{{\"type\":\"child_session_ended\",\"childSessionId\":\"sub-42\",\"status\":\"completed\"}}");
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}");
                } else if msg.contains("trigger:async_job") {
                    let _ = writeln!(out, "{{\"type\":\"async_job_started\",\"jobId\":\"job-99\"}}");
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":false}}");
                } else if msg.contains("finish:async_job") {
                    let _ = writeln!(out, "{{\"type\":\"async_job_completed\",\"jobId\":\"job-99\"}}");
                    let _ = writeln!(out, "{{\"type\":\"settled\"}}");
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}");
                } else {
                    let _ = writeln!(out, "{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"omp-ok\"}}}}");
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}");
                }
            }
            "host_tool_result" => {
                let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}");
            }
            _ => {
                let _ = writeln!(out, "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{}}}}");
            }
        }
        let _ = out.flush();
    }
}
"#;

async fn wait_for_event<F>(
    rx: &mut broadcast::Receiver<AgentStreamEvent>,
    timeout_dur: Duration,
    mut pred: F,
) -> AgentStreamEvent
where
    F: FnMut(&AgentStreamEvent) -> bool,
{
    let deadline = Instant::now() + timeout_dur;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for stream event");
        let evt = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("event timeout")
            .expect("event channel open");
        if pred(&evt) {
            return evt;
        }
    }
}

fn read_json_lines(path: &Path) -> Vec<Value> {
    let raw = fs::read_to_string(path).unwrap_or_default();
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid json line"))
        .collect()
}

fn base_session_config(provider: &str, cwd: &Path, agent_id: &str) -> AgentSessionConfig {
    AgentSessionConfig {
        agent_id: agent_id.to_owned(),
        provider: provider.to_owned(),
        cwd: cwd.to_string_lossy().into_owned(),
        model: None,
        mode: None,
        thinking: None,
        provider_options: BTreeMap::new(),
        tool_policy: ToolPolicy::default(),
        background: false,
        internal: false,
        launch_wrap: None,
        credentials_dir: None,
        mcp_endpoint: None,
        open_patch: None,
        ..Default::default()
    }
}

#[tokio::test]
async fn jsonl_rpc_shell_false_timeouts_and_ledger() {
    let bins = fake_bins();
    let temp = TempDir::new().expect("temp dir");
    let args_file = temp.path().join("args.txt");
    let ledger = Arc::new(ManagedProcessLedger::system(temp.path()));

    let tricky_arg = "hello world; echo $HOME & | \"quoted\"";
    let mut cfg = JsonlRpcConfig::new(
        bins.rpc_echo.to_string_lossy().into_owned(),
        vec![tricky_arg.to_owned()],
    );
    cfg.env.insert(
        "FAKE_ARGS_FILE".to_owned(),
        args_file.to_string_lossy().into_owned(),
    );
    cfg.control_timeout = Duration::from_millis(120);
    cfg.ledger_registration = Some(LedgerRegistration {
        ledger: Arc::clone(&ledger),
        provider: "test-rpc".to_owned(),
        kind: "echo".to_owned(),
    });

    let proc = JsonlRpcProcess::spawn(cfg).await.expect("spawn echo rpc");

    // Registered immediately in ManagedProcessLedger.
    assert!(proc.ledger_record_id().is_some());
    assert_eq!(ledger.list().len(), 1);

    // shell: false preserved verbatim argument (allow cold binary exec scan on first RPC).
    let echo = proc
        .request_with_timeout(json!({ "type": "echo" }), Duration::from_secs(2))
        .await
        .expect("echo");
    assert_eq!(echo["data"]["argsCount"], 1);
    let recorded_args = fs::read_to_string(&args_file).expect("read args file");
    assert_eq!(recorded_args, tricky_arg);

    // Control-plane request enforces control_timeout.
    let err = proc
        .request(json!({ "type": "stall_forever" }))
        .await
        .expect_err("stalled control request must time out");
    assert!(matches!(err, JsonlRpcError::Timeout { .. }));
    assert_eq!(err.code(), "jsonl_rpc_timeout");

    // Long-turn send has NO timeout and completes even though 260ms > 120ms control_timeout.
    let mut rx = proc.subscribe();
    proc.send_unbounded(json!({ "type": "long_turn" }))
        .await
        .expect("send unbounded long_turn");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let evt = tokio::time::timeout(deadline - Instant::now(), rx.recv())
            .await
            .expect("long_turn did not complete")
            .expect("channel open");
        if let JsonlRpcEvent::Message(val) = evt
            && val["type"] == "agent_end"
        {
            break;
        }
    }

    proc.shutdown().await;
    // Removed cleanly from ledger on shutdown.
    assert!(ledger.list().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn jsonl_rpc_graceful_signal_scope_single_vs_group() {
    let bins = fake_bins();
    let temp = TempDir::new().expect("temp dir");

    for scope in [
        GracefulSignalScope::SingleProcess,
        GracefulSignalScope::ProcessGroup,
    ] {
        let gc_pid_file = temp.path().join(format!(
            "gc-{}.pid",
            if scope == GracefulSignalScope::SingleProcess {
                "single"
            } else {
                "group"
            }
        ));
        let mut cfg = JsonlRpcConfig::new(bins.rpc_echo.to_string_lossy().into_owned(), vec![]);
        cfg.env.insert(
            "FAKE_GRANDCHILD_PID_FILE".to_owned(),
            gc_pid_file.to_string_lossy().into_owned(),
        );
        cfg.graceful_signal_scope = scope;
        cfg.graceful_shutdown_timeout = Duration::from_millis(300);
        cfg.force_shutdown_timeout = Duration::from_millis(500);

        let proc = JsonlRpcProcess::spawn(cfg).await.expect("spawn");
        let _ = proc.request(json!({ "type": "echo" })).await.expect("echo");

        // Wait for grandchild PID file.
        let deadline = Instant::now() + Duration::from_secs(2);
        let gc_pid: u32 = loop {
            if let Ok(text) = fs::read_to_string(&gc_pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "grandchild pid file missing");
            tokio::time::sleep(Duration::from_millis(15)).await;
        };

        proc.send_unbounded(json!({ "type": "ignore_eof_sleep" }))
            .await
            .expect("enter ignore sleep");
        proc.shutdown().await;
        tokio::time::sleep(Duration::from_millis(80)).await;

        let alive = unsafe { libc::kill(gc_pid as libc::pid_t, 0) } == 0;
        match scope {
            GracefulSignalScope::SingleProcess => {
                assert!(alive, "SingleProcess must NOT kill grandchild process");
                unsafe {
                    libc::kill(gc_pid as libc::pid_t, libc::SIGKILL);
                }
            }
            GracefulSignalScope::ProcessGroup => {
                assert!(!alive, "ProcessGroup MUST terminate grandchild process");
            }
        }
    }
}

#[test]
fn pi_extension_registry_covers_11_extensions_and_detects_mcp() {
    let reg = PiExtensionRegistry::default_registry();
    assert_eq!(reg.len(), PI_EXTENSION_ADAPTER_COUNT);
    assert_eq!(reg.len(), 11);

    let builtin = reg.detect_mcp_from_commands(&[PiCommandInfo {
        name: "mcp:list".to_owned(),
        description: "List MCP".to_owned(),
        source: Some("builtin:mcp".to_owned()),
        extension: None,
        location: None,
    }]);
    assert_eq!(builtin.mcp_kind, PiMcpKind::BuiltinMcp);
    assert!(builtin.has_builtin_mcp);

    let adapter = reg.detect_mcp_from_commands(&[PiCommandInfo {
        name: "mcp".to_owned(),
        description: "Adapter".to_owned(),
        source: None,
        extension: Some("pi-mcp-adapter".to_owned()),
        location: None,
    }]);
    assert_eq!(adapter.mcp_kind, PiMcpKind::PiMcpAdapter);
    assert!(adapter.has_pi_mcp_adapter);

    let none = reg.detect_mcp_from_commands(&[PiCommandInfo {
        name: "help".to_owned(),
        description: "Help".to_owned(),
        source: Some("builtin".to_owned()),
        extension: None,
        location: None,
    }]);
    assert_eq!(none.mcp_kind, PiMcpKind::None);
}

#[tokio::test]
async fn pi_system_prompt_mcp_ui_interrupt_image_persist_and_import() {
    let bins = fake_bins();
    let temp = TempDir::new().expect("temp dir");
    let cmd_log = temp.path().join("pi-cmds.jsonl");
    let args_log = temp.path().join("pi-args.txt");
    let ext_copy = temp.path().join("copied-ext.mjs");
    let images_dir = temp.path().join("pi-images");
    let ext_dir = temp.path().join("pi-ext");

    let mut env = BTreeMap::new();
    env.insert(
        "FAKE_PI_CMD_LOG".to_owned(),
        cmd_log.to_string_lossy().into_owned(),
    );
    env.insert(
        "FAKE_PI_ARGS_LOG".to_owned(),
        args_log.to_string_lossy().into_owned(),
    );
    env.insert(
        "FAKE_PI_EXT_COPY".to_owned(),
        ext_copy.to_string_lossy().into_owned(),
    );
    env.insert("FAKE_PI_MCP_MODE".to_owned(), "pi-mcp-adapter".to_owned());

    let provider = PiProvider::new(PiConfig {
        command: bins.fake_pi.to_string_lossy().into_owned(),
        env,
        control_timeout: Duration::from_millis(1500),
        extensions_dir: Some(ext_dir),
        images_dir: Some(images_dir.clone()),
        ..PiConfig::default()
    });
    assert!(provider.is_available().await);

    let mut cfg = base_session_config(PI_PROVIDER_ID, temp.path(), "agent-pi-1");
    cfg.model = Some("text-only".to_owned());
    cfg.provider_options.insert(
        "systemPrompt".to_owned(),
        json!("Always respond concisely with \"verified\"."),
    );

    let session = provider
        .create_session(cfg)
        .await
        .expect("create pi session");
    let mut rx = session.events();

    // 1. System prompt injected via generated before_agent_start extension.
    let args = fs::read_to_string(&args_log).expect("read args log");
    assert!(args.contains("--mode\nrpc"));
    assert!(args.contains("--extension\n"));
    let ext_content = fs::read_to_string(&ext_copy).expect("read copied extension");
    assert!(ext_content.contains("before_agent_start"));
    assert!(ext_content.contains("Always respond concisely with \\\"verified\\\"."));

    // 2. Detected pi-mcp-adapter via get_commands.
    let handle = session.describe_persistence().expect("persistence handle");
    assert_eq!(handle.metadata["detectedMcp"], json!("pi_mcp_adapter"));

    // 3. Text-only model persists inline image to disk and replaces with [Image available at: <path>].
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png";
    let b64 = BASE64_STANDARD.encode(png_bytes);
    let run = session
        .send_prompt(AgentPromptInput {
            text: "Describe this".to_owned(),
            client_message_id: None,
            attachments: vec![json!({
                "type": "image",
                "mimeType": "image/png",
                "data": b64,
            })],
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("send text-only image prompt");
    assert_eq!(run.status, AgentStatus::Idle);

    let cmds = read_json_lines(&cmd_log);
    let text_prompt = cmds
        .iter()
        .find(|c| c["type"] == "prompt")
        .expect("prompt recorded");
    let msg_text = text_prompt["message"].as_str().expect("message text");
    assert!(msg_text.contains("[Image available at: "));
    assert!(text_prompt.get("images").is_none());
    let start = msg_text.find("[Image available at: ").unwrap() + "[Image available at: ".len();
    let end = msg_text[start..].find(']').unwrap() + start;
    let persisted_path = PathBuf::from(&msg_text[start..end]);
    assert_eq!(
        fs::read(&persisted_path).expect("read persisted image"),
        png_bytes
    );

    // 4. Switching to vision-model preserves inline images without disk placeholder.
    session
        .set_model("vision-model".to_owned())
        .await
        .expect("switch to vision-model");
    session
        .send_prompt(AgentPromptInput {
            text: "Vision prompt".to_owned(),
            client_message_id: None,
            attachments: vec![json!({
                "type": "image",
                "mimeType": "image/png",
                "data": b64,
            })],
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("send vision prompt");
    let cmds = read_json_lines(&cmd_log);
    let vision_prompt = cmds
        .iter()
        .rev()
        .find(|c| c["type"] == "prompt")
        .expect("vision prompt recorded");
    assert!(
        !vision_prompt["message"]
            .as_str()
            .unwrap()
            .contains("[Image available at:")
    );
    assert_eq!(vision_prompt["images"].as_array().unwrap().len(), 1);

    // 5. extension_ui_request <-> extension_ui_response for confirm and select.
    let session_clone = Arc::clone(&session);
    let prompt_task = tokio::spawn(async move {
        session_clone
            .send_prompt(AgentPromptInput {
                text: "trigger:confirm".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
            .expect("confirm prompt")
    });
    let perm_evt = wait_for_event(&mut rx, Duration::from_secs(3), |e| {
        matches!(e, AgentStreamEvent::PermissionRequested { .. })
    })
    .await;
    let perm_id = match perm_evt {
        AgentStreamEvent::PermissionRequested { request } => {
            assert!(!request.is_question);
            request.permission_id
        }
        _ => unreachable!(),
    };
    session
        .respond_permission(PermissionResponse {
            permission_id: perm_id,
            option_id: Some("allow".to_owned()),
            cancelled: false,
            message: None,
            answers: Vec::new(),
        })
        .await
        .expect("respond confirm");
    prompt_task.await.unwrap();

    let session_clone = Arc::clone(&session);
    let select_task = tokio::spawn(async move {
        session_clone
            .send_prompt(AgentPromptInput {
                text: "trigger:select".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
            .expect("select prompt")
    });
    let q_evt = wait_for_event(&mut rx, Duration::from_secs(3), |e| {
        matches!(e, AgentStreamEvent::PermissionRequested { .. })
    })
    .await;
    let q_id = match q_evt {
        AgentStreamEvent::PermissionRequested { request } => {
            assert!(request.is_question);
            assert_eq!(request.questions[0].options.len(), 2);
            request.permission_id
        }
        _ => unreachable!(),
    };
    session
        .respond_permission(PermissionResponse {
            permission_id: q_id,
            option_id: None,
            cancelled: false,
            message: None,
            answers: vec![QuestionAnswer {
                id: "ui-select-1".to_owned(),
                skipped: false,
                value: Some("Beta".to_owned()),
                values: Vec::new(),
            }],
        })
        .await
        .expect("respond select");
    select_task.await.unwrap();

    // 6. Slow turn (> 120ms control_timeout) succeeds without timing out.
    let slow = session
        .send_prompt(AgentPromptInput {
            text: "trigger:slow_turn".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("slow turn must not time out");
    assert_eq!(slow.status, AgentStatus::Idle);

    // 7. Interrupt sends `clear_queue` strictly BEFORE `abort`.
    let session_clone = Arc::clone(&session);
    let interrupt_turn = tokio::spawn(async move {
        session_clone
            .send_prompt(AgentPromptInput {
                text: "trigger:wait_interrupt".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
            .expect("interrupted turn")
    });
    wait_for_event(&mut rx, Duration::from_secs(3), |e| {
        matches!(
            e,
            AgentStreamEvent::TimelineItem { item, .. }
                if item.get("text").or_else(|| item.get("delta")).and_then(Value::as_str) == Some("working...")
        )
    })
    .await;
    let retracted = session.interrupt().await;
    assert_eq!(retracted, vec!["queued-steer-1".to_owned()]);
    let res = interrupt_turn.await.unwrap();
    assert!(res.interrupted);

    let cmds = read_json_lines(&cmd_log);
    let clear_idx = cmds
        .iter()
        .position(|c| c["type"] == "clear_queue")
        .expect("clear_queue sent");
    let abort_idx = cmds
        .iter()
        .position(|c| c["type"] == "abort")
        .expect("abort sent");
    assert!(
        clear_idx < abort_idx,
        "clear_queue ({clear_idx}) MUST precede abort ({abort_idx})"
    );
    let ui_responses: Vec<&Value> = cmds
        .iter()
        .filter(|c| c["type"] == "extension_ui_response")
        .collect();
    assert_eq!(ui_responses.len(), 2);
    assert_eq!(ui_responses[0]["confirmed"], true);
    assert_eq!(ui_responses[1]["value"], "Beta");

    // 8. JSONL history import.
    let hist_path = temp.path().join("pi-history.jsonl");
    fs::write(
        &hist_path,
        concat!(
            "{\"type\":\"session\",\"id\":\"pi-hist-1\",\"cwd\":\"/repo\",\"parentSession\":\"root\"}\n",
            "{\"type\":\"model_change\",\"modelId\":\"vision-model\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":\"hello\",\"usage\":{\"input\":12,\"output\":34}}}\n"
        ),
    )
    .expect("write pi history");
    let imported = import_pi_session_jsonl(&hist_path).expect("import pi jsonl");
    assert_eq!(imported.session_id, "pi-hist-1");
    assert_eq!(imported.parent_session.as_deref(), Some("root"));
    assert_eq!(imported.model.as_deref(), Some("vision-model"));
    assert_eq!(imported.input_tokens, 12);
    assert_eq!(imported.output_tokens, 34);
    assert_eq!(imported.entries.len(), 2);

    session.close().await;
}

#[tokio::test]
async fn omp_native_tools_load_mode_rewind_child_jobs_signal_scope_and_import() {
    let bins = fake_bins();
    let temp = TempDir::new().expect("temp dir");

    // Default-disabled first-class built-in.
    const {
        assert!(!OMP_DEFAULT_ENABLED);
    }
    let disabled = OmpProvider::new(OmpConfig::default());
    assert!(!disabled.is_enabled());
    assert!(!disabled.is_available().await);
    assert!(disabled.supports_native_paseo_tools());
    assert_eq!(OmpProvider::default_metadata()["enabledByDefault"], false);
    assert_eq!(OmpProvider::default_metadata()["requiresOptIn"], true);

    // Unwrapped signal scope MUST always be SingleProcess.
    assert_eq!(
        effective_signal_scope(None, GracefulSignalScope::ProcessGroup),
        GracefulSignalScope::SingleProcess
    );
    let wrap = LaunchWrap {
        program: "wrapper".to_owned(),
        args: vec![],
        env: BTreeMap::new(),
    };
    assert_eq!(
        effective_signal_scope(Some(&wrap), GracefulSignalScope::ProcessGroup),
        GracefulSignalScope::ProcessGroup
    );

    // All host tools carry explicit loadMode: "essential".
    let catalog = Arc::new(LyrelToolCatalog::default_catalog());
    let projected = build_omp_native_tools(&catalog, &ToolFilter::default());
    assert!(!projected.is_empty());
    for tool in &projected {
        assert_eq!(tool["loadMode"], OMP_HOST_TOOL_LOAD_MODE);
    }

    // Prepare source session file for parentSession branching Rewind.
    let sessions_dir = temp.path().join("omp-sessions");
    fs::create_dir_all(&sessions_dir).expect("create sessions dir");
    let source_session = sessions_dir.join("omp-sess-001.jsonl");
    let source_contents = concat!(
        "{\"type\":\"session\",\"id\":\"omp-sess-001\",\"cwd\":\"/repo\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n",
        "{\"type\":\"message\",\"role\":\"user\",\"content\":\"step 1\"}\n",
        "{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"answer 1\"}\n",
        "{\"type\":\"message\",\"role\":\"user\",\"content\":\"step 2\"}\n"
    );
    fs::write(&source_session, source_contents).expect("write source omp session");

    let cmd_log = temp.path().join("omp-cmds.jsonl");
    let mut env = BTreeMap::new();
    env.insert(
        "FAKE_OMP_CMD_LOG".to_owned(),
        cmd_log.to_string_lossy().into_owned(),
    );
    env.insert(
        "FAKE_OMP_SESSION_FILE".to_owned(),
        source_session.to_string_lossy().into_owned(),
    );

    let provider = Arc::new(OmpProvider::new(OmpConfig {
        enabled: true,
        command: bins.fake_omp.to_string_lossy().into_owned(),
        env,
        sessions_dir: Some(sessions_dir.clone()),
        tool_catalog: Arc::clone(&catalog),
        // Intentionally ask for ProcessGroup when wrapped — unwrapped MUST still enforce SingleProcess.
        wrapped_signal_scope: GracefulSignalScope::ProcessGroup,
        ..OmpConfig::default()
    }));
    assert!(provider.is_available().await);

    // Wire through AgentManager to verify ZERO per-agent MCP token issuance for native-tool OMP.
    let db = Arc::new(DaemonDatabase::open(&temp.path().join("lyrel.db")).expect("db"));
    let sync = Arc::new(DirectorySyncService::new_random());
    let epoch = sync.base_generation().to_owned();
    let queues = Arc::new(AgentMessageQueueStore::new(Arc::clone(&db)));
    let heartbeats = Arc::new(HeartbeatStore::new(Arc::clone(&db)));
    let snapshots = Arc::new(ProviderSnapshotManager::new(vec![
        provider.clone() as Arc<dyn ProviderClient>
    ]));
    let manager = AgentManager::new(
        AgentManagerConfig::default(),
        db,
        snapshots,
        queues,
        heartbeats,
        sync,
        Arc::new(std::sync::Mutex::new(SyncCollectionService::new(
            epoch.clone(),
            json!({}),
        ))),
        Arc::new(std::sync::Mutex::new(SyncCollectionService::new(
            epoch,
            lyrel_protocol::session::sync::AgentQueueMeta { held: false },
        ))),
    );
    manager.set_mcp_endpoint_url("http://127.0.0.1:9999/_internal/mcp/agents");

    let created = manager
        .create_agent(CreateAgentInput {
            id: Some("omp-agent-1".to_owned()),
            provider: OMP_PROVIDER_ID.to_owned(),
            cwd: temp.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("OMP test".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy {
                preapproved: vec!["voice_speak".to_owned()],
                unmatched: UnmatchedToolPolicy::Deny,
                deny_message: Some("Blocked by policy".to_owned()),
            },
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create omp agent via manager");
    assert_eq!(created.provider, OMP_PROVIDER_ID);
    assert_eq!(
        manager.mcp_tokens().active_count(),
        0,
        "OMP native tools MUST skip per-agent MCP token issuance"
    );
    let _ = manager.archive_agent(&created.id).await;

    // Now test session behaviors directly.
    let mut cfg = base_session_config(OMP_PROVIDER_ID, temp.path(), "omp-direct-1");
    cfg.tool_policy = ToolPolicy {
        preapproved: vec!["voice_speak".to_owned()],
        unmatched: UnmatchedToolPolicy::Deny,
        deny_message: Some("Blocked by policy".to_owned()),
    };
    let session = provider
        .resume_session(
            AgentPersistenceHandle {
                provider: OMP_PROVIDER_ID.to_owned(),
                session_id: "omp-sess-001".to_owned(),
                is_session_id: true,
                metadata: BTreeMap::from([(
                    "sessionFile".to_owned(),
                    Value::String(source_session.to_string_lossy().into_owned()),
                )]),
            },
            cfg,
        )
        .await
        .expect("resume omp session");
    assert!(session.supports_native_paseo_tools());
    let mut rx = session.events();

    // Verify registered host tools all carry loadMode: "essential".
    let cmds = read_json_lines(&cmd_log);
    let reg = cmds
        .iter()
        .find(|c| c["type"] == "register_host_tools")
        .expect("register_host_tools sent");
    for tool in reg["tools"].as_array().expect("tools array") {
        assert_eq!(tool["loadMode"], "essential");
    }

    // Native host_tool_call respects ToolPolicy (allow preapproved, deny unmatched).
    session
        .send_prompt(AgentPromptInput {
            text: "trigger:host_tool:voice_speak".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("allow host tool");
    session
        .send_prompt(AgentPromptInput {
            text: "trigger:host_tool:browser_navigate".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("deny host tool");
    let cmds = read_json_lines(&cmd_log);
    let tool_results: Vec<&Value> = cmds
        .iter()
        .filter(|c| c["type"] == "host_tool_result")
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert_eq!(tool_results[0]["ok"], true);
    assert_eq!(tool_results[1]["ok"], false);
    assert_eq!(tool_results[1]["denied"], true);

    // child_session events projected as SubagentTimelineItem.
    session
        .send_prompt(AgentPromptInput {
            text: "trigger:child_session".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("child_session prompt");
    let sub_evt = wait_for_event(&mut rx, Duration::from_secs(3), |e| {
        matches!(e, AgentStreamEvent::SubagentTimelineItem { subagent_id, retired, .. } if subagent_id == "sub-42" && *retired)
    })
    .await;
    assert!(matches!(
        sub_evt,
        AgentStreamEvent::SubagentTimelineItem { .. }
    ));

    // Background async job tracking & can_stop_runtime() veto.
    assert!(session.can_stop_runtime());
    session
        .send_prompt(AgentPromptInput {
            text: "trigger:async_job".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("start async job");
    assert!(
        !session.can_stop_runtime(),
        "can_stop_runtime() MUST be false while async job is pending / unsettled"
    );
    session
        .send_prompt(AgentPromptInput {
            text: "finish:async_job".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("finish async job");
    assert!(
        session.can_stop_runtime(),
        "can_stop_runtime() MUST be true once settled and no pending async jobs"
    );

    // parentSession branching Rewind creates a new JSONL file and leaves original untouched.
    let rewind = session
        .rewind(2, RewindScope::Conversation)
        .await
        .expect("rewind omp");
    assert_eq!(
        rewind,
        RewindResult::AtTarget {
            target_seq: 2,
            scope: RewindScope::Conversation
        }
    );
    let persisted = session.describe_persistence().expect("persistence handle");
    assert_eq!(
        persisted.metadata["parentSession"],
        Value::String(source_session.to_string_lossy().into_owned())
    );
    let branched_file = PathBuf::from(persisted.metadata["sessionFile"].as_str().unwrap());
    assert_ne!(branched_file, source_session);
    assert!(branched_file.exists());
    assert_eq!(
        fs::read_to_string(&source_session).unwrap(),
        source_contents
    );

    // Session directory import preserves parentSession lineage and skips non-JSONL files.
    fs::write(sessions_dir.join("ignore.txt"), "not jsonl").expect("write noise file");
    let imported = import_omp_session_dir(&sessions_dir).expect("import omp session dir");
    assert_eq!(imported.len(), 2);
    let child = imported
        .iter()
        .find(|s| s.parent_session.is_some())
        .expect("branched session found");
    assert_eq!(
        child.parent_session.as_deref(),
        Some(source_session.to_string_lossy().as_ref())
    );
    assert_eq!(child.entries.len(), 2);

    session.close().await;
}

#[tokio::test]
async fn daemon_registers_pi_and_default_disabled_omp() {
    let temp = TempDir::new().expect("temp dir");
    let db = Arc::new(DaemonDatabase::open(&temp.path().join("lyrel.db")).expect("db"));
    let keypair =
        lyrel_daemon::access::DaemonKeyPair::load_or_generate(temp.path()).expect("keypair");
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        temp.path().to_path_buf(),
        "srv-test-04".to_owned(),
        keypair,
        Arc::new(lyrel_daemon::password_limiter::PasswordAttemptLimiter::new(
            lyrel_daemon::password_limiter::PasswordAttemptLimiterConfig::default(),
        )),
        Arc::new(lyrel_daemon::access::NoopSignInPluginHook),
    ));
    let sessions = Arc::new(lyrel_daemon::access::ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());

    let state =
        SharedDaemonState::initialize(db, access, sessions, delivery, temp.path().to_path_buf())
            .expect("initialize daemon state");

    let pi = state
        .agents
        .snapshots()
        .get_provider(PI_PROVIDER_ID)
        .expect("pi registered");
    assert!(!pi.supports_native_paseo_tools());

    let omp = state
        .agents
        .snapshots()
        .get_provider(OMP_PROVIDER_ID)
        .expect("omp registered");
    assert!(omp.supports_native_paseo_tools());
    assert!(
        !omp.is_available().await,
        "OMP must be disabled by default when registered"
    );
    assert!(omp.requires_opt_in());
    assert!(!omp.requires_configuration());
    assert!(!omp.is_enabled());

    // Opt in via persisted daemon config and confirm a fresh SharedDaemonState boot keeps it enabled.
    state
        .daemon_config
        .set_provider_enabled(OMP_PROVIDER_ID, true)
        .expect("persist omp enabled");
    let _ = omp.set_enabled(true);
    state
        .agents
        .snapshots()
        .invalidate_provider(OMP_PROVIDER_ID);
    assert!(omp.is_enabled());
    drop(state);

    let db2 = Arc::new(
        DaemonDatabase::open(&temp.path().join("lyrel.db")).expect("reopen daemon database"),
    );
    let keypair2 =
        lyrel_daemon::access::DaemonKeyPair::load_or_generate(temp.path()).expect("keypair2");
    let access2 = Arc::new(AccessService::new(
        Arc::clone(&db2),
        temp.path().to_path_buf(),
        "srv-test-04".to_owned(),
        keypair2,
        Arc::new(lyrel_daemon::password_limiter::PasswordAttemptLimiter::new(
            lyrel_daemon::password_limiter::PasswordAttemptLimiterConfig::default(),
        )),
        Arc::new(lyrel_daemon::access::NoopSignInPluginHook),
    ));
    let state2 = SharedDaemonState::initialize(
        db2,
        access2,
        Arc::new(lyrel_daemon::access::ActiveSessionRegistry::new()),
        Arc::new(SessionDelivery::new()),
        temp.path().to_path_buf(),
    )
    .expect("reinitialize daemon state");
    let omp2 = state2
        .agents
        .snapshots()
        .get_provider(OMP_PROVIDER_ID)
        .expect("omp registered after restart");
    assert!(
        omp2.is_enabled(),
        "OMP opt-in enablement must persist across daemon restart"
    );
}

#[tokio::test]
async fn pi_turn_ids_do_not_collide_after_session_reopen() {
    let bins = fake_bins();
    let temp = TempDir::new().expect("temp dir");
    let source_session = temp.path().join("pi-sess.jsonl");
    fs::write(&source_session, "").expect("write session");
    let mut env = BTreeMap::new();
    env.insert(
        "FAKE_PI_SESSION_FILE".to_owned(),
        source_session.to_string_lossy().into_owned(),
    );

    let provider = PiProvider::new(PiConfig {
        command: bins.fake_pi.to_string_lossy().into_owned(),
        env,
        ..PiConfig::default()
    });

    // Session 1 runs Turn 1
    let s1 = provider
        .create_session(base_session_config(
            PI_PROVIDER_ID,
            temp.path(),
            "pi-reopen-1",
        ))
        .await
        .expect("create session 1");
    let mut rx1 = s1.events();
    let r1 = s1
        .send_prompt(AgentPromptInput {
            text: "First message".to_owned(),
            client_message_id: Some("cmsg-1".to_owned()),
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("turn 1");
    let u1 = wait_for_event(&mut rx1, Duration::from_secs(3), |e| {
        matches!(e, AgentStreamEvent::TimelineItem { item, .. } if item["type"] == "user_message")
    })
    .await;
    let id1 = match u1 {
        AgentStreamEvent::TimelineItem { identity, .. } => identity.unwrap_or_default(),
        _ => unreachable!(),
    };
    s1.close().await;

    // Session 2 (simulating daemon restart / session reopen) runs Turn 2
    let s2 = provider
        .resume_session(
            AgentPersistenceHandle {
                provider: PI_PROVIDER_ID.to_owned(),
                session_id: "pi-sess-001".to_owned(),
                is_session_id: true,
                metadata: BTreeMap::from([(
                    "sessionFile".to_owned(),
                    Value::String(source_session.to_string_lossy().into_owned()),
                )]),
            },
            base_session_config(PI_PROVIDER_ID, temp.path(), "pi-reopen-1"),
        )
        .await
        .expect("resume session 2");
    let mut rx2 = s2.events();
    let r2 = s2
        .send_prompt(AgentPromptInput {
            text: "Second message after restart".to_owned(),
            client_message_id: Some("cmsg-2".to_owned()),
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("turn 2");
    let u2 = wait_for_event(&mut rx2, Duration::from_secs(3), |e| {
        matches!(e, AgentStreamEvent::TimelineItem { item, .. } if item["type"] == "user_message")
    })
    .await;
    let id2 = match u2 {
        AgentStreamEvent::TimelineItem { identity, .. } => identity.unwrap_or_default(),
        _ => unreachable!(),
    };
    s2.close().await;

    assert_ne!(
        r1.turn_id, r2.turn_id,
        "Turn IDs MUST NOT collide across session reopen/restart"
    );
    assert_ne!(
        id1, id2,
        "user_message identities MUST NOT collide across session reopen/restart (would overwrite Turn 1!)"
    );
}

#[tokio::test]
async fn omp_catalog_exposes_thinking_modes_fast_and_emits_user_and_assistant_items() {
    let bins = fake_bins();
    let temp = TempDir::new().expect("temp dir");
    let source_session = temp.path().join("omp-sess.jsonl");
    fs::write(&source_session, "").expect("write session");
    let cmd_log = temp.path().join("omp-parity-cmds.jsonl");
    let mut env = BTreeMap::new();
    env.insert(
        "FAKE_OMP_CMD_LOG".to_owned(),
        cmd_log.to_string_lossy().into_owned(),
    );
    env.insert(
        "FAKE_OMP_SESSION_FILE".to_owned(),
        source_session.to_string_lossy().into_owned(),
    );

    let provider = OmpProvider::new(OmpConfig {
        enabled: true,
        command: bins.fake_omp.to_string_lossy().into_owned(),
        env,
        sessions_dir: Some(temp.path().join("sessions")),
        ..OmpConfig::default()
    });

    let catalog = provider
        .fetch_catalog(
            Some(&temp.path().to_string_lossy()),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("fetch omp catalog");

    let mode_ids: Vec<&str> = catalog.modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        mode_ids,
        vec!["full", "write", "ask"],
        "OMP modes must match Paseo OMP_MODES"
    );
    let model = catalog.models.first().expect("at least one omp model");
    let thinking_ids: Vec<&str> = model
        .thinking_options
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(
        thinking_ids,
        vec!["auto", "low", "high", "max"],
        "OMP reasoning model must expose auto + efforts"
    );
    assert_eq!(model.default_thinking_option_id.as_deref(), Some("high"));

    // Verify fast_mode control is serialized as JSON control with key="fast_mode", type="toggle", icon="zap"
    let cat_json = serde_json::to_value(&catalog).expect("serialize catalog");
    let controls = cat_json["controls"]
        .as_array()
        .expect("catalog controls array");
    let fast = controls
        .iter()
        .find(|c| c["key"] == "fast_mode")
        .expect("fast_mode control present");
    assert_eq!(fast["type"], "toggle");
    assert_eq!(fast["icon"], "zap");

    // Verify live apply_options sends set_fast_mode AND send_prompt emits user_message + projected assistant_message
    let session = provider
        .create_session(base_session_config(
            OMP_PROVIDER_ID,
            temp.path(),
            "omp-parity-1",
        ))
        .await
        .expect("create omp session");
    let mut rx = session.events();

    let mut opts = BTreeMap::new();
    opts.insert("fast_mode".to_owned(), json!(true));
    session.apply_options(opts).await.expect("apply fast_mode");
    let cmds = read_json_lines(&cmd_log);
    assert!(
        cmds.iter()
            .any(|c| c["type"] == "set_fast_mode" && c["enabled"] == true),
        "apply_options(fast_mode=true) must send set_fast_mode RPC"
    );

    let r1 = session
        .send_prompt(AgentPromptInput {
            text: "Hello OMP".to_owned(),
            client_message_id: Some("omp-cmsg-1".to_owned()),
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("send omp prompt");
    let mut saw_user = false;
    let mut saw_assistant = false;
    for _ in 0..20 {
        let evt = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await;
        match evt {
            Ok(Ok(AgentStreamEvent::TimelineItem {
                item,
                client_message_id,
                ..
            })) => {
                if item["type"] == "user_message"
                    && item["text"] == "Hello OMP"
                    && client_message_id.as_deref() == Some("omp-cmsg-1")
                {
                    saw_user = true;
                }
                if item["type"] == "assistant_message" && item["text"] == "omp-ok" {
                    saw_assistant = true;
                }
                if saw_user && saw_assistant {
                    break;
                }
            }
            Ok(Ok(_)) => continue,
            _ => break,
        }
    }
    assert!(
        saw_user,
        "OMP send_prompt must emit user_message TimelineItem"
    );
    assert!(
        saw_assistant,
        "OMP must project message_update text_delta into assistant_message"
    );
    let _ = r1;
    session.close().await;
}
