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

#[tokio::test]
async fn osc133_command_zone_activity_transitions_ws_rpc_and_mcp_command_output() {
    use lyrel_daemon::mcp_tools::{ExternalMcpCaller, ToolCallError};
    use lyrel_protocol::envelope::DaemonPermission;

    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_ws(addr, true).await;
    let cwd = home.path().to_string_lossy().into_owned();

    // Subscribe to terminals list changes so `terminals_changed` and `terminal_attention_required` flow.
    send_session(
        &mut ws,
        json!({
            "type": "subscribe_terminals_request",
            "requestId": "sub-list-osc133",
            "cwd": cwd,
        }),
    )
    .await;

    #[cfg(windows)]
    let (command, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            concat!(
                "$e=[char]27; $b=[char]7; ",
                "[Console]::Write(\"${e}]133;A${b}`$ ${e}]133;B${b}run-check`r`n${e}]133;C${b}\"); ",
                "Start-Sleep -Milliseconds 250; ",
                "[Console]::Write(\"DAEMON_OSC133_LINE_1`r`nDAEMON_OSC133_LINE_2`r`n${e}]133;D;9${b}${e}]133;A${b}`$ ${e}]133;B${b}\"); ",
                "Start-Sleep -Seconds 15"
            )
            .to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (command, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            "printf '\\033]133;A\\007$ \\033]133;B\\007run-check\\r\\n\\033]133;C\\007'; sleep 0.25; printf 'DAEMON_OSC133_LINE_1\\r\\nDAEMON_OSC133_LINE_2\\r\\n\\033]133;D;9\\007\\033]133;A\\007$ \\033]133;B\\007'; sleep 15".to_owned(),
        ],
    );

    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-osc133",
            "cwd": cwd,
            "command": command,
            "args": args,
            "size": { "rows": 24, "cols": 80 },
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(10)).await;
    let terminal_id = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .expect("terminalId")
        .to_owned();

    // Observe `terminals_changed` (`working` -> `idle` + `finished` + `lastExitCode: 9`) and `terminal_attention_required`.
    let mut saw_working = false;
    let mut saw_finished_change = false;
    let mut saw_attention = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline
        && !(saw_working && saw_finished_change && saw_attention)
    {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(msg))) = tokio::time::timeout(remaining, ws.next()).await else {
            break;
        };
        let Message::Text(txt) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        let inner = v.get("message").unwrap_or(&v);
        match inner.get("type").and_then(Value::as_str) {
            Some("terminals_changed") => {
                if inner["payload"]["terminalId"].as_str() == Some(terminal_id.as_str()) {
                    let term = &inner["payload"]["terminal"];
                    if term["activityState"].as_str() == Some("working") {
                        saw_working = true;
                    }
                    if term["activityState"].as_str() == Some("idle")
                        && term["attentionReason"].as_str() == Some("finished")
                        && term["lastExitCode"].as_i64() == Some(9)
                    {
                        saw_finished_change = true;
                    }
                }
            }
            Some("terminal_attention_required")
                if inner["payload"]["terminalId"].as_str() == Some(terminal_id.as_str())
                    && inner["payload"]["reason"].as_str() == Some("finished") =>
            {
                saw_attention = true;
            }
            _ => {}
        }
    }
    assert!(saw_working, "expected OSC 133 working terminals_changed");
    assert!(
        saw_finished_change,
        "expected OSC 133 finished terminals_changed with lastExitCode=9"
    );
    assert!(
        saw_attention,
        "expected terminal_attention_required(finished)"
    );

    // Query `lyrel.terminal.command_output.request` over WebSocket RPC.
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.terminal.command_output.request",
            "requestId": "cmd-out-1",
            "terminalId": terminal_id,
        }),
    )
    .await;
    let resp = recv_session_matching(
        &mut ws,
        "lyrel.terminal.command_output.response",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(resp["payload"]["requestId"], "cmd-out-1");
    assert_eq!(resp["payload"]["terminalId"], terminal_id);
    assert_eq!(
        resp["payload"]["output"],
        "DAEMON_OSC133_LINE_1\nDAEMON_OSC133_LINE_2"
    );
    assert_eq!(resp["payload"]["exitCode"], 9);
    assert_eq!(resp["payload"]["running"], false);
    assert_eq!(resp["payload"]["truncated"], false);

    // Verify MCP read-only tool `get_terminal_command_output` matches `capture_terminal` auth (`WorkspaceRead`).
    let read_caller = ExternalMcpCaller {
        credential_id: Some("cred-ws-read".to_owned()),
        auth_kind: None,
        permissions: vec![DaemonPermission::WorkspaceRead],
    };
    let mcp_res = state
        .tool_catalog
        .invoke_external_async(
            &read_caller,
            None,
            "get_terminal_command_output",
            json!({ "terminalId": terminal_id }),
        )
        .await
        .expect("MCP get_terminal_command_output should succeed with WorkspaceRead");
    assert_eq!(mcp_res["terminalId"], terminal_id);
    assert_eq!(
        mcp_res["output"],
        "DAEMON_OSC133_LINE_1\nDAEMON_OSC133_LINE_2"
    );
    assert_eq!(mcp_res["exitCode"], 9);
    assert_eq!(mcp_res["running"], false);
    assert_eq!(mcp_res["truncated"], false);

    // Caller without WorkspaceRead must be denied (matching `capture_terminal`).
    let no_read_caller = ExternalMcpCaller {
        credential_id: Some("cred-daemon-only".to_owned()),
        auth_kind: None,
        permissions: vec![DaemonPermission::DaemonRead],
    };
    let denied = state
        .tool_catalog
        .invoke_external_async(
            &no_read_caller,
            None,
            "get_terminal_command_output",
            json!({ "terminalId": terminal_id }),
        )
        .await;
    assert!(
        matches!(denied, Err(ToolCallError::NotFound(_))),
        "caller without WorkspaceRead must not access get_terminal_command_output: {denied:?}"
    );

    // Verify a WS session without WorkspaceRead receives `permission_denied` (matching `capture_terminal`).
    state
        .access
        .set_policy(
            Some(lyrel_daemon::access::AccessMode::Protected),
            Some(true),
        )
        .expect("switch to protected mode");
    let daemon_read_invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "daemon-read-only".to_owned(),
                permissions: vec![DaemonPermission::DaemonRead],
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .expect("create invitation");
    let seed = [41u8; 32];
    let pub_b64 = lyrel_crypto::device_auth::ed25519_public_key_b64(&seed);
    let (mut restricted_ws, admitted) = crate::support::connect_device_ws(
        addr,
        "restricted-osc133-client",
        &seed,
        &pub_b64,
        Some(&daemon_read_invite.token),
    )
    .await;
    assert_eq!(admitted["type"], "session");
    send_session(
        &mut restricted_ws,
        json!({
            "type": "lyrel.terminal.command_output.request",
            "requestId": "cmd-out-denied",
            "terminalId": terminal_id,
        }),
    )
    .await;
    let err_resp =
        recv_session_matching(&mut restricted_ws, "rpc_error", Duration::from_secs(5)).await;
    assert_eq!(err_resp["payload"]["requestId"], "cmd-out-denied");
    assert_eq!(err_resp["payload"]["code"], "permission_denied");

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn osc7_and_osc9_9_broadcast_terminals_changed_and_survive_daemon_restart() {
    let home = TempDir::new().unwrap();
    let init_dir = home.path().join("ws_root");
    let sub_a = init_dir.join("sub_a");
    let sub_b = init_dir.join("sub_b");
    std::fs::create_dir_all(&sub_a).unwrap();
    std::fs::create_dir_all(&sub_b).unwrap();

    let init_dir_str = init_dir.to_string_lossy().into_owned();
    let sub_a_str = sub_a.to_string_lossy().into_owned();
    let sub_b_str = sub_b.to_string_lossy().into_owned();
    let sub_a_uri = if cfg!(windows) {
        format!("file:///{}", sub_a_str.replace('\\', "/"))
    } else {
        format!("file://{sub_a_str}")
    };

    let (server1, state1) = start_daemon_server(&home).await;
    let mut ws1 = connect_ws(server1.local_addr(), true).await;

    // Subscribe to list updates filtered by the workspace root `cwd` (Paseo-compatible filter).
    send_session(
        &mut ws1,
        json!({
            "type": "subscribe_terminals_request",
            "requestId": "sub-list-cwd",
            "cwd": init_dir_str,
        }),
    )
    .await;
    let init_snap =
        recv_session_matching(&mut ws1, "terminals_changed", Duration::from_secs(5)).await;
    assert_eq!(init_snap["payload"]["snapshot"], true);

    #[cfg(windows)]
    let (cmd, args) = {
        let script = format!(
            "$e=[char]27; $b=[char]7; \
             [Console]::Write($e + ']7;{uri}' + $b); \
             Start-Sleep -Milliseconds 150; \
             [Console]::Write($e + ']7;{uri}' + $b); \
             Start-Sleep -Milliseconds 150; \
             [Console]::Write($e + ']9;9;{b_path}' + $b); \
             $line = [Console]::ReadLine(); \
             if ($line -eq 'CLEAR') {{ [Console]::Write($e + ']7;' + $b); }} \
             Start-Sleep -Seconds 10",
            uri = sub_a_uri,
            b_path = sub_b_str,
        );
        (
            "powershell.exe".to_owned(),
            vec![
                "-NoLogo".to_owned(),
                "-NoProfile".to_owned(),
                "-Command".to_owned(),
                script,
            ],
        )
    };
    #[cfg(not(windows))]
    let (cmd, args) = {
        let script = format!(
            "printf '\\033]7;{uri}\\007'; sleep 0.15; \
             printf '\\033]7;{uri}\\007'; sleep 0.15; \
             printf '\\033]9;9;{b_path}\\007'; \
             read line; \
             if [ \"$line\" = \"CLEAR\" ]; then printf '\\033]7;\\007'; fi; \
             sleep 10",
            uri = sub_a_uri,
            b_path = sub_b_str,
        );
        ("/bin/sh".to_owned(), vec!["-c".to_owned(), script])
    };

    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-osc7",
            "cwd": init_dir_str,
            "workspaceId": "ws_osc7_sync",
            "command": cmd,
            "args": args,
            "cols": 100,
            "rows": 24
        }),
    )
    .await;
    let created = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let tid = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Collect Paseo-compatible `terminals_changed` events until OSC 7 -> sub_a and OSC 9;9 -> sub_b arrive.
    let mut observed_cwds: Vec<Option<String>> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let ev = recv_session_matching(
            &mut ws1,
            "terminals_changed",
            deadline.saturating_duration_since(Instant::now()),
        )
        .await;
        if ev["payload"]["terminalId"] != tid {
            continue;
        }
        let cwd_val = ev["payload"]["terminal"]["cwd"].as_str().map(str::to_owned);
        if cwd_val.as_deref() == Some(init_dir_str.as_str()) {
            // Initial creation `terminals_changed` broadcast.
            continue;
        }
        observed_cwds.push(cwd_val.clone());
        if cwd_val.as_deref() == Some(sub_b_str.as_str()) {
            break;
        }
    }

    assert_eq!(
        observed_cwds,
        vec![Some(sub_a_str.clone()), Some(sub_b_str.clone())],
        "expected deduplicated OSC 7 (sub_a) then OSC 9;9 (sub_b) terminals_changed broadcasts"
    );

    // `list_terminals` reflects the live OSC 9;9 cwd.
    send_session(
        &mut ws1,
        json!({ "type": "list_terminals_request", "requestId": "list-live-cwd" }),
    )
    .await;
    let listed1 =
        recv_session_matching(&mut ws1, "list_terminals_response", Duration::from_secs(5)).await;
    let term1 = listed1["payload"]["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["terminalId"] == tid)
        .expect("terminal present in list_terminals");
    assert_eq!(term1["cwd"].as_str(), Some(sub_b_str.as_str()));

    // Restart daemon with `keep_terminals = true` and verify adopted terminal preserves live `cwd`!
    drop(ws1);
    state1.terminals.shutdown(true);
    server1.shutdown().await;

    let (server2, state2) = start_daemon_server(&home).await;
    let mut ws2 = connect_ws(server2.local_addr(), true).await;

    send_session(
        &mut ws2,
        json!({ "type": "list_terminals_request", "requestId": "list-after-restart-cwd" }),
    )
    .await;
    let listed2 =
        recv_session_matching(&mut ws2, "list_terminals_response", Duration::from_secs(10)).await;
    let adopted = listed2["payload"]["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["terminalId"] == tid)
        .expect("adopted terminal present");
    assert_eq!(adopted["cwd"].as_str(), Some(sub_b_str.as_str()));
    assert_eq!(adopted["workspaceId"].as_str(), Some("ws_osc7_sync"));

    // Subscribe to the adopted terminal and trigger empty OSC 7 clear (`\x1b]7;\x07`).
    send_session(
        &mut ws2,
        json!({ "type": "subscribe_terminal_request", "requestId": "sub-clear-cwd", "terminalId": tid }),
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

    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    ws2.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot: slot2,
            payload: Bytes::from(format!("CLEAR{newline}")),
        },
    )))
    .await
    .unwrap();

    // Wait for `terminals_changed` clearing `cwd`.
    let clear_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ev = recv_session_matching(
            &mut ws2,
            "terminals_changed",
            clear_deadline.saturating_duration_since(Instant::now()),
        )
        .await;
        if ev["payload"]["terminalId"] == tid && ev["payload"]["terminal"]["cwd"].is_null() {
            break;
        }
    }

    send_session(
        &mut ws2,
        json!({ "type": "list_terminals_request", "requestId": "list-after-clear-cwd" }),
    )
    .await;
    let listed3 =
        recv_session_matching(&mut ws2, "list_terminals_response", Duration::from_secs(5)).await;
    let cleared = listed3["payload"]["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["terminalId"] == tid)
        .expect("terminal present after cwd clear");
    assert!(
        cleared["cwd"].is_null(),
        "expected cleared cwd, got {cleared}"
    );

    state2.terminals.shutdown(false);
    server2.shutdown().await;
}

