//! Offline Fake Executable + Golden Fixture contract tests for Slice 2 Ticket 02:
//! - Direct pure-Rust **Claude Code** provider (`claude` CLI `stream-json` stdio)
//! - Direct pure-Rust **Codex** provider (`codex app-server` JSON-RPC stdio)
//! - Daemon registration of both providers with `CatalogRefreshPolicy::Background`
//!
//! Strictly offline: temp `$LYREL_HOME`, dynamic port `0` where needed, real `rustc`-compiled
//! fake executables, zero real network, zero access to `~/.paseo` or port `6767`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc};
use std::time::Duration;

use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::CreateAgentInput;
use lyrel_daemon::agent_types::{
    AgentPromptInput, AgentSession, AgentSessionConfig, AgentStatus, AgentStreamEvent,
    CatalogRefreshPolicy, LaunchWrap, McpSessionEndpoint, PermissionResponse, ProviderClient,
    QuestionAnswer, RewindResult, RewindScope, SteerOptions, SteerResult, ToolPolicy,
    UnmatchedToolPolicy,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::SharedDaemonState;
use lyrel_daemon::managed_processes::ManagedProcessLedger;
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::paths::db_path;
use lyrel_daemon::provider_instances::{CreateProviderInstanceInput, ProviderInstanceAdapter};
use lyrel_daemon::providers::{
    CLAUDE_AGENT_SDK_VERSION_ENV, CLAUDE_CODE_ENTRYPOINT_ENV, CLAUDE_IMPORT_CHUNK_BYTES,
    CLAUDE_PROVIDER_ID, CODEX_PROVIDER_ID, ClaudeCodeConfig, ClaudeCodeProvider,
    ClaudeMcpInjectionMode, ClaudeVersion, CodexConfig, CodexEndpointConfig, CodexProvider,
    claude_mcp_injection_mode, codex_model_provider_id, import_claude_project_jsonl,
    import_codex_rollout_jsonl, parse_claude_version,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

// ── Shared rustc-compiled fake executables ──────────────────────────────────


fn fake_claude_bin() -> PathBuf {
    crate::support::cached_fake("fake_claude")
}

fn fake_codex_bin() -> PathBuf {
    crate::support::cached_fake("fake_codex")
}

fn fake_wrapper_bin() -> PathBuf {
    crate::support::cached_fake("fake_wrapper")
}

fn base_session_config(provider: &str, cwd: &Path) -> AgentSessionConfig {
    AgentSessionConfig {
        agent_id: "agt-test".to_owned(),
        provider: provider.to_owned(),
        cwd: cwd.to_string_lossy().into_owned(),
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

fn make_daemon_state(home: &Path) -> Arc<SharedDaemonState> {
    let db = Arc::new(DaemonDatabase::open(&db_path(home)).expect("open db"));
    let keypair = DaemonKeyPair::load_or_generate(home).expect("load_or_generate keypair");
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.to_path_buf(),
        "srv_t02_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());
    Arc::new(
        SharedDaemonState::initialize(db, access, active_sessions, delivery, home.to_path_buf())
            .expect("SharedDaemonState::initialize"),
    )
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use std::process::Stdio;
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()),
        Err(_) => false,
    }
}

fn kill_pid_for_test_cleanup(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .status();
    }
}

// ── Claude Code Tests ───────────────────────────────────────────────────────

#[test]
fn claude_version_parse_and_mcp_injection_mode_matrix() {
    assert_eq!(
        parse_claude_version("1.0.80 (Claude Code)"),
        Some(ClaudeVersion::new(1, 0, 80))
    );
    assert_eq!(
        parse_claude_version("claude v1.0.49"),
        Some(ClaudeVersion::new(1, 0, 49))
    );
    assert_eq!(parse_claude_version("no version here"), None);

    assert_eq!(
        claude_mcp_injection_mode(Some(ClaudeVersion::new(1, 0, 80))),
        ClaudeMcpInjectionMode::ControlInitialize
    );
    assert_eq!(
        claude_mcp_injection_mode(Some(ClaudeVersion::new(1, 0, 50))),
        ClaudeMcpInjectionMode::ControlInitialize
    );
    assert_eq!(
        claude_mcp_injection_mode(Some(ClaudeVersion::new(1, 0, 49))),
        ClaudeMcpInjectionMode::CliFlag
    );
    assert_eq!(
        claude_mcp_injection_mode(None),
        ClaudeMcpInjectionMode::CliFlag
    );
}

#[tokio::test]
async fn claude_env_hygiene_launch_wrap_and_mcp_version_selection() {
    let dir = TempDir::new().unwrap();
    let log_new = dir.path().join("new.log");
    let log_old = dir.path().join("old.log");
    let creds_dir = dir.path().join("creds");
    fs::create_dir_all(&creds_dir).unwrap();

    // Case 1: new CLI (>= 1.0.50) uses stdin control initialize MCP (NO --mcp-config flag)
    let mut cfg_new = ClaudeCodeConfig {
        binary: fake_claude_bin().to_string_lossy().into_owned(),
        launch_wrap: Some(LaunchWrap {
            program: fake_wrapper_bin().to_string_lossy().into_owned(),
            args: Vec::new(),
            env: BTreeMap::from([
                ("FAKE_WRAP_MARKER".to_owned(), "wrapped-ok".to_owned()),
                (
                    CLAUDE_CODE_ENTRYPOINT_ENV.to_owned(),
                    "stale-should-clear".to_owned(),
                ),
            ]),
        }),
        ..Default::default()
    };
    cfg_new.env.insert(
        "FAKE_CLAUDE_LOG".to_owned(),
        log_new.to_string_lossy().into_owned(),
    );
    cfg_new
        .env
        .insert("FAKE_CLAUDE_VERSION".to_owned(), "1.0.80".to_owned());
    cfg_new.env.insert(
        CLAUDE_CODE_ENTRYPOINT_ENV.to_owned(),
        "stale-host".to_owned(),
    );
    cfg_new.env.insert(
        CLAUDE_AGENT_SDK_VERSION_ENV.to_owned(),
        "0.2.99-custom".to_owned(),
    );

    let prov_new = ClaudeCodeProvider::new(cfg_new);
    assert!(prov_new.capabilities().per_task_stop_affordance);
    assert_eq!(prov_new.catalog_refresh(), CatalogRefreshPolicy::Background);

    let mut sess_cfg = base_session_config(CLAUDE_PROVIDER_ID, dir.path());
    sess_cfg.credentials_dir = Some(creds_dir.to_string_lossy().into_owned());
    sess_cfg.mcp_endpoint = Some(McpSessionEndpoint {
        url: "http://127.0.0.1:12345/_internal/mcp/agents".to_owned(),
        token: "tok-secret".to_owned(),
    });
    let session_new = prov_new.create_session(sess_cfg.clone()).await.unwrap();
    session_new.close().await;

    let text_new = fs::read_to_string(&log_new).unwrap();
    assert!(text_new.contains("entrypoint=<UNSET>"), "log: {text_new}");
    assert!(text_new.contains("sdk=0.2.99-custom"), "log: {text_new}");
    assert!(text_new.contains("wrap=wrapped-ok"), "log: {text_new}");
    assert!(
        text_new.contains(&format!("configDir={}", creds_dir.display())),
        "log: {text_new}"
    );
    assert!(!text_new.contains("ARG:--mcp-config"), "log: {text_new}");
    assert!(text_new.contains("\"mcpServers\""), "log: {text_new}");

    // Case 2: old CLI (< 1.0.50) uses --mcp-config flag with shell: false verbatim JSON quotes
    let mut cfg_old = ClaudeCodeConfig {
        binary: fake_claude_bin().to_string_lossy().into_owned(),
        ..Default::default()
    };
    cfg_old.env.insert(
        "FAKE_CLAUDE_LOG".to_owned(),
        log_old.to_string_lossy().into_owned(),
    );
    cfg_old
        .env
        .insert("FAKE_CLAUDE_VERSION".to_owned(), "1.0.40".to_owned());
    let prov_old = ClaudeCodeProvider::new(cfg_old);
    let session_old = prov_old.create_session(sess_cfg).await.unwrap();
    session_old.close().await;

    let text_old = fs::read_to_string(&log_old).unwrap();
    assert!(text_old.contains("ARG:--mcp-config"), "log: {text_old}");
    assert!(
        text_old.contains("ARG:{\"mcpServers\":{\"lyrel\":"),
        "quotes must be preserved verbatim (shell: false): {text_old}"
    );
}

#[tokio::test]
async fn claude_streaming_permissions_questions_live_options_and_can_stop_runtime() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("stream.log");
    let mut cfg = ClaudeCodeConfig {
        binary: fake_claude_bin().to_string_lossy().into_owned(),
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CLAUDE_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    cfg.env
        .insert("FAKE_CLAUDE_MODE".to_owned(), "interactive".to_owned());

    let prov = ClaudeCodeProvider::new(cfg);
    let session = prov
        .create_session(base_session_config(CLAUDE_PROVIDER_ID, dir.path()))
        .await
        .unwrap();
    assert!(session.can_stop_runtime());

    // Live apply fast_mode and ultracode; reject unsupported option.
    session
        .apply_options(BTreeMap::from([
            ("fast_mode".to_owned(), json!(true)),
            ("ultracode".to_owned(), json!(true)),
        ]))
        .await
        .unwrap();
    let err = session
        .apply_options(BTreeMap::from([("unknown_opt".to_owned(), json!(1))]))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "option_not_live_applicable");

    let mut rx = session.events();
    let res = session
        .send_prompt(AgentPromptInput {
            text: "Hello Claude".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .unwrap();
    assert_eq!(res.status, AgentStatus::Idle);
    assert!(!res.interrupted);
    assert_eq!(
        session.describe_persistence().map(|h| h.session_id),
        Some("sess-claude-1".to_owned())
    );

    let mut saw_ai_title = false;
    let mut saw_perm = None;
    let mut saw_question = None;
    let mut saw_delta = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentStreamEvent::TimelineItem { item, .. } => {
                if item["type"] == "ai_title" && item["title"] == "Auto Title Test" {
                    saw_ai_title = true;
                }
                if item["type"] == "assistant_delta" {
                    saw_delta = true;
                }
            }
            AgentStreamEvent::PermissionRequested { request } => {
                if request.is_question {
                    saw_question = Some(request.permission_id);
                } else {
                    saw_perm = Some(request.permission_id);
                }
            }
            _ => {}
        }
    }
    assert!(saw_ai_title);
    assert!(saw_delta);
    let perm_id = saw_perm.expect("permission request emitted");
    let q_id = saw_question.expect("question request emitted");

    session
        .respond_permission(PermissionResponse {
            permission_id: perm_id,
            option_id: Some("allow".to_owned()),
            cancelled: false,
            message: None,
            answers: Vec::new(),
        })
        .await
        .unwrap();
    session
        .respond_permission(PermissionResponse {
            permission_id: q_id,
            option_id: None,
            cancelled: false,
            message: None,
            answers: vec![QuestionAnswer {
                id: "q1".to_owned(),
                skipped: false,
                value: Some("A".to_owned()),
                values: Vec::new(),
            }],
        })
        .await
        .unwrap();

    assert!(session.can_stop_runtime());
    session.close().await;

    let content = fs::read_to_string(&log).unwrap();
    assert!(content.contains("\"behavior\":\"allow\""), "log: {content}");
    assert!(
        content.contains("\"answers\":{\"q1\":\"A\"}"),
        "log: {content}"
    );
}

