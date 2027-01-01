//! Comprehensive offline Paseo parity contract tests for Slice C:
//! - All 5 installed core adapters (`omp`, `pi`, `kimi`, `opencode`, `antigravity`), matched
//!   against both Paseo references and real local CLI wire protocols (`omp 19.9.1`, `pi 1.12.0`,
//!   `kimi 2.11.1`, `opencode v2.7.0`, `agy 1.6.7`).
//! - All 12 uninstalled Paseo providers (`claude`, `codex`, `copilot`, `cursor`, `kiro`, `trae`,
//!   `mistral-vibe`, `fx`, `goose`, `hermes`, `hoplite`, `muse-code`).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use lyrel_daemon::agent_types::{
    AgentOpenPatch, AgentPromptInput, AgentSessionConfig, AgentStatus, AgentStreamEvent,
    ProviderClient, ToolPolicy, UnmatchedToolPolicy,
};
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::providers::acp_client::{
    AcpProvider, is_relayed_subagent_tool_call_id, parse_antigravity_turn_error,
};
use lyrel_daemon::providers::acp_providers::{
    ANTIGRAVITY_PROVIDER_ID, COPILOT_PROVIDER_ID, CURSOR_PROVIDER_ID, FX_PROVIDER_ID,
    GOOSE_PROVIDER_ID, HERMES_PROVIDER_ID, HOPLITE_PROVIDER_ID, KIRO_PROVIDER_ID,
    MISTRAL_VIBE_PROVIDER_ID, TRAE_PROVIDER_ID, antigravity_spec, builtin_acp_providers,
    copilot_spec, cursor_spec, fx_spec, goose_spec, hermes_spec, hoplite_spec, kimi_spec,
    kiro_spec, mistral_vibe_spec, trae_spec,
};
use lyrel_daemon::providers::claude_code::{ClaudeCodeConfig, ClaudeCodeProvider};
use lyrel_daemon::providers::codex::{
    CodexConfig, CodexProvider, find_codex_rollout_by_thread_id,
};
use lyrel_daemon::providers::muse_msp::{MuseMspConfig, MuseMspProvider};
use lyrel_daemon::providers::omp::{OmpConfig, OmpProvider};
use lyrel_daemon::providers::opencode::{
    OpenCodeConfig, OpenCodeProviderClient, OpenCodeServiceConfig,
};
use lyrel_daemon::providers::pi::{PiConfig, PiProvider};
use lyrel_daemon::tool_catalog::LyrelToolCatalog;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

// ── Shared Fake Ledger & Rust Binary Compiler ────────────────────────────────

fn test_ledger(dir: &TempDir) -> Arc<ManagedProcessLedger> {
    Arc::new(ManagedProcessLedger::system(dir.path()))
}

fn compile_fake_bin(name: &str, src: &str, slot: &OnceLock<(TempDir, PathBuf)>) -> PathBuf {
    let (_, path) = slot.get_or_init(|| {
        let dir = TempDir::new().expect("tempdir for fake binary");
        let src_path = dir.path().join(format!("{name}.rs"));
        let bin_name = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let out_path = dir.path().join(bin_name);
        fs::write(&src_path, src).expect("write fake binary source");
        let status = Command::new("rustc")
            .args([src_path.to_str().unwrap(), "-o", out_path.to_str().unwrap(), "-O"])
            .status()
            .expect("compile fake binary");
        assert!(status.success(), "rustc failed compiling {name}");
        (dir, out_path)
    });
    path.clone()
}

fn base_session_config(agent_id: &str, provider: &str, cwd: &str) -> AgentSessionConfig {
    AgentSessionConfig {
        agent_id: agent_id.to_owned(),
        provider: provider.to_owned(),
        cwd: cwd.to_owned(),
        model: None,
        mode: None,
        thinking: None,
        provider_options: BTreeMap::new(),
        tool_policy: ToolPolicy {
            preapproved: Vec::new(),
            unmatched: UnmatchedToolPolicy::Ask,
            deny_message: None,
        },
        background: false,
        internal: false,
        launch_wrap: None,
        credentials_dir: None,
        mcp_endpoint: None,
        open_patch: None,
        ..Default::default()
    }
}

// ── 1. OMP (`omp 19.9.1`) Parity Test ────────────────────────────────────────

fn fake_omp_v19_bin() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    compile_fake_bin("fake_omp_v19", FAKE_OMP_V19_SRC, &BIN)
}

const FAKE_OMP_V19_SRC: &str = r##"
use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_req(path: &str, line: &str) {
    if !path.is_empty() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn extract_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = json.find(&pat)? + pat.len();
    let rest = &json[start..];
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc { out.push(ch); esc = false; continue; }
        if ch == '\\' { esc = true; continue; }
        if ch == '"' { return Some(out); }
        out.push(ch);
    }
    None
}

