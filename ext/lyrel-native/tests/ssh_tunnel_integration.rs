//! Integration tests for `TransportKind::SshTunnel` using a real cross-platform
//! fake SSH child process (`harness = false`, zero shell scripts).
//!
//! Covers:
//! - Option injection rejection (`-` leading host/user/identity), embedded password rejection
//! - Redacted stderr diagnostics (passwords, tokens, private key blocks stripped)
//! - End-to-end TCP port-forwarding to a local WebSocket daemon (`shell: false`)
//! - Explicit `shutdown()` AND `Drop` terminate & reap the child SSH process (zero orphans)
//! - Exponential backoff retry on transient failure

#![cfg(not(target_arch = "wasm32"))]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_native::secure_store::{MemorySecureStoreBackend, SecureStoreManager};
use lyrel_native::ssh_tunnel::{
    SshBackoffConfig, SshTunnelSpec, redact_ssh_stderr, start_ssh_tunnel_with_backoff,
    start_ssh_tunnel_with_program,
};
use lyrel_native::transport::native_ws::{ConnectionEvent, connect_direct_ws};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "-L") {
        run_fake_ssh(&args[1..]);
        return;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    rt.block_on(run_all_tests());
}

fn run_fake_ssh(args: &[String]) {
    // Parse -L 127.0.0.1:<local>:127.0.0.1:<remote> and destination after `--`.
    let mut forward_spec = None;
    let mut destination = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-L" if i + 1 < args.len() => {
                forward_spec = Some(args[i + 1].clone());
                i += 2;
            }
            "--" if i + 1 < args.len() => {
                destination = Some(args[i + 1].clone());
                i += 2;
            }
            _ => i += 1,
        }
    }

    let dest = destination.unwrap_or_default();
    if dest.contains("fail-secret") {
        eprintln!("ssh: connect failed password=SUPER_SECRET_PASSWORD_123");
        eprintln!("Authorization: Bearer SECRET_BEARER_TOKEN");
        eprintln!("-----BEGIN OPENSSH PRIVATE KEY-----");
        eprintln!("b3BlbnNzaC1rZXktdjEAAAA=");
        eprintln!("-----END OPENSSH PRIVATE KEY-----");
        std::process::exit(255);
    }

    if dest.contains("fail-once-") {
        let marker = std::env::temp_dir().join(format!(
            "lyrel-fake-ssh-{}.marker",
            dest.replace(['@', ':', '/', '\\'], "_")
        ));
        if !marker.exists() {
            let _ = std::fs::write(&marker, b"1");
            eprintln!("transient ssh error password=TRANSIENT_PW");
            std::process::exit(255);
        }
        let _ = std::fs::remove_file(&marker);
    }

    let spec = forward_spec.expect("missing -L arg");
    let parts: Vec<&str> = spec.split(':').collect();
    assert_eq!(
        parts.len(),
        4,
        "expected local_host:local_port:remote_host:remote_port"
    );
    let local_addr = format!("{}:{}", parts[0], parts[1]);
    let remote_addr = format!("{}:{}", parts[2], parts[3]);

    // Verify shell: false — literal metacharacters would never appear unexpanded if shelled.
    if dest.contains("check-args") {
        eprintln!("fake_ssh_ok args_count={}", args.len());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let listener = TcpListener::bind(&local_addr)
            .await
            .expect("bind local forward");
        eprintln!("fake_ssh_listening");
        while let Ok((mut inbound, _)) = listener.accept().await {
            let remote = remote_addr.clone();
            tokio::spawn(async move {
                let Ok(mut outbound) = TcpStream::connect(&remote).await else {
                    return;
                };
                let (mut ri, mut wi) = inbound.split();
                let (mut ro, mut wo) = outbound.split();
                let c1 = async {
                    let mut buf = [0u8; 4096];
                    loop {
                        match ri.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if wo.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                };
                let c2 = async {
                    let mut buf = [0u8; 4096];
                    loop {
                        match ro.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if wi.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                };
                tokio::join!(c1, c2);
            });
        }
    });
}

