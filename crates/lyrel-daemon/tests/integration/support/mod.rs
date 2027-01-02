use std::collections::HashSet;
use std::fs;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::sign_device_auth;
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook, SignInPluginHook,
};
use lyrel_daemon::agents::ProviderClient;
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::git_cli::{GitRunOptions, run_git_checked};
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub fn fake_bin_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel-test-fake"))
}

pub fn daemon_bin_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel-daemon"))
}

pub fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_owned()
    }
}

/// Materializes a pre-compiled `lyrel-test-fake` alias via hard-link (falling back to copy) in <1ms.
pub fn materialize_fake(dir: &Path, stem: &str) -> PathBuf {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    let _guard = LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(dir).expect("create fake bin dir");
    let dst = dir.join(exe_name(stem));
    if dst.exists() {
        return dst;
    }
    let src = fake_bin_exe();
    if fs::hard_link(&src, &dst).is_err() {
        if dst.exists() {
            return dst;
        }
        fs::copy(&src, &dst).expect("copy lyrel-test-fake");
    }
    dst
}

/// Materializes a cached `lyrel-test-fake` binary inside a process-scoped temp directory.
pub fn cached_fake(stem: &str) -> PathBuf {
    static DIR: OnceLock<TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| TempDir::new().expect("create cached fake dir"));
    materialize_fake(dir.path(), stem)
}

/// Allocates a free contiguous port range in the non-ephemeral band `20_000..44_000`, seeded by
/// PID + monotonic clock so parallel `nextest` processes never collide.
pub fn find_free_port_range(width: u16) -> (u16, u16) {
    assert!(width >= 1);
    if width == 1 {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let p = l.local_addr().expect("local_addr").port();
        return (p, p);
    }
    static NEXT: OnceLock<AtomicU16> = OnceLock::new();
    let counter = NEXT.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos() as u64;
        let offset = (u64::from(std::process::id())
            .wrapping_mul(313)
            .wrapping_add(nanos))
            % 20_000;
        AtomicU16::new(20_000 + offset as u16)
    });
    for _ in 0..400 {
        let base = counter.fetch_add(width + 17, Ordering::Relaxed);
        if base > 44_000 {
            counter.store(20_000, Ordering::Relaxed);
            continue;
        }
        let mut listeners = Vec::with_capacity(width as usize);
        let mut ok = true;
        for port in base..base + width {
            match TcpListener::bind(("127.0.0.1", port)) {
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
    panic!("failed to find free contiguous port range of width {width}");
}

/// Runs `git` using `lyrel_daemon::git_cli::run_git_checked` (direct `ucrt64\bin\git.exe` on Windows).
pub fn git(cwd: &Path, args: &[&str]) -> String {
    run_git_checked(
        args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: &[
                ("user.name", "Lyrel Test"),
                ("user.email", "test@lyrel.local"),
                ("commit.gpgsign", "false"),
            ],
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("git {args:?} failed in {}: {e}", cwd.display()))
    .stdout_lossy()
    .trim()
    .to_owned()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    for entry in fs::read_dir(src).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file type");
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else if ty.is_file() {
            fs::copy(entry.path(), &target).expect("copy seed file");
        }
    }
}

/// Copies a process-cached seed Git repository (`main` branch, 1 initial commit) in ~5ms.
pub fn seed_git_repo(dir: &Path) {
    static SEED: OnceLock<TempDir> = OnceLock::new();
    let seed = SEED.get_or_init(|| {
        let tmp = TempDir::new().expect("create git seed dir");
        git(tmp.path(), &["init", "-b", "main"]);
        git(tmp.path(), &["config", "user.name", "Lyrel Test"]);
        git(tmp.path(), &["config", "user.email", "test@lyrel.local"]);
        git(tmp.path(), &["config", "commit.gpgsign", "false"]);
        fs::write(tmp.path().join("README.md"), "hello\n").expect("write README");
        git(tmp.path(), &["add", "README.md"]);
        git(tmp.path(), &["commit", "-m", "initial commit"]);
        tmp
    });
    copy_dir_recursive(seed.path(), dir);
}

pub fn default_http_config(server_id: &str) -> HttpServerConfig {
    HttpServerConfig {
        server_id: server_id.to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    }
}

pub struct TestServer {
    pub home: TempDir,
    pub state: Arc<SharedDaemonState>,
    server: Option<DaemonHttpServer>,
    pub addr: SocketAddr,
}

impl TestServer {
    pub async fn start(server_id: &str) -> Self {
        let home = TempDir::new().expect("create temp home");
        Self::start_in(home, default_http_config(server_id), None, None).await
    }

    pub async fn start_in(
        home: TempDir,
        config: HttpServerConfig,
        providers: Option<Vec<Arc<dyn ProviderClient>>>,
        plugin_hook: Option<Arc<dyn SignInPluginHook>>,
    ) -> Self {
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
        let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
        let limiter = Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        ));
        let hook = plugin_hook.unwrap_or_else(|| Arc::new(NoopSignInPluginHook));
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            config.server_id.clone(),
            keypair,
            limiter,
            hook,
        ));
        let state = match providers {
            Some(list) => SharedDaemonState::initialize_with_providers(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
                list,
            ),
            None => SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
            ),
        }
        .expect("SharedDaemonState::initialize");
        let state = Arc::new(state);
        state.terminals.set_worker_executable(daemon_bin_exe());
        let server =
            DaemonHttpServer::bind("127.0.0.1:0".parse().unwrap(), Arc::clone(&state), config)
                .await
                .expect("bind DaemonHttpServer");
        let addr = server.local_addr();
        Self {
            home,
            state,
            server: Some(server),
            addr,
        }
    }

    pub async fn shutdown(mut self) {
        self.state.plugins.shutdown_all().await;
        self.state.terminals.shutdown(false);
        if let Some(server) = self.server.take() {
            server.shutdown().await;
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.state.terminals.shutdown(false);
    }
}

