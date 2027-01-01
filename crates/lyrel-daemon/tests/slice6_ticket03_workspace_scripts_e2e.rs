//! Offline black-box contract tests for Slice 6 Ticket 03:
//! `lyrel.json` (fallback `paseo.json`) workspace scripts & long-running services,
//! `worktree.servicePorts` (`range` + `portScript`, `1..=65535`, mutex lock & TCP bind check),
//! `shell: false` execution via `ManagedProcessLedger` with env injection & bounded ring output,
//! `ScriptHealthMonitor` (`pending` / `healthy` / `unhealthy`, grace & consecutive failures),
//! deduplicated `script_status_update` broadcasts, all 6 workspace script Session RPCs,
//! `tunnel.manage` AND `workspace.write` permission gating, and automatic tunnel cleanup
//! on service stop or unexpected exit.

use std::fs;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::git_cli::{GitRunOptions, run_git_checked};
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::tunnels::{CloudflaredConfig, CloudflaredTunnelProvider, TunnelManager};
use lyrel_daemon::workspace_scripts::{HealthMonitorConfig, WorkspaceScriptManager};
use lyrel_daemon::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::tunnels::TunnelExposureState;
use lyrel_protocol::session::workspaces::{ScriptHealthState, ScriptKind, ScriptLifecycleState};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