fn main() {
    let log_path = env::var("FAKE_OMP_LOG").unwrap_or_default();
    let args: Vec<String> = env::args().collect();
    log_req(&log_path, &format!("ARGS:{}", args.join(" ")));
    let mut out = io::stdout();
    let _ = writeln!(out, r#"{{"type":"ready","protocolVersion":1,"supportedProtocolVersions":[1,2],"version":"19.9.1"}}"#);
    let _ = out.flush();

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() { continue; }
        log_req(&log_path, t);
        let cmd = if t.contains(r#""type":"register_host_tools""#) {
            "register_host_tools".to_owned()
        } else if t.contains(r#""type":"set_host_tools""#) {
            "set_host_tools".to_owned()
        } else {
            extract_str(t, "type").unwrap_or_default()
        };
        let id = extract_str(t, "id").unwrap_or_else(|| "0".into());

        match cmd.as_str() {
            "register_host_tools" => {
                // Simulate omp 19.9.1 rejecting legacy register_host_tools -> adapter falls back to set_host_tools!
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"register_host_tools","success":false,"error":"Unknown command: register_host_tools"}}"#);
            }
            "set_host_tools" => {
                if !t.contains("\"parameters\":") || t.contains("\"inputSchema\":") || !t.contains("\"label\":") {
                    let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"set_host_tools","success":false,"error":"Host tool must provide parameters and label, not inputSchema"}}"#);
                } else {
                    let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"set_host_tools","success":true,"data":{{"registered":true}}}}"#);
                }
            }
            "get_commands" => {
                // Simulate omp 19.9.1 rejecting get_commands.
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"get_commands","success":false,"error":"Unknown command: get_commands"}}"#);
            }
            "get_available_commands" => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"get_available_commands","success":true,"data":{{"commands":[{{"name":"review","description":"Code review"}}]}}}}"#);
            }
            "get_available_models" => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"get_available_models","success":true,"data":{{"models":[{{"id":"claude-sonnet-4-5","provider":"anthropic","name":"Claude Sonnet 4.5","reasoning":true,"thinking":{{"efforts":["low","medium","high","max"],"defaultLevel":"high"}}}}]}}}}"#);
            }
            "get_state" => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","command":"get_state","success":true,"data":{{"sessionId":"omp-v19-sess","model":{{"provider":"anthropic","id":"claude-sonnet-4-5"}},"fastModeEnabled":true,"fastModeActive":false,"thinkingLevel":"high"}}}}"#);
            }
            "prompt" => {
                let msg = extract_str(t, "message").unwrap_or_default();
                if msg.contains("trigger:err") {
                    let _ = writeln!(out, r#"{{"type":"agent_end","messages":[{{"role":"assistant","stopReason":"error","errorMessage":"OMP upstream error"}}]}}"#);
                } else if msg.contains("trigger:slow") {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    let _ = writeln!(out, r#"{{"type":"agent_end","interrupted":true,"isSettled":true}}"#);
                } else {
                    let _ = writeln!(out, r#"{{"type":"extension_ui_request","id":"ui-widget-1","method":"setWidget","widgetKey":"autoresearch","content":["ok"]}}"#);
                    let _ = writeln!(out, r#"{{"type":"extension_ui_request","id":"ui-status-1","method":"setStatus","statusKey":"bg","statusText":"running"}}"#);
                    let _ = writeln!(out, r#"{{"type":"extension_ui_request","id":"ui-title-1","method":"setTitle","title":"OMP Title"}}"#);
                    let _ = writeln!(out, r#"{{"type":"extension_ui_request","id":"ui-editor-1","method":"setEditorText","text":"draft"}}"#);
                    let _ = writeln!(out, r#"{{"type":"extension_ui_request","id":"ui-notify-1","method":"notify","message":"Autoresearch ready","notifyType":"info"}}"#);
                    let _ = writeln!(out, r#"{{"type":"message_update","assistantMessageEvent":{{"type":"thinking_delta","contentIndex":0,"delta":"pondering"}}}}"#);
                    let _ = writeln!(out, r#"{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","contentIndex":1,"delta":"omp-v19-reply"}}}}"#);
                    let _ = writeln!(out, r#"{{"type":"message_end","usage":{{"inputTokens":12,"outputTokens":8}}}}"#);
                    let _ = writeln!(out, r#"{{"type":"agent_end","interrupted":false,"isSettled":true}}"#);
                }
            }
            _ => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","success":true,"data":{{}}}}"#);
            }
        }
        let _ = out.flush();
    }
}
"##;

#[tokio::test]
async fn omp_paseo_parity_and_v19_wire_protocol() {
    // Verify Antigravity turn-error parser handles end_turn assistant error text matching turn-error.ts.
    assert_eq!(
        parse_antigravity_turn_error("Some prose\n⚠️ RESOURCE_EXHAUSTED (code 429): Rate limit hit\n"),
        Some("RESOURCE_EXHAUSTED (code 429): Rate limit hit".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("⚠️ agent executor error: failed to run\n"),
        Some("agent executor error: failed to run".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("Regular warning ⚠️ not an error\n"),
        None
    );

    let tmp = TempDir::new().expect("temp");
    let ledger = test_ledger(&tmp);
    let log_path = tmp.path().join("omp.log");
    let sessions_dir = tmp.path().join("omp-sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    fs::write(
        sessions_dir.join("s1.jsonl"),
        concat!(
            "{\"type\":\"session\",\"id\":\"omp-h1\",\"cwd\":\"/repo/alpha\",\"timestamp\":\"2026-01-01T10:00:00Z\"}\n",
            "{\"type\":\"session_info\",\"name\":\"Alpha OMP Fix\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"Fix parser\"}}\n",
        ),
    )
    .unwrap();
    fs::write(
        sessions_dir.join("s2.jsonl"),
        "{\"type\":\"session\",\"id\":\"omp-h2\",\"cwd\":\"/repo/beta\",\"timestamp\":\"2026-01-02T10:00:00Z\"}\n{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"Beta work\"}}\n",
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "FAKE_OMP_LOG".to_owned(),
        log_path.to_string_lossy().into_owned(),
    );

    let provider = OmpProvider::new(OmpConfig {
        command: fake_omp_v19_bin().to_string_lossy().into_owned(),
        env,
        enabled: false,
        sessions_dir: Some(sessions_dir.clone()),
        tool_catalog: Arc::new(LyrelToolCatalog::default_catalog()),
        ledger: Some(ledger),
        ..OmpConfig::default()
    });

    assert!(!provider.requires_configuration());
    assert!(provider.requires_opt_in());
    assert!(!provider.enabled_by_default());
    assert!(provider.installation().is_some());
    assert_eq!(provider.label(), "oh-my-pi");
    assert_eq!(provider.default_mode_id(), Some("full"));
    assert!(provider.diagnostic().await.contains("available=false"));

    provider.set_enabled(true);
    assert!(provider.diagnostic().await.contains("available=true"));

    let catalog = provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect("omp catalog");
    assert!(catalog.available);
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.models[0].id, "anthropic/claude-sonnet-4-5");
    assert_eq!(catalog.models[0].is_default, Some(true));
    assert_eq!(catalog.models[0].thinking_options.len(), 5);
    assert_eq!(catalog.slash_commands.len(), 1);
    assert_eq!(catalog.slash_commands[0].name, "review");
    assert_eq!(catalog.controls.len(), 1);
    assert_eq!(catalog.controls[0].key, "fast_mode");

    let imported = provider
        .list_importable_sessions(Some("/repo/alpha"), Some("alpha"), 10)
        .await
        .expect("omp importable");
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].title.as_deref(), Some("Alpha OMP Fix"));
    assert_eq!(imported[0].first_prompt_preview.as_deref(), Some("Fix parser"));

    let cfg = base_session_config("agent-omp-v19", "omp", tmp.path().to_str().unwrap());
    let sess = provider.create_session(cfg).await.expect("create omp session");
    let mut rx = sess.events();

    sess.set_mode("ask".to_owned()).await.expect("set_mode ask");
    sess.set_model("anthropic/claude-sonnet-4-5".to_owned())
        .await
        .expect("set_model");
    sess.set_thinking(Some("max".to_owned()))
        .await
        .expect("set_thinking");
    sess.apply_options(BTreeMap::from([("fast_mode".to_owned(), json!(true))]))
        .await
        .expect("apply fast_mode");

    let ok_res = sess
        .send_prompt(AgentPromptInput {
            text: "hi".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("omp ok prompt");
    assert_eq!(ok_res.status, AgentStatus::Idle);

    let mut saw_usage = false;
    let mut saw_notify_notice = false;
    let mut saw_spurious_permission = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if saw_usage && saw_notify_notice {
            while let Ok(ev) = rx.try_recv() {
                if matches!(ev, AgentStreamEvent::PermissionRequested { .. }) {
                    saw_spurious_permission = true;
                }
            }
            break;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(ev)) => match ev {
                AgentStreamEvent::UsageUpdated {
                    input_tokens: 12,
                    output_tokens: 8,
                } => saw_usage = true,
                AgentStreamEvent::TimelineItem { item, .. }
                    if item.get("type").and_then(Value::as_str) == Some("extension_ui_notice") =>
                {
                    saw_notify_notice = true;
                }
                AgentStreamEvent::PermissionRequested { .. } => {
                    saw_spurious_permission = true;
                }
                _ => {}
            },
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => break,
        }
    }
    assert!(saw_usage, "OMP usage event must be emitted");
    assert!(saw_notify_notice, "OMP notify UI event must emit extension_ui_notice");
    assert!(
        !saw_spurious_permission,
        "OMP non-interactive extension_ui_request (setWidget/setStatus/notify/setTitle/setEditorText) must NOT emit PermissionRequested"
    );

    let err_res = sess
        .send_prompt(AgentPromptInput {
            text: "trigger:err".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("omp err prompt");
    assert_eq!(err_res.status, AgentStatus::Error);
    assert_eq!(err_res.error.as_deref(), Some("OMP upstream error"));

    sess.close().await;
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("\"type\":\"set_host_tools\""));
    assert!(log.contains("\"type\":\"get_available_commands\""));
    assert!(!log.contains("\"type\":\"set_mode\""), "OMP set_mode must restart subprocess instead of calling non-existent set_mode RPC");
    assert!(log.contains("--approval-mode yolo"));
    assert!(log.contains("--approval-mode always-ask"));
    assert!(!log.contains("\"inputSchema\""));
    assert!(log.contains("\"parameters\":"));
    assert!(log.contains("\"label\":"));
}

// ── 2. Pi (`pi 1.12.0`) Parity Test ──────────────────────────────────────────

fn fake_pi_v1_12_bin() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    compile_fake_bin("fake_pi_v1_12", FAKE_PI_V1_12_SRC, &BIN)
}

const FAKE_PI_V1_12_SRC: &str = r##"
use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_req(path: &str, line: &str) {
    if !path.is_empty() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn extract_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = json.find(&pat)? + pat.len();
    let rest = &json[start..];
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc { out.push(ch); esc = false; continue; }
        if ch == '\\' { esc = true; continue; }
        if ch == '"' { return Some(out); }
        out.push(ch);
    }
    None
}

fn main() {
    let log_path = env::var("FAKE_PI_LOG").unwrap_or_default();
    let mut out = io::stdout();
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() { continue; }
        log_req(&log_path, t);
        let cmd = if t.contains(r#""type":"register_host_tools""#) {
            "register_host_tools".to_owned()
        } else if t.contains(r#""type":"set_host_tools""#) {
            "set_host_tools".to_owned()
        } else {
            extract_str(t, "type").unwrap_or_default()
        };
        let id = extract_str(t, "id").unwrap_or_else(|| "0".into());

        match cmd.as_str() {
            "get_available_models" => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","success":true,"data":{{"models":[{{"provider":"anthropic","id":"claude-sonnet-4-5","name":"Claude Sonnet 4.5","reasoning":true,"input":["text","image"]}},{{"provider":"openai","id":"gpt-5","name":"GPT-5","reasoning":true}}]}}}}"#);
            }
            "get_state" => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","success":true,"data":{{"sessionId":"pi-v112","model":{{"provider":"anthropic","id":"claude-sonnet-4-5"}},"thinkingLevel":"medium"}}}}"#);
            }
            "get_commands" => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","success":true,"data":{{"commands":[{{"name":"compact","description":"Compact context"}}]}}}}"#);
            }
            "prompt" => {
                let _ = writeln!(out, r#"{{"type":"agent_end","messages":[{{"role":"assistant","stopReason":"error","errorMessage":"Pi upstream failure"}}]}}"#);
            }
            _ => {
                let _ = writeln!(out, r#"{{"type":"response","id":"{id}","success":true,"data":{{}}}}"#);
            }
        }
        let _ = out.flush();
    }
}
"##;

#[tokio::test]
async fn pi_paseo_parity_provider_model_id_and_history() {
    // Verify Antigravity turn-error parser handles end_turn assistant error text matching turn-error.ts.
    assert_eq!(
        parse_antigravity_turn_error("Some prose\n⚠️ RESOURCE_EXHAUSTED (code 429): Rate limit hit\n"),
        Some("RESOURCE_EXHAUSTED (code 429): Rate limit hit".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("⚠️ agent executor error: failed to run\n"),
        Some("agent executor error: failed to run".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("Regular warning ⚠️ not an error\n"),
        None
    );

    let tmp = TempDir::new().expect("temp");
    let ledger = test_ledger(&tmp);
    let log_path = tmp.path().join("pi.log");
    let sess_dir = tmp.path().join("pi-sessions");
    fs::create_dir_all(&sess_dir).unwrap();
    fs::write(
        sess_dir.join("pi-1.jsonl"),
        concat!(
            "{\"type\":\"session\",\"id\":\"pi-sess-1\",\"cwd\":\"/ws/one\",\"timestamp\":\"2026-02-01T10:00:00Z\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"Implement auth\"}}\n",
        ),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "FAKE_PI_LOG".to_owned(),
        log_path.to_string_lossy().into_owned(),
    );
    env.insert(
        "PI_CODING_AGENT_SESSION_DIR".to_owned(),
        sess_dir.to_string_lossy().into_owned(),
    );

    let provider = PiProvider::new(PiConfig {
        command: fake_pi_v1_12_bin().to_string_lossy().into_owned(),
        env,
        ledger: Some(ledger),
        ..PiConfig::default()
    });

    assert_eq!(provider.label(), "Pi");
    assert_eq!(provider.default_mode_id(), Some("default"));
    let catalog = provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect("pi catalog");
    assert_eq!(catalog.models.len(), 2);
    assert_eq!(catalog.models[0].id, "claude-sonnet-4-5");
    assert_eq!(
        catalog.models[0]
            .metadata
            .get("upstreamProvider")
            .and_then(Value::as_str),
        Some("anthropic")
    );
    assert_eq!(catalog.models[0].is_default, Some(true));
    assert_eq!(catalog.models[1].id, "gpt-5");
    assert_eq!(catalog.models[1].is_default, None);

    let imported = provider
        .list_importable_sessions(Some("/ws/one"), Some("auth"), 10)
        .await
        .expect("pi importable");
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].first_prompt_preview.as_deref(), Some("Implement auth"));

    let sess = provider
        .create_session(base_session_config("agent-pi", "pi", tmp.path().to_str().unwrap()))
        .await
        .expect("pi session");
    sess.set_model("openai/gpt-5".to_owned())
        .await
        .expect("set_model split");
    let res = sess
        .send_prompt(AgentPromptInput {
            text: "hi".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("pi prompt");
    assert_eq!(res.status, AgentStatus::Error);
    assert_eq!(res.error.as_deref(), Some("Pi upstream failure"));
    sess.close().await;

    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("\"provider\":\"openai\"") && log.contains("\"modelId\":\"gpt-5\""));
}

// ── 3 & 5. Kimi & Antigravity ACP Parity Test ───────────────────────────────

fn fake_acp_parity_bin() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    compile_fake_bin("fake_acp_parity", FAKE_ACP_PARITY_SRC, &BIN)
}

const FAKE_ACP_PARITY_SRC: &str = r##"
use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_req(path: &str, line: &str) {
    if !path.is_empty() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn extract_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = json.find(&pat)? + pat.len();
    let rest = &json[start..];
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc { out.push(ch); esc = false; continue; }
        if ch == '\\' { esc = true; continue; }
        if ch == '"' { return Some(out); }
        out.push(ch);
    }
    None
}

fn extract_id(json: &str) -> String {
    if let Some(pos) = json.find("\"id\":") {
        let rest = json[pos + 5..].trim_start();
        let end = rest.find(|c: char| c == ',' || c == '}').unwrap_or(rest.len());
        return rest[..end].trim().to_owned();
    }
    "1".to_owned()
}

fn main() {
    let flavor = env::var("FAKE_ACP_FLAVOR").unwrap_or_else(|_| "kimi".to_owned());
    let log_path = env::var("FAKE_ACP_LOG").unwrap_or_default();
    let mut out = io::stdout();
    let stdin = io::stdin();
    let mut active_prompt_id = String::from("4");

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() { continue; }
        log_req(&log_path, t);
        let id = extract_id(t);
        let method = extract_str(t, "method").unwrap_or_default();

        match (flavor.as_str(), method.as_str()) {
            ("kimi", "initialize") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":1,"agentInfo":{{"name":"kimi-cli","version":"2.11.1"}},"agentCapabilities":{{"loadSession":true,"sessionCapabilities":{{"list":{{}}}}}}}}}}"#);
            }
            ("kimi", "session/new") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"sessionId":"kimi-s1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}},{{"id":"yolo","name":"YOLO"}}]}},"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-k2.5","options":[{{"value":"kimi-k2.5","name":"Kimi K2.5"}}]}},{{"id":"thinking","name":"Thinking","category":"thought_level","currentValue":"off","options":[{{"value":"off","name":"Off"}},{{"value":"high","name":"High"}}]}},{{"id":"mode","name":"Mode","category":"mode","currentValue":"default","options":[{{"value":"default","name":"Default"}}]}}],"models":{{"currentModelId":"kimi-k2.5","availableModels":[{{"modelId":"kimi-k2.5","name":"Kimi K2.5"}}]}}}}}}"#);
            }
            ("kimi", "session/list") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"sessions":[{{"sessionId":"kimi-old-1","cwd":"/repo/k","title":"Kimi History","updatedAt":"2026-03-01T00:00:00Z"}}]}}}}"#);
            }
            ("kimi", "session/set_config_option") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"configOptions":[{{"id":"thinking","name":"Thinking","category":"thought_level","currentValue":"high","options":[{{"value":"off","name":"Off"}},{{"value":"high","name":"High"}}]}}]}}}}"#);
            }
            ("agy_old", "initialize") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":1,"agentInfo":{{"name":"Antigravity ACP Server","version":"1.4.9"}},"agentCapabilities":{{"loadSession":true}}}}}}"#);
            }
            ("agy", "initialize") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":1,"agentInfo":{{"name":"Antigravity ACP Server","version":"1.6.7"}},"agentCapabilities":{{"loadSession":true}},"_meta":{{"antigravity":{{"systemPrompt":{{"append":true}}}}}}}}}}"#);
            }
            ("agy", "session/new") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"sessionId":"agy-s1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}},{{"id":"plan","name":"Plan"}}]}},"configOptions":[{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"medium","options":[{{"value":"low","name":"Low"}},{{"value":"medium","name":"Medium"}},{{"value":"high","name":"High"}}]}}],"models":{{"currentModelId":"gemini-4-neon-high","availableModels":[{{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon High"}}]}}}}}}"#);
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"available_commands_update","availableCommands":[{{"name":"agy-cmd","description":"Antigravity command"}}]}}}}}}"#);
            }
            ("agy", "session/set_model") => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"configOptions":[{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"high","options":[{{"value":"low","name":"Low"}},{{"value":"high","name":"High"}}]}}]}}}}"#);
            }
            ("agy", "session/prompt") => {
                active_prompt_id = id.clone();
                let prompt_txt = extract_str(t, "text").unwrap_or_default();
                if prompt_txt.contains("turnerr") {
                    let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{"stopReason":"error","error":{{"message":"Antigravity quota exceeded"}}}}}}"#);
                } else {
                    // Emit relayed subagent tool call (must be ignored!) and a top-level tool call.
                    let _ = writeln!(out, r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"tool_call","toolCallId":"123e4567-e89b-12d3-a456-426614174000:child_call","kind":"execute","title":"Child run"}}}}}}"#);
                    let _ = writeln!(out, r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"tool_call","toolCallId":"direct-call-1","kind":"read","title":"Direct read"}}}}}}"#);
                    // Trigger permission with MULTIPLE allow options -> full-access must STILL auto-approve!
                    let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":888,"method":"session/request_permission","params":{{"toolCall":{{"toolCallId":"direct-call-1","title":"Direct write"}},"options":[{{"optionId":"allow_once","name":"Allow once","kind":"allow_once"}},{{"optionId":"allow_always","name":"Allow always","kind":"allow_always"}},{{"optionId":"reject_once","name":"Reject","kind":"reject_once"}}]}}}}"#);
                }
            }
            ("agy", "") if id == "888" => {
                // Reply to our permission request -> end prompt, then complete deferred tool!
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{active_prompt_id},"result":{{"stopReason":"end_turn"}}}}"#);
                let _ = out.flush();
                std::thread::sleep(std::time::Duration::from_millis(20));
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"tool_call_update","toolCallId":"direct-call-1","kind":"read","title":"Direct read","status":"completed"}}}}}}"#);
            }
            _ => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#);
            }
        }
        let _ = out.flush();
    }
}
"##;

