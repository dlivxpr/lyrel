//! Seam 1 end-to-end tests for Slice 8 Ticket 07:
//! - `DaemonManage` authorization enforcement on all 9 source/registry RPCs (viewer rejected)
//! - Local `directory` inspect/install, traversal rejection, 21 built-in ID rejection,
//!   shell-string/wrapper `build` rejection, and sanitized overview Markdown
//! - Managed local bare Git repository with `:subdir` and `--ref`, `shell: false`,
//!   flag-injection rejection (`--upload-pack`, `ext::`, leading `-` ref), two-phase
//!   `preview` -> `apply` updating a live plugin with atomic reload, and rollback on failure
//! - Loopback Mock Open Registry with cross-origin `302` redirect (and bounce-back A -> B -> A)
//!   proving `Authorization` / custom auth headers are received by Origin A and NEVER leaked to
//!   Origin B; production SSRF policy blocks loopback by default
//! - Strict overview Markdown sanitizer checks (raw HTML, `<script>`, `on*`, `javascript:`,
//!   `data:`, `file:`, `http://`, relative URLs, protocol-relative URLs vs safe `https://`)

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::plugins::markdown::sanitize_overview_markdown;
use lyrel_daemon::plugins::registry::RegistryPolicy;
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::plugin_manifest::PROTECTED_BUILTIN_PLUGIN_IDS;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn hello_plugin_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let output = Command::new("cargo")
            .current_dir(workspace_root)
            .args([
                "build",
                "--message-format=json",
                "-p",
                "lyrel-plugin-sdk",
                "--example",
                "hello_plugin",
            ])
            .output()
            .expect("invoke cargo build for hello_plugin");
        assert!(
            output.status.success(),
            "cargo build hello_plugin failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if let Ok(val) = serde_json::from_str::<Value>(line)
                && val.get("reason").and_then(Value::as_str) == Some("compiler-artifact")
                && val
                    .get("target")
                    .and_then(|t| t.get("name"))
                    .and_then(Value::as_str)
                    == Some("hello_plugin")
                && let Some(exe) = val.get("executable").and_then(Value::as_str)
            {
                let path = PathBuf::from(exe);
                if path.is_file() {
                    return path;
                }
            }
        }
        panic!("could not locate compiled hello_plugin executable from cargo JSON output");
    })
    .clone()
}

fn server_bin_name() -> &'static str {
    if cfg!(windows) {
        "hello_plugin.exe"
    } else {
        "hello_plugin"
    }
}

