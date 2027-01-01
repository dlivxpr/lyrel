//! Integration test verifying that archiving a managed Git worktree workspace while
//! `FileObserverService`, `DirectoryWatchManager`, `DiffService`, `WorkspaceCheckoutWatcher`,
//! and a real `TerminalService` (`lyrel-terminal-worker` + `cmd.exe` / `/bin/sh`) hold active
//! directory/PTY handles releases every OS handle cleanly and deletes the worktree directory.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::file_observer::{
    FileObservationPrecision, SubscribeOptions,
};
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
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

fn daemon_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lyrel-daemon"))
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("README.md"), "hello\n").unwrap();
    fs::write(dir.join("src").join("lib.rs"), "pub fn init() {}\n").unwrap();
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.email", "test@lyrel.dev"]);
    git(dir, &["config", "user.name", "Lyrel Test"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);
}

async fn start_server(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_archive_handles_e2e".to_owned(),
        keypair,
        Arc::new(PasswordAttemptLimiter::new(
            PasswordAttemptLimiterConfig::default(),
        )),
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
        .expect("init state"),
    );
    state.terminals.set_worker_executable(daemon_bin());
    let config = HttpServerConfig {
        server_id: "srv_archive_handles_e2e".to_owned(),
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

async fn connect_ws(addr: SocketAddr) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("connect ws");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": format!("archive-handles-test-{}", uuid::Uuid::new_v4().simple()),
        "clientType": "browser",
        "capabilities": {
            "ownedSubscriptions": true,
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
    let txt = msg.into_text().unwrap();
    assert!(txt.contains("server_info"), "expected server_info, got {txt}");
    ws
}

async fn send_rpc_collecting(
    ws: &mut WsStream,
    msg: Value,
    timeout: Duration,
    observed: &mut Vec<Value>,
) -> Value {
    let req_id = msg["requestId"].as_str().expect("requestId").to_owned();
    let envelope = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .unwrap_or_else(|_| panic!("timeout waiting response for {req_id}"))
            .expect("stream closed")
            .expect("ws frame");
        let txt = match frame {
            Message::Text(t) => t,
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => continue,
            other => panic!("unexpected ws frame: {other:?}"),
        };
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] != "session" {
            continue;
        }
        let inner = &v["message"];
        let actual_id = inner["payload"]["requestId"]
            .as_str()
            .or_else(|| inner["requestId"].as_str());
        if actual_id == Some(req_id.as_str()) {
            return inner.clone();
        }
        observed.push(inner.clone());
    }
}

async fn send_rpc_matching(ws: &mut WsStream, msg: Value, timeout: Duration) -> Value {
    let mut ignored = Vec::new();
    send_rpc_collecting(ws, msg, timeout, &mut ignored).await
}