#[tokio::test]
async fn kimi_acp_paseo_parity_thinking_config_id_and_session_list() {
    // Verify Antigravity turn-error parser handles end_turn assistant error text matching turn-error.ts.
    assert_eq!(
        parse_antigravity_turn_error("Some prose\n⚠️ RESOURCE_EXHAUSTED (code 429): Rate limit hit\n"),
        Some("RESOURCE_EXHAUSTED (code 429): Rate limit hit".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("⚠️ agent executor error: failed to run\n"),
        Some("agent executor error: failed to run".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("Regular warning ⚠️ not an error\n"),
        None
    );

    let tmp = TempDir::new().expect("temp");
    let ledger = test_ledger(&tmp);
    let log_path = tmp.path().join("kimi.log");
    let mut spec = kimi_spec(Some(fake_acp_parity_bin().to_str().unwrap()));
    spec.env.insert("FAKE_ACP_FLAVOR".to_owned(), "kimi".to_owned());
    spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log_path.to_string_lossy().into_owned(),
    );

    let provider = AcpProvider::new(spec, Some(ledger));
    let catalog = provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect("kimi catalog");
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.models[0].thinking_options.len(), 2);

    let imported = provider
        .list_importable_sessions(Some("/repo/k"), Some("kimi"), 10)
        .await
        .expect("kimi list sessions");
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].provider_handle_id, "kimi-old-1");
    assert_eq!(imported[0].title.as_deref(), Some("Kimi History"));

    let sess = provider
        .create_session(base_session_config("agent-kimi", "kimi", tmp.path().to_str().unwrap()))
        .await
        .expect("kimi session");
    sess.set_thinking(Some("high".to_owned()))
        .await
        .expect("kimi set_thinking");
    sess.close().await;

    let log = fs::read_to_string(&log_path).unwrap();
    assert!(
        log.contains("\"configId\":\"thinking\"") && log.contains("\"value\":\"high\""),
        "Kimi must send configId='thinking' discovered from configOptions, got:\n{log}"
    );
}