#[tokio::test]
async fn terminal_single_responder_palette_sync_env_defaults_kitty_replay_and_plain_capture() {
    let home = TempDir::new().unwrap();
    let work_dir = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws1 = connect_ws(addr, true).await;
    let mut ws2 = connect_ws(addr, true).await;

    // 1. Verify profile override (`PI_FORCE_IMAGE_PROTOCOL=none`, `TERM_PROGRAM=CustomTerm`)
    //    vs default env negotiation (`PI_FORCE_IMAGE_PROTOCOL=kitty`, and `TERM_PROGRAM=Lyrel` when unset on host).
    let (shell_cmd, shell_args, newline) = platform_shell_and_args();
    let env_probe_default = if cfg!(windows) {
        "echo ENV_PROBE:TP=%TERM_PROGRAM%:PI=%PI_FORCE_IMAGE_PROTOCOL%\r\n"
    } else {
        "printf 'ENV_PROBE:TP=%s:PI=%s\\n' \"$TERM_PROGRAM\" \"$PI_FORCE_IMAGE_PROTOCOL\"\n"
    };

    // Create default terminal (no profile override).
    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-env-default",
            "cwd": work_dir.path().to_string_lossy(),
            "command": shell_cmd,
            "args": shell_args,
            "size": { "rows": 24, "cols": 100 }
        }),
    )
    .await;
    let created_def = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let def_tid = created_def["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();

    send_session(
        &mut ws1,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-env-default",
            "terminalId": def_tid
        }),
    )
    .await;
    let def_slot = recv_session_matching(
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
            slot: def_slot,
            payload: Bytes::from(env_probe_default.as_bytes().to_vec()),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(&mut ws1, def_slot, "ENV_PROBE:", Duration::from_secs(10)).await;
    // Capture plain text to inspect exact env output.
    send_session(
        &mut ws1,
        json!({
            "type": "capture_terminal_request",
            "requestId": "cap-env-default",
            "terminalId": def_tid,
            "stripAnsi": true
        }),
    )
    .await;
    let def_cap = recv_session_matching(
        &mut ws1,
        "capture_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    let host_pi = std::env::var("PI_FORCE_IMAGE_PROTOCOL")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let expected_pi = host_pi.as_deref().unwrap_or("kitty");
    assert!(
        def_cap.contains(&format!(":PI={expected_pi}")),
        "expected default PI_FORCE_IMAGE_PROTOCOL={expected_pi}, got:\n{def_cap}"
    );
    let host_tp = std::env::var("TERM_PROGRAM")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let expected_tp = host_tp.as_deref().unwrap_or("Lyrel");
    assert!(
        def_cap.contains(&format!("ENV_PROBE:TP={expected_tp}:")),
        "expected default TERM_PROGRAM={expected_tp}, got:\n{def_cap}"
    );

    // Upsert a custom profile overriding PI_FORCE_IMAGE_PROTOCOL=none & TERM_PROGRAM=CustomTerm.
    send_session(
        &mut ws1,
        json!({
            "type": "lyrel.terminal_profile.upsert.request",
            "requestId": "upsert-prof-override",
            "profile": {
                "id": "custom_no_img",
                "label": "No Images",
                "command": shell_cmd,
                "args": shell_args,
                "env": {
                    "PI_FORCE_IMAGE_PROTOCOL": "none",
                    "TERM_PROGRAM": "CustomTerm"
                }
            }
        }),
    )
    .await;
    let _ = recv_session_matching(
        &mut ws1,
        "lyrel.terminal_profile.upsert.response",
        Duration::from_secs(5),
    )
    .await;

    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-env-override",
            "cwd": work_dir.path().to_string_lossy(),
            "profileId": "custom_no_img",
            "size": { "rows": 24, "cols": 100 }
        }),
    )
    .await;
    let created_ovr = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let ovr_tid = created_ovr["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut ws1,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-env-override",
            "terminalId": ovr_tid
        }),
    )
    .await;
    let ovr_slot = recv_session_matching(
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
            slot: ovr_slot,
            payload: Bytes::from(env_probe_default.as_bytes().to_vec()),
        },
    )))
    .await
    .unwrap();
    wait_for_binary_output(
        &mut ws1,
        ovr_slot,
        "ENV_PROBE:TP=CustomTerm:PI=none",
        Duration::from_secs(10),
    )
    .await;

    // 2. Single-responder detached + dual-client + Palette sync (`OSC 10/11/12` + Kitty `a=q`).
    let detached_file = work_dir.path().join("detached_replies.txt");
    let synced_file = work_dir.path().join("synced_replies.txt");
    let trigger_file = work_dir.path().join("trigger_phase2.txt");

    #[cfg(windows)]
    let (probe_cmd, probe_args) = {
        let script_path = work_dir.path().join("probe_replies.ps1");
        let script = format!(
            r#"
$ErrorActionPreference = 'Stop'
try {{
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class RawConsole {{
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr GetStdHandle(int nStdHandle);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool GetConsoleMode(IntPtr hConsoleHandle, out uint lpMode);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool SetConsoleMode(IntPtr hConsoleHandle, uint dwMode);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool GetNumberOfConsoleInputEvents(IntPtr hConsoleInput, out uint lpcNumberOfEvents);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool ReadFile(IntPtr hFile, byte[] lpBuffer, uint nNumberOfBytesToRead, out uint lpNumberOfBytesRead, IntPtr lpOverlapped);
    public static void EnableVt() {{
        IntPtr hIn = GetStdHandle(-10);
        SetConsoleMode(hIn, 0x0200);
        IntPtr hOut = GetStdHandle(-11);
        uint outMode = 0;
        if (GetConsoleMode(hOut, out outMode)) {{
            SetConsoleMode(hOut, outMode | 0x0004);
        }}
    }}
    public static string DrainReplies(int waitMs) {{
        IntPtr hIn = GetStdHandle(-10);
        var sb = new System.Text.StringBuilder();
        var buf = new byte[1024];
        var sw = System.Diagnostics.Stopwatch.StartNew();
        long lastDataAt = -1;
        while (sw.ElapsedMilliseconds < waitMs) {{
            uint avail = 0;
            if (GetNumberOfConsoleInputEvents(hIn, out avail) && avail > 0) {{
                uint read = 0;
                if (ReadFile(hIn, buf, (uint)buf.Length, out read, IntPtr.Zero) && read > 0) {{
                    sb.Append(System.Text.Encoding.ASCII.GetString(buf, 0, (int)read));
                    lastDataAt = sw.ElapsedMilliseconds;
                }}
            }} else {{
                if (lastDataAt >= 0 && (sw.ElapsedMilliseconds - lastDataAt) > 250) {{
                    break;
                }}
                System.Threading.Thread.Sleep(20);
            }}
        }}
        return sb.ToString();
    }}
}}
'@
[RawConsole]::EnableVt()
$e = [char]27
$b = [char]7
[Console]::Write($e + '_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA' + $e + '\' + $e + ']10;?' + $b + $e + ']11;?' + $b + $e + ']12;?' + $b)
[Console]::Out.Flush()
$r1 = [RawConsole]::DrainReplies(4000)
[System.IO.File]::WriteAllText('{detached}', $r1)
while (-not (Test-Path '{trigger}')) {{ Start-Sleep -Milliseconds 40 }}
[Console]::Write($e + '_Gi=32,s=1,v=1,a=q,t=d,f=24;AAAA' + $e + '\' + $e + ']10;?' + $b + $e + ']11;?' + $b + $e + ']12;?' + $b)
[Console]::Out.Flush()
$r2 = [RawConsole]::DrainReplies(4000)
[System.IO.File]::WriteAllText('{synced}', $r2)
Start-Sleep -Seconds 5
}} catch {{
    [System.IO.File]::WriteAllText('{detached}', "SCRIPT_ERROR: " + $_.Exception.ToString())
}}
"#,
            detached = detached_file.to_string_lossy().replace('\'', "''"),
            trigger = trigger_file.to_string_lossy().replace('\'', "''"),
            synced = synced_file.to_string_lossy().replace('\'', "''"),
        );
        std::fs::write(&script_path, script).unwrap();
        (
            "powershell.exe".to_owned(),
            vec![
                "-NoLogo".to_owned(),
                "-NoProfile".to_owned(),
                "-ExecutionPolicy".to_owned(),
                "Bypass".to_owned(),
                "-File".to_owned(),
                script_path.to_string_lossy().into_owned(),
            ],
        )
    };
    #[cfg(not(windows))]
    let (probe_cmd, probe_args) = {
        let script = format!(
            r#"
stty raw -echo
printf '\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\033\\\033]10;?\007\033]11;?\007\033]12;?\007'
dd bs=4096 count=1 2>/dev/null > '{detached}' &
PID=$!
sleep 0.4
kill $PID 2>/dev/null || true
while [ ! -f '{trigger}' ]; do sleep 0.04; done
printf '\033_Gi=32,s=1,v=1,a=q,t=d,f=24;AAAA\033\\\033]10;?\007\033]11;?\007\033]12;?\007'
dd bs=4096 count=1 2>/dev/null > '{synced}' &
PID=$!
sleep 0.4
kill $PID 2>/dev/null || true
sleep 5
"#,
            detached = detached_file.to_string_lossy(),
            trigger = trigger_file.to_string_lossy(),
            synced = synced_file.to_string_lossy(),
        );
        ("/bin/sh".to_owned(), vec!["-c".to_owned(), script])
    };

    // Create terminal WITHOUT subscribing any client (detached state!).
    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-reply-probe",
            "cwd": work_dir.path().to_string_lossy(),
            "command": probe_cmd,
            "args": probe_args,
            "size": { "rows": 24, "cols": 80 }
        }),
    )
    .await;
    let created_probe = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let probe_tid = created_probe["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Wait for detached phase replies (dark default palette, 0 clients subscribed!).
    let deadline = Instant::now() + Duration::from_secs(15);
    let detached_replies = loop {
        if let Ok(content) = std::fs::read_to_string(&detached_file)
            && !content.is_empty()
        {
            break content;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for detached worker replies"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    assert_eq!(
        detached_replies.matches("i=31;OK").count(),
        1,
        "detached worker must emit exactly ONE Kitty a=q OK reply: {detached_replies:?}"
    );
    assert_eq!(
        detached_replies.matches("]10;rgb:fafa/fafa/fafa").count(),
        1,
        "detached OSC 10 must return dark default fg: {detached_replies:?}"
    );
    assert_eq!(
        detached_replies.matches("]11;rgb:0000/0000/0000").count(),
        1,
        "detached OSC 11 must return dark default bg: {detached_replies:?}"
    );
    assert_eq!(
        detached_replies.matches("]12;rgb:fafa/fafa/fafa").count(),
        1,
        "detached OSC 12 must return dark default cursor: {detached_replies:?}"
    );

    // Subscribe BOTH ws1 and ws2 to the same terminal, then send light theme Palette via ws1.
    send_session(
        &mut ws1,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-probe-1",
            "terminalId": probe_tid
        }),
    )
    .await;
    let _ = recv_session_matching(
        &mut ws1,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await;
    send_session(
        &mut ws2,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-probe-2",
            "terminalId": probe_tid
        }),
    )
    .await;
    let _ = recv_session_matching(
        &mut ws2,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await;

    // Sync light palette through TerminalClientMessage::Palette (`#rrggbbaa` NSH format).
    send_session(
        &mut ws1,
        json!({
            "type": "terminal_input",
            "terminalId": probe_tid,
            "message": {
                "type": "palette",
                "defaultColors": {
                    "foreground": "#1a1a1eff",
                    "background": "#ffffffff",
                    "cursor": "#20744aff",
                    "ansi": ["#1a1a1eff", "#b04138ff"]
                },
                "intent": "claim"
            }
        }),
    )
    .await;
    // Allow WS -> Daemon -> Worker IPC SetPalette frame to apply before triggering phase 2.
    tokio::time::sleep(Duration::from_millis(120)).await;
    std::fs::write(&trigger_file, "go").unwrap();

    let deadline2 = Instant::now() + Duration::from_secs(15);
    let synced_replies = loop {
        if let Ok(content) = std::fs::read_to_string(&synced_file)
            && !content.is_empty()
        {
            break content;
        }
        assert!(
            Instant::now() < deadline2,
            "timed out waiting for palette-synced replies"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    };
    assert_eq!(
        synced_replies.matches("i=32;OK").count(),
        1,
        "dual-client terminal must emit exactly ONE Kitty a=q reply: {synced_replies:?}"
    );
    assert_eq!(
        synced_replies.matches("]10;rgb:1a1a/1a1a/1e1e").count(),
        1,
        "synced OSC 10 must return light fg: {synced_replies:?}"
    );
    assert_eq!(
        synced_replies.matches("]11;rgb:ffff/ffff/ffff").count(),
        1,
        "synced OSC 11 must return light bg: {synced_replies:?}"
    );
    assert_eq!(
        synced_replies.matches("]12;rgb:2020/7474/4a4a").count(),
        1,
        "synced OSC 12 must return light cursor: {synced_replies:?}"
    );

    // 3. Soft-wrap plain capture (`stripAnsi: true` vs `false`) + disconnect/reconnect Kitty image replay!
    let _ = newline;
    #[cfg(windows)]
    let (img_cmd, img_args) = {
        let script = concat!(
            "$e=[char]27; ",
            "[Console]::Write($e + '[32mSOFTWRAP_0123456789_ABCDEFGHIJ' + $e + '[0m' + \"`r`n\"); ",
            "[Console]::Write($e + '_Ga=t,f=32,s=1,v=1,t=d,i=7,q=2;/wAA/w==' + $e + '\\'); ",
            "[Console]::Write($e + '_Ga=p,U=1,i=7,p=1,c=2,r=2,q=2' + $e + '\\'); ",
            "[Console]::Write($e + '[38;5;7;58;5;1m' + [char]::ConvertFromUtf32(0x10EEEE) + [char]0x0305 + [char]0x0305 + $e + '[0m' + \"`r`n\"); ",
            "[Console]::Write($e + '[5;2H' + $e + '_Ga=T,f=32,s=1,v=1,t=d,i=9,p=2,c=2,r=2,C=1,q=2;AAD//w==' + $e + '\\'); ",
            "[Console]::Write($e + '[8;1HIMG_CAPTURE_READY'); ",
            "[Console]::Out.Flush(); ",
            "Start-Sleep -Seconds 15;",
        );
        (
            "powershell.exe".to_owned(),
            vec![
                "-NoLogo".to_owned(),
                "-NoProfile".to_owned(),
                "-Command".to_owned(),
                script.to_owned(),
            ],
        )
    };
    #[cfg(not(windows))]
    let (img_cmd, img_args) = {
        let script = concat!(
            "printf '\\033[32mSOFTWRAP_0123456789_ABCDEFGHIJ\\033[0m\\r\\n'; ",
            "printf '\\033_Ga=t,f=32,s=1,v=1,t=d,i=7,q=2;/wAA/w==\\033\\\\'; ",
            "printf '\\033_Ga=p,U=1,i=7,p=1,c=2,r=2,q=2\\033\\\\'; ",
            "printf '\\033[38;5;7;58;5;1m\\364\\216\\273\\256\\314\\205\\314\\205\\033[0m\\r\\n'; ",
            "printf '\\033[5;2H\\033_Ga=T,f=32,s=1,v=1,t=d,i=9,p=2,c=2,r=2,C=1,q=2;AAD//w==\\033\\\\'; ",
            "printf '\\033[8;1HIMG_CAPTURE_READY'; ",
            "sleep 15",
        );
        (
            "/bin/sh".to_owned(),
            vec!["-c".to_owned(), script.to_owned()],
        )
    };

    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-img-wrap",
            "cwd": work_dir.path().to_string_lossy(),
            "command": img_cmd,
            "args": img_args,
            "size": { "rows": 12, "cols": 20 }
        }),
    )
    .await;
    let created_img = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let img_tid = created_img["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Poll plain capture until IMG_CAPTURE_READY appears.
    let deadline3 = Instant::now() + Duration::from_secs(15);
    let plain_out = loop {
        send_session(
            &mut ws1,
            json!({
                "type": "capture_terminal_request",
                "requestId": "cap-plain",
                "terminalId": img_tid,
                "stripAnsi": true
            }),
        )
        .await;
        let out = recv_session_matching(
            &mut ws1,
            "capture_terminal_response",
            Duration::from_secs(5),
        )
        .await["payload"]["output"]
            .as_str()
            .unwrap()
            .to_owned();
        if out.contains("IMG_CAPTURE_READY") {
            break out;
        }
        assert!(
            Instant::now() < deadline3,
            "timed out waiting for IMG_CAPTURE_READY; got:\n{out:?}"
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
    };

    assert!(
        !plain_out.contains('\x1b'),
        "stripAnsi=true must return pure plain text with zero escapes: {plain_out:?}"
    );
    assert!(
        plain_out
            .lines()
            .any(|line| line.contains("SOFTWRAP_0123456789_ABCDEFGHIJ")),
        "stripAnsi=true must unwrap 30-char soft-wrapped line in 20-col terminal onto one logical line: {plain_out:?}"
    );
    assert!(
        !plain_out.ends_with('\n'),
        "stripAnsi=true must trim trailing blank rows: {plain_out:?}"
    );

    // `stripAnsi: false` preserves raw VT escape sequences.
    send_session(
        &mut ws1,
        json!({
            "type": "capture_terminal_request",
            "requestId": "cap-raw-vt",
            "terminalId": img_tid,
            "stripAnsi": false
        }),
    )
    .await;
    let raw_out = recv_session_matching(
        &mut ws1,
        "capture_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        raw_out.contains("\x1b["),
        "stripAnsi=false must preserve raw VT escapes: {raw_out:?}"
    );

    // Reconnect with a fresh WebSocket client (`ws3`) and verify full chunked replay restores
    // BOTH `U=1` (i=7) AND direct (i=9) Kitty PNG images!
    let mut ws3 = connect_ws(addr, true).await;
    send_session(
        &mut ws3,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-reconnect-img",
            "terminalId": img_tid
        }),
    )
    .await;
    let sub3_slot = recv_session_matching(
        &mut ws3,
        "subscribe_terminal_response",
        Duration::from_secs(5),
    )
    .await["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;

    let mut reassembled = Vec::new();
    let replay_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rem = replay_deadline.saturating_duration_since(Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for reconnect replay");
        let msg = tokio::time::timeout(rem, ws3.next())
            .await
            .expect("replay frame timeout")
            .unwrap()
            .unwrap();
        if let Message::Binary(bin) = msg
            && let Ok(frame) = decode_terminal_stream_frame(bin)
            && frame.slot == sub3_slot
        {
            match frame.opcode {
                TerminalStreamOpcode::ReplayData | TerminalStreamOpcode::Restore => {
                    reassembled.extend_from_slice(&frame.payload);
                    if frame.opcode == TerminalStreamOpcode::Restore {
                        break;
                    }
                }
                TerminalStreamOpcode::ReplayEnd => break,
                _ => {}
            }
        }
    }
    let replay_str = String::from_utf8_lossy(&reassembled);
    assert!(
        replay_str.contains("\x1b_Ga=t,f=100,t=d,i=7,q=2;"),
        "reconnect replay missing U=1 PNG transmit i=7"
    );
    assert!(
        replay_str.contains("\x1b_Ga=p,U=1,i=7,p=1,c=2,r=2,q=2\x1b\\"),
        "reconnect replay missing U=1 virtual placement i=7"
    );
    assert!(
        replay_str.contains("\x1b_Ga=p,i=9,C=1,p=2,c=2,r=2,q=2\x1b\\"),
        "reconnect replay missing direct placement i=9"
    );

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn osc7501_program_status_probe_priority_arbitration_and_legacy_compat_e2e() {
    use base64::Engine as _;

    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_ws(addr, true).await;
    let cwd = home.path().to_string_lossy().into_owned();

    send_session(
        &mut ws,
        json!({
            "type": "subscribe_terminals_request",
            "requestId": "sub-list-osc7501",
            "cwd": cwd,
        }),
    )
    .await;

    let title_b64 = base64::engine::general_purpose::STANDARD.encode("Build");
    let msg_b64 = base64::engine::general_purpose::STANDARD.encode("Compiling workspace");
    let perm_title_b64 = base64::engine::general_purpose::STANDARD.encode("Tool approval");
    let perm_msg_b64 = base64::engine::general_purpose::STANDARD.encode("Allow cargo test?");
    let done_msg_b64 = base64::engine::general_purpose::STANDARD.encode("Lint passed");

    // Step 1: Probe `OSC 7501 ; ? ST` in a real PTY and verify immediate reply on stdin, then
    // emit OSC 7501 working -> OSC 133 C/D (must NOT clear working) -> OSC 7501 blocked(permission)
    // -> OSC 133 D (must NOT clear needs_input) -> sibling done + OSC 133 A (PromptStart clears
    // blocked & preserves done) -> RIS (clears all).
    #[cfg(windows)]
    let (command, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoLogo".to_owned(),
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            format!(
                "$e=[char]27; $b=[char]7; \
                 [Console]::Write($e + ']7501;state=working:app=cargo:progress=42:title={title_b64}:msg={msg_b64}:id=build' + $b); \
                 Start-Sleep -Milliseconds 150; \
                 [Console]::Write($e + ']133;C' + $b + 'STEP1' + $e + ']133;D;0' + $b); \
                 Start-Sleep -Milliseconds 150; \
                 [Console]::Write($e + ']7501;state=blocked:kind=permission:app=claude-code:title={perm_title_b64}:msg={perm_msg_b64}:id=agent' + $b); \
                 Start-Sleep -Milliseconds 150; \
                 [Console]::Write($e + ']133;C' + $b + 'SUB' + $e + ']133;D;7' + $b); \
                 Start-Sleep -Milliseconds 200; \
                 [Console]::Write($e + ']7501;state=done:app=clippy:msg={done_msg_b64}:id=lint' + $b); \
                 Start-Sleep -Milliseconds 150; \
                 [Console]::Write($e + ']133;A' + $b); \
                 Start-Sleep -Seconds 15",
            ),
        ],
    );
    #[cfg(not(windows))]
    let (command, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            format!(
                "printf '\\033]7501;state=working:app=cargo:progress=42:title={title_b64}:msg={msg_b64}:id=build\\007'; \
                 sleep 0.15; \
                 printf '\\033]133;C\\007STEP1\\033]133;D;0\\007'; \
                 sleep 0.15; \
                 printf '\\033]7501;state=blocked:kind=permission:app=claude-code:title={perm_title_b64}:msg={perm_msg_b64}:id=agent\\007'; \
                 sleep 0.15; \
                 printf '\\033]133;C\\007SUB\\033]133;D;7\\007'; \
                 sleep 0.2; \
                 printf '\\033]7501;state=done:app=clippy:msg={done_msg_b64}:id=lint\\007'; \
                 sleep 0.15; \
                 printf '\\033]133;A\\007'; \
                 sleep 15",
            ),
        ],
    );

    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-osc7501-e2e",
            "cwd": cwd,
            "command": command,
            "args": args,
            "size": { "rows": 24, "cols": 80 },
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(10)).await;
    let terminal_id = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .expect("terminalId")
        .to_owned();

    let mut saw_working_42 = false;
    let mut saw_d_kept_working = false;
    let mut saw_blocked_perm = false;
    let mut saw_d_kept_needs_input = false;
    let mut saw_prompt_preserved_done = false;
    let mut saw_needs_input_attention = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline
        && !(saw_working_42
            && saw_d_kept_working
            && saw_blocked_perm
            && saw_d_kept_needs_input
            && saw_prompt_preserved_done
            && saw_needs_input_attention)
    {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some(Ok(msg))) = tokio::time::timeout(remaining, ws.next()).await else {
            break;
        };
        let Message::Text(txt) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        let inner = v.get("message").unwrap_or(&v);
        match inner.get("type").and_then(Value::as_str) {
            Some("terminals_changed")
                if inner["payload"]["terminalId"].as_str() == Some(terminal_id.as_str()) =>
            {
                let term = &inner["payload"]["terminal"];
                if term["activityState"].as_str() == Some("working")
                    && term["programApp"].as_str() == Some("cargo")
                    && term["progress"].as_u64() == Some(42)
                    && term["statusTitle"].as_str() == Some("Build")
                    && term["statusMessage"].as_str() == Some("Compiling workspace")
                {
                    saw_working_42 = true;
                    if term["lastExitCode"].as_i64() == Some(0)
                        && term.get("attentionReason").is_none()
                    {
                        saw_d_kept_working = true;
                    }
                }
                if term["activityState"].as_str() == Some("idle")
                    && term["attentionReason"].as_str() == Some("needs_input")
                    && term["blockedKind"].as_str() == Some("permission")
                    && term["programApp"].as_str() == Some("claude-code")
                    && term["statusTitle"].as_str() == Some("Tool approval")
                    && term["statusMessage"].as_str() == Some("Allow cargo test?")
                {
                    saw_blocked_perm = true;
                    if term["lastExitCode"].as_i64() == Some(7) {
                        saw_d_kept_needs_input = true;
                    }
                }
                if saw_d_kept_needs_input
                    && term["activityState"].as_str() == Some("idle")
                    && term.get("blockedKind").is_none()
                    && term.get("progress").is_none()
                    && term["programApp"].as_str() == Some("clippy")
                    && term["statusMessage"].as_str() == Some("Lint passed")
                {
                    saw_prompt_preserved_done = true;
                }
            }
            Some("terminal_attention_required")
                if inner["payload"]["terminalId"].as_str() == Some(terminal_id.as_str())
                    && inner["payload"]["reason"].as_str() == Some("needs_input") =>
            {
                assert_eq!(
                    inner["payload"]["activity"]["blockedKind"].as_str(),
                    Some("permission")
                );
                saw_needs_input_attention = true;
            }
            _ => {}
        }
    }

    assert!(saw_working_42, "expected OSC 7501 working progress=42");
    assert!(
        saw_d_kept_working,
        "OSC 133 D must NOT transition terminal to idle while OSC 7501 working is active"
    );
    assert!(
        saw_blocked_perm,
        "expected OSC 7501 blocked(permission) summary on DaemonTerminalInfo"
    );
    assert!(
        saw_d_kept_needs_input,
        "OSC 133 D must NOT clear active needs_input attention"
    );
    assert!(
        saw_needs_input_attention,
        "expected terminal_attention_required(needs_input)"
    );
    assert!(
        saw_prompt_preserved_done,
        "OSC 133 A (PromptStart) must clear working/blocked while preserving done record"
    );

    // Verify legacy Paseo client struct (ignoring unknown optional fields) deserializes cleanly!
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyPaseoTerminalInfo {
        terminal_id: String,
        activity_state: String,
        alive: bool,
    }
    let live_info = state
        .terminals
        .get_terminal(&terminal_id)
        .expect("terminal present");
    let raw_json = serde_json::to_value(&live_info).unwrap();
    let legacy: LegacyPaseoTerminalInfo = serde_json::from_value(raw_json)
        .expect("legacy Paseo client must ignore optional OSC 7501 fields cleanly");
    assert_eq!(legacy.terminal_id, terminal_id);
    assert_eq!(legacy.activity_state, "idle");
    assert!(legacy.alive);

    state.terminals.shutdown(false);
    server.shutdown().await;
}

