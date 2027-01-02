//! Black-box integration tests for terminal orchestration:
//! `lyrel-daemon` <-> real detached `lyrel-terminal-worker` orchestration,
//! 10/9 Terminal Session RPCs, `0x01`–`0x08` binary frame multiplexing + chunked/legacy replay,
//! dual-viewer `Resize (0x03)` `claim`/`update` ownership arbitration,
//! terminal profiles, `POST /api/terminal-activity` auth & attention rules,
//! opt-in shell/agent hooks (bash/zsh/fish/PowerShell + Claude/Codex/OpenCode + fail-open CLI),
//! and `stop --keep-terminals` restart adoption with replay recovery.

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::terminal_hooks::{
    AgentHookTarget, JSON_HOOK_MARKER, SHELL_MARKER_BEGIN, SHELL_MARKER_END, ShellIntegrationKind,
    install_agent_hooks, install_shell_integration, run_fail_open_hook, uninstall_agent_hooks,
    uninstall_shell_integration,
};
use lyrel_protocol::binary::terminal::{
    TerminalResizeIntent, TerminalResizePayload, TerminalStreamFrame, TerminalStreamOpcode,
    decode_terminal_replay_metadata, decode_terminal_stream_frame, encode_terminal_resize_payload,
    encode_terminal_stream_frame,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

fn daemon_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel-daemon"))
}

fn platform_shell_and_args() -> (String, Vec<String>, String) {
    if cfg!(windows) {
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned());
        (cmd, vec!["/Q".to_owned()], "\r\n".to_owned())
    } else {
        ("/bin/sh".to_owned(), Vec::new(), "\n".to_owned())
    }
}

async fn start_daemon_server(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_terminal_orch_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("SharedDaemonState::initialize"),
    );
    state.terminals.set_worker_executable(daemon_bin());

    let config = HttpServerConfig {
        server_id: "srv_terminal_orch_test".to_owned(),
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
        .expect("bind DaemonHttpServer");
    (server, state)
}

async fn connect_ws(addr: SocketAddr, chunked_replay: bool) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("connect ws");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": format!("terminal-orch-test-{}", uuid::Uuid::new_v4().simple()),
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "terminal_chunked_replay": chunked_replay,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("server_info timeout")
        .unwrap()
        .unwrap();
    let txt = msg.into_text().unwrap();
    assert!(
        txt.contains("server_info"),
        "expected server_info, got {txt}"
    );
    ws
}

async fn send_session(ws: &mut WsStream, message: Value) {
    let env = json!({ "type": "session", "message": message });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
}

async fn recv_session_matching(ws: &mut WsStream, expected_type: &str, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {expected_type}"
        );
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {expected_type}"))
            .unwrap()
            .unwrap();
        if let Message::Text(txt) = msg {
            let val: Value = serde_json::from_str(&txt).unwrap();
            if val.get("type") == Some(&json!("session")) {
                let msg_type = val["message"]
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if msg_type == expected_type {
                    return val["message"].clone();
                }
                if msg_type == "rpc_error" && expected_type != "rpc_error" {
                    panic!(
                        "received unexpected rpc_error while waiting for {expected_type}: {}",
                        val["message"]
                    );
                }
            }
        }
    }
}

async fn raw_http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp).into_owned();
    let status_line = text.lines().next().unwrap_or("");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_part = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (code, body_part)
}

async fn wait_for_binary_output(ws: &mut WsStream, slot: u8, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut acc = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for '{needle}' in binary output; collected: {}",
            String::from_utf8_lossy(&acc)
        );
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for '{needle}'; collected: {}",
                    String::from_utf8_lossy(&acc)
                )
            })
            .unwrap()
            .unwrap();
        if let Message::Binary(bin) = msg
            && let Ok(frame) = decode_terminal_stream_frame(bin)
            && frame.slot == slot
            && matches!(
                frame.opcode,
                TerminalStreamOpcode::Output
                    | TerminalStreamOpcode::ReplayData
                    | TerminalStreamOpcode::Restore
            )
        {
            acc.extend_from_slice(&frame.payload);
            if String::from_utf8_lossy(&acc).contains(needle) {
                return;
            }
        }
    }
}