const FAKE_SCRIPT_SRC: &str = r#"
use std::env;
use std::fs;
use std::io::{self, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

fn print_env() {
    for key in [
        "PORT",
        "LYREL_SERVICE_PORT",
        "LYREL_WORKSPACE_ID",
        "LYREL_WORKTREE_PATH",
        "LYREL_SCRIPT_NAME",
    ] {
        if let Ok(v) = env::var(key) {
            println!("ENV:{key}={v}");
        }
    }
    let _ = io::stdout().flush();
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("print_and_exit");
    match mode {
        "print_and_exit" => {
            print_env();
            eprintln!("STDERR:hello-from-script");
            let _ = io::stderr().flush();
            let code: i32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            std::process::exit(code);
        }
        "port_script" => {
            let preferred: Option<u16> = args.get(1).and_then(|s| s.parse().ok());
            if let Some(p) = preferred {
                println!("{p}");
            } else {
                let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
                println!("{}", l.local_addr().unwrap().port());
            }
        }
        "bad_port_script" => {
            println!("not-a-valid-port");
        }
        "noisy_output" => {
            let chunk = "X".repeat(1024);
            for i in 0..200 {
                println!("LINE-{i:04}:{chunk}");
            }
            let _ = io::stdout().flush();
            eprintln!("FINAL-STDERR-MARKER");
            let _ = io::stderr().flush();
        }
        "serve_tcp" => {
            print_env();
            let port: u16 = env::var("PORT")
                .expect("PORT env required")
                .parse()
                .expect("valid PORT");
            let stop_file = args.get(1).cloned().unwrap_or_default();
            let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind service port");
            listener.set_nonblocking(true).ok();
            println!("READY:{port}");
            let _ = io::stdout().flush();
            let mut listener_opt = Some(listener);
            loop {
                if !stop_file.is_empty() && fs::metadata(&stop_file).is_ok() {
                    listener_opt = None;
                }
                if let Some(ref l) = listener_opt {
                    let _ = l.accept();
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        "no_listen_stay_alive" => {
            print_env();
            let exit_flag = args.get(1).cloned().unwrap_or_default();
            loop {
                if !exit_flag.is_empty() && fs::metadata(&exit_flag).is_ok() {
                    std::process::exit(3);
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        "serve_until_flag_then_exit" => {
            print_env();
            let port: u16 = env::var("PORT")
                .expect("PORT env required")
                .parse()
                .expect("valid PORT");
            let flag = args.get(1).cloned().unwrap_or_default();
            let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind service port");
            listener.set_nonblocking(true).ok();
            println!("READY:{port}");
            let _ = io::stdout().flush();
            loop {
                let _ = listener.accept();
                if !flag.is_empty() && fs::metadata(&flag).is_ok() {
                    std::process::exit(7);
                }
                thread::sleep(Duration::from_millis(15));
            }
        }
        "sleep_forever" => {
            print_env();
            if let Some(pid_file) = args.get(1) {
                let _ = fs::write(pid_file, std::process::id().to_string());
            }
            thread::sleep(Duration::from_secs(60));
        }
        other => {
            eprintln!("unknown mode: {other}");
            std::process::exit(2);
        }
    }
}
"#;

const FAKE_CLOUDFLARED_SRC: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::thread;
use std::time::Duration;

fn log_line(path: &str, msg: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = env::var("FAKE_CF_LOG").unwrap_or_default();
    let pid_path = env::var("FAKE_CF_PID").unwrap_or_default();
    log_line(&log_path, &format!("ARGS:{}", args.join(" ")));

    if args.len() == 1 && args[0] == "--version" {
        println!("cloudflared version 2026.2.0 (fake)");
        return;
    }

    if !pid_path.is_empty() {
        let _ = fs::write(&pid_path, std::process::id().to_string());
    }
    eprintln!("INF | https://svc-quick-42.trycloudflare.com |");
    let _ = io::stderr().flush();
    thread::sleep(Duration::from_secs(60));
}
"#;

fn compile_fake_bin(dir: &Path, name: &str, src: &str) -> PathBuf {
    let src_path = dir.join(format!("{name}.rs"));
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let bin_path = dir.join(exe_name);
    fs::write(&src_path, src).expect("write fake binary source");
    let status = Command::new("rustc")
        .args(["--edition=2024", "-O", "-o"])
        .arg(&bin_path)
        .arg(&src_path)
        .status()
        .expect("invoke rustc");
    assert!(status.success(), "rustc failed compiling {name}");
    bin_path
}

fn quote_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    format!("\"{s}\"")
}

fn find_free_port_range(width: u16) -> (u16, u16) {
    // Allocate disjoint candidate bands outside Windows dynamic ephemeral ports (49152-65535)
    // so parallel tests and WS clients never collide with a reserved test range.
    static NEXT_BASE: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(23_100);
    let mut attempts = 0;
    loop {
        attempts += 1;
        assert!(attempts < 200, "failed to find free contiguous port range");
        let base = NEXT_BASE.fetch_add(width + 5, std::sync::atomic::Ordering::Relaxed);
        if base > 45_000 {
            NEXT_BASE.store(23_100, std::sync::atomic::Ordering::Relaxed);
            continue;
        }
        let mut listeners = Vec::new();
        let mut ok = true;
        for offset in 0..width {
            match TcpListener::bind(("127.0.0.1", base + offset)) {
                Ok(l) => listeners.push(l),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        drop(listeners);
        if ok {
            return (base, base + width - 1);
        }
    }
}

async fn setup_daemon(
    temp: &TempDir,
    health_cfg: HealthMonitorConfig,
    cf_bin: Option<(PathBuf, Vec<(String, String)>)>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&temp.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(temp.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        temp.path().to_path_buf(),
        "srv_slice6_t03".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let active_sessions = Arc::new(ActiveSessionRegistry::new());
    let delivery = Arc::new(SessionDelivery::new());
    let mut state = SharedDaemonState::initialize(
        db,
        access,
        active_sessions,
        delivery,
        temp.path().to_path_buf(),
    )
    .unwrap();

    if let Some((bin_path, extra_env)) = cf_bin {
        let cf = Arc::new(CloudflaredTunnelProvider::new(
            CloudflaredConfig {
                binary_path: bin_path.to_string_lossy().into_owned(),
                probe_timeout: Duration::from_secs(5),
                ready_timeout: Duration::from_secs(5),
                force_kill_delay: Duration::from_secs(1),
                extra_env,
            },
            Arc::clone(&state.managed_processes),
        ));
        let tunnels = Arc::new(TunnelManager::with_providers(
            Arc::clone(&state.managed_processes),
            vec![cf],
        ));
        state = state.with_tunnels(tunnels);
    }

    let ws_scripts = Arc::new(WorkspaceScriptManager::new(
        Arc::clone(&state.workspaces),
        Arc::clone(&state.managed_processes),
        Arc::clone(&state.tunnels),
        health_cfg,
    ));
    state = state.with_workspace_scripts(ws_scripts);
    let state = Arc::new(state);

    let config = HttpServerConfig {
        server_id: "srv_slice6_t03".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: Default::default(),
        allowed_origins: Default::default(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server = DaemonHttpServer::bind(
        "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
        Arc::clone(&state),
        config,
    )
    .await
    .unwrap();
    (server, state)
}

async fn connect_open_ws(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let env = read_json(&mut ws).await;
    assert_eq!(env["type"], "session");
    assert_eq!(env["message"]["payload"]["status"], "server_info");
    (ws, env["message"].clone())
}

async fn connect_with_perms(
    addr: SocketAddr,
    perms: Vec<DaemonPermission>,
    label: &str,
) -> (WsStream, Value) {
    let (mut owner_ws, _) = connect_open_ws(addr, &format!("owner_for_{label}")).await;
    owner_ws
        .send(Message::Text(
            json!({
                "type": "session",
                "message": {
                    "type": "access.invitation.create.request",
                    "requestId": format!("inv-{label}"),
                    "targetKind": "new_account",
                    "targetLabel": label,
                    "targetPermissions": perms,
                    "expiresInMs": 60_000,
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let inv = read_until_type(&mut owner_ws, "access.invitation.create.response").await;
    let tok = inv["payload"]["token"].as_str().unwrap().to_owned();
    let _ = owner_ws.close(None).await;

    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).unwrap();
    let pub_b64 = ed25519_public_key_b64(&seed);
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": format!("cli_{label}"),
        "clientType": "browser",
        "invite": tok,
        "device": {
            "alg": "ed25519",
            "publicKeyB64": pub_b64,
            "label": label
        },
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let challenge = read_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().unwrap();
    let server_id = challenge["serverId"].as_str().unwrap();
    let daemon_pk = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig = sign_device_auth(&seed, server_id, daemon_pk, nonce);
    ws.send(Message::Text(
        json!({
            "type": "hello.proof",
            "alg": "ed25519",
            "signatureB64": sig
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let env = read_json(&mut ws).await;
    assert_eq!(env["type"], "session");
    assert_eq!(env["message"]["payload"]["status"], "server_info");
    (ws, env["message"].clone())
}

async fn send_rpc(ws: &mut WsStream, msg: Value) {
    ws.send(Message::Text(
        json!({ "type": "session", "message": msg })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
}

async fn read_json(ws: &mut WsStream) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for WS frame")
            .expect("WS closed unexpectedly")
            .expect("WS read error");
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).expect("valid JSON frame");
        }
    }
}

async fn read_until_type(ws: &mut WsStream, expected_type: &str) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for WS message type")
            .expect("WS stream ended")
            .expect("WS error");
        if let Message::Text(text) = frame {
            let env: Value = serde_json::from_str(&text).expect("valid JSON");
            if env["type"] == "session" && env["message"]["type"] == expected_type {
                return env["message"].clone();
            }
        }
    }
}

async fn read_until_script_update<F>(ws: &mut WsStream, mut pred: F) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for script_status_update")
            .expect("WS stream ended")
            .expect("WS error");
        if let Message::Text(text) = frame {
            let env: Value = serde_json::from_str(&text).expect("valid JSON");
            if env["type"] == "session" && env["message"]["type"] == "script_status_update" {
                let payload = &env["message"]["payload"];
                if pred(payload) {
                    return payload.clone();
                }
            }
        }
    }
}

fn find_script<'a>(scripts: &'a [Value], name: &str) -> &'a Value {
    scripts
        .iter()
        .find(|s| s["name"] == name)
        .unwrap_or_else(|| panic!("script '{name}' not found in {scripts:?}"))
}

#[tokio::test]
async fn config_parsing_fallback_service_ports_and_server_features() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_script_cfg", FAKE_SCRIPT_SRC);
    let (range_start, range_end) = find_free_port_range(3);

    // Occupy the first port in the range so allocator must skip it.
    let occupied = TcpListener::bind(("127.0.0.1", range_start)).unwrap();

    // Workspace 1: lyrel.json with valid script, two services, and malformed entry.
    let ws1_dir = temp.path().join("repo-lyrel");
    fs::create_dir_all(&ws1_dir).unwrap();
    let lyrel_cfg = json!({
        "worktree": {
            "servicePorts": {
                "range": format!("{range_start}-{range_end}")
            }
        },
        "scripts": {
            "build": {
                "command": format!("{} print_and_exit 0", quote_path(&bin))
            },
            "api": {
                "type": "service",
                "command": format!("{} sleep_forever", quote_path(&bin))
            },
            "web": {
                "type": "service",
                "command": format!("{} sleep_forever", quote_path(&bin))
            },
            "broken_entry": "not-an-object",
            "missing_cmd": {
                "type": "service"
            },
            "bad_port": {
                "type": "service",
                "command": format!("{} sleep_forever", quote_path(&bin)),
                "port": 99999
            }
        }
    });
    fs::write(
        ws1_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&lyrel_cfg).unwrap(),
    )
    .unwrap();

    // Workspace 2: legacy paseo.json fallback with portScript.
    let ws2_dir = temp.path().join("repo-paseo");
    fs::create_dir_all(&ws2_dir).unwrap();
    let (explicit_port, _) = find_free_port_range(1);
    let paseo_cfg = json!({
        "worktree": {
            "servicePorts": {
                "portScript": format!("{} port_script {explicit_port}", quote_path(&bin))
            }
        },
        "scripts": {
            "worker": {
                "type": "service",
                "command": format!("{} sleep_forever", quote_path(&bin))
            }
        }
    });
    fs::write(
        ws2_dir.join("paseo.json"),
        serde_json::to_string_pretty(&paseo_cfg).unwrap(),
    )
    .unwrap();

    let (server, state) = setup_daemon(&temp, HealthMonitorConfig::default(), None).await;
    let ws1 = state
        .workspaces
        .create_directory_workspace(None, &ws1_dir, Some("lyrel-ws".into()), false, false)
        .unwrap();
    let ws2 = state
        .workspaces
        .create_directory_workspace(None, &ws2_dir, Some("paseo-ws".into()), false, false)
        .unwrap();

    let (mut ws, server_info) = connect_open_ws(server.local_addr(), "cfg-client").await;
    assert_eq!(
        server_info["payload"]["features"]["workspaceScriptManagement"],
        json!(true)
    );
    assert_eq!(
        server_info["payload"]["features"]["workspaceScriptTunnels"],
        json!(true)
    );

    // List scripts from lyrel.json: malformed entries must not block valid ones.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.list.request",
            "workspaceId": ws1.workspace_id,
            "requestId": "list-1"
        }),
    )
    .await;
    let list1 = read_until_type(&mut ws, "workspace.script.list.response").await;
    let scripts1 = list1["payload"]["scripts"].as_array().unwrap();
    assert_eq!(
        find_script(scripts1, "build")["type"],
        serde_json::to_value(ScriptKind::Script).unwrap()
    );
    assert_eq!(
        find_script(scripts1, "api")["type"],
        serde_json::to_value(ScriptKind::Service).unwrap()
    );
    assert_eq!(
        find_script(scripts1, "web")["type"],
        serde_json::to_value(ScriptKind::Service).unwrap()
    );
    assert_eq!(
        find_script(scripts1, "api")["status"],
        serde_json::to_value(ScriptLifecycleState::Stopped).unwrap()
    );
    assert!(
        !state
            .workspace_scripts
            .list_warnings(&ws1.workspace_id)
            .is_empty(),
        "expected readable warnings for malformed script entries"
    );

    // Start both services concurrently: mutex lock + TCP bind check must assign distinct free ports
    // and skip `range_start` which is already occupied.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws1.workspace_id,
            "scriptName": "api",
            "requestId": "start-api"
        }),
    )
    .await;
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws1.workspace_id,
            "scriptName": "web",
            "requestId": "start-web"
        }),
    )
    .await;
    let r1 = read_until_type(&mut ws, "workspace.script.start.response").await;
    let r2 = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(r1["payload"]["ok"], json!(true), "{r1:?}");
    assert_eq!(r2["payload"]["ok"], json!(true), "{r2:?}");
    let p1 = r1["payload"]["script"]["port"].as_u64().unwrap() as u16;
    let p2 = r2["payload"]["script"]["port"].as_u64().unwrap() as u16;
    assert_ne!(p1, range_start, "must skip occupied port");
    assert_ne!(p2, range_start, "must skip occupied port");
    assert_ne!(p1, p2, "concurrent services must receive distinct ports");
    assert!((range_start..=range_end).contains(&p1));
    assert!((range_start..=range_end).contains(&p2));
    drop(occupied);

    // Verify paseo.json fallback + portScript allocation.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws2.workspace_id,
            "scriptName": "worker",
            "requestId": "start-worker"
        }),
    )
    .await;
    let rw = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(rw["payload"]["ok"], json!(true), "{rw:?}");
    assert_eq!(
        rw["payload"]["script"]["port"].as_u64(),
        Some(u64::from(explicit_port)),
        "unexpected start-worker response: {rw:?}; warnings={:?}",
        state.workspace_scripts.list_warnings(&ws2.workspace_id)
    );

    server.shutdown().await;
}