pub async fn connect_ws(addr: SocketAddr, client_id: &str) -> WsStream {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("connect ws");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "ownedSubscriptions": true,
            "owned_subscriptions": true,
            "evolvableHelloRejection": true,
            "terminal_chunked_replay": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("server_info timeout")
        .expect("ws closed")
        .expect("ws frame");
    assert!(frame.into_text().unwrap().contains("server_info"));
    ws
}

pub async fn connect_device_ws(
    addr: SocketAddr,
    client_id: &str,
    signing_key: &[u8; 32],
    public_key_b64: &str,
    invite: Option<&str>,
) -> (WsStream, Value) {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("connect ws");
    let mut hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "browser",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "device": { "alg": "ed25519", "publicKeyB64": public_key_b64, "label": client_id },
        "capabilities": { "owned_subscriptions": true, "evolvable_hello_rejection": true }
    });
    if let Some(tok) = invite {
        hello["invite"] = Value::String(tok.to_owned());
    }
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let challenge = recv_json(&mut ws, Duration::from_secs(5)).await;
    assert_eq!(challenge["type"], "hello.challenge");
    let sig = sign_device_auth(
        signing_key,
        challenge["serverId"].as_str().unwrap(),
        challenge["daemonPublicKeyB64"].as_str().unwrap(),
        challenge["nonce"].as_str().unwrap(),
    );
    ws.send(Message::Text(
        json!({ "type": "hello.proof", "alg": "ed25519", "signatureB64": sig })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let info = recv_json(&mut ws, Duration::from_secs(5)).await;
    (ws, info)
}

pub async fn recv_json(ws: &mut WsStream, timeout: Duration) -> Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("recv_json timeout")
            .expect("ws closed")
            .expect("ws err");
        if let Message::Text(txt) = frame {
            return serde_json::from_str(&txt).expect("valid JSON");
        }
    }
}