#[tokio::test]
async fn antigravity_paseo_parity_version_modes_subagents_and_meta() {
    assert!(is_relayed_subagent_tool_call_id(
        "123e4567-e89b-12d3-a456-426614174000:child_call"
    ));
    assert!(!is_relayed_subagent_tool_call_id("direct-call-1"));

    // Verify Antigravity turn-error parser handles end_turn assistant error text matching turn-error.ts.
    assert_eq!(
        parse_antigravity_turn_error("Some prose\n⚠️ RESOURCE_EXHAUSTED (code 429): Rate limit hit\n"),
        Some("RESOURCE_EXHAUSTED (code 429): Rate limit hit".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("⚠️ agent executor error: failed to run\n"),
        Some("agent executor error: failed to run".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("Regular warning ⚠️ not an error\n"),
        None
    );

    let tmp = TempDir::new().expect("temp");
    let ledger = test_ledger(&tmp);

    // 1. Version < 1.5.1 must fail with provider_version_unsupported.
    let mut old_spec = antigravity_spec(Some(fake_acp_parity_bin().to_str().unwrap()));
    old_spec
        .env
        .insert("FAKE_ACP_FLAVOR".to_owned(), "agy_old".to_owned());
    let old_provider = AcpProvider::new(old_spec, Some(Arc::clone(&ledger)));
    let err = old_provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect_err("agy < 1.5.1 must fail");
    assert_eq!(err.code(), "provider_version_unsupported");

    // 2. Version 1.6.7 succeeds with per-model thinking, waitForInitialCommands, synthetic full-access.
    let log_path = tmp.path().join("agy.log");
    let mut spec = antigravity_spec(Some(fake_acp_parity_bin().to_str().unwrap()));
    spec.env.insert("FAKE_ACP_FLAVOR".to_owned(), "agy".to_owned());
    spec.env.insert(
        "FAKE_ACP_LOG".to_owned(),
        log_path.to_string_lossy().into_owned(),
    );
    let provider = AcpProvider::new(spec, Some(ledger));

    let catalog = provider
        .fetch_catalog(None, CancellationToken::new())
        .await
        .expect("agy catalog");
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.models[0].thinking_options.len(), 2);
    assert!(
        catalog.modes.iter().any(|m| m.id == "full-access" && m.is_unattended == Some(true)),
        "Antigravity catalog must expose synthetic full-access mode"
    );
    assert!(
        catalog.slash_commands.iter().any(|c| c.name == "agy-cmd"),
        "Antigravity must await initial slash commands"
    );

    let mut cfg = base_session_config("agent-agy", ANTIGRAVITY_PROVIDER_ID, tmp.path().to_str().unwrap());
    cfg.mode = Some("full-access".to_owned());
    cfg.open_patch = Some(AgentOpenPatch {
        append_system_prompt: Some("Follow Paseo strict style".to_owned()),
        ..AgentOpenPatch::default()
    });
    let sess = provider.create_session(cfg).await.expect("agy session");
    let mut rx = sess.events();

    let ok_res = tokio::time::timeout(
        Duration::from_secs(5),
        sess.send_prompt(AgentPromptInput {
            text: "hello".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        }),
    )
    .await
    .expect("prompt timeout")
    .expect("agy prompt");
    assert_eq!(ok_res.status, AgentStatus::Idle);

    let mut seen_calls = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let AgentStreamEvent::TimelineItem { item, .. } = ev
            && item.get("type").and_then(Value::as_str) == Some("tool_call")
            && let Some(cid) = item.get("callId").and_then(Value::as_str)
        {
            seen_calls.push(cid.to_owned());
        }
    }
    assert!(seen_calls.contains(&"direct-call-1".to_owned()));
    assert!(
        !seen_calls.iter().any(|c| c.contains(':')),
        "relayed subagent toolCallIds must be filtered, got {seen_calls:?}"
    );

    let err_res = sess
        .send_prompt(AgentPromptInput {
            text: "turnerr".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("agy err prompt");
    assert_eq!(err_res.status, AgentStatus::Error);
    assert_eq!(err_res.error.as_deref(), Some("Antigravity quota exceeded"));
    sess.close().await;

    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("\"append\":\"Follow Paseo strict style\""));
    assert!(log.contains("\"modeId\":\"default\""));
    assert!(log.contains("\"optionId\":\"allow_always\""));
}

// ── 4. OpenCode v2.7.0 Parity Test (Auto-spawn + Auth + /api/* + SSE) ───────

fn fake_opencode_v27_bin() -> PathBuf {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    compile_fake_bin("fake_opencode_v27", FAKE_OPENCODE_V27_SRC, &BIN)
}

const FAKE_OPENCODE_V27_SRC: &str = r##"
use std::env;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

fn log_line(path: &str, line: &str) {
    if !path.is_empty() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<String> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..n]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let content_len = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while data.len() < header_end + content_len {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&data).into_owned())
}