fn write_plugin_dir(
    dir: &Path,
    plugin_id: &str,
    version: &str,
    build: Option<Value>,
    client_sha256: Option<&str>,
    overview_md: Option<&str>,
) {
    fs::create_dir_all(dir).expect("create plugin dir");
    let dst = dir.join(server_bin_name());
    fs::copy(hello_plugin_binary(), &dst).expect("copy hello_plugin binary");
    let mut manifest = json!({
        "id": plugin_id,
        "name": "Sources Test Plugin",
        "version": version,
        "lyrel": ">=0.1.0 <2.0.0",
        "server": server_bin_name(),
        "description": "Offline test plugin for Ticket 07"
    });
    if let Some(b) = build {
        manifest
            .as_object_mut()
            .unwrap()
            .insert("build".to_owned(), b);
    }
    if let Some(sha) = client_sha256 {
        manifest.as_object_mut().unwrap().insert(
            "client".to_owned(),
            json!({
                "entry": "client.js",
                "sha256": sha,
                "signed": true
            }),
        );
        fs::write(dir.join("client.js"), "// stub bundle").expect("write client.js");
    }
    fs::write(
        dir.join("lyrel-plugin.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .expect("write lyrel-plugin.json");
    if let Some(md) = overview_md {
        fs::write(dir.join("README.md"), md).expect("write README.md");
    }
}

fn run_git_ok(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Lyrel Test")
        .env("GIT_AUTHOR_EMAIL", "test@lyrel.local")
        .env("GIT_COMMITTER_NAME", "Lyrel Test")
        .env("GIT_COMMITTER_EMAIL", "test@lyrel.local")
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn build_state(home: &TempDir, config: Option<Value>) -> Arc<SharedDaemonState> {
    if let Some(cfg) = config {
        fs::write(
            home.path().join("lyrel.json"),
            serde_json::to_string(&cfg).unwrap(),
        )
        .unwrap();
    }
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_slice8_sources".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .expect("SharedDaemonState::initialize"),
    )
}

fn http_config() -> HttpServerConfig {
    HttpServerConfig {
        server_id: "srv_slice8_sources".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    }
}

async fn start_server(state: Arc<SharedDaemonState>) -> DaemonHttpServer {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    DaemonHttpServer::bind(addr, state, http_config())
        .await
        .expect("DaemonHttpServer::bind")
}

async fn connect_ws(addr: SocketAddr, client_id: &str) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "cli",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let first = recv_json(&mut ws).await;
    (ws, first)
}

async fn connect_device_ws(
    addr: SocketAddr,
    client_id: &str,
    signing_key: &[u8; 32],
    public_key_b64: &str,
    invite: Option<&str>,
) -> (WsStream, Value) {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let mut hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "browser",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "device": {
            "alg": "ed25519",
            "publicKeyB64": public_key_b64,
            "label": client_id
        },
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    if let Some(tok) = invite {
        hello["invite"] = Value::String(tok.to_owned());
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let challenge = recv_json(&mut ws).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let nonce = challenge["nonce"].as_str().unwrap();
    let server_id = challenge["serverId"].as_str().unwrap();
    let daemon_pk = challenge["daemonPublicKeyB64"].as_str().unwrap();
    let sig_b64 = sign_device_auth(signing_key, server_id, daemon_pk, nonce);
    ws.send(Message::Text(
        json!({
            "type": "hello.proof",
            "alg": "ed25519",
            "signatureB64": sig_b64
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let reply = recv_json(&mut ws).await;
    (ws, reply)
}

async fn recv_json(ws: &mut WsStream) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("timed out waiting for WS frame")
            .expect("WS stream ended")
            .expect("WS error")
        {
            Message::Text(text) => return serde_json::from_str(&text).expect("valid JSON frame"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected WS frame: {other:?}"),
        }
    }
}

async fn send_rpc_expect(ws: &mut WsStream, msg: Value, expected_type: &str) -> Value {
    let req_id = msg["requestId"].as_str().unwrap().to_owned();
    let wrapped = json!({
        "type": "session",
        "message": msg
    });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for RPC response")
            .expect("WS closed")
            .expect("WS error");
        let Message::Text(txt) = frame else {
            if let Message::Ping(p) = frame {
                let _ = ws.send(Message::Pong(p)).await;
            }
            continue;
        };
        let v: Value = serde_json::from_str(&txt).expect("valid JSON frame");
        let inner = v.get("message").unwrap_or(&v);
        let resp_req_id = inner
            .get("payload")
            .and_then(|p| p.get("requestId"))
            .and_then(Value::as_str)
            .or_else(|| inner.get("requestId").and_then(Value::as_str));
        if resp_req_id == Some(&req_id) {
            let _ = expected_type;
            return inner.clone();
        }
    }
}

#[derive(Debug, Clone)]
struct CapturedRequest {
    headers: Vec<(String, String)>,
}

async fn spawn_mock_http_server(
    handler: impl Fn(usize, &CapturedRequest) -> (u16, Vec<(String, String)>, String)
    + Send
    + Sync
    + 'static,
) -> (SocketAddr, Arc<Mutex<Vec<CapturedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::<CapturedRequest>::new()));
    let log_clone = Arc::clone(&log);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        let mut count = 0usize;
        while let Ok((mut stream, _)) = listener.accept().await {
            let log_inner = Arc::clone(&log_clone);
            let handler_inner = Arc::clone(&handler);
            let idx = count;
            count += 1;
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let n = match stream.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let mut headers = Vec::new();
                for line in head.split("\r\n").skip(1) {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        headers.push((k.trim().to_owned(), v.trim().to_owned()));
                    }
                }
                let captured = CapturedRequest { headers };
                log_inner.lock().unwrap().push(captured.clone());
                let (status, resp_headers, body) = handler_inner(idx, &captured);
                let reason = match status {
                    200 => "OK",
                    301 => "Moved Permanently",
                    302 => "Found",
                    307 => "Temporary Redirect",
                    404 => "Not Found",
                    _ => "Response",
                };
                let mut resp = format!("HTTP/1.1 {status} {reason}\r\n");
                for (k, v) in resp_headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str(&format!("Content-Length: {}\r\n", body.len()));
                resp.push_str("Connection: close\r\n\r\n");
                resp.push_str(&body);
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.flush().await;
            });
        }
    });

    (addr, log)
}

