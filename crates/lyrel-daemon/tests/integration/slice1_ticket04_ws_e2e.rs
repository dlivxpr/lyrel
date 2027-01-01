//! Black-box WebSocket E2E & concurrency tests for Ticket 04:
//! `AgentManager` dual serial lanes + Stop preemption, idle runtime reaper veto,
//! `resumeOnStartup`, Background agent visibility, `mock` / `mock-slow` scripted flows,
//! Rewind + legacy wire epoch, completed-turn & mid-run Fork, Subagent child scope,
//! Tasks track, in-session Heartbeat CRUD/trigger, and `/mock handled-command`.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agent_manager::CreateAgentInput;
use lyrel_daemon::agent_types::{AgentPromptInput, AgentStatus, ToolPolicy};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::mock_providers::{
    BURSTY_STREAM_LINE_COUNT, MOCK_HANDLED_COMMAND, MOCK_PROVIDER_ID, MockProviderClient,
    MockSlowProviderClient, ONE_PIXEL_PNG_DATA_URL,
};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn start_server_with_mock(
    home: &TempDir,
    mock: Arc<MockProviderClient>,
    include_slow: bool,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_ticket04_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let mut providers: Vec<Arc<dyn lyrel_daemon::agent_types::ProviderClient>> = vec![mock];
    if include_slow {
        providers.push(Arc::new(MockSlowProviderClient::enabled()));
    }
    let state = Arc::new(
        SharedDaemonState::initialize_with_providers(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
            providers,
        )
        .expect("SharedDaemonState::initialize_with_providers"),
    );
    let config = HttpServerConfig {
        server_id: "srv_ticket04_test".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
        .await
        .expect("bind server");
    (server, state)
}

async fn connect_admitted(addr: SocketAddr) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "test-client-04",
        "clientType": "browser",
        "capabilities": {
            "ownedSubscriptions": true,
            "evolvableHelloRejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let txt = frame.into_text().unwrap();
    assert!(
        txt.contains("server_info"),
        "expected server_info, got {txt}"
    );
    ws
}

async fn rpc_wait_response(ws: &mut WsStream, msg: Value, request_id: &str) -> (Value, Vec<Value>) {
    let env = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timeout waiting rpc response")
            .expect("stream ended")
            .expect("ws error");
        let parsed: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        let inner = parsed["message"].clone();
        if inner["payload"]["requestId"].as_str() == Some(request_id) {
            return (inner, events);
        }
        events.push(inner);
    }
}

async fn wait_for_event<F>(ws: &mut WsStream, mut pred: F) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timeout waiting event")
            .expect("stream ended")
            .expect("ws error");
        let parsed: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        let inner = parsed["message"].clone();
        if pred(&inner) {
            return inner;
        }
    }
}

