//! Live local **Terminal** keystroke -> echo latency measurement through real
//! `lyrel-daemon` + detached `lyrel-terminal-worker` (Slice 2 Ticket 12).
//!
//! Run with:
//! `cargo test -p lyrel-daemon --test terminal_latency_bench -- --nocapture`

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::binary::terminal::{
    TerminalStreamFrame, TerminalStreamOpcode, decode_terminal_stream_frame,
    encode_terminal_stream_frame,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

fn daemon_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel-daemon"))
}

fn platform_shell_and_args() -> (String, Vec<String>, &'static str) {
    if cfg!(windows) {
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned());
        (cmd, vec!["/Q".to_owned()], "\r\n")
    } else {
        ("/bin/sh".to_owned(), Vec::new(), "\n")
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
        "srv_latency_bench".to_owned(),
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
        server_id: "srv_latency_bench".to_owned(),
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

async fn connect_ws(addr: SocketAddr) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("connect ws");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": format!("latency-bench-{}", uuid::Uuid::new_v4().simple()),
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "terminal_chunked_replay": true,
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
    assert!(msg.into_text().unwrap().contains("server_info"));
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
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {expected_type}"))
            .unwrap()
            .unwrap();
        if let Message::Text(txt) = msg {
            let val: Value = serde_json::from_str(&txt).unwrap();
            if val.get("type") == Some(&json!("session"))
                && val["message"].get("type").and_then(Value::as_str) == Some(expected_type)
            {
                return val["message"].clone();
            }
        }
    }
}

async fn wait_for_byte(ws: &mut WsStream, slot: u8, needle: u8, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for echoed byte {:?}", needle as char))
            .unwrap()
            .unwrap();
        if let Message::Binary(bin) = msg
            && let Ok(frame) = decode_terminal_stream_frame(bin)
            && frame.slot == slot
            && matches!(frame.opcode, TerminalStreamOpcode::Output)
            && frame.payload.contains(&needle)
        {
            return;
        }
    }
}

async fn wait_for_text(ws: &mut WsStream, slot: u8, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut acc = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for '{needle}'; got: {}",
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
async fn measure_local_terminal_keystroke_to_echo_latency() {
    let home = TempDir::new().unwrap();
    let cwd = home.path().to_string_lossy().into_owned();
    let (shell, shell_args, newline) = platform_shell_and_args();

    let (server, state) = start_daemon_server(&home).await;
    let mut ws = connect_ws(server.local_addr()).await;

    send_session(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "lat-create",
            "cwd": cwd,
            "name": "Latency Bench",
            "command": shell,
            "args": shell_args,
            "rows": 24,
            "cols": 80,
        }),
    )
    .await;
    let created =
        recv_session_matching(&mut ws, "create_terminal_response", Duration::from_secs(20)).await;
    let tid = created["payload"]["terminal"]["terminalId"]
        .as_str()
        .unwrap()
        .to_owned();

    send_session(
        &mut ws,
        json!({ "type": "subscribe_terminal_request", "requestId": "lat-sub", "terminalId": tid }),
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

    // Warm up the shell & PTY pipeline until initial prompt + echo completes.
    ws.send(Message::Binary(encode_terminal_stream_frame(
        &TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Input,
            slot,
            payload: Bytes::from(format!("echo WARMUP_READY{newline}")),
        },
    )))
    .await
    .unwrap();
    wait_for_text(&mut ws, slot, "WARMUP_READY", Duration::from_secs(10)).await;

    // Warm up single-keystroke echo path (10 discarded samples).
    for i in 0..10u8 {
        let ch = b'a' + (i % 26);
        ws.send(Message::Binary(encode_terminal_stream_frame(
            &TerminalStreamFrame {
                opcode: TerminalStreamOpcode::Input,
                slot,
                payload: Bytes::from(vec![ch]),
            },
        )))
        .await
        .unwrap();
        wait_for_byte(&mut ws, slot, ch, Duration::from_secs(5)).await;
    }

    // Drain any buffered frame briefly with a short idle timeout before measuring.
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(30), ws.next()).await {}

    // Measure 60 sequential single-keystroke round-trips using distinct cycling chars
    // so an older delayed echo can never collide with the current sample.
    // We measure TWO profiles:
    // 1. Back-to-back (`0ms` gap, stresses the trailing coalescer + OS timer tick).
    // 2. Interactive typing cadence (`20ms` inter-key gap, matching ~50 char/s leading edge).
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let sample_count = 60usize;

    let mut back_to_back_ms = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        let ch = alphabet[i % alphabet.len()];
        let start = Instant::now();
        ws.send(Message::Binary(encode_terminal_stream_frame(
            &TerminalStreamFrame {
                opcode: TerminalStreamOpcode::Input,
                slot,
                payload: Bytes::from(vec![ch]),
            },
        )))
        .await
        .unwrap();
        wait_for_byte(&mut ws, slot, ch, Duration::from_secs(5)).await;
        back_to_back_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }

    // Drain any trailing repaint bytes before interactive cadence run.
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(30), ws.next()).await {}

    let mut interactive_ms = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        tokio::time::sleep(Duration::from_millis(20)).await;
        // Drain any unrelated idle bytes before starting stopwatch.
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_micros(200), ws.next()).await {}
        let ch = alphabet[i % alphabet.len()];
        let start = Instant::now();
        ws.send(Message::Binary(encode_terminal_stream_frame(
            &TerminalStreamFrame {
                opcode: TerminalStreamOpcode::Input,
                slot,
                payload: Bytes::from(vec![ch]),
            },
        )))
        .await
        .unwrap();
        wait_for_byte(&mut ws, slot, ch, Duration::from_secs(5)).await;
        interactive_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }

    fn print_stats(label: &str, mut samples: Vec<f64>) {
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = samples.len();
        let min = samples[0];
        let p50 = samples[(n * 50 / 100).min(n - 1)];
        let p95_idx = ((n as f64) * 0.95).ceil() as usize - 1;
        let p95 = samples[p95_idx.min(n - 1)];
        let max = samples[n - 1];
        let mean: f64 = samples.iter().sum::<f64>() / (n as f64);
        println!(
            "TERMINAL_ECHO_LATENCY[{label}] samples={n} min={min:.3}ms p50={p50:.3}ms mean={mean:.3}ms p95={p95:.3}ms max={max:.3}ms"
        );
    }

    print_stats("back_to_back_0ms_gap", back_to_back_ms);
    print_stats("interactive_20ms_gap", interactive_ms);

    state.terminals.shutdown(false);
    server.shutdown().await;

    assert!(
        sample_count >= 50,
        "expected at least 50 samples, got {sample_count}"
    );
}