#[tokio::test]
async fn claude_main_turn_only_interrupt_retracts_steer_and_routes_command_lifecycle() {
    let dir = TempDir::new().unwrap();

    // Part A: background wakeup routing via command_lifecycle & interrupt veto outside main turn
    let log_bg = dir.path().join("bg.log");
    let mut cfg_bg = ClaudeCodeConfig {
        binary: fake_claude_bin().to_string_lossy().into_owned(),
        ..Default::default()
    };
    cfg_bg.env.insert(
        "FAKE_CLAUDE_LOG".to_owned(),
        log_bg.to_string_lossy().into_owned(),
    );
    cfg_bg
        .env
        .insert("FAKE_CLAUDE_MODE".to_owned(), "bg-lifecycle".to_owned());
    let prov_bg = ClaudeCodeProvider::new(cfg_bg);
    let sess_bg = prov_bg
        .create_session(base_session_config(CLAUDE_PROVIDER_ID, dir.path()))
        .await
        .unwrap();
    let mut rx_bg = sess_bg.events();
    let _ = sess_bg
        .send_prompt(AgentPromptInput {
            text: "launch bg".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .unwrap();

    let mut saw_wakeup = false;
    while let Ok(ev) = rx_bg.try_recv() {
        if let AgentStreamEvent::SubagentTimelineItem {
            subagent_id, item, ..
        } = ev
            && subagent_id == "bg-1"
            && item["type"] == "background_wakeup"
        {
            saw_wakeup = true;
        }
    }
    assert!(
        saw_wakeup,
        "background wakeup must route via command_lifecycle"
    );
    // Background task is still active (not completed), so can_stop_runtime MUST veto!
    assert!(!sess_bg.can_stop_runtime());

    // Calling interrupt() OUTSIDE main turn must NOT send control_request interrupt.
    let retracted_outside = sess_bg.interrupt().await;
    assert!(retracted_outside.is_empty());
    sess_bg.close().await;
    let bg_text = fs::read_to_string(&log_bg).unwrap();
    assert!(
        !bg_text.contains("INTERRUPT_RECEIVED"),
        "must not interrupt outside main turn: {bg_text}"
    );

    // Part B: inside main turn, interrupt retracts queued unread Steer BEFORE interrupting.
    let log_hold = dir.path().join("hold.log");
    let mut cfg_hold = ClaudeCodeConfig {
        binary: fake_claude_bin().to_string_lossy().into_owned(),
        ..Default::default()
    };
    cfg_hold.env.insert(
        "FAKE_CLAUDE_LOG".to_owned(),
        log_hold.to_string_lossy().into_owned(),
    );
    cfg_hold
        .env
        .insert("FAKE_CLAUDE_MODE".to_owned(), "hold-turn".to_owned());
    let prov_hold = ClaudeCodeProvider::new(cfg_hold);
    let sess_hold = prov_hold
        .create_session(base_session_config(CLAUDE_PROVIDER_ID, dir.path()))
        .await
        .unwrap();
    let mut rx_hold = sess_hold.events();

    let sess_for_turn = Arc::clone(&sess_hold);
    let turn_task = tokio::spawn(async move {
        sess_for_turn
            .send_prompt(AgentPromptInput {
                text: "hold".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
    });

    // Wait for `system/init` (TurnStarted) so we are strictly inside the main turn.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                rx_hold.recv().await,
                Ok(AgentStreamEvent::TurnStarted { .. })
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();

    let steer_res = sess_hold
        .steer_active_turn(
            AgentPromptInput {
                text: "unread steer 1".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            SteerOptions {
                expected_turn_id: None,
                client_message_id: None,
            },
        )
        .await;
    assert!(matches!(steer_res, SteerResult::Accepted { .. }));

    let retracted = sess_hold.interrupt().await;
    assert_eq!(retracted, vec!["unread steer 1".to_owned()]);

    let run_res = turn_task.await.unwrap().unwrap();
    assert!(run_res.interrupted);
    sess_hold.close().await;

    let hold_text = fs::read_to_string(&log_hold).unwrap();
    assert!(hold_text.contains("INTERRUPT_RECEIVED"), "log: {hold_text}");
}

#[tokio::test]
async fn claude_model_discovery_uses_isolated_tmpdir_and_never_sigkills() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("disc.log");
    let pid_file = dir.path().join("disc.pid");
    let mut cfg = ClaudeCodeConfig {
        binary: fake_claude_bin().to_string_lossy().into_owned(),
        discovery_handshake_timeout: Duration::from_secs(5),
        // Short injectable wait (defaults to 60s in production).
        discovery_exit_wait: Duration::from_millis(250),
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CLAUDE_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    cfg.env
        .insert("FAKE_CLAUDE_MODE".to_owned(), "discovery-hang".to_owned());
    cfg.env.insert(
        "FAKE_CLAUDE_PID_FILE".to_owned(),
        pid_file.to_string_lossy().into_owned(),
    );

    let prov = ClaudeCodeProvider::new(cfg);
    let (catalog, ver) = prov
        .discover_catalog(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(ver, Some(ClaudeVersion::new(1, 0, 80)));
    assert_eq!(catalog.models.len(), 2);
    assert_eq!(catalog.models[0].id, "claude-sonnet-4");
    assert!(catalog.capabilities.per_task_stop_affordance);

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(
        log_text.contains("lyrel-claude-discovery-"),
        "discovery must run in isolated temp dir: {log_text}"
    );
    assert!(
        log_text.contains("STDIN_EOF"),
        "discovery must close stdin cleanly: {log_text}"
    );

    // Crucial OAuth protection assertion: process MUST still be alive (no SIGKILL)!
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let alive = is_pid_alive(pid);
    kill_pid_for_test_cleanup(pid);
    assert!(
        alive,
        "model-discovery MUST NEVER SIGKILL child process (pid {pid})"
    );
}

#[test]
fn claude_jsonl_import_1mib_chunks_and_subagent_last_assistant_usage() {
    let dir = TempDir::new().unwrap();

    // 1. Main session > 2.2 MiB to prove 1 MiB chunked reading (`chunks_read >= 3`).
    let main_path = dir.path().join("main-sess.jsonl");
    let big_pad = "é".repeat(CLAUDE_IMPORT_CHUNK_BYTES / 2 + 1024); // multi-byte UTF-8 > 1 MiB
    let content = format!(
        "{}\n{}\n{}\n",
        json!({ "type": "ai-title", "sessionId": "s-main", "aiTitle": "Big Import" }),
        json!({ "type": "user", "sessionId": "s-main", "message": { "content": big_pad } }),
        json!({ "type": "assistant", "sessionId": "s-main", "message": { "content": [{ "type": "text", "text": "one" }], "usage": { "input_tokens": 100, "output_tokens": 20 } } }),
    ) + &format!(
        "{}\n{}\n",
        json!({ "type": "user", "sessionId": "s-main", "message": { "content": big_pad } }),
        json!({ "type": "assistant", "sessionId": "s-main", "message": { "content": [{ "type": "text", "text": "two" }], "usage": { "input_tokens": 50, "output_tokens": 10 } } }),
    );
    fs::write(&main_path, content).unwrap();

    let imported_main = import_claude_project_jsonl(&main_path).unwrap();
    assert!(
        imported_main.chunks_read >= 3,
        "expected >= 3 1-MiB chunks, got {}",
        imported_main.chunks_read
    );
    assert!(!imported_main.is_subagent);
    assert_eq!(imported_main.ai_title.as_deref(), Some("Big Import"));
    // Main session sums assistant usages.
    assert_eq!(imported_main.input_tokens, 150);
    assert_eq!(imported_main.output_tokens, 30);

    // 2. Subagent session: MUST take LAST assistant usage, NOT cumulative sum!
    let sub_dir = dir.path().join("subagents");
    fs::create_dir_all(&sub_dir).unwrap();
    let sub_path = sub_dir.join("agent-sub1.jsonl");
    let sub_content = [
        json!({ "type": "assistant", "isSidechain": true, "sessionId": "s-sub", "message": { "content": "a1", "usage": { "input_tokens": 10, "output_tokens": 5 } } }),
        json!({ "type": "assistant", "isSidechain": true, "sessionId": "s-sub", "message": { "content": "a2", "usage": { "input_tokens": 20, "output_tokens": 15 } } }),
        json!({ "type": "assistant", "isSidechain": true, "sessionId": "s-sub", "message": { "content": "a3", "usage": { "input_tokens": 7, "output_tokens": 3 } } }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    fs::write(&sub_path, sub_content).unwrap();

    let imported_sub = import_claude_project_jsonl(&sub_path).unwrap();
    assert!(imported_sub.is_subagent);
    assert_eq!(imported_sub.input_tokens, 7);
    assert_eq!(imported_sub.output_tokens, 3);
}

// ── Codex Tests ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn codex_ledger_persistence_before_first_turn_streaming_and_force_kill() {
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let log = cwd.path().join("codex.log");
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));

    let mut cfg = CodexConfig {
        binary: fake_codex_bin().to_string_lossy().into_owned(),
        graceful_shutdown_timeout: Duration::from_millis(200),
        force_shutdown_timeout: Duration::from_secs(1),
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CODEX_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    cfg.env
        .insert("FAKE_CODEX_MODE".to_owned(), "normal".to_owned());

    let prov = CodexProvider::new(cfg, Arc::clone(&ledger));
    assert_eq!(prov.catalog_refresh(), CatalogRefreshPolicy::Background);
    let session = prov
        .create_session(base_session_config(CODEX_PROVIDER_ID, cwd.path()))
        .await
        .unwrap();

    // Immediately registered in ManagedProcessLedger.
    assert_eq!(ledger.list().len(), 1);
    assert_eq!(ledger.list()[0].owner.provider, CODEX_PROVIDER_ID);

    // CRITICAL: describe_persistence() MUST return None before the first turn!
    assert!(session.describe_persistence().is_none());

    let mut rx = session.events();
    let res = session
        .send_prompt(AgentPromptInput {
            text: "hi codex".to_owned(),
            client_message_id: None,
            attachments: Vec::new(),
            source_agent_id: None,
            author: None,
        })
        .await
        .unwrap();
    assert_eq!(res.status, AgentStatus::Idle);
    assert_eq!(
        session.describe_persistence().map(|h| h.session_id),
        Some("thr-1".to_owned())
    );

    let mut saw_delta = false;
    let mut saw_usage = false;
    let mut saw_perm = None;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentStreamEvent::TimelineItem { item, .. } if item["type"] == "assistant_delta" => {
                saw_delta = true;
            }
            AgentStreamEvent::UsageUpdated {
                input_tokens: 42,
                output_tokens: 17,
            } => {
                saw_usage = true;
            }
            AgentStreamEvent::PermissionRequested { request } => {
                saw_perm = Some(request.permission_id);
            }
            _ => {}
        }
    }
    assert!(saw_delta);
    assert!(saw_usage);
    let perm_id = saw_perm.expect("approval request emitted");
    session
        .respond_permission(PermissionResponse {
            permission_id: perm_id,
            option_id: Some("accept".to_owned()),
            cancelled: false,
            message: None,
            answers: Vec::new(),
        })
        .await
        .unwrap();

    session.close().await;
    assert!(
        ledger.list().is_empty(),
        "ledger entry must be removed on close"
    );

    // Verify force kill after graceful_shutdown_timeout when process ignores stdin EOF.
    let mut cfg_stuck = CodexConfig {
        binary: fake_codex_bin().to_string_lossy().into_owned(),
        graceful_shutdown_timeout: Duration::from_millis(150),
        force_shutdown_timeout: Duration::from_secs(1),
        ..Default::default()
    };
    cfg_stuck
        .env
        .insert("FAKE_CODEX_MODE".to_owned(), "ignore-eof".to_owned());
    let prov_stuck = CodexProvider::new(cfg_stuck, Arc::clone(&ledger));
    let stuck = prov_stuck
        .create_session(base_session_config(CODEX_PROVIDER_ID, cwd.path()))
        .await
        .unwrap();
    let pid = ledger.list()[0].pid;
    stuck.close().await;
    assert!(
        !is_pid_alive(pid),
        "codex child must be force killed after graceful timeout"
    );
    assert!(ledger.list().is_empty());
}

#[tokio::test]
async fn codex_oversized_line_errors_only_single_request_without_killing_session() {
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));

    // Configure tiny cap (256 B) to exercise the exact 128 MiB production guard quickly.
    let mut cfg = CodexConfig {
        binary: fake_codex_bin().to_string_lossy().into_owned(),
        max_line_bytes: 256,
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CODEX_LOG".to_owned(),
        cwd.path().join("ov.log").to_string_lossy().into_owned(),
    );
    let prov = CodexProvider::new(cfg, Arc::clone(&ledger));
    let catalog = prov
        .fetch_catalog(
            Some(&cwd.path().to_string_lossy()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(catalog.models[0].id, "gpt-5.1-codex");

    // Verify single-request oversize isolation via CodexSession::request:
    let sess = prov
        .create_codex_session(base_session_config(CODEX_PROVIDER_ID, cwd.path()), None)
        .await
        .unwrap();
    let big_err = sess.request("big/response", json!({})).await.unwrap_err();
    assert_eq!(big_err.code(), "line_too_large");

    // Exact same session MUST stay alive and serve subsequent requests cleanly!
    let pong = sess.request("small/ping", json!({})).await.unwrap();
    assert_eq!(pong["pong"], true);
    sess.close().await;
    assert!(ledger.list().is_empty());
}

#[tokio::test]
async fn codex_live_options_and_extends_instance_fast_mode_normalization() {
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let log = cwd.path().join("opts.log");
    let state = make_daemon_state(home.path());

    let mut cfg = CodexConfig {
        binary: fake_codex_bin().to_string_lossy().into_owned(),
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CODEX_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    let codex_prov: Arc<dyn ProviderClient> = Arc::new(CodexProvider::new(
        cfg,
        Arc::clone(&state.managed_processes),
    ));
    state
        .agents
        .snapshots()
        .upsert_provider(Arc::clone(&codex_prov));

    // Create a derived ProviderInstance (`extends: "codex"`).
    let inst = state
        .provider_instances
        .create(
            CreateProviderInstanceInput {
                instance_id: "codex-work".to_owned(),
                extends: CODEX_PROVIDER_ID.to_owned(),
                display_name: "Codex Work".to_owned(),
                config: BTreeMap::new(),
                credentials_dir: None,
                isolate_credentials: true,
            },
            Some(&codex_prov),
        )
        .unwrap();
    state
        .agents
        .snapshots()
        .upsert_provider(Arc::new(ProviderInstanceAdapter::new(inst, codex_prov)));

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "codex-work".to_owned(),
            cwd: cwd.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: None,
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::from([("fast_mode".to_owned(), json!(true))]),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();
    // AgentManager normalized legacy fast_mode -> service_tier even on `extends: "codex"`.
    assert_eq!(
        agent.provider_options.get("service_tier"),
        Some(&json!("fast"))
    );
    assert!(!agent.provider_options.contains_key("fast_mode"));

    // Live apply ONLY service_tier & plan_mode (including legacy fast_mode -> service_tier).
    let updated = state
        .agents
        .apply_options(
            &agent.id,
            BTreeMap::from([
                ("fast_mode".to_owned(), json!(false)),
                ("plan_mode".to_owned(), json!(true)),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(
        updated.provider_options.get("service_tier"),
        Some(&json!("default"))
    );
    assert_eq!(
        updated.provider_options.get("plan_mode"),
        Some(&json!(true))
    );

    // Reject unsupported live option.
    let err = state
        .agents
        .apply_options(
            &agent.id,
            BTreeMap::from([("sandbox_mode".to_owned(), json!("full"))]),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "option_not_live_applicable");

    state.agents.close_agent(&agent.id).await.unwrap();
}

#[tokio::test]
async fn codex_steer_expected_turn_id_rewind_thread_fork_and_compaction_close() {
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let log = cwd.path().join("steer.log");
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));

    let mut cfg = CodexConfig {
        binary: fake_codex_bin().to_string_lossy().into_owned(),
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CODEX_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );
    cfg.env
        .insert("FAKE_CODEX_MODE".to_owned(), "compaction-hold".to_owned());

    let prov = CodexProvider::new(cfg, Arc::clone(&ledger));
    let session = prov
        .create_codex_session(base_session_config(CODEX_PROVIDER_ID, cwd.path()), None)
        .await
        .unwrap();
    let mut rx = session.events();

    let sess_for_turn = Arc::clone(&session);
    let turn_task = tokio::spawn(async move {
        sess_for_turn
            .send_prompt(AgentPromptInput {
                text: "compact".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            })
            .await
    });

    // Wait for contextCompaction item/started.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(AgentStreamEvent::TimelineItem { item, .. }) = rx.recv().await
                && item["type"] == "context_compaction"
                && item["status"] == "running"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(session.has_dangling_compaction());

    // Steer must carry exact expectedTurnId.
    let steer_res = session
        .steer_active_turn(
            AgentPromptInput {
                text: "steer text".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            SteerOptions {
                expected_turn_id: Some("turn-comp".to_owned()),
                client_message_id: None,
            },
        )
        .await;
    assert_eq!(
        steer_res,
        SteerResult::Accepted {
            turn_id: "turn-comp".to_owned(),
            denied_blocking_permission: false,
        }
    );

    // Interrupt MUST actively close dangling contextCompaction.
    let _ = session.interrupt().await;
    assert!(!session.has_dangling_compaction());
    let mut saw_compaction_closed = false;
    while let Ok(ev) = rx.try_recv() {
        if let AgentStreamEvent::TimelineItem { item, .. } = ev
            && item["type"] == "context_compaction"
            && item["itemId"] == "cmp-1"
            && item["status"] == "cancelled"
        {
            saw_compaction_closed = true;
        }
    }
    assert!(
        saw_compaction_closed,
        "interrupt must close dangling contextCompaction"
    );
    let run_res = turn_task.await.unwrap().unwrap();
    assert!(run_res.interrupted);

    // Rewind MUST use thread/fork (never thread/rollback) and update thread_id.
    let rw = session.rewind(1, RewindScope::Conversation).await.unwrap();
    assert_eq!(
        rw,
        RewindResult::AtTarget {
            target_seq: 1,
            scope: RewindScope::Conversation,
        }
    );
    assert_eq!(session.thread_id(), "thr-forked-2");
    session.close().await;

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(
        log_text.contains("\"expectedTurnId\":\"turn-comp\""),
        "log: {log_text}"
    );
    assert!(
        log_text.contains("\"method\":\"thread/fork\""),
        "log: {log_text}"
    );
    assert!(!log_text.contains("thread/rollback"), "log: {log_text}");
}

#[tokio::test]
async fn codex_custom_endpoint_isolation_prefix_and_rollout_import() {
    assert_eq!(
        codex_model_provider_id("custom-openai"),
        "lyrel:custom-openai"
    );
    assert_eq!(codex_model_provider_id("lyrel:already"), "lyrel:already");

    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let log = cwd.path().join("ep.log");
    let ledger = Arc::new(ManagedProcessLedger::system(home.path()));

    let mut cfg = CodexConfig {
        binary: fake_codex_bin().to_string_lossy().into_owned(),
        custom_endpoint: Some(CodexEndpointConfig {
            base_url: "https://endpoint.example.invalid/v1".to_owned(),
            env_key: Some("CUSTOM_API_KEY".to_owned()),
            wire_api: None,
        }),
        ..Default::default()
    };
    cfg.env.insert(
        "FAKE_CODEX_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    );

    let prov = CodexProvider::new(cfg, Arc::clone(&ledger));
    let mut sess_cfg = base_session_config("my-endpoint", cwd.path());
    sess_cfg.credentials_dir = Some(cwd.path().to_string_lossy().into_owned());
    let session = prov.create_session(sess_cfg).await.unwrap();
    session.close().await;

    let log_text = fs::read_to_string(&log).unwrap();
    assert!(
        log_text.contains("ARG:model_provider=\"lyrel:my-endpoint\""),
        "log: {log_text}"
    );
    assert!(
        log_text.contains(
            "ARG:model_providers.\"lyrel:my-endpoint\".base_url=\"https://endpoint.example.invalid/v1\""
        ),
        "log: {log_text}"
    );
    assert!(
        log_text.contains("ARG:model_providers.\"lyrel:my-endpoint\".env_key=\"CUSTOM_API_KEY\""),
        "log: {log_text}"
    );

    // Rollout JSONL import fixture.
    let rollout_path = cwd.path().join("rollout-1.jsonl");
    let rollout = [
        json!({ "type": "session_meta", "payload": { "id": "thr-import-1", "cwd": "/repo", "model_provider": "lyrel:my-endpoint" } }),
        json!({ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hello" }] } }),
        json!({ "type": "response_item", "payload": { "type": "function_call", "name": "shell" } }),
        json!({ "type": "event_msg", "payload": { "type": "token_count", "info": { "total_token_usage": { "input_tokens": 300, "output_tokens": 80 } } } }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    fs::write(&rollout_path, rollout).unwrap();

    let imported = import_codex_rollout_jsonl(&rollout_path).unwrap();
    assert_eq!(imported.thread_id, "thr-import-1");
    assert_eq!(imported.cwd.as_deref(), Some("/repo"));
    assert_eq!(
        imported.model_provider.as_deref(),
        Some("lyrel:my-endpoint")
    );
    assert_eq!(imported.input_tokens, 300);
    assert_eq!(imported.output_tokens, 80);
    assert_eq!(imported.items.len(), 2);
}

#[test]
fn daemon_registers_claude_and_codex_with_background_refresh() {
    let home = TempDir::new().unwrap();
    let state = make_daemon_state(home.path());
    let claude = state
        .agents
        .snapshots()
        .get_provider(CLAUDE_PROVIDER_ID)
        .expect("claude provider must be registered");
    let codex = state
        .agents
        .snapshots()
        .get_provider(CODEX_PROVIDER_ID)
        .expect("codex provider must be registered");
    assert_eq!(claude.catalog_refresh(), CatalogRefreshPolicy::Background);
    assert!(claude.capabilities().per_task_stop_affordance);
    assert_eq!(codex.catalog_refresh(), CatalogRefreshPolicy::Background);
    assert!(codex.capabilities().supports_rewind_conversation);
}