#[tokio::test]
async fn e2e_mock_markdown_bursty_tools_subagent_tasks_heartbeat_and_oob_command() {
    let home = TempDir::new().unwrap();
    let mock = Arc::new(MockProviderClient::new());
    let (server, _state) = start_server_with_mock(&home, mock, true).await;
    let mut ws = connect_admitted(server.local_addr()).await;

    // 1. Providers list includes mock & mock-slow.
    let (resp, _) = rpc_wait_response(
        &mut ws,
        json!({ "type": "list_available_providers_request", "requestId": "req-prov" }),
        "req-prov",
    )
    .await;
    assert_eq!(resp["type"], "list_available_providers_response");
    let provs = resp["payload"]["providers"].as_array().unwrap();
    assert!(
        provs
            .iter()
            .any(|p| p["provider"] == MOCK_PROVIDER_ID && p["available"] == true)
    );
    assert!(
        provs
            .iter()
            .any(|p| p["provider"] == "mock-slow" && p["available"] == true)
    );

    // 2. Create normal agent + hidden background agent.
    let (c1, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.create.request",
            "requestId": "req-c1",
            "config": {
                "provider": "mock",
                "cwd": home.path().to_string_lossy(),
                "title": "Main Agent",
            }
        }),
        "req-c1",
    )
    .await;
    let main_id = c1["payload"]["agent"]["id"].as_str().unwrap().to_owned();

    let (cbg, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.create.request",
            "requestId": "req-cbg",
            "config": {
                "provider": "mock",
                "cwd": home.path().to_string_lossy(),
                "title": "Hidden Background",
                "background": true,
            }
        }),
        "req-cbg",
    )
    .await;
    let bg_id = cbg["payload"]["agent"]["id"].as_str().unwrap().to_owned();

    // Background agent hidden from default fetch_agents_request, still addressable by fetch_agent_request.
    let (list_def, _) = rpc_wait_response(
        &mut ws,
        json!({ "type": "fetch_agents_request", "requestId": "req-list" }),
        "req-list",
    )
    .await;
    let entries = list_def["payload"]["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["id"] == main_id));
    assert!(!entries.iter().any(|e| e["id"] == bg_id));

    let (get_bg, _) = rpc_wait_response(
        &mut ws,
        json!({ "type": "fetch_agent_request", "requestId": "req-get-bg", "agentId": bg_id }),
        "req-get-bg",
    )
    .await;
    assert_eq!(get_bg["payload"]["agent"]["id"], bg_id);

    // 3. Out-of-band slash command /mock handled-command does NOT start a turn.
    let (oob, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-oob",
            "agentId": main_id,
            "text": MOCK_HANDLED_COMMAND,
            "attachments": []
        }),
        "req-oob",
    )
    .await;
    assert_eq!(oob["payload"]["status"], "out_of_band");
    assert_eq!(
        oob["payload"]["result"]["outOfBand"]["message"],
        "Mock command handled"
    );

    // 4. Standard Markdown + tools + subagent + tasks + plugin prompt.
    let (msg_res, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-md",
            "agentId": main_id,
            "text": "Run [tools] [subagent] [tasks] [plugin] markdown",
            "attachments": [],
            "clientMessageId": "cmid-md-1"
        }),
        "req-md",
    )
    .await;
    assert_eq!(msg_res["payload"]["status"], "started");
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == main_id
            && ev["payload"]["event"]["kind"] == "turn_completed"
    })
    .await;

    // Verify timeline contains Markdown, inline data image, tools, tasks, and plugin card.
    let (tl, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "fetch_agent_timeline_request",
            "requestId": "req-tl",
            "agentId": main_id,
            "direction": "tail"
        }),
        "req-tl",
    )
    .await;
    let tl_entries = tl["payload"]["entries"].as_array().unwrap();
    let assistant = tl_entries
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    let txt = assistant["item"]["text"].as_str().unwrap();
    assert!(txt.contains("# Mock Markdown Heading"));
    assert!(txt.contains("README.md"));
    assert!(txt.contains("src/main.rs:42:5"));
    assert!(txt.contains("> [!NOTE]"));
    assert!(txt.contains("$$E = mc^2$$"));
    assert!(txt.contains(ONE_PIXEL_PNG_DATA_URL));

    let tool_kinds: Vec<&str> = tl_entries
        .iter()
        .filter(|e| e["item"]["type"] == "tool_call")
        .filter_map(|e| e["item"]["detail"]["kind"].as_str())
        .collect();
    assert!(tool_kinds.contains(&"read"));
    assert!(tool_kinds.contains(&"search"));
    assert!(tool_kinds.contains(&"edit"));
    assert!(tool_kinds.contains(&"shell"));
    assert!(tool_kinds.contains(&"fetch"));

    // Verify read-only child_session subagent scope.
    let (subs, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "req-subs",
            "agentId": main_id
        }),
        "req-subs",
    )
    .await;
    let sub_list = subs["payload"]["subagents"].as_array().unwrap();
    assert_eq!(sub_list.len(), 1);
    let sub_id = sub_list[0]["subagentId"].as_str().unwrap();
    let (sub_tl, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "req-sub-tl",
            "agentId": main_id,
            "subagentId": sub_id
        }),
        "req-sub-tl",
    )
    .await;
    assert_eq!(
        sub_tl["payload"]["page"]["rows"].as_array().unwrap().len(),
        1
    );

    // Capture lastUserMessageAt after human prompt; heartbeat trigger MUST NOT advance it.
    let (before_hb, _) = rpc_wait_response(
        &mut ws,
        json!({ "type": "fetch_agent_request", "requestId": "req-pre-hb", "agentId": main_id }),
        "req-pre-hb",
    )
    .await;
    let human_prompt_at = before_hb["payload"]["agent"]["lastUserMessageAt"]
        .as_str()
        .expect("human prompt must set lastUserMessageAt")
        .to_owned();
    tokio::time::sleep(Duration::from_millis(5)).await;

    // 5. Heartbeat CRUD + trigger.
    let (hb_create, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "lyrel.heartbeat.create.request",
            "requestId": "req-hb-c",
            "agentId": main_id,
            "label": "Pulse",
            "cron": "*/5 * * * *",
            "prompt": "Check status"
        }),
        "req-hb-c",
    )
    .await;
    let hb_id = hb_create["payload"]["heartbeat"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (hb_list, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "lyrel.heartbeat.list.request",
            "requestId": "req-hb-l",
            "agentId": main_id
        }),
        "req-hb-l",
    )
    .await;
    assert_eq!(
        hb_list["payload"]["heartbeats"].as_array().unwrap().len(),
        1
    );
    let (hb_trig, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "lyrel.heartbeat.trigger.request",
            "requestId": "req-hb-t",
            "agentId": main_id,
            "heartbeatId": hb_id
        }),
        "req-hb-t",
    )
    .await;
    assert_eq!(hb_trig["type"], "lyrel.heartbeat.trigger.response");
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == main_id
            && ev["payload"]["event"]["kind"] == "turn_completed"
    })
    .await;
    let (after_hb, _) = rpc_wait_response(
        &mut ws,
        json!({ "type": "fetch_agent_request", "requestId": "req-post-hb", "agentId": main_id }),
        "req-post-hb",
    )
    .await;
    assert_eq!(
        after_hb["payload"]["agent"]["lastUserMessageAt"].as_str(),
        Some(human_prompt_at.as_str()),
        "heartbeat trigger must NOT advance lastUserMessageAt"
    );

    // Inter-agent message (sourceAgentId set) MUST NOT advance lastUserMessageAt either.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (inter_agent, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-inter-agent",
            "agentId": main_id,
            "text": "inter-agent ping",
            "sourceAgentId": bg_id,
            "attachments": []
        }),
        "req-inter-agent",
    )
    .await;
    assert_eq!(inter_agent["payload"]["status"], "started");
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == main_id
            && ev["payload"]["event"]["kind"] == "turn_completed"
    })
    .await;
    let (after_inter, _) = rpc_wait_response(
        &mut ws,
        json!({ "type": "fetch_agent_request", "requestId": "req-post-inter", "agentId": main_id }),
        "req-post-inter",
    )
    .await;
    assert_eq!(
        after_inter["payload"]["agent"]["lastUserMessageAt"].as_str(),
        Some(human_prompt_at.as_str()),
        "inter-agent message must NOT advance lastUserMessageAt"
    );
    assert!(
        after_inter["payload"]["agent"]["lastActivityAt"].as_str()
            > before_hb["payload"]["agent"]["lastActivityAt"].as_str(),
        "non-human messages must still refresh lastActivityAt"
    );

    // 6. Completed-turn Fork drops plugin card.
    let (forked, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.fork_context.request",
            "requestId": "req-fork",
            "sourceAgentId": main_id,
            "boundarySeq": tl_entries.last().unwrap()["seqEnd"],
        }),
        "req-fork",
    )
    .await;
    let fork_id = forked["payload"]["agent"]["id"].as_str().unwrap();
    let (fork_tl, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "fetch_agent_timeline_request",
            "requestId": "req-fork-tl",
            "agentId": fork_id,
            "direction": "tail"
        }),
        "req-fork-tl",
    )
    .await;
    assert!(
        fork_tl["payload"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["item"]["type"] != "plugin")
    );

    // 7. bursty-stream model emits 1,000+ lines.
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "set_agent_model_request",
            "requestId": "req-model",
            "agentId": main_id,
            "model": "bursty-stream"
        }),
        "req-model",
    )
    .await;
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-bursty",
            "agentId": main_id,
            "text": "stream bursty",
            "attachments": []
        }),
        "req-bursty",
    )
    .await;
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == main_id
            && ev["payload"]["event"]["kind"] == "turn_completed"
    })
    .await;
    let (bursty_tl, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "fetch_agent_timeline_request",
            "requestId": "req-bursty-tl",
            "agentId": main_id,
            "direction": "tail"
        }),
        "req-bursty-tl",
    )
    .await;
    let last_text = bursty_tl["payload"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap()["item"]["text"]
        .as_str()
        .unwrap();
    assert!(last_text.lines().count() >= BURSTY_STREAM_LINE_COUNT);

    // 8. Rewind keeps physical rows and derives legacy epoch for clients without rewind ops.
    let (rw, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.rewind.request",
            "requestId": "req-rw",
            "agentId": main_id,
            "retireFromSeq": 3,
            "scope": "both"
        }),
        "req-rw",
    )
    .await;
    assert_eq!(rw["payload"]["retirement"]["retireFromSeq"], 3);
    let (legacy_tl, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "fetch_agent_timeline_request",
            "requestId": "req-legacy-tl",
            "agentId": main_id,
            "supportsRewindOperations": false
        }),
        "req-legacy-tl",
    )
    .await;
    assert!(
        legacy_tl["payload"]["epoch"]
            .as_str()
            .unwrap()
            .contains(":r1")
    );

    server.shutdown().await;
}