#[tokio::test]
async fn viewer_is_rejected_on_all_9_source_and_registry_rpcs() {
    let home = TempDir::new().unwrap();
    let state = build_state(&home, Some(json!({ "pluginsEnabled": true })));
    state
        .access
        .set_policy(Some(AccessMode::Protected), None)
        .expect("set Protected");
    let invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "Viewer".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            chrono::Utc::now() + chrono::Duration::seconds(60),
            "owner",
        )
        .expect("create viewer invitation");
    let server = start_server(Arc::clone(&state)).await;

    let sk = [0x42u8; 32];
    let pk_b64 = ed25519_public_key_b64(&sk);
    let (mut ws, reply) = connect_device_ws(
        server.local_addr(),
        "viewer-1",
        &sk,
        &pk_b64,
        Some(&invite.token),
    )
    .await;
    assert_eq!(reply["message"]["payload"]["status"], "server_info");

    let cases = vec![
        json!({ "type": "plugin.directory.inspect.request", "requestId": "v1", "path": "/tmp" }),
        json!({ "type": "plugin.directory.install.request", "requestId": "v2", "path": "/tmp" }),
        json!({ "type": "plugin.source.install.request", "requestId": "v3", "source": "https://example.com/a.git" }),
        json!({ "type": "plugin.source.status.request", "requestId": "v4" }),
        json!({ "type": "plugin.source.update.request", "requestId": "v5" }),
        json!({ "type": "plugin.source.update.preview.request", "requestId": "v6" }),
        json!({ "type": "plugin.source.update.apply.request", "requestId": "v7", "proposals": [] }),
        json!({ "type": "plugin.registry.list.request", "requestId": "v8" }),
        json!({ "type": "plugin.registry.get.request", "requestId": "v9", "id": "mock" }),
    ];

    for req in cases {
        let req_type = req["type"].as_str().unwrap().to_owned();
        let resp = send_rpc_expect(&mut ws, req, "permission_denied").await;
        assert_eq!(
            resp["payload"]["code"], "permission_denied",
            "viewer must be rejected for {req_type}, got {resp}"
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn directory_inspect_install_and_security_rejections() {
    let home = TempDir::new().unwrap();
    let plugins_src = TempDir::new().unwrap();
    let state = build_state(&home, Some(json!({ "pluginsEnabled": true })));
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, reply) = connect_ws(server.local_addr(), "owner-dir").await;
    assert_eq!(reply["message"]["payload"]["status"], "server_info");

    // 1. Valid local directory with dangerous overview Markdown.
    let good_dir = plugins_src.path().join("local-good");
    write_plugin_dir(
        &good_dir,
        "local-good",
        "1.0.0",
        None,
        None,
        Some(
            "# Local Good\n<script>alert(1)</script>\n<img src=x onerror=\"steal()\">\n[Docs](https://docs.lyrel.dev) [Bad](javascript:alert(1)) [Rel](./secret.md) [HTTP](http://evil.example)",
        ),
    );

    let inspect_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.directory.inspect.request",
            "requestId": "d1",
            "path": good_dir.to_string_lossy()
        }),
        "plugin.directory.inspect.response",
    )
    .await;
    assert!(inspect_resp["payload"]["error"].is_null());
    let insp = &inspect_resp["payload"]["inspection"];
    assert_eq!(insp["id"], "local-good");
    assert_eq!(insp["version"], "1.0.0");
    let overview = insp["overviewMarkdown"].as_str().unwrap();
    assert!(overview.contains("[Docs](https://docs.lyrel.dev/)"));
    for bad in [
        "<script",
        "onerror",
        "javascript:",
        "./secret.md",
        "http://",
    ] {
        assert!(
            !overview.contains(bad),
            "overview leaked '{bad}': {overview}"
        );
    }

    // Install succeeds and leaves plugin disabled (explicit trust boundary).
    let install_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.directory.install.request",
            "requestId": "d2",
            "path": good_dir.to_string_lossy()
        }),
        "plugin.directory.install.response",
    )
    .await;
    assert!(install_resp["payload"]["error"].is_null());
    assert_eq!(install_resp["payload"]["plugin"]["id"], "local-good");
    assert_eq!(install_resp["payload"]["plugin"]["enabled"], false);
    assert_eq!(install_resp["payload"]["plugin"]["sourceKind"], "directory");

    // 2. Traversal path rejected.
    let traversal = format!("{}/../local-good", good_dir.to_string_lossy());
    let trav_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.directory.inspect.request",
            "requestId": "d3",
            "path": traversal
        }),
        "plugin.directory.inspect.response",
    )
    .await;
    assert_eq!(trav_resp["payload"]["error"]["code"], "invalid_path");

    // 3. Built-in ID preemption rejected across all 21 protected IDs.
    for (idx, builtin_id) in PROTECTED_BUILTIN_PLUGIN_IDS.iter().enumerate() {
        let dir = plugins_src.path().join(format!("builtin-{idx}"));
        write_plugin_dir(&dir, builtin_id, "1.0.0", None, None, None);
        let resp = send_rpc_expect(
            &mut ws,
            json!({
                "type": "plugin.directory.install.request",
                "requestId": format!("bi-{idx}"),
                "path": dir.to_string_lossy()
            }),
            "plugin.directory.install.response",
        )
        .await;
        assert_eq!(
            resp["payload"]["error"]["code"], "protected_builtin_id",
            "built-in id '{builtin_id}' must be rejected"
        );
    }

    // 4. Shell-string `build` rejected.
    let shell_str_dir = plugins_src.path().join("shell-str");
    fs::create_dir_all(&shell_str_dir).unwrap();
    fs::copy(hello_plugin_binary(), shell_str_dir.join(server_bin_name())).unwrap();
    fs::write(
        shell_str_dir.join("lyrel-plugin.json"),
        serde_json::to_string(&json!({
            "id": "shell-str-plugin",
            "version": "1.0.0",
            "lyrel": ">=0.1.0 <2.0.0",
            "server": server_bin_name(),
            "build": "echo injected && whoami"
        }))
        .unwrap(),
    )
    .unwrap();
    let shell_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.directory.install.request",
            "requestId": "ss1",
            "path": shell_str_dir.to_string_lossy()
        }),
        "plugin.directory.install.response",
    )
    .await;
    assert_eq!(shell_resp["payload"]["error"]["code"], "invalid_manifest");

    // 5. Shell-wrapper `build[0]` rejected.
    let shell_wrap_dir = plugins_src.path().join("shell-wrap");
    write_plugin_dir(
        &shell_wrap_dir,
        "shell-wrap-plugin",
        "1.0.0",
        Some(json!(["sh", "-c", "echo nope"])),
        None,
        None,
    );
    let wrap_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.directory.install.request",
            "requestId": "sw1",
            "path": shell_wrap_dir.to_string_lossy()
        }),
        "plugin.directory.install.response",
    )
    .await;
    assert_eq!(wrap_resp["payload"]["error"]["code"], "invalid_manifest");

    server.shutdown().await;
}