#[tokio::test]
async fn archive_worktree_releases_watchers_and_active_windows_terminal_cleanly() {
    let home = TempDir::new().expect("temp home");
    let repo_dir = home.path().join("repo");
    init_repo(&repo_dir);

    let (server, state) = start_server(&home).await;
    let mut ws = connect_ws(server.local_addr()).await;

    // 1. Add project & create managed worktree workspace.
    let add_proj = send_rpc_matching(
        &mut ws,
        json!({
            "type": "project.add.request",
            "requestId": "req-prj-1",
            "cwd": repo_dir.to_string_lossy(),
        }),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(add_proj["type"], "project.add.response", "{add_proj}");
    let project_id = add_proj["payload"]["project"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();

    let create_ws = send_rpc_matching(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-ws-1",
            "title": "Locked Handles Test",
            "source": {
                "isolation": "new_worktree",
                "projectId": project_id,
                "repoRoot": repo_dir.to_string_lossy(),
                "baseRef": "main",
                "branchAction": "branch_off",
                "branchName": "feat/locked-handles-e2e"
            }
        }),
        Duration::from_secs(15),
    )
    .await;
    assert_eq!(create_ws["type"], "workspace.create.response", "{create_ws}");
    let ws_id = create_ws["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let wt_cwd_str = create_ws["payload"]["workspace"]["cwd"]
        .as_str()
        .unwrap()
        .to_owned();
    let wt_cwd = PathBuf::from(&wt_cwd_str);
    assert!(wt_cwd.is_dir());

    // 2. Attach direct FileObserverService watch, DirectoryWatchManager, and DiffService on wt_cwd.
    let mut direct_opts = SubscribeOptions::new(wt_cwd.clone());
    direct_opts.precision = FileObservationPrecision::Changes;
    direct_opts.max_attempts = Some(1);
    let _direct_sub = state
        .file_observer
        .subscribe(direct_opts, Arc::new(|_| {}))
        .await
        .expect("direct FileObserverService subscribe");

    let dir_sub = send_rpc_matching(
        &mut ws,
        json!({
            "type": "lyrel.fs.directory.subscribe.request",
            "requestId": "req-dir-sub-1",
            "cwd": wt_cwd_str,
            "path": "",
        }),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        dir_sub["type"], "lyrel.fs.directory.subscribe.response",
        "{dir_sub}"
    );

    let diff_sub = send_rpc_matching(
        &mut ws,
        json!({
            "type": "diff.subscribe.request",
            "requestId": "req-diff-sub-1",
            "cwd": wt_cwd_str,
            "base": "HEAD",
            "head": "WORKING",
        }),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(diff_sub["type"], "diff.subscribe.response", "{diff_sub}");

    // 3. Spawn real terminals (`cmd.exe` on Windows, `/bin/sh` on Unix) rooted BOTH directly
    //    at `wt_cwd` AND inside `wt_cwd/src` so exact root CWD matching, subdirectory CWD
    //    matching, and worker ConPTY release are all verified.
    let shell_cmd = if cfg!(windows) {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned())
    } else {
        "/bin/sh".to_owned()
    };
    let root_term_res = send_rpc_matching(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "req-term-root",
            "cwd": wt_cwd_str,
            "workspaceId": ws_id,
            "name": "Worktree Root Shell",
            "command": shell_cmd,
            "args": [],
            "size": { "rows": 24, "cols": 80 }
        }),
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(
        root_term_res["type"], "create_terminal_response",
        "{root_term_res}"
    );
    assert_eq!(
        root_term_res["payload"]["terminal"]["alive"], true,
        "{root_term_res}"
    );

    let wt_sub_cwd = wt_cwd.join("src");
    let term_res = send_rpc_matching(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "req-term-1",
            "cwd": wt_sub_cwd.to_string_lossy(),
            "workspaceId": ws_id,
            "name": "Worktree Shell",
            "command": shell_cmd,
            "args": [],
            "size": { "rows": 24, "cols": 80 }
        }),
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(term_res["type"], "create_terminal_response", "{term_res}");
    assert_eq!(term_res["payload"]["terminal"]["alive"], true, "{term_res}");

    // Verify handles are genuinely active prior to archiving.
    assert!(state.file_observer.active_subscription_count().await >= 4);
    assert_eq!(state.directory_watch.active_subscription_count(), 1);
    assert_eq!(state.checkout_worktree_watcher.watched_cwd_count(), 1);
    assert_eq!(state.diff_service.stats().active_subscriptions, 1);

    // 4. Archive the workspace (`force: true`) and assert full cleanup, deletion on disk,
    //    and immediate `workspace_update` broadcast with `archivedAt`.
    let mut events_during_archive = Vec::new();
    let archive_res = send_rpc_collecting(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-arch-1",
            "workspaceId": ws_id,
            "force": true,
        }),
        Duration::from_secs(20),
        &mut events_during_archive,
    )
    .await;
    assert_eq!(
        archive_res["type"], "archive_workspace_response",
        "{archive_res}"
    );
    assert_eq!(
        archive_res["payload"]["directoryRemoved"], true,
        "worktree directory should be removed cleanly: {archive_res}"
    );
    assert_eq!(
        archive_res["payload"]["directoryLeftBehind"], false,
        "worktree directory must not remain locked: {archive_res}"
    );
    assert!(
        !wt_cwd.exists(),
        "worktree path {} should no longer exist",
        wt_cwd.display()
    );
    assert_eq!(state.directory_watch.active_subscription_count(), 0);
    assert_eq!(state.checkout_worktree_watcher.watched_cwd_count(), 0);
    assert_eq!(state.diff_service.stats().active_subscriptions, 0);
    assert_eq!(state.file_observer.active_subscription_count().await, 0);
    assert!(
        state
            .terminals
            .list_terminals(None, Some(&ws_id))
            .await
            .unwrap()
            .into_iter()
            .all(|t| !t.alive),
        "all workspace terminals must be dead after archive"
    );

    let has_archived_update = |events: &[Value]| {
        events.iter().any(|ev| {
            ev["type"] == "workspace_update"
                && ev["payload"]["workspace"]["workspaceId"] == ws_id
                && ev["payload"]["workspace"]["archivedAt"].is_string()
        })
    };
    if !has_archived_update(&events_during_archive) {
        let update_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < update_deadline {
            let Ok(Some(Ok(frame))) =
                tokio::time::timeout_at(update_deadline, ws.next()).await
            else {
                break;
            };
            let Message::Text(txt) = frame else {
                continue;
            };
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v["type"] == "session" {
                events_during_archive.push(v["message"].clone());
                if has_archived_update(&events_during_archive) {
                    break;
                }
            }
        }
    }
    assert!(
        has_archived_update(&events_during_archive),
        "expected workspace_update with archivedAt for {ws_id}, got: {events_during_archive:?}"
    );

    state.terminals.shutdown(false);
    server.shutdown().await;
}