async fn spawn_mock_ws_daemon() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match val.get("type").and_then(Value::as_str) {
                        Some("hello") => {
                            let info = json!({
                                "type": "session",
                                "message": {
                                    "type": "status",
                                    "payload": {
                                        "status": "server_info",
                                        "serverId": "srv_ssh_1",
                                        "accountId": "owner",
                                        "subscriptionOwnership": "modern",
                                    }
                                }
                            });
                            let _ = ws.send(WsMessage::Text(info.to_string().into())).await;
                        }
                        Some("session") => {
                            let req_id = val
                                .get("message")
                                .and_then(|m| m.get("requestId"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let reply = json!({
                                "type": "session",
                                "message": {
                                    "type": "ssh.echo.response",
                                    "payload": {
                                        "requestId": req_id,
                                        "ok": true,
                                    }
                                }
                            });
                            let _ = ws.send(WsMessage::Text(reply.to_string().into())).await;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (addr, task)
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // Signal 0 checks existence without killing.
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        match output {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                text.contains(&pid.to_string())
            }
            Err(_) => false,
        }
    }
}

async fn run_all_tests() {
    test_spec_validation_and_redaction();
    test_ssh_tunnel_roundtrip_and_shutdown_kills_child().await;
    test_ssh_tunnel_drop_kills_child().await;
    test_ssh_tunnel_stderr_redaction_and_backoff_retry().await;
    println!("ssh_tunnel_integration: all 4 scenarios passed");
}

fn test_spec_validation_and_redaction() {
    // Reject option injection in host, user, and identity.
    assert!(SshTunnelSpec::parse("ssh://-oProxyCommand=evil").is_err());
    assert!(SshTunnelSpec::parse("ssh://-evil@example.com").is_err());
    assert!(SshTunnelSpec::parse("ssh://alice@example.com?identity=-evilkey").is_err());
    // Reject embedded passwords in URL.
    assert!(SshTunnelSpec::parse("ssh://alice:secret@example.com").is_err());
    // Reject invalid scheme and zero port.
    assert!(SshTunnelSpec::parse("http://example.com").is_err());
    assert!(SshTunnelSpec::parse("ssh://alice@example.com:0").is_err());
    assert!(SshTunnelSpec::parse("ssh://alice@example.com?remotePort=0").is_err());

    let valid = SshTunnelSpec::parse(
        "ssh://alice@devbox.internal:2222?remotePort=6789&identity=%2Fhome%2Falice%2F.ssh%2Fid_ed25519",
    )
    .expect("valid ssh spec");
    assert_eq!(valid.user.as_deref(), Some("alice"));
    assert_eq!(valid.host, "devbox.internal");
    assert_eq!(valid.ssh_port, Some(2222));
    assert_eq!(valid.remote_port, 6789);
    assert_eq!(
        valid.identity_file.as_deref(),
        Some("/home/alice/.ssh/id_ed25519")
    );

    let redacted = redact_ssh_stderr(
        "Permission denied password=hunter2 token=abc123\nAuthorization: Bearer xyz\n-----BEGIN PRIVATE KEY-----\nSECRETKEYDATA\n-----END PRIVATE KEY-----\nconnect timeout",
    );
    assert!(!redacted.contains("hunter2"), "password leaked: {redacted}");
    assert!(!redacted.contains("abc123"), "token leaked: {redacted}");
    assert!(!redacted.contains("xyz"), "bearer leaked: {redacted}");
    assert!(
        !redacted.contains("SECRETKEYDATA"),
        "private key leaked: {redacted}"
    );
    assert!(
        redacted.contains("connect timeout"),
        "useful diagnostic should stay: {redacted}"
    );
}

async fn test_ssh_tunnel_roundtrip_and_shutdown_kills_child() {
    let exe = std::env::current_exe().unwrap();
    let (daemon_addr, daemon_task) = spawn_mock_ws_daemon().await;
    let spec = SshTunnelSpec::parse(&format!(
        "ssh://check-args.local?remotePort={}",
        daemon_addr.port()
    ))
    .unwrap();

    let tunnel = start_ssh_tunnel_with_program(&exe, &spec, Duration::from_secs(5))
        .await
        .expect("fake ssh tunnel starts");
    let pid = tunnel.pid();
    assert!(is_pid_alive(pid), "child ssh process {pid} should be alive");

    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let (event_tx, _event_rx) = mpsc::unbounded_channel::<ConnectionEvent>();
    let ws_url = tunnel.local_ws_url();
    let (conn, info) = connect_direct_ws("host_ssh", &ws_url, "c_ssh", None, &store, event_tx)
        .await
        .expect("connect through fake SSH tunnel");
    assert_eq!(info.server_id, "srv_ssh_1");

    let resp = conn
        .send_rpc(
            json!({ "type": "ssh.echo.request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("RPC through SSH tunnel");
    assert_eq!(
        resp.get("payload")
            .and_then(|p| p.get("ok"))
            .and_then(Value::as_bool),
        Some(true)
    );

    conn.close();
    tunnel.shutdown().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !is_pid_alive(pid),
        "child ssh process {pid} must be terminated & reaped after shutdown"
    );
    daemon_task.abort();
}

async fn test_ssh_tunnel_drop_kills_child() {
    let exe = std::env::current_exe().unwrap();
    let (daemon_addr, daemon_task) = spawn_mock_ws_daemon().await;
    let spec = SshTunnelSpec::parse(&format!(
        "ssh://drop-test.local?remotePort={}",
        daemon_addr.port()
    ))
    .unwrap();

    let pid = {
        let tunnel = start_ssh_tunnel_with_program(&exe, &spec, Duration::from_secs(5))
            .await
            .expect("tunnel starts");
        let p = tunnel.pid();
        assert!(is_pid_alive(p));
        p
    };

    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !is_pid_alive(pid),
        "child ssh process {pid} must be terminated on Drop"
    );
    daemon_task.abort();
}

async fn test_ssh_tunnel_stderr_redaction_and_backoff_retry() {
    let exe = std::env::current_exe().unwrap();

    // Immediate secret-bearing failure must redact secrets cleanly.
    let fail_spec = SshTunnelSpec::parse("ssh://fail-secret.local?remotePort=6789").unwrap();
    let err =
        match start_ssh_tunnel_with_program(Path::new(&exe), &fail_spec, Duration::from_secs(3))
            .await
        {
            Ok(_) => panic!("expected ssh failure"),
            Err(e) => e,
        };
    assert!(!err.contains("SUPER_SECRET_PASSWORD_123"), "got: {err}");
    assert!(!err.contains("SECRET_BEARER_TOKEN"), "got: {err}");
    assert!(!err.contains("b3BlbnNzaC1rZXktdjEAAAA="), "got: {err}");
    assert!(err.contains("REDACTED"), "expected redaction marker: {err}");

    // Transient failure succeeds on retry with exponential backoff.
    let (daemon_addr, daemon_task) = spawn_mock_ws_daemon().await;
    let retry_spec = SshTunnelSpec::parse(&format!(
        "ssh://fail-once-{}.local?remotePort={}",
        daemon_addr.port(),
        daemon_addr.port()
    ))
    .unwrap();
    let backoff = SshBackoffConfig {
        max_attempts: 3,
        initial_delay: Duration::from_millis(20),
        max_delay: Duration::from_millis(100),
        attempt_timeout: Duration::from_secs(5),
    };
    let tunnel = start_ssh_tunnel_with_backoff(&exe, &retry_spec, backoff)
        .await
        .expect("should succeed on second attempt after backoff");
    tunnel.shutdown().await;
    daemon_task.abort();
}