#[tokio::test]
async fn script_execution_env_injection_ledger_and_bounded_output() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_script_exec", FAKE_SCRIPT_SRC);
    let pid_file = temp.path().join("svc.pid");
    let (range_start, range_end) = find_free_port_range(2);

    let ws_dir = temp.path().join("repo-exec");
    fs::create_dir_all(&ws_dir).unwrap();
    let cfg = json!({
        "worktree": { "servicePorts": { "range": format!("{range_start}-{range_end}") } },
        "scripts": {
            "hello": {
                "command": format!("{} print_and_exit 0", quote_path(&bin))
            },
            "noisy": {
                "command": format!("{} noisy_output", quote_path(&bin))
            },
            "sleeper": {
                "type": "service",
                "command": format!("{} sleep_forever {}", quote_path(&bin), quote_path(&pid_file))
            }
        }
    });
    fs::write(
        ws_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let (server, state) = setup_daemon(&temp, HealthMonitorConfig::default(), None).await;
    let ws_rec = state
        .workspaces
        .create_directory_workspace(None, &ws_dir, Some("exec-ws".into()), false, false)
        .unwrap();
    let (mut ws, _) = connect_open_ws(server.local_addr(), "exec-client").await;

    // Trigger finite script via legacy alias `start_workspace_script_request`.
    send_rpc(
        &mut ws,
        json!({
            "type": "start_workspace_script_request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "hello",
            "requestId": "start-hello"
        }),
    )
    .await;
    let start_resp = read_until_type(&mut ws, "start_workspace_script_response").await;
    assert_eq!(start_resp["payload"]["ok"], json!(true), "{start_resp:?}");

    // Wait for finite script to reach `exited` via script_status_update.
    let exited_payload = read_until_script_update(&mut ws, |p| {
        p["workspaceId"] == ws_rec.workspace_id
            && p["scripts"].as_array().is_some_and(|arr| {
                arr.iter().any(|s| {
                    s["name"] == "hello"
                        && s["status"]
                            == serde_json::to_value(ScriptLifecycleState::Exited).unwrap()
                })
            })
    })
    .await;
    let hello_entry = find_script(exited_payload["scripts"].as_array().unwrap(), "hello");
    assert_eq!(hello_entry["exitCode"], json!(0));

    let out_text = state
        .workspace_scripts
        .output_text(&ws_rec.workspace_id, "hello");
    assert!(
        out_text.contains(&format!("ENV:LYREL_WORKSPACE_ID={}", ws_rec.workspace_id)),
        "output missing workspace id env: {out_text}"
    );
    assert!(
        out_text.contains("ENV:LYREL_WORKTREE_PATH="),
        "output missing worktree path env: {out_text}"
    );
    assert!(
        out_text.contains("STDERR:hello-from-script"),
        "output missing stderr capture: {out_text}"
    );

    // Run noisy script and confirm output ring buffer stays bounded while preserving latest lines.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "noisy",
            "requestId": "start-noisy"
        }),
    )
    .await;
    let _ = read_until_type(&mut ws, "workspace.script.start.response").await;
    let _ = read_until_script_update(&mut ws, |p| {
        p["scripts"].as_array().is_some_and(|arr| {
            arr.iter().any(|s| {
                s["name"] == "noisy"
                    && s["status"] == serde_json::to_value(ScriptLifecycleState::Exited).unwrap()
            })
        })
    })
    .await;
    let snap = state
        .workspace_scripts
        .output_snapshot(&ws_rec.workspace_id, "noisy");
    assert!(snap.truncated, "ring buffer must mark truncation");
    assert!(
        snap.text.len() <= snap.max_bytes,
        "ring buffer must stay within max_bytes ({} > {})",
        snap.text.len(),
        snap.max_bytes
    );
    assert!(
        snap.text.contains("FINAL-STDERR-MARKER"),
        "ring buffer must retain newest output"
    );

    // Start long-running service and verify ManagedProcessLedger registration + removal on stop.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "sleeper",
            "requestId": "start-sleeper"
        }),
    )
    .await;
    let sr = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(sr["payload"]["ok"], json!(true), "{sr:?}");
    let svc_pid = sr["payload"]["script"]["port"].as_u64().unwrap();
    assert!(svc_pid > 0);
    let os_pid = sr["payload"]["script"]["pid"].as_u64().unwrap() as u32;
    assert!(
        state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.pid == os_pid && r.owner.provider == "workspace-script"),
        "service PID {os_pid} must be registered in ManagedProcessLedger"
    );

    // Stop service via RPC.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.stop.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "sleeper",
            "requestId": "stop-sleeper"
        }),
    )
    .await;
    let stop_resp = read_until_type(&mut ws, "workspace.script.stop.response").await;
    assert_eq!(stop_resp["payload"]["ok"], json!(true), "{stop_resp:?}");
    assert_eq!(
        stop_resp["payload"]["script"]["status"],
        serde_json::to_value(ScriptLifecycleState::Stopped).unwrap()
    );
    assert!(
        !state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.pid == os_pid),
        "stopped service PID {os_pid} must be removed from ManagedProcessLedger"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn health_monitor_transitions_grace_and_deduplication() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_script_health", FAKE_SCRIPT_SRC);
    let stop_listen_flag = temp.path().join("stop_listening");
    let (range_start, range_end) = find_free_port_range(2);

    let ws_dir = temp.path().join("repo-health");
    fs::create_dir_all(&ws_dir).unwrap();
    let cfg = json!({
        "worktree": { "servicePorts": { "range": format!("{range_start}-{range_end}") } },
        "scripts": {
            "healthy_then_down": {
                "type": "service",
                "command": format!(
                    "{} serve_tcp {}",
                    quote_path(&bin),
                    quote_path(&stop_listen_flag)
                )
            },
            "never_listens": {
                "type": "service",
                "command": format!("{} no_listen_stay_alive", quote_path(&bin))
            },
            "finite": {
                "command": format!("{} print_and_exit 0", quote_path(&bin))
            }
        }
    });
    fs::write(
        ws_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    // Fast deterministic intervals for testing (production defaults are 3000/500/5000/2).
    let fast_health = HealthMonitorConfig {
        poll_interval: Duration::from_millis(40),
        probe_timeout: Duration::from_millis(80),
        startup_grace: Duration::from_millis(120),
        failure_threshold: 2,
    };
    let (server, state) = setup_daemon(&temp, fast_health, None).await;
    let ws_rec = state
        .workspaces
        .create_directory_workspace(None, &ws_dir, Some("health-ws".into()), false, false)
        .unwrap();
    let (mut ws, _) = connect_open_ws(server.local_addr(), "health-client").await;

    // 1. Start `healthy_then_down`: begins `pending`, then becomes `healthy`.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "healthy_then_down",
            "requestId": "start-h"
        }),
    )
    .await;
    let start_h = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(start_h["payload"]["ok"], json!(true), "{start_h:?}");
    assert_eq!(
        start_h["payload"]["script"]["health"],
        serde_json::to_value(ScriptHealthState::Pending).unwrap()
    );

    let _ = read_until_script_update(&mut ws, |p| {
        p["scripts"].as_array().is_some_and(|arr| {
            arr.iter().any(|s| {
                s["name"] == "healthy_then_down"
                    && s["health"] == serde_json::to_value(ScriptHealthState::Healthy).unwrap()
            })
        })
    })
    .await;

    // Drop listener without killing process: after 2 consecutive probe failures -> `unhealthy`.
    fs::write(&stop_listen_flag, "1").unwrap();
    let _ = read_until_script_update(&mut ws, |p| {
        p["scripts"].as_array().is_some_and(|arr| {
            arr.iter().any(|s| {
                s["name"] == "healthy_then_down"
                    && s["health"] == serde_json::to_value(ScriptHealthState::Unhealthy).unwrap()
            })
        })
    })
    .await;

    // 2. Start `never_listens`: stays `pending` during startup grace, then transitions `unhealthy`.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "never_listens",
            "requestId": "start-nl"
        }),
    )
    .await;
    let start_nl = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(start_nl["payload"]["ok"], json!(true), "{start_nl:?}");
    assert_eq!(
        start_nl["payload"]["script"]["health"],
        serde_json::to_value(ScriptHealthState::Pending).unwrap(),
        "{start_nl:?}"
    );
    let _ = read_until_script_update(&mut ws, |p| {
        p["scripts"].as_array().is_some_and(|arr| {
            arr.iter().any(|s| {
                s["name"] == "never_listens"
                    && s["health"] == serde_json::to_value(ScriptHealthState::Unhealthy).unwrap()
            })
        })
    })
    .await;

    // 3. Finite script never gets a health state.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.list.request",
            "workspaceId": ws_rec.workspace_id,
            "requestId": "list-h"
        }),
    )
    .await;
    let list_h = read_until_type(&mut ws, "workspace.script.list.response").await;
    let finite_entry = find_script(list_h["payload"]["scripts"].as_array().unwrap(), "finite");
    assert!(
        finite_entry.get("health").is_none() || finite_entry["health"].is_null(),
        "finite script must not be health-probed: {finite_entry:?}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn service_tunnels_enforce_dual_permissions_and_auto_close_on_stop_and_exit() {
    let temp = TempDir::new().unwrap();
    let script_bin = compile_fake_bin(temp.path(), "fake_script_tun", FAKE_SCRIPT_SRC);
    let cf_bin = compile_fake_bin(temp.path(), "fake_cf_svc", FAKE_CLOUDFLARED_SRC);
    let cf_log = temp.path().join("cf.log");
    let cf_pid = temp.path().join("cf.pid");
    let crash_flag = temp.path().join("exit_now");
    let (range_start, range_end) = find_free_port_range(2);

    let ws_dir = temp.path().join("repo-tunnel");
    fs::create_dir_all(&ws_dir).unwrap();
    let cfg = json!({
        "worktree": { "servicePorts": { "range": format!("{range_start}-{range_end}") } },
        "scripts": {
            "app": {
                "type": "service",
                "command": format!(
                    "{} serve_until_flag_then_exit {}",
                    quote_path(&script_bin),
                    quote_path(&crash_flag)
                )
            }
        }
    });
    fs::write(
        ws_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let cf_env = vec![
        (
            "FAKE_CF_LOG".to_owned(),
            cf_log.to_string_lossy().into_owned(),
        ),
        (
            "FAKE_CF_PID".to_owned(),
            cf_pid.to_string_lossy().into_owned(),
        ),
    ];
    let (server, state) = setup_daemon(
        &temp,
        HealthMonitorConfig {
            poll_interval: Duration::from_millis(50),
            probe_timeout: Duration::from_millis(80),
            startup_grace: Duration::from_millis(100),
            failure_threshold: 2,
        },
        Some((cf_bin, cf_env)),
    )
    .await;
    let ws_rec = state
        .workspaces
        .create_directory_workspace(None, &ws_dir, Some("tun-ws".into()), false, false)
        .unwrap();

    // Start service with owner WS.
    let (mut owner_ws, _) = connect_open_ws(server.local_addr(), "owner").await;
    send_rpc(
        &mut owner_ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "requestId": "start-app"
        }),
    )
    .await;
    let start_app = read_until_type(&mut owner_ws, "workspace.script.start.response").await;
    assert_eq!(start_app["payload"]["ok"], json!(true), "{start_app:?}");
    let app_port = start_app["payload"]["script"]["port"].as_u64().unwrap() as u16;

    // Permission check 1: TunnelManage WITHOUT WorkspaceWrite -> DENIED.
    let (mut tun_only_ws, _) = connect_with_perms(
        server.local_addr(),
        vec![
            DaemonPermission::WorkspaceRead,
            DaemonPermission::TunnelManage,
        ],
        "tun-only",
    )
    .await;
    send_rpc(
        &mut tun_only_ws,
        json!({
            "type": "workspace.script.tunnel.open.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "providerId": "cloudflared",
            "requestId": "deny-tun-only"
        }),
    )
    .await;
    let deny1 = read_until_type(&mut tun_only_ws, "rpc_error").await;
    assert_eq!(deny1["payload"]["code"], json!("permission_denied"));

    // Permission check 2: WorkspaceWrite WITHOUT TunnelManage -> DENIED.
    let (mut write_only_ws, _) = connect_with_perms(
        server.local_addr(),
        vec![
            DaemonPermission::WorkspaceRead,
            DaemonPermission::WorkspaceWrite,
        ],
        "write-only",
    )
    .await;
    send_rpc(
        &mut write_only_ws,
        json!({
            "type": "workspace.script.tunnel.open.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "providerId": "cloudflared",
            "requestId": "deny-write-only"
        }),
    )
    .await;
    let deny2 = read_until_type(&mut write_only_ws, "rpc_error").await;
    assert_eq!(deny2["payload"]["code"], json!("permission_denied"));

    // Permission check 3: BOTH TunnelManage AND WorkspaceWrite -> ALLOWED.
    let (mut dual_ws, _) = connect_with_perms(
        server.local_addr(),
        vec![
            DaemonPermission::WorkspaceRead,
            DaemonPermission::WorkspaceWrite,
            DaemonPermission::TunnelManage,
        ],
        "dual-perm",
    )
    .await;
    send_rpc(
        &mut dual_ws,
        json!({
            "type": "workspace.script.tunnel.open.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "providerId": "cloudflared",
            "requestId": "open-ok"
        }),
    )
    .await;
    let open_ok = read_until_type(&mut dual_ws, "workspace.script.tunnel.open.response").await;
    assert_eq!(open_ok["payload"]["ok"], json!(true), "{open_ok:?}");
    let exp_id = open_ok["payload"]["tunnel"]["exposureId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        open_ok["payload"]["tunnel"]["url"],
        json!("https://svc-quick-42.trycloudflare.com")
    );
    let logged = fs::read_to_string(&cf_log).unwrap();
    assert!(
        logged.contains(&format!("http://127.0.0.1:{app_port}")),
        "tunnel must target 127.0.0.1:{app_port}, got: {logged}"
    );

    // Explicit close via RPC.
    send_rpc(
        &mut dual_ws,
        json!({
            "type": "workspace.script.tunnel.close.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "requestId": "close-ok"
        }),
    )
    .await;
    let close_ok = read_until_type(&mut dual_ws, "workspace.script.tunnel.close.response").await;
    assert_eq!(close_ok["payload"]["ok"], json!(true), "{close_ok:?}");
    let closed_exp = state
        .tunnels
        .list_exposures()
        .into_iter()
        .find(|e| e.id == exp_id)
        .unwrap();
    assert_eq!(closed_exp.state, TunnelExposureState::Closed);

    // Re-open tunnel, then STOP the service -> tunnel must automatically close!
    send_rpc(
        &mut dual_ws,
        json!({
            "type": "workspace.script.tunnel.open.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "providerId": "cloudflared",
            "requestId": "reopen-1"
        }),
    )
    .await;
    let reopen1 = read_until_type(&mut dual_ws, "workspace.script.tunnel.open.response").await;
    let exp_id_2 = reopen1["payload"]["tunnel"]["exposureId"]
        .as_str()
        .unwrap()
        .to_owned();

    send_rpc(
        &mut owner_ws,
        json!({
            "type": "workspace.script.stop.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "requestId": "stop-app-closes-tun"
        }),
    )
    .await;
    let _ = read_until_type(&mut owner_ws, "workspace.script.stop.response").await;
    let after_stop = state
        .tunnels
        .list_exposures()
        .into_iter()
        .find(|e| e.id == exp_id_2)
        .unwrap();
    assert_eq!(
        after_stop.state,
        TunnelExposureState::Closed,
        "stopping service must auto-close its tunnel exposure"
    );

    // Restart service, open tunnel, then trigger unexpected process EXIT -> tunnel must auto-close!
    send_rpc(
        &mut owner_ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "requestId": "restart-app"
        }),
    )
    .await;
    let _ = read_until_type(&mut owner_ws, "workspace.script.start.response").await;
    send_rpc(
        &mut dual_ws,
        json!({
            "type": "workspace.script.tunnel.open.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "app",
            "providerId": "cloudflared",
            "requestId": "reopen-2"
        }),
    )
    .await;
    let reopen2 = read_until_type(&mut dual_ws, "workspace.script.tunnel.open.response").await;
    let exp_id_3 = reopen2["payload"]["tunnel"]["exposureId"]
        .as_str()
        .unwrap()
        .to_owned();

    fs::write(&crash_flag, "1").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let exp = state
            .tunnels
            .list_exposures()
            .into_iter()
            .find(|e| e.id == exp_id_3)
            .unwrap();
        if exp.state == TunnelExposureState::Closed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "tunnel must auto-close after unexpected service exit (got {:?})",
            exp.state
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    server.shutdown().await;
}