#[tokio::test]
async fn osc7501_program_status_and_exit_code_survive_keep_terminals_daemon_restart() {
    use base64::Engine as _;

    let home = TempDir::new().unwrap();
    let (server1, state1) = start_daemon_server(&home).await;
    let addr1 = server1.local_addr();
    let mut ws1 = connect_ws(addr1, true).await;
    let cwd = home.path().to_string_lossy().into_owned();

    let title_b64 = base64::engine::general_purpose::STANDARD.encode("Approval");
    let msg_b64 = base64::engine::general_purpose::STANDARD.encode("Allow bash?");

    #[cfg(windows)]
    let (command, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoLogo".to_owned(),
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            format!(
                "$e=[char]27; $b=[char]7; \
                 [Console]::Write($e + ']133;C' + $b + 'RUN' + $e + ']133;D;13' + $b); \
                 [Console]::Write($e + ']7501;state=blocked:kind=permission:app=claude-code:progress=65:title={title_b64}:msg={msg_b64}:id=agent/tool' + $b); \
                 Start-Sleep -Seconds 30",
            ),
        ],
    );
    #[cfg(not(windows))]
    let (command, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            format!(
                "printf '\\033]133;C\\007RUN\\033]133;D;13\\007'; \
                 printf '\\033]7501;state=blocked:kind=permission:app=claude-code:progress=65:title={title_b64}:msg={msg_b64}:id=agent/tool\\007'; \
                 sleep 30",
            ),
        ],
    );

    send_session(
        &mut ws1,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-keep-osc7501",
            "cwd": cwd,
            "command": command,
            "args": args,
            "size": { "rows": 24, "cols": 80 },
        }),
    )
    .await;
    let created = recv_session_matching(
        &mut ws1,
        "create_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let terminal_id = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .expect("terminalId")
        .to_owned();

    // Wait until daemon 1 observes the blocked permission + progress + last_exit_code state.
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(info) = state1.terminals.get_terminal(&terminal_id)
            && info.blocked_kind.as_deref() == Some("permission")
            && info.progress == Some(65)
            && info.attention_reason.as_deref() == Some("needs_input")
            && info.last_exit_code == Some(13)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < wait_deadline,
            "daemon 1 did not observe OSC 7501 blocked state before restart: {:?}",
            state1.terminals.get_terminal(&terminal_id)
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Stop daemon 1 with `--keep-terminals` (keep_terminals = true).
    drop(ws1);
    state1.terminals.shutdown(true);
    server1.shutdown().await;

    // Start fresh daemon 2 on the same `$LYREL_HOME` — `adopt_existing_workers` must restore
    // active OSC 7501 program status, attention, and last_exit_code from the surviving worker!
    let (server2, state2) = start_daemon_server(&home).await;
    let adopted = state2
        .terminals
        .get_terminal(&terminal_id)
        .expect("surviving terminal adopted by daemon 2");
    assert!(adopted.alive);
    assert_eq!(adopted.activity_state, "idle");
    assert!(adopted.requires_attention);
    assert_eq!(adopted.attention_reason.as_deref(), Some("needs_input"));
    assert_eq!(adopted.blocked_kind.as_deref(), Some("permission"));
    assert_eq!(adopted.progress, Some(65));
    assert_eq!(adopted.program_app.as_deref(), Some("claude-code"));
    assert_eq!(adopted.status_title.as_deref(), Some("Approval"));
    assert_eq!(adopted.status_message.as_deref(), Some("Allow bash?"));
    assert_eq!(adopted.last_exit_code, Some(13));

    // Also verify over WS `list_terminals_request`.
    let mut ws2 = connect_ws(server2.local_addr(), true).await;
    send_session(
        &mut ws2,
        json!({ "type": "list_terminals_request", "requestId": "list-after-restart", "cwd": cwd }),
    )
    .await;
    let listed =
        recv_session_matching(&mut ws2, "list_terminals_response", Duration::from_secs(5)).await;
    let found = listed["payload"]["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["terminalId"].as_str() == Some(terminal_id.as_str()))
        .expect("adopted terminal in list_terminals_response");
    assert_eq!(found["blockedKind"].as_str(), Some("permission"));
    assert_eq!(found["progress"].as_u64(), Some(65));
    assert_eq!(found["attentionReason"].as_str(), Some("needs_input"));
    assert_eq!(found["programApp"].as_str(), Some("claude-code"));
    assert_eq!(found["statusTitle"].as_str(), Some("Approval"));
    assert_eq!(found["statusMessage"].as_str(), Some("Allow bash?"));
    assert_eq!(found["lastExitCode"].as_i64(), Some(13));

    state2.terminals.shutdown(false);
    server2.shutdown().await;
}

#[tokio::test]
async fn capture_terminal_handles_over_4mib_scrollback_without_dropping_worker_ipc() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_daemon_server(&home).await;
    let addr = server.local_addr();
    let mut ws = connect_ws(addr, true).await;
    let cwd = home.path().to_string_lossy().into_owned();

    // Emit > 4.5 MiB of scrollback (4,600 lines x ~1,040 bytes each on a 1,100-column PTY)
    // so both plain and raw replay snapshots exceed the 4 MiB Tier 1 single-frame IPC limit.
    #[cfg(windows)]
    let (command, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoLogo".to_owned(),
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            "$pad = 'A' * 1020; \
             $sb = [System.Text.StringBuilder]::new(110000); \
             for ($i = 0; $i -lt 4600; $i++) { \
               [void]$sb.AppendFormat('BIG_{0:D4}_{1}' + [Environment]::NewLine, $i, $pad); \
               if ($i % 100 -eq 99) { [Console]::Write($sb.ToString()); [void]$sb.Clear(); } \
             } \
             [Console]::WriteLine('BIG_CAPTURE_END_MARKER'); \
             Start-Sleep -Seconds 30"
                .to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (command, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            "pad=$(printf '%01020d' 0 | tr 0 A); \
             i=0; while [ $i -lt 4600 ]; do printf 'BIG_%04d_%s\\n' $i \"$pad\"; i=$((i+1)); done; \
             echo BIG_CAPTURE_END_MARKER; \
             sleep 30"
                .to_owned(),
        ],
    );

    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "create-big-capture",
            "cwd": cwd,
            "command": command,
            "args": args,
            "size": { "rows": 24, "cols": 1100 },
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(10)).await;
    let terminal_id = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .expect("terminalId")
        .to_owned();

    // Subscribe and wait until the terminal finishes printing all 4,600 lines.
    send_session(
        &mut ws,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "sub-big-capture",
            "terminalId": terminal_id,
        }),
    )
    .await;
    let sub_resp = recv_session_matching(
        &mut ws,
        "subscribe_terminal_response",
        Duration::from_secs(10),
    )
    .await;
    let slot = sub_resp["payload"]["slot"].as_u64().unwrap() as u8;
    wait_for_binary_output(
        &mut ws,
        slot,
        "BIG_CAPTURE_END_MARKER",
        Duration::from_secs(20),
    )
    .await;

    // 1. Plain capture (`strip_ansi = true`) > 4 MiB succeeds via chunked replay.
    let plain = state
        .terminals
        .capture_terminal(&terminal_id, None, None, true)
        .await
        .expect("plain >4 MiB capture must succeed");
    assert!(
        plain.len() > 4 * 1024 * 1024,
        "expected > 4 MiB plain capture, got {} bytes",
        plain.len()
    );
    assert!(plain.contains("BIG_CAPTURE_END_MARKER"));
    assert!(
        !plain.starts_with('{'),
        "ReplayBegin JSON metadata must not leak into captured text"
    );
    assert!(
        !plain.contains('\x1b'),
        "plain capture must contain zero ANSI escape sequences"
    );

    // 2. Raw capture (`strip_ansi = false`) > 4 MiB succeeds via chunked replay too.
    let raw = state
        .terminals
        .capture_terminal(&terminal_id, None, None, false)
        .await
        .expect("raw >4 MiB capture must succeed");
    assert!(
        raw.len() > 4 * 1024 * 1024,
        "expected > 4 MiB raw capture, got {} bytes",
        raw.len()
    );
    assert!(raw.contains("BIG_CAPTURE_END_MARKER"));
    assert!(
        !raw.starts_with('{'),
        "ReplayBegin JSON metadata must not leak into raw captured text"
    );

    // 3. Worker IPC connection must remain healthy after >4 MiB captures.
    let listed = state
        .terminals
        .list_terminals(None, None)
        .await
        .expect("worker IPC must stay connected after >4 MiB capture");
    assert!(
        listed
            .iter()
            .any(|t| t.terminal_id == terminal_id && t.alive)
    );

    state.terminals.shutdown(false);
    server.shutdown().await;
}