#[tokio::test]
async fn git_source_subdir_ref_flag_injection_and_two_phase_preview_apply_with_rollback() {
    let home = TempDir::new().unwrap();
    let git_work = TempDir::new().unwrap();
    let bare_dir = git_work.path().join("remote.git");
    let work_tree = git_work.path().join("work");
    fs::create_dir_all(&bare_dir).unwrap();
    fs::create_dir_all(&work_tree).unwrap();

    // Create local bare repository and push v0.1.0 under `plugins/hello`.
    run_git_ok(&bare_dir, &["init", "--bare"]);
    run_git_ok(&work_tree, &["init", "-b", "release"]);
    run_git_ok(
        &work_tree,
        &["remote", "add", "origin", &bare_dir.to_string_lossy()],
    );

    let subdir = work_tree.join("plugins").join("hello");
    let sha_v1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let sha_v2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    write_plugin_dir(&subdir, "git-hello", "0.1.0", None, Some(sha_v1), None);
    run_git_ok(&work_tree, &["add", "."]);
    run_git_ok(&work_tree, &["commit", "-m", "v0.1.0"]);
    run_git_ok(&work_tree, &["push", "-u", "origin", "release"]);

    let state = build_state(&home, Some(json!({ "pluginsEnabled": true })));
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, reply) = connect_ws(server.local_addr(), "owner-git").await;
    assert_eq!(reply["message"]["payload"]["status"], "server_info");

    // 1. Flag injection & ext:: transport MUST be rejected.
    let bare_str = bare_dir.to_string_lossy();
    for (idx, (bad_src, bad_ref)) in [
        ("--upload-pack=echo", None),
        ("-c", None),
        ("ext::echo pwned", None),
        (bare_str.as_ref(), Some("--exec=echo")),
        (bare_str.as_ref(), Some("-n")),
    ]
    .iter()
    .enumerate()
    {
        let mut req = json!({
            "type": "plugin.source.install.request",
            "requestId": format!("fi-{idx}"),
            "source": bad_src
        });
        if let Some(r) = bad_ref {
            req["ref"] = Value::String((*r).to_owned());
        }
        let resp = send_rpc_expect(&mut ws, req, "plugin.source.install.response").await;
        assert_eq!(
            resp["payload"]["error"]["code"], "invalid_source",
            "expected flag injection / bad source rejection for '{bad_src}' ref={bad_ref:?}"
        );
    }

    // 2. Install from local bare repo with `:subdir` and `--ref release`.
    let spec = format!("{}:plugins/hello", bare_dir.to_string_lossy());
    let install_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.source.install.request",
            "requestId": "g-inst",
            "source": spec,
            "ref": "release"
        }),
        "plugin.source.install.response",
    )
    .await;
    assert!(
        install_resp["payload"]["error"].is_null(),
        "git install failed: {install_resp}"
    );
    assert_eq!(install_resp["payload"]["plugin"]["id"], "git-hello");
    assert_eq!(install_resp["payload"]["plugin"]["version"], "0.1.0");
    assert_eq!(install_resp["payload"]["plugin"]["sourceKind"], "git");

    // Enable plugin so real subprocess is running before preview -> apply.
    let enable_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.enable.request",
            "requestId": "g-en",
            "pluginId": "git-hello"
        }),
        "plugin.enable.response",
    )
    .await;
    assert_eq!(
        enable_resp["payload"]["ok"], true,
        "enable failed: {enable_resp}"
    );
    let v1_instance_id = state
        .plugins
        .get_running_handle("git-hello")
        .expect("git-hello must be running")
        .instance_id;

    // 3. Push v0.2.0 with updated client bundle sha256 to remote bare repo.
    write_plugin_dir(&subdir, "git-hello", "0.2.0", None, Some(sha_v2), None);
    run_git_ok(&work_tree, &["add", "."]);
    run_git_ok(&work_tree, &["commit", "-m", "v0.2.0"]);
    run_git_ok(&work_tree, &["push", "origin", "release"]);

    // Status reports update available.
    let status_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.source.status.request",
            "requestId": "g-status",
            "pluginId": "git-hello"
        }),
        "plugin.source.status.response",
    )
    .await;
    assert_eq!(
        status_resp["payload"]["sources"][0]["updateAvailable"],
        true
    );
    assert_eq!(
        status_resp["payload"]["sources"][0]["currentVersion"],
        "0.1.0"
    );
    assert_eq!(
        status_resp["payload"]["sources"][0]["latestVersion"],
        "0.2.0"
    );

    // Phase 1: preview returns reviewable proposal WITHOUT mutating active plugin.
    let preview_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.source.update.preview.request",
            "requestId": "g-prev",
            "pluginId": "git-hello"
        }),
        "plugin.source.update.preview.response",
    )
    .await;
    assert!(preview_resp["payload"]["error"].is_null());
    let proposal = preview_resp["payload"]["proposals"][0].clone();
    assert_eq!(proposal["pluginId"], "git-hello");
    assert_eq!(proposal["currentVersion"], "0.1.0");
    assert_eq!(proposal["targetVersion"], "0.2.0");
    assert_eq!(proposal["clientBundleChanged"], true);
    assert!(
        proposal["summary"].as_str().is_some_and(|s| !s.is_empty()),
        "preview proposal must include diff summary"
    );
    // Confirm active plugin is STILL v0.1.0 with the original instance!
    assert_eq!(
        state
            .plugins
            .get_running_handle("git-hello")
            .unwrap()
            .instance_id,
        v1_instance_id
    );
    let list_before = send_rpc_expect(
        &mut ws,
        json!({ "type": "plugin.list.request", "requestId": "g-list-1" }),
        "plugin.list.response",
    )
    .await;
    assert_eq!(list_before["payload"]["plugins"][0]["version"], "0.1.0");

    // Phase 2: apply updates staging copy and atomically reloads live subprocess.
    let apply_resp = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.source.update.apply.request",
            "requestId": "g-apply",
            "proposals": [proposal]
        }),
        "plugin.source.update.apply.response",
    )
    .await;
    assert_eq!(
        apply_resp["payload"]["applied"][0]["updated"], true,
        "apply failed: {apply_resp}"
    );
    assert_eq!(
        apply_resp["payload"]["applied"][0]["previousVersion"],
        "0.1.0"
    );
    assert_eq!(apply_resp["payload"]["applied"][0]["newVersion"], "0.2.0");
    let v2_instance_id = state
        .plugins
        .get_running_handle("git-hello")
        .expect("git-hello must remain running after atomic reload")
        .instance_id;
    assert_ne!(v1_instance_id, v2_instance_id);

    // 4. Push broken v0.3.0 (failing build argv) -> apply MUST preserve healthy v0.2.0!
    write_plugin_dir(
        &subdir,
        "git-hello",
        "0.3.0",
        Some(json!(["lyrel-nonexistent-build-binary-xyz"])),
        Some(sha_v2),
        None,
    );
    run_git_ok(&work_tree, &["add", "."]);
    run_git_ok(&work_tree, &["commit", "-m", "v0.3.0 broken build"]);
    run_git_ok(&work_tree, &["push", "origin", "release"]);

    let preview_bad = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.source.update.preview.request",
            "requestId": "g-prev-bad",
            "pluginId": "git-hello"
        }),
        "plugin.source.update.preview.response",
    )
    .await;
    let bad_proposal = preview_bad["payload"]["proposals"][0].clone();
    assert_eq!(bad_proposal["targetVersion"], "0.3.0");

    let apply_bad = send_rpc_expect(
        &mut ws,
        json!({
            "type": "plugin.source.update.apply.request",
            "requestId": "g-apply-bad",
            "proposals": [bad_proposal]
        }),
        "plugin.source.update.apply.response",
    )
    .await;
    assert_eq!(apply_bad["payload"]["applied"][0]["updated"], false);
    assert_eq!(
        apply_bad["payload"]["applied"][0]["error"]["code"],
        "plugin_build_failed"
    );
    // Healthy v0.2.0 instance MUST still be alive!
    assert_eq!(
        state
            .plugins
            .get_running_handle("git-hello")
            .expect("old healthy instance preserved")
            .instance_id,
        v2_instance_id
    );
    let list_after = send_rpc_expect(
        &mut ws,
        json!({ "type": "plugin.list.request", "requestId": "g-list-2" }),
        "plugin.list.response",
    )
    .await;
    assert_eq!(list_after["payload"]["plugins"][0]["version"], "0.2.0");

    state.plugins.shutdown_all().await;
    server.shutdown().await;
}