fn write_http(mut stream: std::net::TcpStream, status: &str, ct: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!("2.7.0");
        return;
    }
    let port = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| "0".to_owned());
    let log_path = env::var("FAKE_OPENCODE_LOG").unwrap_or_default();
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("bind fake opencode");
    println!("server listening on http://127.0.0.1:{port}");
    println!("server password test-secret-pw");
    let _ = io::stdout().flush();

    // Expect Basic auth base64("opencode:test-secret-pw") = "b3BlbmNvZGU6dGVzdC1zZWNyZXQtcHc="
    let expected_token = "Basic b3BlbmNvZGU6dGVzdC1zZWNyZXQtcHc=";
    let plugin_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prompt_signal = std::sync::Arc::new((
        std::sync::Mutex::new((0usize, String::new())),
        std::sync::Condvar::new(),
    ));

    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let log_copy = log_path.clone();
        let plugin_calls_clone = std::sync::Arc::clone(&plugin_calls);
        let prompt_signal_clone = std::sync::Arc::clone(&prompt_signal);
        thread::spawn(move || {
            let Some(raw) = read_http_request(&mut stream) else { return };
            let first = raw.lines().next().unwrap_or("");
            log_line(&log_copy, first);
            let full_target = first.split_whitespace().nth(1).unwrap_or("/");
            let path = full_target.split('?').next().unwrap_or(full_target);
            let method = first.split_whitespace().next().unwrap_or("GET");

            // SPA HTML on non-/api paths like real opencode v2.7.0!
            if !path.starts_with("/api/") {
                write_http(stream, "200 OK", "text/html", "<!doctype html><html><body>SPA</body></html>");
                return;
            }
            if !raw.contains(expected_token) {
                write_http(stream, "401 Unauthorized", "application/json", r#"{"error":"unauthorized"}"#);
                return;
            }

            match (method, path) {
                ("GET", "/api/plugin") => {
                    let hit = plugin_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if hit == 0 {
                        // First hit returns empty data: [] (like opencode v2.7.0 t=0.0s before warmup)
                        write_http(stream, "200 OK", "application/json", r#"{"data":[]}"#);
                    } else {
                        write_http(stream, "200 OK", "application/json", r#"{"data":[{"name":"builtin","status":"ready"}]}"#);
                    }
                }
                ("GET", "/api/model") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"id":"gpt-5.4","providerID":"openai","name":"GPT 5.4","variants":{"low":{},"high":{}},"defaultVariant":"high"}]}"#,
                    );
                }
                ("GET", "/api/agent") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"name":"build","mode":"primary","description":"Build agent"},{"name":"plan","mode":"primary","description":"Plan agent"},{"name":"reviewer","mode":"all","description":"Review agent"},{"name":"hidden-agent","mode":"primary","hidden":true},{"name":"helper","mode":"subagent"}]}"#,
                    );
                }
                ("GET", "/api/command") => {
                    write_http(stream, "200 OK", "application/json", r#"{"data":[{"name":"init","description":"Init project"}]}"#);
                }
                ("GET", "/api/session") => {
                    write_http(stream, "200 OK", "application/json", r#"{"data":[{"id":"oc-hist-1","directory":"/repo/oc","title":"OpenCode Prev","time":{"updated":1700000000000}}]}"#);
                }
                ("POST", "/api/session") => {
                    log_line(&log_copy, &format!("CREATE_BODY:{raw}"));
                    write_http(stream, "200 OK", "application/json", r#"{"data":{"id":"oc-s1"}}"#);
                }
                ("GET", "/api/event") => {
                    let baseline_seq = prompt_signal_clone.0.lock().unwrap().0;
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(headers.as_bytes());
                    let _ = stream.flush();
                    let prompt_snapshot = {
                        let (lock, cvar) = &*prompt_signal_clone;
                        let mut guard = lock.lock().unwrap();
                        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                        while guard.0 == baseline_seq {
                            let rem = deadline.saturating_duration_since(std::time::Instant::now());
                            if rem.is_zero() {
                                break;
                            }
                            let (g, res) = cvar.wait_timeout(guard, rem).unwrap();
                            guard = g;
                            if res.timed_out() {
                                break;
                            }
                        }
                        guard.1.clone()
                    };
                    if prompt_snapshot.contains("trigger:region_err") {
                        let evs = concat!(
                            "data: {\"id\":\"e1\",\"type\":\"session.execution.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n",
                            "data: {\"id\":\"e2\",\"type\":\"session.step.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n",
                            "data: {\"id\":\"e3\",\"type\":\"session.step.failed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"error\":{\"type\":\"RegionError\",\"status\":403,\"message\":\"Region blocked (403)\"}}}\n\n",
                            "data: {\"id\":\"e4\",\"type\":\"session.execution.failed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"error\":{\"type\":\"RegionError\",\"status\":403,\"message\":\"Region blocked (403)\"}}}\n\n"
                        );
                        let _ = stream.write_all(evs.as_bytes());
                    } else {
                        let evs = concat!(
                            "data: {\"id\":\"c0\",\"type\":\"server.connected\",\"data\":{}}\n\n",
                            "data: {\"id\":\"e1\",\"type\":\"session.execution.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n",
                            "data: {\"type\":\"permission.asked\",\"properties\":{\"sessionID\":\"oc-s1\",\"id\":\"perm-auto-1\",\"tool\":\"bash\"}}\n\n",
                            "data: {\"type\":\"message.part.updated\",\"properties\":{\"sessionID\":\"oc-s1\",\"part\":{\"id\":\"r1\",\"type\":\"reasoning\",\"text\":\"thinking step\"}}}\n\n",
                            "data: {\"type\":\"message.part.updated\",\"properties\":{\"sessionID\":\"oc-s1\",\"part\":{\"id\":\"t1\",\"type\":\"tool\",\"callID\":\"call-1\",\"tool\":\"bash\",\"state\":{\"status\":\"completed\",\"output\":\"ok\"}}}}\n\n",
                            "data: {\"id\":\"e2\",\"type\":\"session.step.completed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"tokens\":{\"input\":30,\"output\":14,\"reasoning\":0,\"cache\":{\"read\":0,\"write\":0}}}}\n\n",
                            "data: {\"id\":\"e3\",\"type\":\"session.text.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"assistantMessageID\":\"m1\",\"ordinal\":0}}\n\n",
                            "data: {\"id\":\"e4\",\"type\":\"session.text.delta\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"assistantMessageID\":\"m1\",\"ordinal\":0,\"delta\":\"done v2.7\"}}\n\n",
                            "data: {\"id\":\"e5\",\"type\":\"session.execution.completed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n"
                        );
                        let _ = stream.write_all(evs.as_bytes());
                    }
                    let _ = stream.flush();
                }
                ("POST", p) if p.starts_with("/api/session/") && p.ends_with("/prompt") => {
                    {
                        let (lock, cvar) = &*prompt_signal_clone;
                        let mut guard = lock.lock().unwrap();
                        guard.0 += 1;
                        guard.1 = raw.clone();
                        cvar.notify_all();
                    }
                    log_line(&log_copy, &format!("PROMPT_BODY:{raw}"));
                    write_http(stream, "204 No Content", "application/json", "");
                }
                ("POST", p) if p.starts_with("/api/session/") && p.ends_with("/interrupt") => {
                    log_line(&log_copy, &format!("INTERRUPT:{p}"));
                    write_http(stream, "200 OK", "application/json", r#"{"interrupted":true}"#);
                }
                ("GET", p) if p.starts_with("/api/session/") && p.ends_with("/message") => {
                    write_http(stream, "200 OK", "application/json", r#"{"data":[{"info":{"role":"assistant","status":"completed"},"parts":[{"type":"text","text":"done v2.7"}]}]}"#);
                }
                ("POST", p) if p.starts_with("/api/permission/") && p.ends_with("/reply") => {
                    log_line(&log_copy, &format!("PERM_REPLY:{p}"));
                    write_http(stream, "200 OK", "application/json", r#"{"ok":true}"#);
                }
                _ => {
                    write_http(stream, "404 Not Found", "application/json", r#"{"error":"not found"}"#);
                }
            }
        });
    }
}
use std::io;
"##;

#[tokio::test]
async fn opencode_v2_7_fetch_catalog_autospawn_and_session_parity() {
    // Verify Antigravity turn-error parser handles end_turn assistant error text matching turn-error.ts.
    assert_eq!(
        parse_antigravity_turn_error("Some prose\n⚠️ RESOURCE_EXHAUSTED (code 429): Rate limit hit\n"),
        Some("RESOURCE_EXHAUSTED (code 429): Rate limit hit".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("⚠️ agent executor error: failed to run\n"),
        Some("agent executor error: failed to run".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("Regular warning ⚠️ not an error\n"),
        None
    );

    let tmp = TempDir::new().expect("temp");
    let ledger = test_ledger(&tmp);
    let log_path = tmp.path().join("opencode.log");

    let mut extra_env = BTreeMap::new();
    extra_env.insert(
        "FAKE_OPENCODE_LOG".to_owned(),
        log_path.to_string_lossy().into_owned(),
    );

    let client = OpenCodeProviderClient::new(
        OpenCodeConfig {
            service: OpenCodeServiceConfig {
                binary_path: Some(fake_opencode_v27_bin()),
                extra_env,
                idle_grace: Duration::from_secs(5),
                ..OpenCodeServiceConfig::default()
            },
            ..OpenCodeConfig::default()
        },
        Arc::clone(&ledger),
        Arc::new(LyrelToolCatalog::default_catalog()),
    );

    // Critical requirement: fetch_catalog MUST acquire/spawn opencode serve when none is running!
    // Also verify `?directory=<cwd>` scoping and `.data: [] -> [...]` warmup handling!
    assert!(client.installation().is_some());
    let catalog = client
        .fetch_catalog(Some(tmp.path().to_str().unwrap()), CancellationToken::new())
        .await
        .expect("opencode fetch_catalog");
    assert!(catalog.available);
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.models[0].id, "openai/gpt-5.4");
    assert_eq!(catalog.models[0].thinking_options.len(), 2);
    assert_eq!(catalog.models[0].default_thinking_option_id.as_deref(), Some("high"));

    let mode_ids: Vec<&str> = catalog.modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(mode_ids, vec!["build", "plan", "reviewer"]);
    assert_eq!(catalog.slash_commands.len(), 1);
    assert_eq!(catalog.controls[0].key, "auto_accept");

    let imported = client
        .list_importable_sessions(Some("/repo/oc"), Some("prev"), 10)
        .await
        .expect("opencode importable");
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].provider_handle_id, "oc-hist-1");

    let mut cfg = base_session_config("agent-oc", "opencode", tmp.path().to_str().unwrap());
    cfg.model = Some("openai/gpt-5.4".to_owned());
    cfg.mode = Some("reviewer".to_owned());
    cfg.thinking = Some("high".to_owned());
    let sess = client.create_session(cfg).await.expect("create oc session");
    sess.apply_options(BTreeMap::from([("auto_accept".to_owned(), json!(true))]))
        .await
        .expect("enable auto_accept");
    let mut rx = sess.events();

    let run = sess
        .send_prompt(AgentPromptInput {
            text: "build something".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("oc prompt");
    assert_eq!(run.status, AgentStatus::Idle);

    let mut saw_reasoning = false;
    let mut saw_tool = false;
    let mut saw_usage = false;
    let mut saw_auto_perm = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentStreamEvent::TimelineItem { item, .. } => {
                match item.get("type").and_then(Value::as_str) {
                    Some("reasoning") => saw_reasoning = true,
                    Some("tool_call") => saw_tool = true,
                    _ => {}
                }
            }
            AgentStreamEvent::UsageUpdated {
                input_tokens: 30,
                output_tokens: 14,
            } => saw_usage = true,
            AgentStreamEvent::PermissionResolved {
                permission_id,
                ..
            } if permission_id == "perm-auto-1" => saw_auto_perm = true,
            _ => {}
        }
    }
    assert!(saw_reasoning);
    assert!(saw_tool);
    assert!(saw_usage);
    assert!(saw_auto_perm);

    // v2.7.0 .data SSE `session.execution.failed` (e.g. RegionError 403) must fail immediately
    // with TimelineItem error + TurnCompleted + StatusChanged instead of hanging!
    let err_run = tokio::time::timeout(
        Duration::from_secs(3),
        sess.send_prompt(AgentPromptInput {
            text: "trigger:region_err".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        }),
    )
    .await
    .expect("v2.7.0 session.execution.failed must settle without hanging")
    .expect("oc err prompt");
    assert_eq!(err_run.status, AgentStatus::Error);
    assert_eq!(err_run.error.as_deref(), Some("Region blocked (403)"));
    let mut saw_err_timeline = false;
    let mut saw_err_turn_completed = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentStreamEvent::TimelineItem { item, .. }
                if item.get("type").and_then(Value::as_str) == Some("error") =>
            {
                saw_err_timeline = item.get("message").and_then(Value::as_str)
                    == Some("Region blocked (403)");
            }
            AgentStreamEvent::TurnCompleted { error, .. }
                if error.as_deref() == Some("Region blocked (403)") =>
            {
                saw_err_turn_completed = true;
            }
            _ => {}
        }
    }
    assert!(saw_err_timeline, "must emit TimelineItem error for v2.7.0 session.execution.failed");
    assert!(saw_err_turn_completed, "must emit TurnCompleted error for v2.7.0 session.execution.failed");

    // Interrupt + immediate resend must settle cancel_gate without opencode_cancel_pending.
    let _ = sess.interrupt().await;
    assert_eq!(sess.status(), AgentStatus::Idle);
    assert!(sess.active_turn_id().is_none());
    let resend = sess
        .send_prompt(AgentPromptInput {
            text: "second prompt".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .expect("immediate resend after interrupt");
    assert_eq!(resend.status, AgentStatus::Idle);

    // Resuming an OpenCode session populates initial_replay_items from /message log.
    let resumed = client
        .resume_session(
            sess.describe_persistence().expect("persistence handle"),
            base_session_config("agent-oc-resumed", "opencode", tmp.path().to_str().unwrap()),
        )
        .await
        .expect("resume oc session");
    assert!(!resumed.initial_replay_items().is_empty());
    resumed.close().await;

    sess.close().await;
    client.shutdown().await;
    assert_eq!(ledger.list().len(), 0, "managed opencode serve must shut down cleanly");

    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("PERM_REPLY:/api/permission/perm-auto-1/reply"));
    assert!(log.contains("INTERRUPT:/api/session/oc-s1/interrupt"));
    assert!(log.contains("/api/model?directory="));
    assert!(log.contains("/api/agent?directory="));
    assert!(log.contains("CREATE_BODY:") && log.contains("\"location\":{\"directory\":"));
    assert!(log.contains("PROMPT_BODY:") && log.contains("\"providerID\":\"openai\"") && log.contains("\"id\":\"gpt-5.4\"") && log.contains("\"variant\":\"high\""));
    assert!(!log.contains("\"modelID\""), "v2.7.0 /api/* requests must use ModelRef {{ providerID, id, variant }}, never modelID");
}

