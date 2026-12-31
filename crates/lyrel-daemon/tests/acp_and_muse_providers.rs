//! Offline Fake Executable contract tests for Slice 2 Ticket 05:
//! - Shared pure-Rust ndjson stdio `AcpClient` (bounded line reader, `session/new`, `session/load`,
//!   `session/resume`, streaming updates, ACP client terminals, dynamic `configOptions`, ordered
//!   permission options with **multiple `allow` NEVER auto-allowing**, `OnDemand` snapshot refresh
//!   with cross-restart disk cache, and `ManagedProcessLedger` tracking).
//! - Core & vendor-specialized ACP providers: Copilot, Cursor, Kimi, Kiro, Trae.
//! - Pure-Rust built-in former plugin ACP providers (Antigravity, Mistral Vibe, opt-in fx / Goose /
//!   Hermes, workspace-only Hoplite) and **Custom command providers** (`extends: "acp"`).
//! - **Muse Code** MSP JSON-RPC 2.0 adapter (`muse serve`, schema fingerprint check, UUIDv7
//!   `commandId`, `sessionMcp`, multi-stage approvals, subagent event projection, `session.list`).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use lyrel_daemon::agent_manager::{AgentManager, AgentManagerConfig, CreateAgentInput};
use lyrel_daemon::agent_queue::AgentMessageQueueStore;
use lyrel_daemon::agent_types::{
    AgentPromptInput, AgentSessionConfig, AgentStreamEvent, CatalogRefreshPolicy,
    McpSessionEndpoint, PermissionOption, PermissionOptionKind, PermissionResponse, ProviderClient,
    ToolPolicy, UnmatchedToolPolicy,
};
use lyrel_daemon::directory_sync::{DirectorySyncService, SyncCollectionService};
use lyrel_daemon::heartbeat::HeartbeatStore;
use lyrel_daemon::managed_processes::{
    ManagedProcessInspection, ManagedProcessLedger, ManagedProcessSnapshot, ProcessTable,
    ProcessTerminator, TerminateRequest,
};
use lyrel_daemon::provider_snapshots::ProviderSnapshotManager;
use lyrel_daemon::providers::acp_client::{
    AcpPermissionDecision, AcpProvider, AcpProviderSpec, evaluate_acp_permission,
    parse_permission_options, select_unique_allow_option,
};
use lyrel_daemon::providers::acp_providers::{
    ANTIGRAVITY_PROVIDER_ID, CustomAcpProviderConfig, DEFAULT_TRAE_INITIAL_COMMANDS_WAIT,
    FX_PROVIDER_ID, GOOSE_PROVIDER_ID, HERMES_PROVIDER_ID, HOPLITE_PROVIDER_ID,
    MISTRAL_VIBE_PROVIDER_ID, build_custom_acp_provider, builtin_acp_providers, copilot_spec,
    cursor_spec, fx_spec, goose_spec, hermes_spec, hoplite_spec, kimi_spec, kiro_spec, trae_spec,
};
use lyrel_daemon::providers::muse_msp::{
    DEFAULT_MUSE_SCHEMA_FINGERPRINT, MuseMspConfig, MuseMspProvider,
};
use lyrel_protocol::session::sync::AgentQueueMeta;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ── Shared fake ledger helpers ───────────────────────────────────────────────

struct StubProcessTable;
impl ProcessTable for StubProcessTable {
    fn inspect(&self, pid: u32) -> ManagedProcessInspection {
        ManagedProcessInspection::Alive(ManagedProcessSnapshot {
            pid,
            command_line: Some("fake-agent".to_owned()),
            started_at: Some("t0".to_owned()),
        })
    }
}

struct StubTerminator;
impl ProcessTerminator for StubTerminator {
    fn terminate(&self, _req: &TerminateRequest) -> Result<bool, String> {
        Ok(false)
    }
}

fn new_test_ledger(home: &std::path::Path) -> Arc<ManagedProcessLedger> {
    Arc::new(ManagedProcessLedger::new(
        home,
        Arc::new(StubProcessTable),
        Arc::new(StubTerminator),
    ))
}

fn test_session_config(provider: &str, cwd: &str, policy: ToolPolicy) -> AgentSessionConfig {
    AgentSessionConfig {
        agent_id: format!("agt_{}", Uuid::new_v4().simple()),
        provider: provider.to_owned(),
        cwd: cwd.to_owned(),
        model: None,
        mode: None,
        thinking: None,
        provider_options: BTreeMap::new(),
        tool_policy: policy,
        background: false,
        internal: false,
        launch_wrap: None,
        credentials_dir: None,
        mcp_endpoint: None,
        open_patch: None,
        ..Default::default()
    }
}

// ── Compiled fake ACP executable ─────────────────────────────────────────────

fn fake_acp_bin() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    let (_, path) = BIN.get_or_init(|| {
        let dir = TempDir::new().expect("tempdir for fake acp");
        let src = dir.path().join("fake_acp.rs");
        let out = dir.path().join(if cfg!(windows) {
            "fake_acp.exe"
        } else {
            "fake_acp"
        });
        fs::write(&src, FAKE_ACP_SOURCE).expect("write fake_acp.rs");
        let status = Command::new("rustc")
            .args([src.to_str().unwrap(), "-o", out.to_str().unwrap(), "-O"])
            .status()
            .expect("invoke rustc for fake_acp");
        assert!(status.success(), "rustc failed compiling fake_acp");
        (dir, out)
    });
    path.clone()
}

const FAKE_ACP_SOURCE: &str = r##"
use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