pub async fn send_rpc(ws: &mut WsStream, msg: Value, timeout: Duration) -> Value {
    let req_id = msg
        .get("requestId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    ws.send(Message::Text(
        json!({ "type": "session", "message": msg })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let v = recv_json(
            ws,
            deadline.saturating_duration_since(tokio::time::Instant::now()),
        )
        .await;
        if v["type"] != "session" {
            continue;
        }
        let inner = &v["message"];
        if let Some(ref exp) = req_id {
            let got = inner["payload"]["requestId"]
                .as_str()
                .or_else(|| inner["requestId"].as_str());
            if got != Some(exp.as_str()) {
                continue;
            }
        }
        return inner.clone();
    }
}

/// Initializes a `SharedDaemonState` in `home`, optionally writing `lyrel.json` and overriding
/// the password attempt limiter configuration.
pub fn build_daemon_state(
    home: &Path,
    server_id: &str,
    config_json: Option<Value>,
    limiter_cfg: Option<PasswordAttemptLimiterConfig>,
) -> Arc<SharedDaemonState> {
    if let Some(cfg) = config_json {
        fs::write(
            home.join("lyrel.json"),
            serde_json::to_string(&cfg).expect("serialize lyrel.json"),
        )
        .expect("write lyrel.json");
    }
    let db = Arc::new(DaemonDatabase::open(&home.join("lyrel.db")).expect("open db"));
    let keypair = DaemonKeyPair::load_or_generate(home).expect("load/gen keypair");
    let limiter = Arc::new(PasswordAttemptLimiter::new(limiter_cfg.unwrap_or_default()));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.to_path_buf(),
        server_id.to_owned(),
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
            home.to_path_buf(),
        )
        .expect("SharedDaemonState::initialize"),
    )
}

/// Binds a `DaemonHttpServer` on `127.0.0.1:0` with `default_http_config(server_id)`.
pub async fn start_http_server(state: Arc<SharedDaemonState>, server_id: &str) -> DaemonHttpServer {
    DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        state,
        default_http_config(server_id),
    )
    .await
    .expect("DaemonHttpServer::bind")
}

/// Connects a WebSocket client and sends `hello`, returning `(stream, first_reply)` without
/// asserting `server_info` (so callers can verify both acceptance and rejection frames).
pub async fn connect_ws_raw(
    addr: SocketAddr,
    client_id: &str,
    client_type: &str,
) -> (WsStream, Value) {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("ws connect");
    let hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": client_type,
        "protocolVersion": WS_PROTOCOL_VERSION,
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let reply = recv_json(&mut ws, Duration::from_secs(10)).await;
    (ws, reply)
}

/// Sends a JSON message wrapped inside `{ "type": "session", "message": msg }`.
pub async fn send_session(ws: &mut WsStream, msg: Value) {
    let wrapped = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(wrapped.to_string().into()))
        .await
        .unwrap();
}

/// Reads frames until a `session` envelope's inner `message` matches `pred`.
pub async fn recv_session_matching(
    ws: &mut WsStream,
    timeout: Duration,
    mut pred: impl FnMut(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let env = recv_json(ws, remaining).await;
        if env["type"] == "session" {
            let inner = env["message"].clone();
            if pred(&inner) {
                return inner;
            }
        }
    }
}

/// Sends a session RPC and waits for the matching `requestId` response (checking both
/// `inner["requestId"]` and `inner["payload"]["requestId"]`).
pub async fn send_and_wait_req(
    ws: &mut WsStream,
    msg: Value,
    request_id: &str,
    timeout: Duration,
) -> Value {
    send_session(ws, msg).await;
    recv_session_matching(ws, timeout, |inner| {
        inner.get("requestId").and_then(Value::as_str) == Some(request_id)
            || inner
                .get("payload")
                .and_then(|p| p.get("requestId"))
                .and_then(Value::as_str)
                == Some(request_id)
    })
    .await
}