// ── 6. All 12 Uninstalled Paseo Providers Parity Test ────────────────────────

#[tokio::test]
async fn all_uninstalled_paseo_providers_parity_audit() {
    // Verify Antigravity turn-error parser handles end_turn assistant error text matching turn-error.ts.
    assert_eq!(
        parse_antigravity_turn_error("Some prose\n⚠️ RESOURCE_EXHAUSTED (code 429): Rate limit hit\n"),
        Some("RESOURCE_EXHAUSTED (code 429): Rate limit hit".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("⚠️ agent executor error: failed to run\n"),
        Some("agent executor error: failed to run".to_owned())
    );
    assert_eq!(
        parse_antigravity_turn_error("Regular warning ⚠️ not an error\n"),
        None
    );

    let tmp = TempDir::new().expect("temp");
    let ledger = test_ledger(&tmp);

    // Claude: metadata & importable sessions skipping subagents
    let claude_projects = tmp.path().join("claude-projects").join("proj-a");
    let claude_sub = claude_projects.join("subagents");
    fs::create_dir_all(&claude_sub).unwrap();
    fs::write(
        claude_projects.join("c1.jsonl"),
        concat!(
            "{\"cwd\":\"/ws/c\",\"type\":\"custom-title\",\"customTitle\":\"Claude Feature\"}\n",
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Build login\"}}\n",
        ),
    )
    .unwrap();
    fs::write(
        claude_sub.join("sub1.jsonl"),
        "{\"type\":\"user\",\"isSidechain\":true,\"message\":{\"role\":\"user\",\"content\":\"Hidden subagent\"}}\n",
    )
    .unwrap();

    let claude = ClaudeCodeProvider::new(ClaudeCodeConfig {
        binary: "nonexistent-claude-bin".to_owned(),
        projects_dir: Some(tmp.path().join("claude-projects")),
        ..ClaudeCodeConfig::default()
    });
    assert_eq!(claude.label(), "Claude Code");
    assert_eq!(claude.default_mode_id(), Some("auto"));
    let claude_hist = claude
        .list_importable_sessions(Some("/ws/c"), Some("login"), 10)
        .await
        .expect("claude importable");
    assert_eq!(claude_hist.len(), 1);
    assert_eq!(claude_hist[0].title.as_deref(), Some("Claude Feature"));

    // Codex: metadata & rollout history import
    let codex_home = tmp.path().join("codex-home");
    let codex_sess_dir = codex_home.join("sessions").join("2026");
    fs::create_dir_all(&codex_sess_dir).unwrap();
    fs::write(
        codex_sess_dir.join("rollout-1.jsonl"),
        concat!(
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"thr-1\",\"cwd\":\"/ws/codex\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":\"Refactor daemon\"}}\n",
        ),
    )
    .unwrap();
    let mut codex_env = BTreeMap::new();
    codex_env.insert(
        "CODEX_HOME".to_owned(),
        codex_home.to_string_lossy().into_owned(),
    );
    let codex = CodexProvider::new(
        CodexConfig {
            binary: "nonexistent-codex-bin".to_owned(),
            env: codex_env,
            ..CodexConfig::default()
        },
        Arc::clone(&ledger),
    );
    assert_eq!(codex.label(), "Codex");
    assert_eq!(codex.default_mode_id(), Some("auto-review"));
    let codex_hist = codex
        .list_importable_sessions(Some("/ws/codex"), Some("daemon"), 10)
        .await
        .expect("codex importable");
    assert_eq!(codex_hist.len(), 1);
    assert_eq!(codex_hist[0].provider_handle_id, "thr-1");
    let found_codex = find_codex_rollout_by_thread_id("thr-1", Some(&codex_home))
        .expect("find codex rollout by thread_id");
    assert_eq!(found_codex.thread_id, "thr-1");

    // ACP specs audit (antigravity, copilot, cursor, kiro, trae, mistral-vibe, fx, goose, hermes, hoplite)
    let builtins = builtin_acp_providers(Some(Arc::clone(&ledger)));
    assert_eq!(builtins.len(), 11);
    assert_eq!(
        antigravity_spec(None).default_mode_id.as_deref(),
        Some("full-access")
    );

    let copilot = copilot_spec(None);
    assert_eq!(copilot.provider_id, COPILOT_PROVIDER_ID);
    assert_eq!(copilot.args, vec!["--acp"]);
    assert_eq!(copilot.auto_allow_mode_id.as_deref(), Some("allow-all"));
    assert!(copilot.select_initial_model_explicitly);

    let cursor = cursor_spec(None);
    assert_eq!(cursor.provider_id, CURSOR_PROVIDER_ID);
    assert!(cursor.supports_fast_option);
    assert_eq!(
        cursor
            .client_capability_meta
            .as_ref()
            .and_then(|v| v.get("parameterizedModelPicker"))
            .and_then(Value::as_bool),
        Some(true)
    );

    let kiro = kiro_spec(None);
    assert_eq!(kiro.provider_id, KIRO_PROVIDER_ID);
    assert_eq!(
        kiro.extra_commands_notification.as_deref(),
        Some("_kiro.dev/commands/available")
    );

    let trae = trae_spec(None, None);
    assert_eq!(trae.provider_id, TRAE_PROVIDER_ID);
    assert!(!trae.default_capabilities.supports_session_persistence);
    assert_eq!(trae.initial_commands_wait, Some(Duration::from_secs(10)));

    let vibe = mistral_vibe_spec(None);
    assert_eq!(vibe.provider_id, MISTRAL_VIBE_PROVIDER_ID);
    assert!(vibe.initial_commands_wait.is_some());

    let fx = fx_spec(None, false);
    assert_eq!(fx.provider_id, FX_PROVIDER_ID);
    assert!(fx.requires_configuration);

    let goose = goose_spec(None, false);
    assert_eq!(goose.provider_id, GOOSE_PROVIDER_ID);
    assert!(goose.requires_configuration);

    let hermes = hermes_spec(None, false);
    assert_eq!(hermes.provider_id, HERMES_PROVIDER_ID);
    assert!(hermes.requires_configuration);
    assert_eq!(hermes.synthetic_full_access_native_mode.as_deref(), Some("ask"));

    let hoplite = hoplite_spec(None, false);
    assert_eq!(hoplite.provider_id, HOPLITE_PROVIDER_ID);
    assert!(hoplite.requires_configuration);
    assert!(hoplite.workspace_only_catalog);

    // Muse Code metadata check
    let muse = MuseMspProvider::new(
        MuseMspConfig {
            command: "nonexistent-muse-bin".to_owned(),
            ..MuseMspConfig::default()
        },
        Some(ledger),
    );
    assert_eq!(muse.label(), "Muse Code");
    assert!(!muse.is_available().await);
    assert!(
        muse.list_importable_sessions(None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