fn log_event(path: &str, line: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn send(line: &str) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn read_json_str(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let idx = line.find(&pat)?;
    let rest = line[idx + pat.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    other => out.push(other),
                }
            }
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn read_json_id(line: &str) -> Option<String> {
    let idx = line.find("\"id\"")?;
    let rest = line[idx + 4..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if let Some(s) = rest.strip_prefix('"') {
        let end = s.find('"')?;
        return Some(format!("\"{}\"", &s[..end]));
    }
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(rest.len());
    let tok = &rest[..end];
    if tok.is_empty() { None } else { Some(tok.to_owned()) }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("FAKE_ACP_MODE").unwrap_or_else(|_| "standard".to_owned());
    let log_path = env::var("FAKE_ACP_LOG").unwrap_or_default();
    let term_prog = env::var("FAKE_TERM_PROG").unwrap_or_default();
    let term_arg = env::var("FAKE_TERM_ARG").unwrap_or_default();
    let delay_ms: u64 = env::var("FAKE_TRAE_DELAY_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(0);

    log_event(&log_path, &format!("ARGS:{}", args.join(" ")));
    if let Ok(cwd) = env::current_dir() {
        log_event(&log_path, &format!("CWD:{}", cwd.display()));
    }

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut waiting_perm_id: Option<String> = None;
    let mut active_prompt_id: Option<String> = None;
    let mut waiting_term_create = false;
    let mut waiting_term_wait = false;
    let mut waiting_term_output = false;
    let mut waiting_term_release = false;
    let mut created_term_id = String::new();

    while let Some(Ok(line)) = lines.next() {
        let method = read_json_str(&line, "method");
        let id = read_json_id(&line);

        if let Some(ref m) = method {
            log_event(&log_path, &format!("METHOD:{m}"));
        }

        // Handle responses to our server->client requests.
        if method.is_none() && id.is_some() {
            if let Some(pid) = waiting_perm_id.take() {
                log_event(&log_path, &format!("PERM_REPLY:{line}"));
                let prompt_id = active_prompt_id.take().unwrap_or(pid);
                send(&format!(
                    r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"after-perm"}}}}}}}}"#
                ));
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{prompt_id},"result":{{"stopReason":"end_turn"}}}}"#
                ));
                continue;
            }
            if waiting_term_create {
                waiting_term_create = false;
                if let Some(tid) = read_json_str(&line, "terminalId") {
                    created_term_id = tid;
                    waiting_term_wait = true;
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":9002,"method":"terminal/wait_for_exit","params":{{"sessionId":"s1","terminalId":"{created_term_id}"}}}}"#
                    ));
                    continue;
                }
            }
            if waiting_term_wait {
                waiting_term_wait = false;
                log_event(&log_path, &format!("TERM_EXIT:{line}"));
                waiting_term_output = true;
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":9003,"method":"terminal/output","params":{{"sessionId":"s1","terminalId":"{created_term_id}"}}}}"#
                ));
                continue;
            }
            if waiting_term_output {
                waiting_term_output = false;
                log_event(&log_path, &format!("TERM_OUTPUT:{line}"));
                waiting_term_release = true;
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":9004,"method":"terminal/release","params":{{"sessionId":"s1","terminalId":"{created_term_id}"}}}}"#
                ));
                continue;
            }
            if waiting_term_release {
                waiting_term_release = false;
                if let Some(pid) = active_prompt_id.take() {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{pid},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                }
                continue;
            }
            continue;
        }

        let Some(m) = method else { continue; };
        let req_id = id.unwrap_or_else(|| "0".to_owned());

        match m.as_str() {
            "initialize" => {
                let caps = if mode == "load_only" {
                    r#"{"loadSession":true,"sessionCapabilities":{}}"#
                } else {
                    r#"{"loadSession":true,"sessionCapabilities":{"resume":{},"list":{}},"mcpCapabilities":{"http":true}}"#
                };
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"protocolVersion":1,"agentCapabilities":{caps}}}}}"#
                ));
            }
            "cursor/list_available_models" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"currentModelId":"composer-1","models":[{{"id":"composer-1","name":"Composer 1","supportsFast":true}},{{"id":"sonnet-4","name":"Sonnet 4","supportsFast":false}}],"modes":[{{"id":"agent","name":"Agent"}},{{"id":"plan","name":"Plan"}}]}}}}"#
                ));
            }
            "session/new" | "session/resume" | "session/load" => {
                let sid = read_json_str(&line, "sessionId").unwrap_or_else(|| "sess_fake_1".to_owned());
                if mode == "copilot" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"gpt-5","availableModels":[{{"modelId":"gpt-5","name":"GPT-5"}}]}},"modes":{{"currentModeId":"https://agentclientprotocol.com/protocol/session-modes#agent","availableModes":[{{"id":"https://agentclientprotocol.com/protocol/session-modes#agent","name":"Agent"}},{{"id":"https://agentclientprotocol.com/protocol/session-modes#plan","name":"Plan"}},{{"id":"allow-all","name":"Allow All"}}]}},"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"gpt-5","options":[{{"value":"gpt-5","name":"GPT-5"}}]}},{{"id":"mode","name":"Mode","category":"mode","currentValue":"https://agentclientprotocol.com/protocol/session-modes#agent","options":[{{"value":"https://agentclientprotocol.com/protocol/session-modes#agent","name":"Agent"}},{{"value":"allow-all","name":"Allow All"}}]}}]}}}}"#
                    ));
                } else if mode == "kimi" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-k2","options":[{{"value":"kimi-k2","name":"Kimi K2"}},{{"value":"kimi-fast","name":"Kimi Fast"}}]}},{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"medium","options":[{{"value":"low","name":"Low"}},{{"value":"medium","name":"Medium"}},{{"value":"high","name":"High"}}]}}]}}}}"#
                    ));
                } else if mode == "kiro" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"kiro-default","availableModels":[{{"modelId":"kiro-default","name":"Kiro Default"}}]}}}}}}"#
                    ));
                    send(r#"{"jsonrpc":"2.0","method":"_kiro.dev/commands/available","params":{"commands":[{"name":"/kiro-review","description":"Run Kiro review"}]}}"#);
                } else if mode == "trae" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"trae-1","availableModels":[{{"modelId":"trae-1","name":"Trae 1"}}]}}}}}}"#
                    ));
                    if delay_ms > 0 {
                        thread::sleep(Duration::from_millis(delay_ms));
                    }
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"/trae-init","description":"Trae initial command"}]}}}"#);
                } else if mode == "trae_silent" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"trae-1","availableModels":[{{"modelId":"trae-1","name":"Trae 1"}}]}}}}}}"#
                    ));
                } else {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"default-model","availableModels":[{{"modelId":"default-model","name":"Default Model"}}]}},"modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}}]}},"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"default-model","options":[{{"value":"default-model","name":"Default Model"}}]}},{{"id":"fast","name":"Fast","category":"other","currentValue":"false","options":[{{"value":"true","name":"On"}},{{"value":"false","name":"Off"}}]}}]}}}}"#
                    ));
                }
            }
            "session/set_config_option" => {
                let cid = read_json_str(&line, "configId").unwrap_or_default();
                let val = read_json_str(&line, "value").unwrap_or_else(|| "true".to_owned());
                log_event(&log_path, &format!("SET_CONFIG:{cid}={val}"));
                if mode == "kimi" && cid == "model" {
                    if val == "kimi-k2" {
                        send(&format!(
                            r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-k2","options":[{{"value":"kimi-k2","name":"Kimi K2"}},{{"value":"kimi-fast","name":"Kimi Fast"}}]}},{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"high","options":[{{"value":"low","name":"Low"}},{{"value":"high","name":"High"}}]}}]}}}}"#
                        ));
                    } else {
                        send(&format!(
                            r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-fast","options":[{{"value":"kimi-k2","name":"Kimi K2"}},{{"value":"kimi-fast","name":"Kimi Fast"}}]}},{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"off","options":[{{"value":"off","name":"Off"}}]}}]}}}}"#
                        ));
                    }
                } else {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"configOptions":[]}}}}"#
                    ));
                }
            }
            "session/set_model" => {
                let model = read_json_str(&line, "modelId").unwrap_or_default();
                log_event(&log_path, &format!("SET_MODEL:{model}"));
                send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#));
            }
            "session/set_mode" => {
                let mid = read_json_str(&line, "modeId").unwrap_or_default();
                log_event(&log_path, &format!("SET_MODE:{mid}"));
                send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#));
            }
            "session/prompt" => {
                let text = read_json_str(&line, "text").unwrap_or_default();
                if text.contains("[multi-allow]") {
                    active_prompt_id = Some(req_id.clone());
                    waiting_perm_id = Some(req_id);
                    send(r#"{"jsonrpc":"2.0","id":8001,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"tc_multi","title":"Bash"},"options":[{"optionId":"opt_reject_first","name":"Reject once","kind":"reject_once"},{"optionId":"opt_allow_once","name":"Allow once","kind":"allow_once"},{"optionId":"opt_allow_always","name":"Allow always","kind":"allow_always"},{"optionId":"opt_reject_always","name":"Reject always","kind":"reject_always"}]}}"#);
                } else if text.contains("[single-allow]") {
                    active_prompt_id = Some(req_id.clone());
                    waiting_perm_id = Some(req_id);
                    send(r#"{"jsonrpc":"2.0","id":8002,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"tc_single","title":"Read"},"options":[{"optionId":"opt_only_allow","name":"Allow once","kind":"allow_once"},{"optionId":"opt_deny","name":"Reject","kind":"reject_once"}]}}"#);
                } else if text.contains("[terminal]") {
                    active_prompt_id = Some(req_id);
                    waiting_term_create = true;
                    let esc_prog = term_prog.replace('\\', "\\\\");
                    let args_json: Vec<String> = term_arg
                        .split('|')
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("\"{}\"", s.replace('\\', "\\\\")))
                        .collect();
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":9001,"method":"terminal/create","params":{{"sessionId":"s1","command":"{esc_prog}","args":[{}]}}}}"#,
                        args_json.join(",")
                    ));
                } else if text.contains("[overflow]") {
                    let big = "X".repeat(4096);
                    send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"text":"{big}"}}}}"#));
                } else if text.contains("[stream]") {
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking..."}}}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"tool_call","toolCallId":"tc1","kind":"read","title":"Read README","status":"completed","rawInput":{"path":"README.md"}}}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"plan","entries":[{"id":"p1","content":"Step 1","status":"in_progress"}]}}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello "}}}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"acp"}}}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","inputTokens":12,"outputTokens":34}}}"#);
                    send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#));
                } else {
                    send(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}"#);
                    send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#));
                }
            }
            "session/cancel" => {}
            _ => {
                send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#));
            }
        }
    }
}
"##;