#[tokio::test]
async fn open_registry_strips_auth_headers_on_cross_origin_302_and_sanitizes_markdown() {
    let bearer_secret = "secret-registry-bearer-token-9876";
    let custom_secret = "secret-custom-header-value-5432";

    // Origin B: artifact host receiving cross-origin redirect from Origin A.
    let (origin_b_addr, origin_b_reqs) = spawn_mock_http_server(move |_idx, _req| {
        let body = json!({
            "id": "mock-reg",
            "plugins": [
                {
                    "id": "demo-registry-plugin",
                    "name": "Demo Registry Plugin",
                    "version": "1.2.3",
                    "description": "Fetched from cross-origin artifact host",
                    "overviewMarkdown": "\
        # Demo\n\
        <script>alert('pwn')</script>\n\
        <style>body{display:none}</style>\n\
        <iframe src=\"https://evil.example\"></iframe>\n\
        <img src=x onerror=\"alert(1)\">\n\
        [Safe](https://plugins.lyrel.dev/demo)\n\
        [JS](javascript:alert(2))\n\
        [Data](data:text/html,hi)\n\
        [File](file:///etc/passwd)\n\
        [HTTP](http://insecure.example/x)\n\
        [Relative](/plugins/demo)\n\
        [ProtoRel](//evil.example/a)\n"
                }
            ]
        })
        .to_string();
        (
            200,
            vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body,
        )
    })
    .await;

    // Origin A: configured authenticated registry redirecting 302 cross-origin to Origin B.
    let (origin_a_addr, origin_a_reqs) = spawn_mock_http_server(move |_idx, _req| {
        (
            302,
            vec![(
                "Location".to_owned(),
                format!("http://{origin_b_addr}/index.json"),
            )],
            String::new(),
        )
    })
    .await;

    let home = TempDir::new().unwrap();
    let cfg = json!({
        "pluginsEnabled": false,
        "pluginRegistries": [
            {
                "id": "mock-reg",
                "label": "Mock Open Registry",
                "url": format!("http://{origin_a_addr}/registry.json"),
                "token": bearer_secret,
                "headers": {
                    "X-Registry-Custom": custom_secret
                }
            }
        ]
    });
    let state = build_state(&home, Some(cfg));
    let server = start_server(Arc::clone(&state)).await;
    let (mut ws, reply) = connect_ws(server.local_addr(), "owner-reg").await;
    assert_eq!(reply["message"]["payload"]["status"], "server_info");

    // 1. List exposes `authenticated: true` without leaking secret values.
    let list_resp = send_rpc_expect(
        &mut ws,
        json!({ "type": "plugin.registry.list.request", "requestId": "r-list" }),
        "plugin.registry.list.response",
    )
    .await;
    let list_text = list_resp.to_string();
    assert!(!list_text.contains(bearer_secret));
    assert!(!list_text.contains(custom_secret));
    assert_eq!(list_resp["payload"]["registries"][0]["authenticated"], true);

    // 2. Production SSRF policy blocks loopback registry requests by default!
    let blocked_resp = send_rpc_expect(
        &mut ws,
        json!({ "type": "plugin.registry.get.request", "requestId": "r-ssrf", "id": "mock-reg" }),
        "plugin.registry.get.response",
    )
    .await;
    assert_eq!(blocked_resp["payload"]["error"]["code"], "ssrf_blocked");

    // 3. Explicitly opt into loopback ONLY for this offline mock test.
    state
        .plugins
        .set_registry_policy(RegistryPolicy::allow_loopback_for_tests());

    let get_resp = send_rpc_expect(
        &mut ws,
        json!({ "type": "plugin.registry.get.request", "requestId": "r-get", "id": "mock-reg" }),
        "plugin.registry.get.response",
    )
    .await;
    assert!(
        get_resp["payload"]["error"].is_null(),
        "registry.get failed: {get_resp}"
    );

    // Assert Origin A DID receive both auth headers.
    let a_hits = origin_a_reqs.lock().unwrap().clone();
    assert_eq!(a_hits.len(), 1);
    assert!(a_hits[0].headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("authorization") && v == &format!("Bearer {bearer_secret}")
    }));
    assert!(
        a_hits[0]
            .headers
            .iter()
            .any(|(k, v)| { k.eq_ignore_ascii_case("x-registry-custom") && v == custom_secret })
    );

    // CRITICAL: Assert Origin B NEVER received Authorization or custom auth header!
    let b_hits = origin_b_reqs.lock().unwrap().clone();
    assert_eq!(b_hits.len(), 1);
    for (k, v) in &b_hits[0].headers {
        let kl = k.to_ascii_lowercase();
        assert!(
            !matches!(
                kl.as_str(),
                "authorization" | "proxy-authorization" | "cookie" | "x-registry-custom"
            ),
            "cross-origin redirect leaked header '{k}' to Origin B!"
        );
        assert!(
            !v.contains(bearer_secret) && !v.contains(custom_secret),
            "cross-origin redirect leaked secret value in header '{k}'!"
        );
    }

    // Assert overview Markdown returned by registry.get is strictly sanitized.
    let overview = get_resp["payload"]["registry"]["plugins"][0]["overviewMarkdown"]
        .as_str()
        .expect("sanitized overviewMarkdown present");
    assert!(overview.contains("[Safe](https://plugins.lyrel.dev/demo)"));
    for forbidden in [
        "<script",
        "<style",
        "<iframe",
        "<img",
        "onerror",
        "javascript:",
        "data:",
        "file:",
        "http://",
        "/plugins/demo",
        "//evil.example",
    ] {
        assert!(
            !overview.contains(forbidden),
            "registry overview leaked '{forbidden}':\n{overview}"
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn open_registry_bounce_back_redirect_never_reattaches_auth_headers() {
    let secret = "bounce-back-secret-1111";
    let origin_a_holder: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
    let origin_a_holder_for_b = Arc::clone(&origin_a_holder);

    let (origin_b_addr, origin_b_reqs) = spawn_mock_http_server(move |_idx, _req| {
        let a_addr = origin_a_holder_for_b.lock().unwrap().unwrap();
        (
            302,
            vec![("Location".to_owned(), format!("http://{a_addr}/final.json"))],
            String::new(),
        )
    })
    .await;

    let (origin_a_addr, origin_a_reqs) = spawn_mock_http_server(move |idx, _req| {
        if idx == 0 {
            (
                302,
                vec![("Location".to_owned(), format!("http://{origin_b_addr}/hop"))],
                String::new(),
            )
        } else {
            (
                200,
                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                json!({ "plugins": [] }).to_string(),
            )
        }
    })
    .await;
    *origin_a_holder.lock().unwrap() = Some(origin_a_addr);

    let home = TempDir::new().unwrap();
    let state = build_state(
        &home,
        Some(json!({
            "pluginRegistries": [{
                "id": "bounce",
                "url": format!("http://{origin_a_addr}/start"),
                "token": secret
            }]
        })),
    );
    state
        .plugins
        .set_registry_policy(RegistryPolicy::allow_loopback_for_tests());

    let detail = lyrel_daemon::plugins::registry::get_registry(
        &state.daemon_config,
        &state.plugins.registry_policy(),
        "bounce",
    )
    .await
    .expect("bounce-back registry fetch");
    assert!(detail.plugins.is_empty());

    let a_hits = origin_a_reqs.lock().unwrap().clone();
    let b_hits = origin_b_reqs.lock().unwrap().clone();
    assert_eq!(a_hits.len(), 2);
    assert_eq!(b_hits.len(), 1);
    assert!(
        a_hits[0]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.contains(secret))
    );
    assert!(
        b_hits[0]
            .headers
            .iter()
            .all(|(k, v)| !k.eq_ignore_ascii_case("authorization") && !v.contains(secret))
    );
    assert!(
        a_hits[1]
            .headers
            .iter()
            .all(|(k, v)| !k.eq_ignore_ascii_case("authorization") && !v.contains(secret)),
        "auth header must NOT be re-attached on A -> B -> A bounce-back"
    );
}

#[test]
fn overview_markdown_sanitizer_strict_matrix() {
    let raw = "\
# Overview
<!-- hidden -->
<script type=\"text/javascript\">evil()</script>
<style>.x{color:red}</style>
<iframe src=\"https://x\"></iframe>
<img src=\"x\" onerror=\"alert(1)\" />
<a href=\"javascript:alert(1)\" onclick=\"steal()\">click</a>
[Safe](https://example.com/a?b=1)
[BadJS](javascript:alert(1))
[BadData](data:text/html;base64,PHNjcmlwdD4=)
[BadFile](file:///C:/Windows/win.ini)
[BadHTTP](http://example.com/insecure)
[Rel1](/abs/path)
[Rel2](./rel.md)
[Rel3](../up.md)
[ProtoRel](//cdn.example.com/x)
";
    let clean = sanitize_overview_markdown(raw);
    assert!(clean.contains("[Safe](https://example.com/a?b=1)"));
    assert!(clean.contains("click"));
    for bad in [
        "<!--",
        "<script",
        "<style",
        "<iframe",
        "<img",
        "<a ",
        "onerror",
        "onclick",
        "javascript:",
        "data:",
        "file:",
        "http://",
        "/abs/path",
        "./rel.md",
        "../up.md",
        "//cdn.example.com",
    ] {
        assert!(!clean.contains(bad), "leaked '{bad}' in:\n{clean}");
    }
}