#[tokio::test]
async fn script_output_rpc_failed_exit_and_archive_cleanup() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_script_out_arch", FAKE_SCRIPT_SRC);
    let (range_start, range_end) = find_free_port_range(2);

    let ws_dir = temp.path().join("repo-output-archive");
    fs::create_dir_all(&ws_dir).unwrap();
    let mut scripts_json = serde_json::Map::new();
    scripts_json.insert(
        "fail_cmd".to_owned(),
        json!({
            "command": format!("{} print_and_exit 42", quote_path(&bin))
        }),
    );
    scripts_json.insert(
        "empty_cmd".to_owned(),
        json!({
            "command": "   "
        }),
    );
    scripts_json.insert(
        "svc".to_owned(),
        json!({
            "type": "service",
            "command": format!("{} serve_tcp", quote_path(&bin))
        }),
    );
    #[cfg(windows)]
    {
        fs::write(
            ws_dir.join("hello.cmd"),
            "@echo off\r\necho WIN_CMD_OUTPUT\r\n",
        )
        .unwrap();
        scripts_json.insert(
            "win_cmd".to_owned(),
            json!({
                "command": "./hello"
            }),
        );
    }

    let cfg = json!({
        "worktree": { "servicePorts": { "range": format!("{range_start}-{range_end}") } },
        "scripts": scripts_json
    });
    fs::write(
        ws_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let (server, state) = setup_daemon(&temp, HealthMonitorConfig::default(), None).await;
    let ws_rec = state
        .workspaces
        .create_directory_workspace(None, &ws_dir, Some("out-arch-ws".into()), false, false)
        .unwrap();
    let (mut ws, _) = connect_open_ws(server.local_addr(), "out-arch-client").await;

    // 1. Failing finite script reports status=failed, exitCode=42, error message, and live output via RPC.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "fail_cmd",
            "requestId": "start-fail"
        }),
    )
    .await;
    let start_fail = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(start_fail["payload"]["ok"], json!(true), "{start_fail:?}");

    let fail_update = read_until_script_update(&mut ws, |p| {
        p["workspaceId"] == ws_rec.workspace_id
            && p["scripts"].as_array().is_some_and(|arr| {
                arr.iter().any(|s| {
                    s["name"] == "fail_cmd"
                        && s["status"]
                            == serde_json::to_value(ScriptLifecycleState::Failed).unwrap()
                })
            })
    })
    .await;
    let fail_entry = find_script(fail_update["scripts"].as_array().unwrap(), "fail_cmd");
    assert_eq!(fail_entry["exitCode"], json!(42));
    assert!(
        fail_entry["error"]
            .as_str()
            .is_some_and(|e| e.contains("42")),
        "{fail_entry:?}"
    );

    // Query output via both `workspace.script.output.request` and `lyrel.script.output.request`.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.output.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "fail_cmd",
            "requestId": "out-ws-1"
        }),
    )
    .await;
    let out1 = read_until_type(&mut ws, "workspace.script.output.response").await;
    assert_eq!(out1["payload"]["ok"], json!(true), "{out1:?}");
    assert!(
        out1["payload"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("STDERR:hello-from-script") && t.contains("ENV:LYREL_SCRIPT_NAME=fail_cmd")),
        "{out1:?}"
    );

    send_rpc(
        &mut ws,
        json!({
            "type": "lyrel.script.output.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "fail_cmd",
            "requestId": "out-lyrel-1"
        }),
    )
    .await;
    let out2 = read_until_type(&mut ws, "lyrel.script.output.response").await;
    assert_eq!(out2["payload"]["ok"], json!(true), "{out2:?}");
    assert_eq!(out2["payload"]["text"], out1["payload"]["text"]);

    // Empty command was rejected with warning and is not runnable.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "empty_cmd",
            "requestId": "start-empty"
        }),
    )
    .await;
    let empty_resp = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(empty_resp["payload"]["ok"], json!(false), "{empty_resp:?}");

    // 2. Windows `.cmd` execution via `shell: false` PATHEXT resolution.
    #[cfg(windows)]
    {
        send_rpc(
            &mut ws,
            json!({
                "type": "workspace.script.start.request",
                "workspaceId": ws_rec.workspace_id,
                "scriptName": "win_cmd",
                "requestId": "start-win-cmd"
            }),
        )
        .await;
        let win_start = read_until_type(&mut ws, "workspace.script.start.response").await;
        assert_eq!(win_start["payload"]["ok"], json!(true), "{win_start:?}");
        let _ = read_until_script_update(&mut ws, |p| {
            p["scripts"].as_array().is_some_and(|arr| {
                arr.iter().any(|s| {
                    s["name"] == "win_cmd"
                        && s["status"]
                            == serde_json::to_value(ScriptLifecycleState::Exited).unwrap()
                })
            })
        })
        .await;
        send_rpc(
            &mut ws,
            json!({
                "type": "workspace.script.output.request",
                "workspaceId": ws_rec.workspace_id,
                "scriptName": "win_cmd",
                "requestId": "out-win-cmd"
            }),
        )
        .await;
        let win_out = read_until_type(&mut ws, "workspace.script.output.response").await;
        assert!(
            win_out["payload"]["text"]
                .as_str()
                .is_some_and(|t| t.contains("WIN_CMD_OUTPUT")),
            "{win_out:?}"
        );
    }

    // 3. Start service, then archive workspace -> running service stops, port & ledger released!
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_rec.workspace_id,
            "scriptName": "svc",
            "requestId": "start-svc-before-arch"
        }),
    )
    .await;
    let svc_resp = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(svc_resp["payload"]["ok"], json!(true), "{svc_resp:?}");
    let svc_port = svc_resp["payload"]["script"]["port"].as_u64().unwrap() as u16;
    let svc_pid = svc_resp["payload"]["script"]["pid"].as_u64().unwrap() as u32;

    send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "workspaceId": ws_rec.workspace_id,
            "force": true,
            "requestId": "arch-1"
        }),
    )
    .await;
    let arch_resp = read_until_type(&mut ws, "archive_workspace_response").await;
    assert!(
        arch_resp["payload"]["workspace"]["archivedAt"].is_string(),
        "{arch_resp:?}"
    );
    assert!(
        !state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.pid == svc_pid),
        "archived workspace must remove running service PID {svc_pid} from ledger"
    );
    // Released port must be bindable again.
    let rebind = TcpListener::bind(("127.0.0.1", svc_port));
    assert!(
        rebind.is_ok(),
        "archived service port {svc_port} should be released: {rebind:?}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn subscribe_output_events_streams_chunks_and_stop_all_for_workspace_stops_removed_script() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_script_stream_stopall", FAKE_SCRIPT_SRC);
    let (range_start, range_end) = find_free_port_range(2);

    let ws_dir = temp.path().join("repo-stream-stopall");
    fs::create_dir_all(&ws_dir).unwrap();
    let cfg = json!({
        "worktree": { "servicePorts": { "range": format!("{range_start}-{range_end}") } },
        "scripts": {
            "svc": {
                "type": "service",
                "command": format!("{} serve_tcp", quote_path(&bin))
            }
        }
    });
    fs::write(
        ws_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let (server, state) = setup_daemon(&temp, HealthMonitorConfig::default(), None).await;
    let ws_rec = state
        .workspaces
        .create_directory_workspace(None, &ws_dir, Some("stream-ws".into()), false, false)
        .unwrap();

    let mut out_rx = state.workspace_scripts.subscribe_output_events();
    let started = state
        .workspace_scripts
        .start_script(&ws_rec.workspace_id, "svc")
        .await
        .expect("start svc");
    let svc_port = started.port.expect("allocated port");
    let svc_pid = started.pid.expect("pid");

    // 1. Verify live ScriptOutputUpdatePayload arrives via subscribe_output_events().
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut saw_ready = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), out_rx.recv()).await {
            Ok(Ok(ev)) => {
                if ev.workspace_id == ws_rec.workspace_id
                    && ev.script_name == "svc"
                    && ev.text.contains(&format!("READY:{svc_port}"))
                {
                    assert!(!ev.chunk.is_empty());
                    saw_ready = true;
                    break;
                }
            }
            Ok(Err(_)) => continue,
            Err(_) => continue,
        }
    }
    assert!(saw_ready, "expected live ScriptOutputUpdatePayload with READY:{svc_port}");

    // 2. Delete script definition from lyrel.json while running, then call stop_all_for_workspace.
    fs::write(ws_dir.join("lyrel.json"), "{}").unwrap();
    state
        .workspace_scripts
        .stop_all_for_workspace(&ws_rec.workspace_id)
        .await;

    assert!(
        !state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.pid == svc_pid),
        "stop_all_for_workspace must clean up ledger PID {svc_pid} even after lyrel.json removal"
    );
    assert!(
        TcpListener::bind(("127.0.0.1", svc_port)).is_ok(),
        "stop_all_for_workspace must release port {svc_port}"
    );

    server.shutdown().await;
}