// ── Compiled fake Muse Code MSP executable ───────────────────────────────────

fn fake_muse_bin() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    let (_, path) = BIN.get_or_init(|| {
        let dir = TempDir::new().expect("tempdir for fake muse");
        let src = dir.path().join("fake_muse.rs");
        let out = dir.path().join(if cfg!(windows) {
            "fake_muse.exe"
        } else {
            "fake_muse"
        });
        fs::write(&src, FAKE_MUSE_SOURCE).expect("write fake_muse.rs");
        let status = Command::new("rustc")
            .args([src.to_str().unwrap(), "-o", out.to_str().unwrap(), "-O"])
            .status()
            .expect("invoke rustc for fake_muse");
        assert!(status.success(), "rustc failed compiling fake_muse");
        (dir, out)
    });
    path.clone()
}

const FAKE_MUSE_SOURCE: &str = r##"
use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_event(path: &str, line: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn send(line: &str) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn read_json_str(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let idx = line.find(&pat)?;
    let rest = line[idx + pat.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn read_json_id(line: &str) -> Option<String> {
    let idx = line.find("\"id\"")?;
    let rest = line[idx + 4..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(rest.len());
    let tok = &rest[..end];
    if tok.is_empty() { None } else { Some(tok.to_owned()) }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = env::var("FAKE_MUSE_LOG").unwrap_or_default();
    let schema = env::var("FAKE_MUSE_SCHEMA").unwrap_or_else(|_| "msp-v1-sha256:0000000000000000".to_owned());
    log_event(&log_path, &format!("ARGS:{}", args.join(" ")));

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut stage = 0u32;
    let mut pending_prompt_id: Option<String> = None;

    while let Some(Ok(line)) = lines.next() {
        let method = read_json_str(&line, "method");
        let id = read_json_id(&line);
        if let Some(ref cid) = read_json_str(&line, "commandId") {
            let m = method.as_deref().unwrap_or("reply");
            log_event(&log_path, &format!("CMD_ID:{m}:{cid}"));
        }

        // Response to approval.requested server->client request.
        if method.is_none() && id.is_some() {
            log_event(&log_path, &format!("APPROVAL_REPLY:{line}"));
            if stage == 1 {
                stage = 2;
                send(r#"{"jsonrpc":"2.0","id":7002,"method":"approval.requested","params":{"approvalId":"appr_1","stage":2,"totalStages":2,"toolName":"deploy","title":"Final approval","options":[{"optionId":"s2_allow_1","name":"Approve prod","kind":"allow_once"},{"optionId":"s2_allow_2","name":"Approve canary","kind":"allow_always"},{"optionId":"s2_deny","name":"Cancel","kind":"reject_once"}]}}"#);
            } else if stage == 2 {
                stage = 0;
                if let Some(pid) = pending_prompt_id.take() {
                    send(&format!(r#"{{"jsonrpc":"2.0","id":{pid},"result":{{"stopReason":"end_turn"}}}}"#));
                }
            }
            continue;
        }

        let Some(m) = method else { continue; };
        let req_id = id.unwrap_or_else(|| "0".to_owned());

        match m.as_str() {
            "initialize" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"schemaFingerprint":"{schema}","models":[{{"id":"muse-pro","label":"Muse Pro","isDefault":true}}],"modes":[{{"id":"auto","label":"Auto"}}],"commands":[{{"name":"/muse-help","description":"Muse help"}}]}}}}"#
                ));
            }
            "session.list" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessions":[{{"sessionId":"ms_1","title":"First task","cwd":"/repo","model":"muse-pro","status":"idle"}},{{"sessionId":"ms_2","title":"Second task","cwd":"/repo","model":"muse-pro","status":"completed"}}]}}}}"#
                ));
            }
            "session.create" | "session.resume" => {
                if line.contains("sessionMcp") {
                    log_event(&log_path, &format!("SESSION_MCP:{line}"));
                }
                let sid = read_json_str(&line, "sessionId").unwrap_or_else(|| "ms_new".to_owned());
                send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}"}}}}"#));
            }
            "session.prompt" => {
                let text = read_json_str(&line, "text").unwrap_or_default();
                if text.contains("[multi-stage]") {
                    stage = 1;
                    pending_prompt_id = Some(req_id);
                    send(r#"{"jsonrpc":"2.0","id":7001,"method":"approval.requested","params":{"approvalId":"appr_1","stage":1,"totalStages":2,"toolName":"deploy","title":"Review plan","options":[{"optionId":"s1_allow","name":"Proceed","kind":"allow_once"},{"optionId":"s1_deny","name":"Abort","kind":"reject_once"}]}}"#);
                } else if text.contains("[subagent]") {
                    send(r#"{"jsonrpc":"2.0","method":"subagent.started","params":{"subagentId":"sub_42","title":"Explorer"}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"subagent.delta","params":{"subagentId":"sub_42","title":"Explorer","text":"Found 3 matches"}}"#);
                    send(r#"{"jsonrpc":"2.0","method":"subagent.completed","params":{"subagentId":"sub_42","title":"Explorer","summary":"Done"}}"#);
                    send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#));
                } else {
                    send(r#"{"jsonrpc":"2.0","method":"session.delta","params":{"text":"muse says hi"}}"#);
                    send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#));
                }
            }
            "session.set_model" | "session.set_mode" | "session.interrupt" | "session.configure" => {
                send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#));
            }
            _ => {
                send(&format!(r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#));
            }
        }
    }
}
"##;

// ── Tests: permission ordering & multiple-allow invariant ────────────────────

#[test]
fn permission_options_preserve_order_and_multiple_allow_never_auto_allows() {
    let raw = vec![
        json!({ "optionId": "reject_1", "name": "Reject once", "kind": "reject_once" }),
        json!({ "optionId": "allow_1", "name": "Allow once", "kind": "allow_once" }),
        json!({ "optionId": "allow_2", "name": "Allow always", "kind": "allow_always" }),
        json!({ "optionId": "reject_2", "name": "Reject always", "kind": "reject_always" }),
    ];
    let parsed = parse_permission_options(&raw);
    let ids: Vec<_> = parsed.iter().map(|o| o.option_id.as_str()).collect();
    assert_eq!(ids, vec!["reject_1", "allow_1", "allow_2", "reject_2"]);

    // Multiple allow options MUST NEVER auto-allow, even under UnmatchedToolPolicy::Allow!
    assert!(select_unique_allow_option(&parsed).is_none());
    let allow_all = ToolPolicy {
        preapproved: vec!["Bash".to_owned()],
        unmatched: UnmatchedToolPolicy::Allow,
        deny_message: None,
    };
    assert_eq!(
        evaluate_acp_permission(&allow_all, "Bash", &parsed),
        AcpPermissionDecision::PromptUser
    );

    // Strictly ONE allow option CAN auto-allow.
    let single = vec![
        PermissionOption {
            option_id: "only_allow".to_owned(),
            label: "Allow once".to_owned(),
            kind: PermissionOptionKind::AllowOnce,
            description: None,
        },
        PermissionOption {
            option_id: "deny".to_owned(),
            label: "Reject".to_owned(),
            kind: PermissionOptionKind::RejectOnce,
            description: None,
        },
    ];
    assert_eq!(
        evaluate_acp_permission(&allow_all, "Bash", &single),
        AcpPermissionDecision::AutoAllow {
            option_id: "only_allow".to_owned()
        }
    );

    // Deny policy auto-rejects picking the first non-allow option.
    let deny = ToolPolicy {
        preapproved: Vec::new(),
        unmatched: UnmatchedToolPolicy::Deny,
        deny_message: Some("Blocked by policy".to_owned()),
    };
    assert_eq!(
        evaluate_acp_permission(&deny, "Bash", &parsed),
        AcpPermissionDecision::AutoReject {
            option_id: Some("reject_1".to_owned()),
            message: "Blocked by policy".to_owned(),
        }
    );
}

// ── Tests: Shared AcpClient lifecycle, streaming, terminals, bounded reader ──

#[tokio::test]
async fn acp_client_streams_registers_ledger_handles_terminals_and_multiple_allow() {
    let home = TempDir::new().unwrap();
    let log_file = home.path().join("acp.log");
    let ledger = new_test_ledger(home.path());
    let bin = fake_acp_bin();

    let mut spec = AcpProviderSpec::new(
        "test-acp",
        "Test ACP",
        bin.to_string_lossy().into_owned(),
        vec!["--acp-test".to_owned()],
    );
    spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log_file.to_string_lossy().into_owned(),
    );
    // Use the fake binary itself (with non-matching arg? No, on Windows `cmd /C echo hi`,
    // on Unix `echo hi`) — let's use a real fast cross-platform invocation.
    if cfg!(windows) {
        spec.env
            .insert("FAKE_TERM_PROG".to_owned(), "cmd.exe".to_owned());
        spec.env
            .insert("FAKE_TERM_ARG".to_owned(), "/C|echo|TERM_OK".to_owned());
    } else {
        spec.env
            .insert("FAKE_TERM_PROG".to_owned(), "echo".to_owned());
        spec.env
            .insert("FAKE_TERM_ARG".to_owned(), "TERM_OK".to_owned());
    }
    spec.max_line_bytes = 1024; // Small limit to exercise bounded line overflow safely.

    let provider = AcpProvider::new(spec, Some(Arc::clone(&ledger)));
    assert_eq!(provider.catalog_refresh(), CatalogRefreshPolicy::OnDemand);

    // ToolPolicy::Allow MUST STILL prompt when server sends multiple allow options!
    let cfg = test_session_config(
        "test-acp",
        home.path().to_str().unwrap(),
        ToolPolicy {
            preapproved: Vec::new(),
            unmatched: UnmatchedToolPolicy::Allow,
            deny_message: None,
        },
    );
    let session = provider
        .create_session(cfg)
        .await
        .expect("create acp session");

    // Process MUST be registered in ManagedProcessLedger immediately.
    let ledger_entries = ledger.list();
    assert_eq!(ledger_entries.len(), 1);
    assert_eq!(ledger_entries[0].owner.provider, "test-acp");
    assert_eq!(ledger_entries[0].owner.kind, "acp");

    let mut rx = session.events();

    // 1. Streaming updates (thought, tool_call, plan, assistant deltas, usage).
    let res = session
        .send_prompt(AgentPromptInput {
            text: "[stream]".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("stream prompt");
    assert!(!res.interrupted);
    assert!(res.error.is_none());

    let mut saw_thought = false;
    let mut saw_tool = false;
    let mut saw_plan = false;
    let mut saw_usage = false;
    let mut last_assistant = String::new();
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentStreamEvent::TimelineItem { item, .. } => {
                match item.get("type").and_then(Value::as_str) {
                    Some("reasoning") => saw_thought = true,
                    Some("tool_call") => saw_tool = true,
                    Some("assistant_message") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            last_assistant = t.to_owned();
                        }
                    }
                    _ => {}
                }
            }
            AgentStreamEvent::TasksUpdated { items } => saw_plan = !items.is_empty(),
            AgentStreamEvent::UsageUpdated {
                input_tokens,
                output_tokens,
            } => {
                saw_usage = input_tokens == 12 && output_tokens == 34;
            }
            _ => {}
        }
    }
    assert!(saw_thought && saw_tool && saw_plan && saw_usage);
    assert_eq!(last_assistant, "hello acp");

    // 2. Multiple allow options MUST prompt user and preserve exact order verbatim!
    let sess_clone = Arc::clone(&session);
    let prompt_task = tokio::spawn(async move {
        sess_clone
            .send_prompt(AgentPromptInput {
                text: "[multi-allow]".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
    });
    let perm_req = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(AgentStreamEvent::PermissionRequested { request }) = rx.recv().await {
                return request;
            }
        }
    })
    .await
    .expect("multiple-allow request MUST prompt user instead of auto-allowing");
    let option_ids: Vec<_> = perm_req
        .options
        .iter()
        .map(|o| o.option_id.as_str())
        .collect();
    assert_eq!(
        option_ids,
        vec![
            "opt_reject_first",
            "opt_allow_once",
            "opt_allow_always",
            "opt_reject_always"
        ]
    );
    session
        .respond_permission(PermissionResponse {
            permission_id: perm_req.permission_id,
            option_id: Some("opt_allow_always".to_owned()),
            cancelled: false,
            message: None,
            answers: Vec::new(),
        })
        .await
        .expect("respond permission");
    let multi_res = prompt_task.await.unwrap().expect("prompt finishes");
    assert!(multi_res.error.is_none());

    // 3. Single allow option under ToolPolicy::Allow DOES auto-allow.
    let single_res = tokio::time::timeout(
        Duration::from_secs(5),
        session.send_prompt(AgentPromptInput {
            text: "[single-allow]".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        }),
    )
    .await
    .expect("single-allow should auto-approve without hanging")
    .expect("single-allow result");
    assert!(single_res.error.is_none());

    // 4. ACP client terminal roundtrip (terminal/create -> wait_for_exit -> output -> release).
    let term_res = tokio::time::timeout(
        Duration::from_secs(5),
        session.send_prompt(AgentPromptInput {
            text: "[terminal]".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        }),
    )
    .await
    .expect("terminal roundtrip finishes")
    .expect("terminal result");
    assert!(term_res.error.is_none());
    let log_text = fs::read_to_string(&log_file).unwrap();
    assert!(log_text.contains("TERM_OUTPUT:"));
    assert!(log_text.contains("TERM_OK"));

    // 5. Bounded line overflow fails ONLY that request without killing session.
    let overflow_res = session
        .send_prompt(AgentPromptInput {
            text: "[overflow]".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("overflow surfaces cleanly in AgentRunResult");
    assert!(
        overflow_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("rpc_line_too_large"))
    );

    // Subsequent prompt still succeeds on the same live session!
    let recovery = session
        .send_prompt(AgentPromptInput {
            text: "ping".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("session stays alive after oversized line");
    assert!(recovery.error.is_none());

    // Closing removes the ManagedProcessLedger record.
    session.close().await;
    assert!(ledger.list().is_empty());
}

#[tokio::test]
async fn acp_resume_and_load_fallback_and_on_demand_disk_cache() {
    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();
    let log_resume = home.path().join("resume.log");
    let log_load = home.path().join("load.log");

    // Resume path when agent advertises sessionCapabilities.resume.
    let mut resume_spec = AcpProviderSpec::new(
        "acp-resume",
        "ACP Resume",
        bin.to_string_lossy().into_owned(),
        Vec::new(),
    );
    resume_spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log_resume.to_string_lossy().into_owned(),
    );
    let resume_provider = AcpProvider::new(resume_spec, None);
    let handle = lyrel_daemon::agent_types::AgentPersistenceHandle {
        provider: "acp-resume".to_owned(),
        session_id: "sess_prev".to_owned(),
        is_session_id: true,
        metadata: BTreeMap::new(),
    };
    let resumed = resume_provider
        .resume_session(
            handle.clone(),
            test_session_config(
                "acp-resume",
                home.path().to_str().unwrap(),
                ToolPolicy::default(),
            ),
        )
        .await
        .expect("resume_session");
    assert_eq!(resumed.session_id(), "sess_prev");
    resumed.close().await;
    assert!(
        fs::read_to_string(&log_resume)
            .unwrap()
            .contains("METHOD:session/resume")
    );

    // Load fallback when agent advertises loadSession: true without resume.
    let mut load_spec = AcpProviderSpec::new(
        "acp-load",
        "ACP Load",
        bin.to_string_lossy().into_owned(),
        Vec::new(),
    );
    load_spec
        .env
        .insert("FAKE_ACP_MODE".to_owned(), "load_only".to_owned());
    load_spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log_load.to_string_lossy().into_owned(),
    );
    let load_provider = AcpProvider::new(load_spec, None);
    let loaded = load_provider
        .resume_session(
            handle,
            test_session_config(
                "acp-load",
                home.path().to_str().unwrap(),
                ToolPolicy::default(),
            ),
        )
        .await
        .expect("load fallback");
    assert_eq!(loaded.session_id(), "sess_prev");
    loaded.close().await;
    assert!(
        fs::read_to_string(&log_load)
            .unwrap()
            .contains("METHOD:session/load")
    );

    // OnDemand snapshot policy skips background polling AND persists cross-restart disk cache.
    let cache_path = home.path().join("snapshots.json");
    let mgr1 = Arc::new(
        ProviderSnapshotManager::new(vec![Arc::new(resume_provider) as Arc<dyn ProviderClient>])
            .with_disk_cache(cache_path.clone()),
    );
    // Background tick must NOT poll OnDemand provider.
    let checked = mgr1
        .run_background_refresh_tick(CancellationToken::new())
        .await;
    assert!(checked.is_empty());

    // Explicit refresh writes disk cache.
    let entry = mgr1
        .refresh_provider("acp-resume", None, CancellationToken::new())
        .await
        .expect("explicit refresh");
    assert!(entry.available);
    assert!(cache_path.exists());

    // New ProviderSnapshotManager with missing binary still loads persisted entry from disk cache
    // without spawning anything!
    let dummy_missing = AcpProvider::new(
        AcpProviderSpec::new(
            "acp-resume",
            "ACP Resume",
            "nonexistent-binary-xyz",
            Vec::new(),
        ),
        None,
    );
    let mgr2 =
        ProviderSnapshotManager::new(vec![Arc::new(dummy_missing) as Arc<dyn ProviderClient>])
            .with_disk_cache(cache_path);
    assert_eq!(mgr2.load_disk_cache(), 1);
}