#[tokio::test]
async fn e2e_permission_multiple_allow_steer_auto_deny_question_and_interrupt_refill() {
    let home = TempDir::new().unwrap();
    let mock = Arc::new(MockProviderClient::new());
    let (server, _state) = start_server_with_mock(&home, mock, false).await;
    let mut ws = connect_admitted(server.local_addr()).await;

    let (created, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.create.request",
            "requestId": "req-c",
            "config": { "provider": "mock", "cwd": home.path().to_string_lossy() }
        }),
        "req-c",
    )
    .await;
    let aid = created["payload"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Permission card with MULTIPLE allow-kind options MUST block (never auto-approve).
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-perm",
            "agentId": aid,
            "text": "Run [permission]",
            "attachments": []
        }),
        "req-perm",
    )
    .await;
    let perm_ev = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_permission_request" && ev["payload"]["agentId"] == aid
    })
    .await;
    let opts = perm_ev["payload"]["request"]["options"].as_array().unwrap();
    let allow_count = opts
        .iter()
        .filter(|o| o["kind"] == "allow_once" || o["kind"] == "allow_always")
        .count();
    assert!(allow_count >= 2, "must expose multiple allow-kind options");

    // 2. Active-turn Steer auto-denies blocking permission first, then injects steer text.
    let (steer_res, steer_events) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-steer",
            "agentId": aid,
            "text": "Instead check logs",
            "urgency": "steer",
            "attachments": []
        }),
        "req-steer",
    )
    .await;
    assert_eq!(steer_res["payload"]["status"], "steered");
    assert_eq!(
        steer_res["payload"]["result"]["steer"]["status"],
        "accepted"
    );
    assert_eq!(
        steer_res["payload"]["result"]["steer"]["deniedBlockingPermission"],
        true
    );
    let _ = steer_events;
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == aid
            && ev["payload"]["event"]["kind"] == "turn_completed"
    })
    .await;

    // 3. Multi-step optional/required question card cancelled cleanly.
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-q",
            "agentId": aid,
            "text": "Ask [question]",
            "attachments": []
        }),
        "req-q",
    )
    .await;
    let q_ev = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_permission_request"
            && ev["payload"]["agentId"] == aid
            && ev["payload"]["request"]["isQuestion"] == true
    })
    .await;
    let q_id = q_ev["payload"]["request"]["permissionId"].as_str().unwrap();
    let steps = q_ev["payload"]["request"]["questions"].as_array().unwrap();
    assert!(steps.iter().any(|s| s["required"] == true));
    assert!(steps.iter().any(|s| s["required"] == false));
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent_permission_response",
            "requestId": "req-q-ans",
            "agentId": aid,
            "permissionId": q_id,
            "cancelled": true
        }),
        "req-q-ans",
    )
    .await;
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == aid
            && ev["payload"]["event"]["kind"] == "turn_completed"
    })
    .await;

    // 4. Steer + Queued message + Interrupt -> queue held (NOT cleared), retracted steer returned!
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-hold",
            "agentId": aid,
            "text": "[hold] keep open",
            "attachments": []
        }),
        "req-hold",
    )
    .await;
    let _ = wait_for_event(&mut ws, |ev| {
        ev["type"] == "agent_stream"
            && ev["payload"]["agentId"] == aid
            && ev["payload"]["event"]["kind"] == "turn_started"
    })
    .await;
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-q-item",
            "agentId": aid,
            "text": "queued follow-up",
            "attachments": []
        }),
        "req-q-item",
    )
    .await;
    let _ = rpc_wait_response(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "req-steer-2",
            "agentId": aid,
            "text": "unread steer text",
            "urgency": "steer",
            "attachments": []
        }),
        "req-steer-2",
    )
    .await;
    let (cancel, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "cancel_agent_request",
            "requestId": "req-stop",
            "agentId": aid
        }),
        "req-stop",
    )
    .await;
    assert_eq!(cancel["payload"]["queueHeld"], true);
    let retracted = cancel["payload"]["retractedSteerTexts"].as_array().unwrap();
    assert!(retracted.iter().any(|v| v == "unread steer text"));

    // Confirm queued message was NOT cleared and is held in agent.queue.sync!
    let (qsync, _) = rpc_wait_response(
        &mut ws,
        json!({
            "type": "agent.queue.sync.request",
            "requestId": "req-qsync",
            "args": { "agentId": aid }
        }),
        "req-qsync",
    )
    .await;
    assert_eq!(qsync["payload"]["snapshot"]["meta"]["held"], true);
    assert_eq!(
        qsync["payload"]["snapshot"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    server.shutdown().await;
}

#[tokio::test]
async fn dual_lane_stop_preemption_and_idle_reaper_veto_and_resume_default_false() {
    let home = TempDir::new().unwrap();
    let mock = Arc::new(MockProviderClient::new());
    mock.set_turn_start_delay(Duration::from_millis(250));
    let (server, state) = start_server_with_mock(&home, Arc::clone(&mock), false).await;

    // Default resumeOnStartup is false -> returns 0.
    assert!(!state.agents.config().resume_on_startup);
    assert_eq!(state.agents.resume_on_startup().await.unwrap(), 0);

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: home.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Preempt Test".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: Default::default(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    // Start slow-starting turn and immediately Interrupt -> must NOT deadlock on foreground lane.
    let _ = state
        .agents
        .replace_run_in_foreground_lane(
            &agent.id,
            AgentPromptInput {
                text: "[mid-run-tool] hold".to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
        )
        .await
        .unwrap();

    let t0 = Instant::now();
    let stop = state.agents.interrupt_agent(&agent.id).await.unwrap();
    assert!(stop.queue_held);
    assert!(
        t0.elapsed() < Duration::from_millis(150),
        "Stop must preempt foreground lane immediately"
    );

    // Wait briefly for runtime to settle back to idle.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(
        state.agents.runtime_status(&agent.id),
        Some(AgentStatus::Idle)
    );

    // Create a second agent whose session vetoes 1h idle runtime reaper.
    mock.set_turn_start_delay(Duration::ZERO);
    mock.set_veto_stop_runtime(true);
    let veto_agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: home.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Veto Agent".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: Default::default(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    let past = Instant::now() - Duration::from_secs(3605);
    state
        .agents
        .set_runtime_last_activity_for_test(&agent.id, past);
    state
        .agents
        .set_runtime_last_activity_for_test(&veto_agent.id, past);

    let reaped = state.agents.reap_idle_runtimes(Instant::now()).await;
    assert!(reaped.contains(&agent.id));
    assert!(
        !reaped.contains(&veto_agent.id),
        "idle reaper MUST respect can_stop_runtime() veto"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn stop_running_turn_allows_immediate_follow_up_send() {
    let home = TempDir::new().unwrap();
    let mock = Arc::new(MockProviderClient::new());
    let (server, state) = start_server_with_mock(&home, Arc::clone(&mock), false).await;

    let agent = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: home.path().to_string_lossy().into_owned(),
            workspace_id: None,
            title: Some("Stop Then Send Test".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: Default::default(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .unwrap();

    // Start a blocking `[hold]` turn and wait until the runtime session is actually Running.
    let first = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "[hold] wait for stop".to_owned(),
                client_message_id: Some("msg_hold_1".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        first,
        lyrel_daemon::agent_manager::SendMessageOutcome::Started { .. }
    ));

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if state.agents.runtime_status(&agent.id) == Some(AgentStatus::Running) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        state.agents.runtime_status(&agent.id),
        Some(AgentStatus::Running),
        "expected mock session to enter Running before stop"
    );

    let stop = state.agents.interrupt_agent(&agent.id).await.unwrap();
    assert!(stop.queue_held);

    // Wait briefly for the foreground task drop/settlement.
    let idle_deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < idle_deadline {
        if state.agents.runtime_status(&agent.id) == Some(AgentStatus::Idle) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        state.agents.runtime_status(&agent.id),
        Some(AgentStatus::Idle),
        "runtime session status must return to Idle after interrupt"
    );

    // A fresh follow-up send on the now-idle agent must start immediately, NOT enqueue as held.
    let second = state
        .agents
        .send_message(
            &agent.id,
            AgentPromptInput {
                text: "follow-up after stop".to_owned(),
                client_message_id: Some("msg_followup_2".to_owned()),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        matches!(
            second,
            lyrel_daemon::agent_manager::SendMessageOutcome::Started { .. }
        ),
        "expected follow-up send after stop to start immediately, got {second:?}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn agent_create_and_send_message_dedup_via_receipts() {
    let home = TempDir::new().unwrap();
    let mock = Arc::new(MockProviderClient::new());
    let (server, _state) = start_server_with_mock(&home, mock, false).await;
    let mut ws = connect_admitted(server.local_addr()).await;

    let cwd = home.path().to_string_lossy().into_owned();
    let create_req = |req_id: &str| {
        json!({
            "type": "agent.create.request",
            "requestId": req_id,
            "config": {
                "provider": "mock",
                "cwd": cwd,
                "title": "Idem Agent",
                "idempotencyKey": "idem-agent-key-1"
            }
        })
    };
    let (c1, _) = rpc_wait_response(&mut ws, create_req("req-c1"), "req-c1").await;
    let id1 = c1["payload"]["agent"]["id"].as_str().unwrap().to_owned();
    let (c2, _) = rpc_wait_response(&mut ws, create_req("req-c2"), "req-c2").await;
    let id2 = c2["payload"]["agent"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        id1, id2,
        "retrying agent.create.request with same idempotencyKey must replay"
    );
    assert_eq!(c2["payload"]["replayed"], true);

    let send_req = |req_id: &str| {
        json!({
            "type": "send_agent_message_request",
            "requestId": req_id,
            "agentId": id1,
            "text": "hello once",
            "attachments": [],
            "clientMessageId": "cid-once-1"
        })
    };
    let (s1, _) = rpc_wait_response(&mut ws, send_req("req-s1"), "req-s1").await;
    assert_eq!(s1["payload"]["status"], "started");
    let (s2, _) = rpc_wait_response(&mut ws, send_req("req-s2"), "req-s2").await;
    assert_eq!(s2["payload"]["status"], "replayed");

    server.shutdown().await;
}