async fn read_until_script_output_update<F>(ws: &mut WsStream, mut pred: F) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for lyrel.script.output.update")
            .expect("WS stream ended")
            .expect("WS error");
        if let Message::Text(text) = frame {
            let env: Value = serde_json::from_str(&text).expect("valid JSON");
            if env["type"] == "session" && env["message"]["type"] == "lyrel.script.output.update" {
                let payload = &env["message"]["payload"];
                if pred(payload) {
                    return payload.clone();
                }
            }
        }
    }
}

#[tokio::test]
async fn ws_streams_lyrel_script_output_update_and_archive_stops_removed_script_cleanly() {
    let temp = TempDir::new().unwrap();
    let bin = compile_fake_bin(temp.path(), "fake_script_ws_e2e_stream", FAKE_SCRIPT_SRC);
    let (range_start, range_end) = find_free_port_range(2);

    // Initialize a real Git repo with lyrel.json so archive creates & removes a managed worktree.
    let repo_dir = temp.path().join("repo-ws-e2e");
    fs::create_dir_all(&repo_dir).unwrap();
    run_git_checked(
        ["init", "-b", "main"],
        GitRunOptions {
            cwd: Some(&repo_dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["config", "user.name", "Test"],
        GitRunOptions {
            cwd: Some(&repo_dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["config", "user.email", "test@local"],
        GitRunOptions {
            cwd: Some(&repo_dir),
            ..Default::default()
        },
    )
    .unwrap();

    let cfg = json!({
        "worktree": { "servicePorts": { "range": format!("{range_start}-{range_end}") } },
        "scripts": {
            "finite": {
                "command": format!("{} print_and_exit 0", quote_path(&bin))
            },
            "svc": {
                "type": "service",
                "command": format!("{} serve_tcp", quote_path(&bin))
            }
        }
    });
    fs::write(
        repo_dir.join("lyrel.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();
    run_git_checked(
        ["add", "."],
        GitRunOptions {
            cwd: Some(&repo_dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["commit", "-m", "init"],
        GitRunOptions {
            cwd: Some(&repo_dir),
            ..Default::default()
        },
    )
    .unwrap();

    let (server, state) = setup_daemon(&temp, HealthMonitorConfig::default(), None).await;
    let created = create_workspace(
        state.file_guard.lyrel_home(),
        &state.workspaces,
        CreateWorkspaceOptions {
            explicit_id: None,
            project_id: None,
            isolation: WorkspaceIsolation::NewWorktree {
                repo_root: repo_dir.clone(),
                base_ref: "main".to_owned(),
                branch_action: BranchAction::BranchOff,
                branch_name: Some("feat/ws-stream-archive".to_owned()),
            },
            title: Some("WS Stream & Archive".to_owned()),
            background: false,
            internal: false,
        },
    )
    .expect("create managed worktree");
    let ws_id = created.workspace.workspace_id.clone();
    let wt_path = PathBuf::from(&created.workspace.cwd);

    let (mut ws, _) = connect_open_ws(server.local_addr(), "ws-stream-client").await;

    // 1. Start finite script -> WS receives real `lyrel.script.output.update` stdout+stderr frames.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_id,
            "scriptName": "finite",
            "requestId": "start-finite-stream"
        }),
    )
    .await;
    let finite_start = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(finite_start["payload"]["ok"], json!(true), "{finite_start:?}");

    let finite_out = read_until_script_output_update(&mut ws, |p| {
        p["workspaceId"] == ws_id
            && p["scriptName"] == "finite"
            && p["text"]
                .as_str()
                .is_some_and(|t| t.contains("STDERR:hello-from-script"))
    })
    .await;
    assert!(
        finite_out["chunk"]
            .as_str()
            .is_some_and(|c| !c.is_empty()),
        "{finite_out:?}"
    );

    // 2. Start long-running service -> WS receives `lyrel.script.output.update` with `READY:<port>`.
    send_rpc(
        &mut ws,
        json!({
            "type": "workspace.script.start.request",
            "workspaceId": ws_id,
            "scriptName": "svc",
            "requestId": "start-svc-stream"
        }),
    )
    .await;
    let svc_start = read_until_type(&mut ws, "workspace.script.start.response").await;
    assert_eq!(svc_start["payload"]["ok"], json!(true), "{svc_start:?}");
    let svc_port = svc_start["payload"]["script"]["port"].as_u64().unwrap() as u16;
    let svc_pid = svc_start["payload"]["script"]["pid"].as_u64().unwrap() as u32;

    let svc_out = read_until_script_output_update(&mut ws, |p| {
        p["workspaceId"] == ws_id
            && p["scriptName"] == "svc"
            && p["text"]
                .as_str()
                .is_some_and(|t| t.contains(&format!("READY:{svc_port}")))
    })
    .await;
    assert!(
        svc_out["chunk"]
            .as_str()
            .is_some_and(|c| !c.is_empty()),
        "{svc_out:?}"
    );

    // 3. Remove `svc` from worktree's lyrel.json while it is STILL running, then archive over WS.
    fs::write(wt_path.join("lyrel.json"), "{}\n").unwrap();
    send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "workspaceId": ws_id,
            "force": true,
            "requestId": "archive-removed-script"
        }),
    )
    .await;
    let arch_resp = read_until_type(&mut ws, "archive_workspace_response").await;
    assert_eq!(
        arch_resp["payload"]["directoryRemoved"],
        json!(true),
        "{arch_resp:?}"
    );
    assert_eq!(
        arch_resp["payload"]["directoryLeftBehind"],
        json!(false),
        "{arch_resp:?}"
    );
    assert!(!wt_path.exists(), "managed worktree must be removed cleanly");
    assert!(
        !state
            .managed_processes
            .list()
            .iter()
            .any(|r| r.pid == svc_pid),
        "WS archive must stop removed script PID {svc_pid} and remove it from ledger"
    );
    assert!(
        TcpListener::bind(("127.0.0.1", svc_port)).is_ok(),
        "WS archive must release port {svc_port}"
    );

    server.shutdown().await;
}