// ── Tests: Vendor-specialized ACP providers ──────────────────────────────────

#[tokio::test]
async fn copilot_preserves_uri_modes_selects_initial_model_explicitly_and_allow_all() {
    let home = TempDir::new().unwrap();
    let log = home.path().join("copilot.log");
    let bin = fake_acp_bin();
    let mut spec = copilot_spec(Some(bin.to_str().unwrap()));
    spec.env
        .insert("FAKE_ACP_MODE".to_owned(), "copilot".to_owned());
    spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    assert!(spec.select_initial_model_explicitly);
    assert_eq!(spec.args, vec!["--acp"]);

    let provider = AcpProvider::new(spec, None);
    let cat = provider
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("copilot catalog");
    assert!(
        cat.modes
            .iter()
            .any(|m| { m.id == "https://agentclientprotocol.com/protocol/session-modes#agent" })
    );
    assert!(
        cat.modes
            .iter()
            .any(|m| { m.id == "https://agentclientprotocol.com/protocol/session-modes#plan" })
    );
    assert!(cat.modes.iter().any(|m| m.id == "allow-all"));

    let mut cfg = test_session_config(
        "copilot",
        home.path().to_str().unwrap(),
        ToolPolicy::default(),
    );
    cfg.model = Some("gpt-5".to_owned());
    cfg.provider_options
        .insert("allow-all".to_owned(), json!(true));
    let session = provider.create_session(cfg).await.expect("copilot session");
    session.close().await;

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("ARGS:--acp"));
    // Initial model MUST be explicitly selected even though it equals default "gpt-5".
    assert!(log_text.contains("SET_CONFIG:model=gpt-5"));
    assert!(log_text.contains("SET_CONFIG:mode=allow-all"));
}