#[tokio::test]
async fn terminal_rpc_full_roundtrip_and_chunked_replay() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_ws(addr, true).await;
    let mut ws_legacy = connect_ws(addr, false).await;

    let cwd = home.path().to_string_lossy().into_owned();
    let (shell, shell_args, newline) = platform_shell_and_args();

    // subscribe_terminals_request -> initial snapshot
    send_session(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "sub-list-1", "cwd": cwd }),
    )
    .await;
    let init_changed =
        recv_session_matching(&mut ws, "terminals_changed", Duration::from_secs(5)).await;
    assert_eq!(init_changed["payload"]["snapshot"], true);

    // create_terminal_request
    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-1",
            "cwd": cwd,
            "name": "Initial Shell",
            "command": shell,
            "args": shell_args,
            "size": { "rows": 24, "cols": 80 }
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(20)).await;
    let terminal_id = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(created["payload"]["terminal"]["title"], "Initial Shell");

    // list_terminals_request
    send_session(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "list-1", "cwd": cwd }),
    )
    .await;
    let listed =
        recv_session_matching(&mut ws, "list_terminals_response", Duration::from_secs(5)).await;
    let arr = listed["payload"]["terminals"].as_array().unwrap();
    assert!(arr.iter().any(|t| t["terminalId"] == terminal_id));

    // terminal.rename.request
    send_session(
        &mut ws,
        json!({
            "type": "terminal.rename.request",
            "requestId": "rename-1",
            "terminalId": terminal_id,
            "title": "Renamed Shell"
        }),
    )
    .await;
    let renamed =
        recv_session_matching(&mut ws, "terminal.rename.response", Duration::from_secs(5)).await;
    assert_eq!(renamed["payload"]["terminal"]["title"], "Renamed Shell");

    // subscribe_terminal_request (chunked replay client)
    send_session(
        &mut ws,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-term-1",
            "terminalId": terminal_id
        }),
    )
    .await;
    let sub_resp = recv_session_matching(
        &mut ws,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await;
    let slot = sub_resp["payload"]["slot"].as_u64().unwrap() as u8;
    assert!(slot >= 1);
    assert_eq!(sub_resp["payload"]["chunkedReplay"], true);

    // Expect ReplayBegin (0x06) -> optional ReplayData (0x07) -> ReplayEnd (0x08)
    let mut saw_begin = false;
    let mut saw_end = false;
    let replay_deadline = Instant::now() + Duration::from_secs(10);
    while !saw_end {
        let msg = tokio::time::timeout(
            replay_deadline.saturating_duration_since(Instant::now()),
            ws.next(),
        )
        .await
        .expect("chunked replay timeout")
        .unwrap()
        .unwrap();
        if let Message::Binary(bin) = msg {
            let frame = decode_terminal_stream_frame(bin).unwrap();
            if frame.slot != slot {
                continue;
            }
            match frame.opcode {
                TerminalStreamOpcode::ReplayBegin => {
                    let meta = decode_terminal_replay_metadata(&frame.payload).unwrap();
                    assert!(meta.rows >= 1 && meta.cols >= 1);
                    saw_begin = true;
                }
                TerminalStreamOpcode::ReplayData => {
                    assert!(saw_begin);
                }
                TerminalStreamOpcode::ReplayEnd => {
                    assert!(saw_begin);
                    saw_end = true;
                }
                _ => {}
            }
        }
    }

    // Legacy client without `terminal_chunked_replay` receives single-frame Restore (0x05)
    send_session(
        &mut ws_legacy,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-legacy-1",
            "terminalId": terminal_id
        }),
    )
    .await;
    let legacy_sub = recv_session_matching(
        &mut ws_legacy,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await;
    let legacy_slot = legacy_sub["payload"]["slot"].as_u64().unwrap() as u8;
    assert_eq!(legacy_sub["payload"]["chunkedReplay"], false);
    let legacy_deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_restore = false;
    while !saw_restore {
        let msg = tokio::time::timeout(
            legacy_deadline.saturating_duration_since(Instant::now()),
            ws_legacy.next(),
        )
        .await
        .expect("legacy restore timeout")
        .unwrap()
        .unwrap();
        if let Message::Binary(bin) = msg {
            let frame = decode_terminal_stream_frame(bin).unwrap();
            if frame.slot == legacy_slot && frame.opcode == TerminalStreamOpcode::Restore {
                saw_restore = true;
            }
        }
    }

    // Binary Input (0x02) -> Output (0x01)
    let input_cmd = format!("echo LYREL_BIN_ROUNDTRIP_99{newline}");
    let input_frame = encode_terminal_stream_frame(&TerminalStreamFrame {
        opcode: TerminalStreamOpcode::Input,
        slot,
        payload: Bytes::from(input_cmd),
    });
    ws.send(Message::Binary(input_frame)).await.unwrap();
    wait_for_binary_output(
        &mut ws,
        slot,
        "LYREL_BIN_ROUNDTRIP_99",
        Duration::from_secs(10),
    )
    .await;

    // JSON terminal_input also works
    send_session(
        &mut ws,
        json!({
            "type": "terminal_input",
            "terminalId": terminal_id,
            "message": { "type": "input", "data": format!("echo LYREL_JSON_INPUT_88{newline}") }
        }),
    )
    .await;
    wait_for_binary_output(
        &mut ws,
        slot,
        "LYREL_JSON_INPUT_88",
        Duration::from_secs(10),
    )
    .await;

    // capture_terminal_request (stripAnsi: true)
    send_session(
        &mut ws,
        json!({
            "type": "capture_terminal_request",
            "requestId": "cap-1",
            "terminalId": terminal_id,
            "stripAnsi": true
        }),
    )
    .await;
    let captured = recv_session_matching(
        &mut ws,
        "capture_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let cap_out = captured["payload"]["output"].as_str().unwrap();
    assert!(
        cap_out.contains("LYREL_BIN_ROUNDTRIP_99"),
        "expected marker in capture output, got: {cap_out:?}"
    );

    // kill_terminal_request -> kill_terminal_response + terminal_stream_exit
    send_session(
        &mut ws,
        json!({
            "type": "kill_terminal_request",
            "requestId": "kill-1",
            "terminalId": terminal_id
        }),
    )
    .await;
    let _killed =
        recv_session_matching(&mut ws, "kill_terminal_response", Duration::from_secs(10)).await;
    let exit_ev =
        recv_session_matching(&mut ws, "terminal_stream_exit", Duration::from_secs(10)).await;
    assert_eq!(exit_ev["payload"]["terminalId"], terminal_id);

    // unsubscribe_terminal_request & unsubscribe_terminals_request
    send_session(
        &mut ws,
        json!({ "type": "unsubscribe_terminal_request", "terminalId": terminal_id }),
    )
    .await;
    send_session(
        &mut ws,
        json!({ "type": "unsubscribe_terminals_request", "cwd": cwd }),
    )
    .await;

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn dual_viewer_resize_claim_and_update_arbitration() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut viewer_a = connect_ws(addr, true).await;
    let mut viewer_b = connect_ws(addr, true).await;

    let cwd = home.path().to_string_lossy().into_owned();
    let (shell, shell_args, _) = platform_shell_and_args();
    send_session(
        &mut viewer_a,
        json!({
            "type": "create_terminal_request",
            "requestId": "c1",
            "cwd": cwd,
            "command": shell,
            "args": shell_args,
            "size": { "rows": 24, "cols": 80 }
        }),
    )
    .await;
    let created = recv_session_matching(
        &mut viewer_a,
        "create_terminal_response",
        Duration::from_secs(20),
    )
    .await;
    let tid = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Subscribe both viewers
    send_session(
        &mut viewer_a,
        json!({ "type": "subscribe_terminal_request", "requestId": "sa", "terminalId": tid }),
    )
    .await;
    let slot_a = recv_session_matching(
        &mut viewer_a,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;

    send_session(
        &mut viewer_b,
        json!({ "type": "subscribe_terminal_request", "requestId": "sb", "terminalId": tid }),
    )
    .await;
    let slot_b = recv_session_matching(
        &mut viewer_b,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;

    let send_resize = |slot: u8, rows: u32, cols: u32, intent: TerminalResizeIntent| {
        let payload = encode_terminal_resize_payload(&TerminalResizePayload {
            rows,
            cols,
            intent: Some(intent),
        })
        .unwrap();
        encode_terminal_stream_frame(&TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Resize,
            slot,
            payload,
        })
    };

    // Viewer A claims 40x120
    viewer_a
        .send(Message::Binary(send_resize(
            slot_a,
            40,
            120,
            TerminalResizeIntent::Claim,
        )))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(info) = state.terminals.get_terminal(&tid)
                && info.rows == 40
                && info.cols == 120
                && info.size_owner.is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let owner_a = state
        .terminals
        .get_terminal(&tid)
        .unwrap()
        .size_owner
        .unwrap();

    // Viewer B sends passive `update` -> MUST be ignored
    viewer_b
        .send(Message::Binary(send_resize(
            slot_b,
            20,
            60,
            TerminalResizeIntent::Update,
        )))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let info = state.terminals.get_terminal(&tid).unwrap();
    assert_eq!(
        (info.rows, info.cols, info.size_owner),
        (40, 120, Some(owner_a))
    );

    // Viewer B claims 30x100 -> last-interacting-client-wins
    viewer_b
        .send(Message::Binary(send_resize(
            slot_b,
            30,
            100,
            TerminalResizeIntent::Claim,
        )))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(info) = state.terminals.get_terminal(&tid)
                && info.rows == 30
                && info.cols == 100
                && info.size_owner != Some(owner_a)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let owner_b = state
        .terminals
        .get_terminal(&tid)
        .unwrap()
        .size_owner
        .unwrap();
    assert_ne!(owner_a, owner_b);

    // Viewer A sends passive `update` -> ignored while B owns
    viewer_a
        .send(Message::Binary(send_resize(
            slot_a,
            24,
            80,
            TerminalResizeIntent::Update,
        )))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let info = state.terminals.get_terminal(&tid).unwrap();
    assert_eq!(
        (info.rows, info.cols, info.size_owner),
        (30, 100, Some(owner_b))
    );

    // Viewer B unsubscribes -> owner cleared -> Viewer A update now applies
    send_session(
        &mut viewer_b,
        json!({ "type": "unsubscribe_terminal_request", "terminalId": tid }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if state
                .terminals
                .get_terminal(&tid)
                .unwrap()
                .size_owner
                .is_none()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    viewer_a
        .send(Message::Binary(send_resize(
            slot_a,
            24,
            80,
            TerminalResizeIntent::Update,
        )))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let info = state.terminals.get_terminal(&tid).unwrap();
            if info.rows == 24 && info.cols == 80 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn terminal_profiles_crud_and_launch_template() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let mut ws = connect_ws(server.local_addr(), true).await;

    // Built-in profiles cover bash, zsh, fish, PowerShell
    send_session(
        &mut ws,
        json!({ "type": "lyrel.terminal_profile.list.request", "requestId": "p-list" }),
    )
    .await;
    let list = recv_session_matching(
        &mut ws,
        "lyrel.terminal_profile.list.response",
        Duration::from_secs(5),
    )
    .await;
    let ids: Vec<&str> = list["payload"]["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    for expected in ["bash", "zsh", "fish", "powershell"] {
        assert!(
            ids.contains(&expected),
            "missing built-in profile {expected}"
        );
    }

    // Cannot delete built-in profile
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.terminal_profile.delete.request",
            "requestId": "p-del-builtin",
            "profileId": "bash"
        }),
    )
    .await;
    let err = recv_session_matching(&mut ws, "rpc_error", Duration::from_secs(5)).await;
    assert_eq!(err["payload"]["code"], "cannot_delete_builtin_profile");

    // Upsert custom profile launching platform shell with custom env var
    let (shell, shell_args, newline) = platform_shell_and_args();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.terminal_profile.upsert.request",
            "requestId": "p-upsert",
            "profile": {
                "id": "custom-echo",
                "label": "Custom Echo Profile",
                "command": shell,
                "args": shell_args,
                "env": { "LYREL_PROFILE_MARKER": "PROFILE_ENV_OK_77" },
                "shell": "custom"
            }
        }),
    )
    .await;
    let saved = recv_session_matching(
        &mut ws,
        "lyrel.terminal_profile.upsert.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(saved["payload"]["profile"]["id"], "custom-echo");

    // Create terminal using profileId
    let cwd = home.path().to_string_lossy().into_owned();
    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "c-prof",
            "cwd": cwd,
            "profileId": "custom-echo"
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(20)).await;
    let tid = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(created["payload"]["terminal"]["profileId"], "custom-echo");

    send_session(
        &mut ws,
        json!({ "type": "subscribe_terminal_request", "requestId": "sp", "terminalId": tid }),
    )
    .await;
    let slot = recv_session_matching(
        &mut ws,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;

    let cmd = if cfg!(windows) {
        format!("echo %LYREL_PROFILE_MARKER%{newline}")
    } else {
        format!("echo $LYREL_PROFILE_MARKER{newline}")
    };
    ws.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot,
            payload: Bytes::from(cmd),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(&mut ws, slot, "PROFILE_ENV_OK_77", Duration::from_secs(10)).await;

    // Delete custom profile
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.terminal_profile.delete.request",
            "requestId": "p-del",
            "profileId": "custom-echo"
        }),
    )
    .await;
    let del = recv_session_matching(
        &mut ws,
        "lyrel.terminal_profile.delete.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(del["payload"]["deleted"], true);

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn terminal_activity_auth_transitions_and_focus_vs_mark_read() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_ws(addr, true).await;

    let cwd = home.path().to_string_lossy().into_owned();
    let (shell, shell_args, _) = platform_shell_and_args();
    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "ca",
            "cwd": cwd,
            "command": shell,
            "args": shell_args
        }),
    )
    .await;
    let tid = recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(20))
        .await["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let token = state.terminals.activity().register_or_get_token(&tid);

    // Subscribe to terminal list so we observe attention notifications
    send_session(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "st", "cwd": cwd }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, "terminals_changed", Duration::from_secs(5)).await;

    let body = json!({ "terminalId": tid, "event": "working" }).to_string();

    // Origin header rejected with 403
    let (code, _) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[
            ("Content-Type", "application/json"),
            ("Origin", "https://evil.example"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        &body,
    )
    .await;
    assert_eq!(code, 403);

    // Missing token rejected with 401
    let (code, _) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[("Content-Type", "application/json")],
        &body,
    )
    .await;
    assert_eq!(code, 401);

    // Wrong token rejected with 403
    let (code, _) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", "Bearer wrong-token"),
        ],
        &body,
    )
    .await;
    assert_eq!(code, 403);

    // Unknown terminalId rejected with 403
    let (code, _) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        &json!({ "terminalId": "term_unknown", "event": "working" }).to_string(),
    )
    .await;
    assert_eq!(code, 403);

    // working -> idle raises attentionReason: finished
    let (code, resp_body) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        &body,
    )
    .await;
    assert_eq!(code, 200, "unexpected response: {resp_body}");
    let v: Value = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(v["activity"]["state"], "working");

    let (code, resp_body) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        &json!({ "terminalId": tid, "event": "idle" }).to_string(),
    )
    .await;
    assert_eq!(code, 200);
    let v: Value = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(v["activity"]["state"], "idle");
    assert_eq!(v["activity"]["attentionReason"], "finished");
    let attn = recv_session_matching(
        &mut ws,
        "terminal_attention_required",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(attn["payload"]["reason"], "finished");

    // Mark as read clears `finished`
    send_session(
        &mut ws,
        json!({ "type": "lyrel.terminal.mark_read.request", "requestId": "mr1", "terminalId": tid }),
    )
    .await;
    let mr = recv_session_matching(
        &mut ws,
        "lyrel.terminal.mark_read.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(mr["payload"]["activity"]["requiresAttention"], false);

    // needs-input sets state: idle + attentionReason: needs_input
    let (code, resp_body) = raw_http_request(
        addr,
        "POST",
        "/api/terminal-activity",
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &format!("Bearer {token}")),
        ],
        &json!({ "terminalId": tid, "event": "needs-input" }).to_string(),
    )
    .await;
    assert_eq!(code, 200);
    let v: Value = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(v["activity"]["state"], "idle");
    assert_eq!(v["activity"]["attentionReason"], "needs_input");
    let attn = recv_session_matching(
        &mut ws,
        "terminal_attention_required",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(attn["payload"]["reason"], "needs_input");

    // Mark as read MUST NOT clear `needs_input`
    send_session(
        &mut ws,
        json!({ "type": "lyrel.terminal.mark_read.request", "requestId": "mr2", "terminalId": tid }),
    )
    .await;
    let mr2 = recv_session_matching(
        &mut ws,
        "lyrel.terminal.mark_read.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(mr2["payload"]["activity"]["requiresAttention"], true);
    assert_eq!(mr2["payload"]["activity"]["attentionReason"], "needs_input");

    // Focusing terminal clears `needs_input`
    send_session(
        &mut ws,
        json!({ "type": "lyrel.terminal.focus.request", "requestId": "foc1", "terminalId": tid }),
    )
    .await;
    let foc = recv_session_matching(
        &mut ws,
        "lyrel.terminal.focus.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(foc["payload"]["activity"]["requiresAttention"], false);

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hooks_opt_in_default_false_env_injection_idempotent_install_and_fail_open() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_ws(addr, true).await;

    // 1. Default enableTerminalAgentHooks is strictly false
    send_session(
        &mut ws,
        json!({ "type": "lyrel.terminal_profile.config.get.request", "requestId": "cfg-get" }),
    )
    .await;
    let cfg = recv_session_matching(
        &mut ws,
        "lyrel.terminal_profile.config.get.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(cfg["payload"]["enableTerminalAgentHooks"], false);

    let cwd = home.path().to_string_lossy().into_owned();
    let (shell, shell_args, newline) = platform_shell_and_args();

    // Terminal created while disabled has NO injected token env
    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "t-off",
            "cwd": cwd,
            "command": shell,
            "args": shell_args
        }),
    )
    .await;
    let t_off_id = recv_session_matching(
        &mut ws,
        "create_terminal_response",
        Duration::from_secs(20),
    )
    .await["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut ws,
        json!({ "type": "subscribe_terminal_request", "requestId": "s-off", "terminalId": t_off_id }),
    )
    .await;
    let slot_off = recv_session_matching(
        &mut ws,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;
    let check_off_cmd = if cfg!(windows) {
        format!("if defined LYREL_ACTIVITY_TOKEN (echo HAS_TOK) else (echo NO_TOK){newline}")
    } else {
        format!("[ -n \"$LYREL_ACTIVITY_TOKEN\" ] && echo HAS_TOK || echo NO_TOK{newline}")
    };
    ws.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot: slot_off,
            payload: Bytes::from(check_off_cmd),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(&mut ws, slot_off, "NO_TOK", Duration::from_secs(10)).await;

    // 2. Enable opt-in hooks and verify all LYREL_* + PASEO_* env vars are injected
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.terminal_profile.config.set.request",
            "requestId": "cfg-set",
            "enableTerminalAgentHooks": true
        }),
    )
    .await;
    let cfg_set = recv_session_matching(
        &mut ws,
        "lyrel.terminal_profile.config.set.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(cfg_set["payload"]["enableTerminalAgentHooks"], true);

    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "t-on",
            "cwd": cwd,
            "command": shell,
            "args": shell_args
        }),
    )
    .await;
    let t_on_id = recv_session_matching(
        &mut ws,
        "create_terminal_response",
        Duration::from_secs(20),
    )
    .await["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut ws,
        json!({ "type": "subscribe_terminal_request", "requestId": "s-on", "terminalId": t_on_id }),
    )
    .await;
    let slot_on = recv_session_matching(
        &mut ws,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;
    let env_check_cmd = if cfg!(windows) {
        format!(
            "echo L_ID=%LYREL_TERMINAL_ID% P_ID=%PASEO_TERMINAL_ID% L_URL=%LYREL_TERMINAL_ACTIVITY_URL% P_URL=%PASEO_TERMINAL_ACTIVITY_URL% L_CLI=%LYREL_HOOK_CLI% P_CLI=%PASEO_HOOK_CLI%{newline}"
        )
    } else {
        format!(
            "echo L_ID=$LYREL_TERMINAL_ID P_ID=$PASEO_TERMINAL_ID L_URL=$LYREL_TERMINAL_ACTIVITY_URL P_URL=$PASEO_TERMINAL_ACTIVITY_URL L_CLI=$LYREL_HOOK_CLI P_CLI=$PASEO_HOOK_CLI{newline}"
        )
    };
    ws.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot: slot_on,
            payload: Bytes::from(env_check_cmd),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(
        &mut ws,
        slot_on,
        &format!("L_ID={t_on_id} P_ID={t_on_id}"),
        Duration::from_secs(10),
    )
    .await;

    // 3. Idempotent marker-based installation/uninstallation for all 4 shells
    for (file_name, kind) in [
        (".bashrc", ShellIntegrationKind::Bash),
        (".zshrc", ShellIntegrationKind::Zsh),
        ("config.fish", ShellIntegrationKind::Fish),
        ("profile.ps1", ShellIntegrationKind::PowerShell),
    ] {
        let path = home.path().join(file_name);
        std::fs::write(&path, "# user line\n").unwrap();
        install_shell_integration(&path, kind).unwrap();
        install_shell_integration(&path, kind).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content.matches(SHELL_MARKER_BEGIN).count(), 1);
        assert_eq!(content.matches(SHELL_MARKER_END).count(), 1);
        assert!(content.contains("# user line"));
        assert!(uninstall_shell_integration(&path).unwrap());
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains(SHELL_MARKER_BEGIN));
        assert!(after.contains("# user line"));
    }

    // 4. Idempotent marker-based installation/uninstallation for Claude, Codex (POSIX + commandWindows), OpenCode
    for (file_name, target) in [
        ("claude.json", AgentHookTarget::Claude),
        ("codex.json", AgentHookTarget::Codex),
        ("opencode.json", AgentHookTarget::OpenCode),
    ] {
        let path = home.path().join(file_name);
        std::fs::write(&path, r#"{"userSetting":true}"#).unwrap();
        install_agent_hooks(&path, target, "/usr/local/bin/lyrel").unwrap();
        install_agent_hooks(&path, target, "/usr/local/bin/lyrel").unwrap();
        let val: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(val["userSetting"], true);
        let hooks = val["hooks"].as_object().unwrap();
        for arr in hooks.values() {
            let managed_count = arr
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item.get(JSON_HOOK_MARKER) == Some(&json!(true)))
                .count();
            assert_eq!(
                managed_count, 1,
                "expected idempotent single entry in {file_name}"
            );
        }
        if target == AgentHookTarget::Codex {
            let stop_entry = &hooks["Stop"][0];
            assert!(stop_entry["command"].as_str().unwrap().contains("--hook"));
            assert!(
                stop_entry["commandWindows"]
                    .as_str()
                    .unwrap()
                    .contains("--hook")
            );
        }
        assert!(uninstall_agent_hooks(&path).unwrap());
        let after: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(after["userSetting"], true);
        assert!(after["hooks"].as_object().unwrap().is_empty());
    }

    // 5. Fail-open hook CLI exits 0 on missing env, bad JSON, and unreachable daemon
    let empty_env = BTreeMap::new();
    assert_eq!(
        run_fail_open_hook(
            &["--event".to_owned(), "working".to_owned()],
            "",
            &empty_env
        ),
        0
    );
    assert_eq!(run_fail_open_hook(&[], "{not-valid-json", &empty_env), 0);

    let dead_status = Command::new(daemon_bin())
        .args(["--hook", "--event", "working"])
        .env("LYREL_TERMINAL_ID", &t_on_id)
        .env("LYREL_ACTIVITY_TOKEN", "dead")
        .env(
            "LYREL_TERMINAL_ACTIVITY_URL",
            "http://127.0.0.1:1/api/terminal-activity",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(dead_status.success());

    // 6. Real hook CLI posts Claude hook event -> updates daemon state
    let token_on = state.terminals.activity().register_or_get_token(&t_on_id);
    let activity_url = format!("http://{addr}/api/terminal-activity");
    let mut child = Command::new(daemon_bin())
        .args(["--hook", "--agent", "claude"])
        .env("LYREL_TERMINAL_ID", &t_on_id)
        .env("LYREL_ACTIVITY_TOKEN", &token_on)
        .env("LYREL_TERMINAL_ACTIVITY_URL", &activity_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(br#"{"hook_event_name":"UserPromptSubmit"}"#)
        .unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let snap = state.terminals.activity().snapshot(&t_on_id).unwrap();
    assert_eq!(
        snap.state,
        lyrel_daemon::terminal_activity::TerminalActivityState::Working
    );

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn stop_keep_terminals_and_restart_adopts_live_worker_with_replay() {
    let home = TempDir::new().unwrap();
    let cwd = home.path().to_string_lossy().into_owned();
    let (shell, shell_args, newline) = platform_shell_and_args();

    // Start daemon #1 and spawn a live terminal producing a marker line.
    let (server1, state1) = start_daemon_server(&home).await;
    let mut ws1 = connect_ws(server1.local_addr(), true).await;
    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "keep-1",
            "cwd": cwd,
            "name": "Persistent Shell",
            "command": shell,
            "args": shell_args
        }),
    )
    .await;
    let created = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(20),
    )
    .await;
    let tid = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    let worker_record_id = created["payload"]["terminal"]["workerRecordId"]
        .as_str()
        .unwrap()
        .to_owned();

    send_session(
        &mut ws1,
        json!({ "type": "subscribe_terminal_request", "requestId": "keep-sub1", "terminalId": tid }),
    )
    .await;
    let slot1 = recv_session_matching(
        &mut ws1,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;
    ws1.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot: slot1,
            payload: Bytes::from(format!("echo LYREL_SURVIVED_RESTART_42{newline}")),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(
        &mut ws1,
        slot1,
        "LYREL_SURVIVED_RESTART_42",
        Duration::from_secs(10),
    )
    .await;

    // Stop daemon #1 with keep_terminals = true (leaves detached worker alive!).
    drop(ws1);
    state1.terminals.shutdown(true);
    server1.shutdown().await;
    drop(state1);

    // Start daemon #2 on the same $LYREL_HOME (automatically adopts the live worker).
    let (server2, state2) = start_daemon_server(&home).await;
    let mut ws2 = connect_ws(server2.local_addr(), true).await;

    send_session(
        &mut ws2,
        json!({ "type": "list_terminals_request", "requestId": "list-after-restart" }),
    )
    .await;
    let listed =
        recv_session_matching(&mut ws2, "list_terminals_response", Duration::from_secs(10)).await;
    let terms = listed["payload"]["terminals"].as_array().unwrap();
    let adopted = terms
        .iter()
        .find(|t| t["terminalId"] == tid)
        .expect("expected adopted terminal after restart");
    assert_eq!(adopted["workerRecordId"], worker_record_id);
    assert_eq!(adopted["alive"], true);

    // Subscribe to adopted terminal and verify preserved output is replayed via 0x06–0x08!
    send_session(
        &mut ws2,
        json!({ "type": "subscribe_terminal_request", "requestId": "sub-after-restart", "terminalId": tid }),
    )
    .await;
    let slot2 = recv_session_matching(
        &mut ws2,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;
    wait_for_binary_output(
        &mut ws2,
        slot2,
        "LYREL_SURVIVED_RESTART_42",
        Duration::from_secs(10),
    )
    .await;

    // Terminal still accepts live input after daemon restart!
    ws2.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot: slot2,
            payload: Bytes::from(format!("echo LYREL_STILL_ALIVE_POST_RESTART{newline}")),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(
        &mut ws2,
        slot2,
        "LYREL_STILL_ALIVE_POST_RESTART",
        Duration::from_secs(10),
    )
    .await;

    // Clean shutdown terminates the detached worker cleanly.
    state2.terminals.shutdown(false);
    server2.shutdown().await;
}

#[tokio::test]
async fn terminal_keystroke_to_echo_latency_smoke() {
    let srv = crate::support::TestServer::start("srv-term-latency").await;
    let mut ws = connect_ws(srv.addr, true).await;
    let cwd = srv.home.path().to_string_lossy().into_owned();
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "lat-create",
            "cwd": cwd,
            "cols": 80,
            "rows": 24
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(10)).await;
    let terminal_id = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .expect("terminal id")
        .to_owned();
    send_session(
        &mut ws,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "lat-sub",
            "terminalId": terminal_id
        }),
    )
    .await;
    let slot = recv_session_matching(
        &mut ws,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .expect("slot") as u8;
    ws.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot,
            payload: Bytes::from(format!("echo LAT_READY{newline}")),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(&mut ws, slot, "LAT_READY", Duration::from_secs(10)).await;
    for ch in *b"xyz" {
        let start = tokio::time::Instant::now();
        ws.send(Message::Binary(encode_terminal_stream_frame(
            &TerminalStreamFrame {
                opcode: TerminalStreamOpcode::Input,
                slot,
                payload: Bytes::from(vec![ch]),
            },
        )))
        .await
        .unwrap();
        let needle = std::str::from_utf8(std::slice::from_ref(&ch)).unwrap();
        wait_for_binary_output(&mut ws, slot, needle, Duration::from_secs(5)).await;
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    srv.shutdown().await;
}