#[tokio::test]
async fn cursor_uses_list_available_models_without_session_new_and_supports_fast() {
    let home = TempDir::new().unwrap();
    let log = home.path().join("cursor.log");
    let bin = fake_acp_bin();
    let mut spec = cursor_spec(Some(bin.to_str().unwrap()));
    spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );

    let provider = AcpProvider::new(spec, None);
    let cat = provider
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("cursor catalog");
    assert_eq!(cat.models.len(), 2);
    assert_eq!(cat.models[0].id, "composer-1");
    assert_eq!(cat.models[0].metadata.get("fast"), Some(&json!(true)));

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("METHOD:cursor/list_available_models"));
    assert!(
        !log_text.contains("METHOD:session/new"),
        "Cursor catalog discovery MUST NOT call session/new"
    );

    let mut cfg = test_session_config(
        "cursor",
        home.path().to_str().unwrap(),
        ToolPolicy::default(),
    );
    cfg.provider_options.insert("fast".to_owned(), json!(true));
    let session = provider.create_session(cfg).await.expect("cursor session");
    session.close().await;
    let after = fs::read_to_string(&log).unwrap();
    assert!(after.contains("SET_CONFIG:fast=true"));
}

#[tokio::test]
async fn kimi_probes_thought_level_per_model() {
    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();
    let mut spec = kimi_spec(Some(bin.to_str().unwrap()));
    spec.env
        .insert("FAKE_ACP_MODE".to_owned(), "kimi".to_owned());

    let provider = AcpProvider::new(spec, None);
    let cat = provider
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("kimi catalog");
    let k2 = cat.models.iter().find(|m| m.id == "kimi-k2").unwrap();
    let fast = cat.models.iter().find(|m| m.id == "kimi-fast").unwrap();

    let k2_levels: Vec<_> = k2.thinking_options.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(k2_levels, vec!["low", "high"]);
    assert_eq!(k2.default_thinking_option_id.as_deref(), Some("high"));

    let fast_levels: Vec<_> = fast
        .thinking_options
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(fast_levels, vec!["off"]);
    assert_eq!(fast.default_thinking_option_id.as_deref(), Some("off"));
}

#[tokio::test]
async fn kiro_listens_for_vendor_commands_notification() {
    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();
    let mut spec = kiro_spec(Some(bin.to_str().unwrap()));
    spec.env
        .insert("FAKE_ACP_MODE".to_owned(), "kiro".to_owned());
    spec.initial_commands_wait = Some(Duration::from_millis(500));

    let provider = AcpProvider::new(spec, None);
    let cat = provider
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("kiro catalog");
    assert!(cat.slash_commands.iter().any(|c| c.name == "/kiro-review"));
}

#[tokio::test]
async fn trae_waits_for_initial_commands_with_10s_default_and_injectable_timeout() {
    // Verify production default is 10s.
    let default_spec = trae_spec(None, None);
    assert_eq!(
        default_spec.initial_commands_wait,
        Some(DEFAULT_TRAE_INITIAL_COMMANDS_WAIT)
    );
    assert_eq!(DEFAULT_TRAE_INITIAL_COMMANDS_WAIT, Duration::from_secs(10));

    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();

    // Delayed notification arriving before timeout succeeds immediately without waiting full timeout.
    let mut spec = trae_spec(Some(bin.to_str().unwrap()), Some(Duration::from_secs(2)));
    spec.env
        .insert("FAKE_ACP_MODE".to_owned(), "trae".to_owned());
    spec.env
        .insert("FAKE_TRAE_DELAY_MS".to_owned(), "80".to_owned());
    let provider = AcpProvider::new(spec, None);
    let cat = provider
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("trae catalog");
    assert!(cat.slash_commands.iter().any(|c| c.name == "/trae-init"));

    // Silent server finishes cleanly once injectable timeout expires.
    let mut silent_spec = trae_spec(Some(bin.to_str().unwrap()), Some(Duration::from_millis(60)));
    silent_spec
        .env
        .insert("FAKE_ACP_MODE".to_owned(), "trae_silent".to_owned());
    let silent_provider = AcpProvider::new(silent_spec, None);
    let silent_cat = silent_provider
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("trae silent timeout");
    assert!(silent_cat.available);
    assert!(silent_cat.slash_commands.is_empty());
}

// ── Tests: 6 Former Plugin ACP Providers + Custom ACP ────────────────────────

#[tokio::test]
async fn former_plugin_acp_providers_opt_in_and_hoplite_workspace_only_catalog() {
    let all = builtin_acp_providers(None);
    let ids: Vec<_> = all.iter().map(|p| p.provider_id()).collect();
    assert_eq!(ids.len(), 11);
    for expected in [
        ANTIGRAVITY_PROVIDER_ID,
        MISTRAL_VIBE_PROVIDER_ID,
        FX_PROVIDER_ID,
        GOOSE_PROVIDER_ID,
        HERMES_PROVIDER_ID,
        HOPLITE_PROVIDER_ID,
    ] {
        assert!(
            ids.contains(&expected),
            "missing built-in ACP provider {expected}"
        );
    }
    for p in &all {
        assert_eq!(p.catalog_refresh(), CatalogRefreshPolicy::OnDemand);
    }

    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();

    // Opt-in providers remain unavailable when unconfigured even if binary exists.
    for unconfigured in [
        AcpProvider::new(fx_spec(Some(bin.to_str().unwrap()), false), None),
        AcpProvider::new(goose_spec(Some(bin.to_str().unwrap()), false), None),
        AcpProvider::new(hermes_spec(Some(bin.to_str().unwrap()), false), None),
        AcpProvider::new(hoplite_spec(Some(bin.to_str().unwrap()), false), None),
    ] {
        assert!(!unconfigured.is_available().await);
        let cat = unconfigured
            .fetch_catalog(
                Some(home.path().to_str().unwrap()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!cat.available);
    }

    // Hoplite with workspaceOnlyCatalog: true skips spawning when cwd is None.
    let log = home.path().join("hoplite.log");
    let mut hop_spec = hoplite_spec(Some(bin.to_str().unwrap()), true);
    hop_spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    assert!(hop_spec.workspace_only_catalog);
    let hoplite = AcpProvider::new(hop_spec, None);
    let global_cat = hoplite
        .fetch_catalog(None, CancellationToken::new())
        .await
        .unwrap();
    assert!(global_cat.models.is_empty());
    assert!(
        !log.exists(),
        "Hoplite MUST NOT spawn global catalog probe without cwd"
    );

    let ws_cat = hoplite
        .fetch_catalog(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!ws_cat.models.is_empty());
    assert!(log.exists());
}

#[tokio::test]
async fn custom_command_provider_validates_and_runs_extends_acp() {
    let err = build_custom_acp_provider(
        CustomAcpProviderConfig {
            id: "my-acp".to_owned(),
            display_name: None,
            extends: "codex".to_owned(),
            command: "my-agent".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            credentials_dir_env: None,
            workspace_only_catalog: false,
            launch_wrap: None,
        },
        None,
    );
    assert_eq!(err.err().unwrap().code(), "invalid_custom_provider_extends");

    let reserved = build_custom_acp_provider(
        CustomAcpProviderConfig {
            id: "copilot".to_owned(),
            display_name: None,
            extends: "acp".to_owned(),
            command: "my-copilot".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            credentials_dir_env: None,
            workspace_only_catalog: false,
            launch_wrap: None,
        },
        None,
    );
    assert_eq!(
        reserved.err().unwrap().code(),
        "reserved_custom_provider_id"
    );

    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();
    let custom = build_custom_acp_provider(
        CustomAcpProviderConfig {
            id: "corp-agent".to_owned(),
            display_name: Some("Corp Agent".to_owned()),
            extends: "acp".to_owned(),
            command: bin.to_string_lossy().into_owned(),
            args: vec!["--custom".to_owned()],
            env: BTreeMap::new(),
            credentials_dir_env: None,
            workspace_only_catalog: false,
            launch_wrap: None,
        },
        None,
    )
    .expect("build custom acp provider");
    assert_eq!(custom.provider_id(), "corp-agent");
    assert_eq!(custom.catalog_refresh(), CatalogRefreshPolicy::OnDemand);

    let session = custom
        .create_session(test_session_config(
            "corp-agent",
            home.path().to_str().unwrap(),
            ToolPolicy::default(),
        ))
        .await
        .expect("custom session");
    let res = session
        .send_prompt(AgentPromptInput {
            text: "hi".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("custom prompt");
    assert!(res.error.is_none());
    session.close().await;
}

// ── Tests: Muse Code MSP JSON-RPC 2.0 ────────────────────────────────────────

#[tokio::test]
async fn muse_msp_schema_check_uuidv7_mcp_multistage_subagents_and_session_list() {
    let home = TempDir::new().unwrap();
    let log = home.path().join("muse.log");
    let bin = fake_muse_bin();
    let ledger = new_test_ledger(home.path());

    // 1. Schema fingerprint mismatch fails loudly with muse_schema_mismatch.
    let mut bad_cfg = MuseMspConfig {
        command: bin.to_string_lossy().into_owned(),
        expected_schema_fingerprint: Some(DEFAULT_MUSE_SCHEMA_FINGERPRINT.to_owned()),
        ..MuseMspConfig::default()
    };
    bad_cfg
        .env
        .insert("FAKE_MUSE_SCHEMA".to_owned(), "msp-v99-wrong".to_owned());
    let bad_provider = MuseMspProvider::new(bad_cfg, None);
    let mismatch = bad_provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect_err("schema mismatch must fail");
    assert_eq!(mismatch.code(), "muse_schema_mismatch");

    // 2. Valid schema fingerprint: session.list, sessionMcp, UUIDv7 commandIds, ledger.
    let mut good_cfg = MuseMspConfig {
        command: bin.to_string_lossy().into_owned(),
        expected_schema_fingerprint: Some(DEFAULT_MUSE_SCHEMA_FINGERPRINT.to_owned()),
        ..MuseMspConfig::default()
    };
    good_cfg.env.insert(
        "FAKE_MUSE_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    let provider = MuseMspProvider::new(good_cfg, Some(Arc::clone(&ledger)));
    assert!(provider.capabilities().supports_session_listing);

    let listed = provider
        .list_sessions(
            Some(home.path().to_str().unwrap()),
            CancellationToken::new(),
        )
        .await
        .expect("session.list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].session_id, "ms_1");
    assert_eq!(listed[1].title.as_deref(), Some("Second task"));

    let mut sess_cfg = test_session_config(
        "muse-code",
        home.path().to_str().unwrap(),
        ToolPolicy {
            preapproved: Vec::new(),
            unmatched: UnmatchedToolPolicy::Allow,
            deny_message: None,
        },
    );
    sess_cfg.mcp_endpoint = Some(McpSessionEndpoint {
        url: "http://127.0.0.1:12345/_internal/mcp/agents".to_owned(),
        token: "tok_secret".to_owned(),
    });
    let session = provider
        .create_session(sess_cfg)
        .await
        .expect("muse session");
    assert_eq!(ledger.list().len(), 1);
    assert_eq!(ledger.list()[0].owner.provider, "muse-code");

    let mut rx = session.events();

    // 3. Multi-stage approvals (stage 1 auto-allows single allow; stage 2 has MULTIPLE allow
    //    options so MUST prompt user verbatim!).
    let sess_clone = Arc::clone(&session);
    let approval_task = tokio::spawn(async move {
        sess_clone
            .send_prompt(AgentPromptInput {
                text: "[multi-stage]".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
    });
    let stage2 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(AgentStreamEvent::PermissionRequested { request }) = rx.recv().await {
                return request;
            }
        }
    })
    .await
    .expect("stage 2 with multiple allow options must prompt user");
    assert_eq!(stage2.input.get("stage"), Some(&json!(2)));
    assert_eq!(stage2.input.get("totalStages"), Some(&json!(2)));
    let opts: Vec<_> = stage2
        .options
        .iter()
        .map(|o| o.option_id.as_str())
        .collect();
    assert_eq!(opts, vec!["s2_allow_1", "s2_allow_2", "s2_deny"]);
    session
        .respond_permission(PermissionResponse {
            permission_id: stage2.permission_id,
            option_id: Some("s2_allow_2".to_owned()),
            cancelled: false,
            message: None,
            answers: Vec::new(),
        })
        .await
        .expect("respond stage 2");
    let appr_res = approval_task.await.unwrap().expect("multi-stage finished");
    assert!(appr_res.error.is_none());

    // 4. Subagent event projection.
    let sub_res = session
        .send_prompt(AgentPromptInput {
            text: "[subagent]".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("subagent prompt");
    assert!(sub_res.error.is_none());
    let mut sub_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let AgentStreamEvent::SubagentTimelineItem {
            subagent_id,
            retired,
            ..
        } = ev
        {
            sub_events.push((subagent_id, retired));
        }
    }
    assert!(sub_events.len() >= 3);
    assert!(sub_events.iter().all(|(id, _)| id == "sub_42"));
    assert!(
        sub_events.last().unwrap().1,
        "final subagent event must mark retired=true"
    );

    // 5. Verify UUIDv7 commandIds & sessionMcp written to wire.
    session.close().await;
    assert!(ledger.list().is_empty());

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("ARGS:serve"));
    assert!(log_text.contains("SESSION_MCP:"));
    assert!(log_text.contains("http://127.0.0.1:12345/_internal/mcp/agents"));

    let cmd_ids: Vec<_> = log_text
        .lines()
        .filter_map(|l| l.strip_prefix("CMD_ID:"))
        .collect();
    assert!(
        cmd_ids.len() >= 3,
        "expected commandIds for create/prompt/etc"
    );
    for entry in cmd_ids {
        let (_, id_str) = entry.rsplit_once(':').unwrap();
        let parsed = Uuid::parse_str(id_str).expect("commandId must be valid UUID");
        assert_eq!(
            parsed.get_version_num(),
            7,
            "commandId must be UUIDv7: {id_str}"
        );
    }
}

// ── Test: AgentManager never auto-approves multiple allow options ────────────

#[tokio::test]
async fn agent_manager_does_not_auto_approve_multiple_allow_options() {
    let home = TempDir::new().unwrap();
    let bin = fake_acp_bin();
    let provider: Arc<dyn ProviderClient> = Arc::new(AcpProvider::new(
        AcpProviderSpec::new(
            "acp-mgr-test",
            "ACP Mgr Test",
            bin.to_string_lossy().into_owned(),
            Vec::new(),
        ),
        None,
    ));
    let db = Arc::new(
        lyrel_daemon::database::DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap(),
    );
    let epoch = "ep_test".to_owned();
    let snapshots = Arc::new(ProviderSnapshotManager::new(vec![provider]));
    let queues = Arc::new(AgentMessageQueueStore::new(Arc::clone(&db)));
    let heartbeats = Arc::new(HeartbeatStore::new(Arc::clone(&db)));
    let directory_sync = Arc::new(DirectorySyncService::new(epoch.clone()));
    let agent_archive_sync = Arc::new(std::sync::Mutex::new(SyncCollectionService::new(
        epoch.clone(),
        json!({}),
    )));
    let agent_queue_sync = Arc::new(std::sync::Mutex::new(SyncCollectionService::new(
        epoch,
        AgentQueueMeta { held: false },
    )));
    let mgr = AgentManager::new(
        AgentManagerConfig::default(),
        db,
        snapshots,
        queues,
        heartbeats,
        directory_sync,
        agent_archive_sync,
        agent_queue_sync,
    );
    let mut mgr_rx = mgr.subscribe();

    let created = mgr
        .create_agent(CreateAgentInput {
            id: None,
            provider: "acp-mgr-test".to_owned(),
            cwd: home.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy {
                preapproved: Vec::new(),
                unmatched: UnmatchedToolPolicy::Allow,
                deny_message: None,
            },
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create managed acp agent");

    let mgr_clone = Arc::clone(&mgr);
    let aid = created.id.clone();
    let turn = tokio::spawn(async move {
        mgr_clone
            .send_message(
                &aid,
                AgentPromptInput {
                    text: "[multi-allow]".to_owned(),
                    client_message_id: None,
                    attachments: Vec::new(),
                    source_agent_id: None,
                    author: None,
                },
                None,
            )
            .await
    });

    let perm = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(lyrel_daemon::agent_manager::AgentManagerEvent::PermissionRequested {
                request,
                ..
            }) = mgr_rx.recv().await
            {
                return request;
            }
        }
    })
    .await
    .expect("AgentManager MUST surface multiple-allow prompt instead of auto-approving");
    assert_eq!(perm.options.len(), 4);

    mgr.respond_permission(
        &created.id,
        PermissionResponse {
            permission_id: perm.permission_id,
            option_id: Some("opt_allow_once".to_owned()),
            cancelled: false,
            message: None,
            answers: Vec::new(),
        },
    )
    .await
    .expect("respond permission via AgentManager");

    let _ = turn.await.unwrap();
    let _ = mgr.close_agent(&created.id).await;
}
