//! Offline behavioral tests for lightweight read-only Git metadata fast-path (reftable fallback)
//! and `WorkspaceGitRuntimeStore` stale/eviction semantics.

use std::fs;
use std::path::Path;

use lyrel_daemon::git_cli::{GitRunOptions, run_git, run_git_checked};
use lyrel_daemon::git_meta::{
    GitMetaSource, GitRefBackend, detect_ref_backend, read_git_meta_readonly,
};
use tempfile::TempDir;

fn init_repo(dir: &Path, branch: &str) -> String {
    run_git_checked(
        ["init", &format!("--initial-branch={branch}")],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["config", "user.email", "test@lyrel.local"],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["config", "user.name", "Lyrel Test"],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
    fs::write(dir.join("README.md"), "hello\n").unwrap();
    run_git_checked(
        ["add", "README.md"],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["commit", "-m", "initial"],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["rev-parse", "HEAD"],
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap()
    .stdout_lossy()
    .trim()
    .to_owned()
}

#[test]
fn git_meta_fast_path_reads_files_backend_topology_config_refs_and_merge_base() {
    let repo = TempDir::new().unwrap();
    let head_sha = init_repo(repo.path(), "main");
    run_git_checked(
        [
            "remote",
            "add",
            "origin",
            "https://github.com/lyrel/demo.git",
        ],
        GitRunOptions {
            cwd: Some(repo.path()),
            ..Default::default()
        },
    )
    .unwrap();

    let git_dir = repo.path().join(".git");
    assert_eq!(detect_ref_backend(&git_dir), GitRefBackend::Files);

    let meta = read_git_meta_readonly(repo.path()).unwrap();
    assert_eq!(meta.source, GitMetaSource::FastPath);
    assert_eq!(meta.topology.ref_backend, GitRefBackend::Files);
    assert!(!meta.topology.is_linked_worktree);
    assert_eq!(meta.head.branch.as_deref(), Some("main"));
    assert_eq!(meta.head.head_sha.as_deref(), Some(head_sha.as_str()));
    assert!(!meta.head.detached);
    assert!(!meta.head.unborn);
    assert_eq!(meta.remotes.len(), 1);
    assert_eq!(meta.remotes[0].name, "origin");
    assert_eq!(meta.remotes[0].url, "https://github.com/lyrel/demo.git");
    assert_eq!(
        meta.refs.get("refs/heads/main").map(String::as_str),
        Some(head_sha.as_str())
    );
    assert_eq!(meta.merge_base.as_deref(), Some(head_sha.as_str()));
}

#[test]
fn git_meta_reftable_detection_fails_closed_and_falls_back_to_git_cli() {
    let repo = TempDir::new().unwrap();
    let head_sha = init_repo(repo.path(), "main");

    // Try real git `--ref-format=reftable` if host git supports it; otherwise verify
    // synthetic reftable marker detection on a real git repo (plus CLI fallback).
    let reftable_dir = TempDir::new().unwrap();
    let real_reftable = run_git(
        ["init", "--ref-format=reftable", "--initial-branch=main"],
        GitRunOptions {
            cwd: Some(reftable_dir.path()),
            ..Default::default()
        },
    );
    if let Ok(out) = real_reftable
        && out.success()
    {
        run_git_checked(
            ["config", "user.email", "test@lyrel.local"],
            GitRunOptions {
                cwd: Some(reftable_dir.path()),
                ..Default::default()
            },
        )
        .unwrap();
        run_git_checked(
            ["config", "user.name", "Lyrel Test"],
            GitRunOptions {
                cwd: Some(reftable_dir.path()),
                ..Default::default()
            },
        )
        .unwrap();
        fs::write(reftable_dir.path().join("file.txt"), "reftable\n").unwrap();
        run_git_checked(
            ["add", "file.txt"],
            GitRunOptions {
                cwd: Some(reftable_dir.path()),
                ..Default::default()
            },
        )
        .unwrap();
        run_git_checked(
            ["commit", "-m", "init reftable"],
            GitRunOptions {
                cwd: Some(reftable_dir.path()),
                ..Default::default()
            },
        )
        .unwrap();
        let expected_sha = run_git_checked(
            ["rev-parse", "HEAD"],
            GitRunOptions {
                cwd: Some(reftable_dir.path()),
                ..Default::default()
            },
        )
        .unwrap()
        .stdout_lossy()
        .trim()
        .to_owned();

        assert_eq!(
            detect_ref_backend(&reftable_dir.path().join(".git")),
            GitRefBackend::Reftable
        );
        let meta = read_git_meta_readonly(reftable_dir.path()).unwrap();
        assert_eq!(meta.source, GitMetaSource::CliFallback);
        assert_eq!(meta.topology.ref_backend, GitRefBackend::Reftable);
        assert_eq!(meta.head.branch.as_deref(), Some("main"));
        assert_eq!(meta.head.head_sha.as_deref(), Some(expected_sha.as_str()));
        return;
    }

    // Fallback check for older Git versions lacking `--ref-format=reftable`:
    // mark `.git/reftable` directory and confirm fail-closed CLI fallback still returns true HEAD.
    fs::create_dir_all(repo.path().join(".git").join("reftable")).unwrap();
    assert_eq!(
        detect_ref_backend(&repo.path().join(".git")),
        GitRefBackend::Reftable
    );
    let meta = read_git_meta_readonly(repo.path()).unwrap();
    assert_eq!(meta.source, GitMetaSource::CliFallback);
    assert_eq!(meta.topology.ref_backend, GitRefBackend::Reftable);
    assert_eq!(meta.head.branch.as_deref(), Some("main"));
    assert_eq!(meta.head.head_sha.as_deref(), Some(head_sha.as_str()));
}

#[test]
fn workspace_git_runtime_store_stale_and_last_workspace_eviction_semantics() {
    use lyrel_daemon::workspace_git_runtime::WorkspaceGitRuntimeStore;
    use serde_json::json;

    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let store = WorkspaceGitRuntimeStore::new();

    // Two workspaces share dir_a; one workspace uses dir_b.
    store.register_workspace("ws_1", dir_a.path());
    store.register_workspace("ws_2", dir_a.path());
    store.register_workspace("ws_3", dir_b.path());
    assert_eq!(store.active_entry_count(), 2);
    assert_eq!(store.active_workspace_count(dir_a.path()), 2);

    // Seed initial snapshot.
    let snap = store.upsert_git_snapshot(dir_a.path(), json!({ "branch": "main" }), true);
    assert!(snap.meta.refreshed);
    assert!(!store.is_stale(dir_a.path()));

    // Mark dir_a stale; snapshot is retained for instant reconnect reads.
    assert!(store.mark_stale(dir_a.path()));
    assert!(store.is_stale(dir_a.path()));
    assert_eq!(
        store.get(dir_a.path()).unwrap().git,
        Some(json!({ "branch": "main" }))
    );

    // Git read with `refreshed == false` MUST NOT clear stale.
    let unrefreshed = store.upsert_git_snapshot(dir_a.path(), json!({ "branch": "main" }), false);
    assert!(!unrefreshed.meta.refreshed);
    assert!(store.is_stale(dir_a.path()));

    // Forge-only polling MUST NOT clear stale and MUST preserve existing git snapshot.
    let with_forge = store.upsert_forge_snapshot(dir_a.path(), json!({ "pr": 42 }));
    assert_eq!(with_forge.git, Some(json!({ "branch": "main" })));
    assert_eq!(with_forge.forge, Some(json!({ "pr": 42 })));
    assert!(!with_forge.meta.refreshed);
    assert!(store.is_stale(dir_a.path()));

    // In-flight read invalidated mid-flight (stale_epoch bumped) MUST NOT clear stale.
    let epoch_before = store.stale_epoch(dir_a.path());
    assert!(store.mark_stale(dir_a.path()));
    let stale_read = store.upsert_git_snapshot_for_epoch(
        dir_a.path(),
        json!({ "branch": "stale-read" }),
        true,
        epoch_before,
    );
    assert!(!stale_read.meta.refreshed);
    assert!(store.is_stale(dir_a.path()));

    // Fresh Git read matching current epoch with `refreshed == true` clears stale and preserves forge.
    let epoch_now = store.stale_epoch(dir_a.path());
    let refreshed = store.upsert_git_snapshot_for_epoch(
        dir_a.path(),
        json!({ "branch": "feat/ok" }),
        true,
        epoch_now,
    );
    assert!(refreshed.meta.refreshed);
    assert_eq!(refreshed.forge, Some(json!({ "pr": 42 })));
    assert!(!store.is_stale(dir_a.path()));

    // Removing the first workspace sharing dir_a MUST NOT evict the cached entry or stale flag.
    store.mark_stale(dir_a.path());
    assert!(!store.unregister_workspace("ws_1", dir_a.path()));
    assert_eq!(store.active_workspace_count(dir_a.path()), 1);
    assert!(store.is_stale(dir_a.path()));
    assert!(store.get(dir_a.path()).is_some());

    // Removing the LAST workspace sharing dir_a evicts both snapshot and stale marker.
    assert!(store.unregister_workspace_by_id("ws_2"));
    assert_eq!(store.active_workspace_count(dir_a.path()), 0);
    assert!(!store.is_stale(dir_a.path()));
    assert!(store.get(dir_a.path()).is_none());
    assert_eq!(store.active_entry_count(), 1);

    // Path boundary check on mark_stale_under_root: sibling directory must not match.
    let parent = TempDir::new().unwrap();
    let repo = parent.path().join("repo");
    let sibling = parent.path().join("repo-other");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    store.register_workspace("ws_repo", &repo);
    store.register_workspace("ws_sibling", &sibling);
    assert_eq!(store.mark_stale_under_root(&repo), 1);
    assert!(store.is_stale(&repo));
    assert!(!store.is_stale(&sibling));
}

#[tokio::test]
async fn git_root_watcher_dedups_lexical_roots_and_degrades_on_canary_timeout() {
    use std::io;
    use std::sync::Arc;
    use std::time::Duration;

    use lyrel_daemon::git_root_watcher::{
        GitChangeSource, GitRootWatchBackend, GitRootWatcherConfig, GitRootWatcherManager,
        INITIAL_POLL_BACKOFF, MAX_POLL_BACKOFF, WatchHandle, WatchMode, next_poll_backoff,
    };
    use lyrel_daemon::workspace_git_runtime::WorkspaceGitRuntimeStore;
    use tokio_util::sync::CancellationToken;

    // Pure backoff schedule verification: 5s -> 10s -> 20s -> 40s -> 60s -> 60s.
    let mut b = INITIAL_POLL_BACKOFF;
    assert_eq!(b, Duration::from_secs(5));
    b = next_poll_backoff(b, MAX_POLL_BACKOFF);
    assert_eq!(b, Duration::from_secs(10));
    b = next_poll_backoff(b, MAX_POLL_BACKOFF);
    assert_eq!(b, Duration::from_secs(20));
    b = next_poll_backoff(b, MAX_POLL_BACKOFF);
    assert_eq!(b, Duration::from_secs(40));
    b = next_poll_backoff(b, MAX_POLL_BACKOFF);
    assert_eq!(b, Duration::from_secs(60));
    b = next_poll_backoff(b, MAX_POLL_BACKOFF);
    assert_eq!(b, Duration::from_secs(60));

    // Silent backend whose canary never fires.
    struct SilentHandle;
    impl WatchHandle for SilentHandle {}
    struct SilentBackend;
    impl GitRootWatchBackend for SilentBackend {
        fn start_non_recursive_watch(
            &self,
            _git_dir: &Path,
            _on_event: Arc<dyn Fn(Option<&str>) + Send + Sync>,
        ) -> io::Result<Box<dyn WatchHandle>> {
            Ok(Box::new(SilentHandle))
        }
    }

    let repo = TempDir::new().unwrap();
    let _ = init_repo(repo.path(), "main");

    let store = Arc::new(WorkspaceGitRuntimeStore::new());
    store.register_workspace("ws_watch", repo.path());
    let shutdown = CancellationToken::new();
    let manager = GitRootWatcherManager::new(
        GitRootWatcherConfig {
            canary_timeout: Duration::from_millis(80),
            initial_poll_backoff: Duration::from_millis(60),
            max_poll_backoff: Duration::from_millis(240),
            backend: Arc::new(SilentBackend),
        },
        Arc::clone(&store),
        shutdown.clone(),
    );
    let mut rx = manager.subscribe();

    // Runs cleanly even with zero projects.
    assert_eq!(manager.watcher_count(), 0);

    // Lexical equivalents share EXACTLY one watcher.
    let trailing = Path::new(&format!("{}/", repo.path().display())).to_path_buf();
    let dotted = repo.path().join(".");
    manager.watch_project_root("prj_1", repo.path());
    manager.watch_project_root("prj_2", &trailing);
    manager.watch_project_root("prj_3", &dotted);
    assert_eq!(manager.watcher_count(), 1);

    // Wait for canary timeout -> automatic PollingFallback degradation.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(st) = manager.status(repo.path())
            && st.mode == WatchMode::PollingFallback
        {
            assert!(!st.canary_verified);
            assert!(st.last_error.as_deref().unwrap_or("").contains("canary"));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for PollingFallback degradation"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Mutate `.git/HEAD` and confirm polling fallback detects it and marks runtime store stale.
    run_git_checked(
        ["checkout", "-b", "feat/polled"],
        GitRunOptions {
            cwd: Some(repo.path()),
            ..Default::default()
        },
    )
    .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("timed out waiting for polling fallback event")
        .expect("broadcast closed");
    assert_eq!(ev.mode, WatchMode::PollingFallback);
    assert_eq!(ev.source, GitChangeSource::PollingFallback);
    assert!(store.is_stale(repo.path()));

    // Removing first two projects keeps the single watcher alive; removing the last stops it.
    assert!(!manager.unwatch_project("prj_1"));
    assert!(!manager.unwatch_project("prj_2"));
    assert_eq!(manager.watcher_count(), 1);
    assert!(manager.unwatch_project("prj_3"));
    assert_eq!(manager.watcher_count(), 0);
    shutdown.cancel();
}

#[tokio::test]
async fn daemon_ws_e2e_project_key_icons_and_git_root_watcher_lifecycle() {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::Duration;

    use base64::Engine as _;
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
    use lyrel_daemon::projects::project_icons_dir;
    use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
    use serde_json::{Value, json};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message;

    let home = TempDir::new().unwrap();
    let repo_a = TempDir::new().unwrap();
    let repo_b = TempDir::new().unwrap();
    let _ = init_repo(repo_a.path(), "main");
    let _ = init_repo(repo_b.path(), "main");
    run_git_checked(
        ["remote", "add", "origin", "git@github.com:Lyrel/Demo.git"],
        GitRunOptions {
            cwd: Some(repo_a.path()),
            ..Default::default()
        },
    )
    .unwrap();
    run_git_checked(
        ["remote", "add", "origin", "https://github.com/lyrel/demo"],
        GitRunOptions {
            cwd: Some(repo_b.path()),
            ..Default::default()
        },
    )
    .unwrap();

    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_git_meta_test".to_owned(),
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
        .unwrap(),
    );
    let server = DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&state),
        HttpServerConfig {
            server_id: "srv_git_meta_test".to_owned(),
            worker_pid: std::process::id(),
            allowed_hosts: HashSet::new(),
            allowed_origins: HashSet::new(),
            bearer_token: None,
            internal_token: None,
            ws_timing: ServerTimingConfig::default(),
            static_dir: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(state.git_root_watcher.watcher_count(), 0);

    let (mut ws, _) = connect_async(format!("ws://{}/ws", server.local_addr()))
        .await
        .unwrap();
    ws.send(Message::Text(
        json!({
            "type": "hello",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "clientId": "git-meta-client",
            "clientType": "browser",
            "capabilities": { "ownedSubscriptions": true }
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let _hello_reply = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    async fn send_rpc(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        msg: Value,
    ) -> Value {
        let env = json!({ "type": "session", "message": msg }).to_string();
        ws.send(Message::Text(env.into())).await.unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str::<Value>(&frame.into_text().unwrap()).unwrap()
    }

    let add_a = send_rpc(
        &mut ws,
        json!({
            "type": "project.add.request",
            "requestId": "req-a",
            "cwd": repo_a.path().to_string_lossy(),
        }),
    )
    .await;
    let id_a = add_a["message"]["payload"]["project"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        add_a["message"]["payload"]["project"]["projectKey"].as_str(),
        Some("github.com/lyrel/demo")
    );

    let add_b = send_rpc(
        &mut ws,
        json!({
            "type": "project.add.request",
            "requestId": "req-b",
            "cwd": repo_b.path().to_string_lossy(),
        }),
    )
    .await;
    let id_b = add_b["message"]["payload"]["project"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(id_a, id_b);
    assert_eq!(
        add_b["message"]["payload"]["project"]["projectKey"].as_str(),
        Some("github.com/lyrel/demo")
    );
    assert_eq!(state.git_root_watcher.watcher_count(), 2);

    // Store & fetch custom icon over WS.
    let raw_png = b"\x89PNG\r\n\x1a\nws-icon";
    let b64 = base64::engine::general_purpose::STANDARD.encode(raw_png);
    let set_ok = send_rpc(
        &mut ws,
        json!({
            "type": "project.icon.set.request",
            "requestId": "req-icon-set",
            "projectId": id_a,
            "source": { "extension": "png", "dataBase64": b64 },
        }),
    )
    .await;
    assert_eq!(
        set_ok["message"]["type"].as_str(),
        Some("project.icon.set.response")
    );
    assert!(
        project_icons_dir(home.path())
            .join(format!("{id_a}.png"))
            .is_file()
    );

    let get_ok = send_rpc(
        &mut ws,
        json!({
            "type": "project.icon.get.request",
            "requestId": "req-icon-get",
            "projectId": id_a,
        }),
    )
    .await;
    assert_eq!(
        get_ok["message"]["payload"]["icon"]["mimeType"].as_str(),
        Some("image/png")
    );
    assert_eq!(
        get_ok["message"]["payload"]["icon"]["dataBase64"].as_str(),
        Some(b64.as_str())
    );

    // Disallowed extension is rejected.
    let set_bad = send_rpc(
        &mut ws,
        json!({
            "type": "project.icon.set.request",
            "requestId": "req-icon-bad",
            "projectId": id_a,
            "source": { "extension": "../exe", "dataBase64": b64 },
        }),
    )
    .await;
    assert_eq!(
        set_bad["message"]["payload"]["code"].as_str(),
        Some("invalid_project_icon")
    );

    // Removing both projects stops both `.git` root watchers.
    let _ = send_rpc(
        &mut ws,
        json!({
            "type": "project.remove.request",
            "requestId": "req-rm-a",
            "projectId": id_a,
        }),
    )
    .await;
    assert_eq!(state.git_root_watcher.watcher_count(), 1);
    let _ = send_rpc(
        &mut ws,
        json!({
            "type": "project.remove.request",
            "requestId": "req-rm-b",
            "projectId": id_b,
        }),
    )
    .await;
    assert_eq!(state.git_root_watcher.watcher_count(), 0);

    server.shutdown().await;
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn git_root_watcher_native_canary_verifies_and_detects_real_git_changes() {
    use std::sync::Arc;
    use std::time::Duration;

    use lyrel_daemon::git_root_watcher::{
        GitChangeSource, GitRootWatcherConfig, GitRootWatcherManager, WatchMode,
    };
    use lyrel_daemon::workspace_git_runtime::WorkspaceGitRuntimeStore;
    use tokio_util::sync::CancellationToken;

    let repo = TempDir::new().unwrap();
    let _ = init_repo(repo.path(), "main");

    let store = Arc::new(WorkspaceGitRuntimeStore::new());
    store.register_workspace("ws_native", repo.path());
    let shutdown = CancellationToken::new();
    let manager = GitRootWatcherManager::new(
        GitRootWatcherConfig::default(),
        Arc::clone(&store),
        shutdown.clone(),
    );
    let mut rx = manager.subscribe();
    manager.watch_project_root("prj_native", repo.path());

    // Wait for real OS canary probe to verify NativeEvent mode.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(st) = manager.status(repo.path())
            && st.mode == WatchMode::NativeEvent
        {
            assert!(st.canary_verified);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "native .git canary did not verify: {:?}",
            manager.status(repo.path())
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Mutate `.git/HEAD` via real git CLI and assert native event fires and marks store stale.
    run_git_checked(
        ["checkout", "-b", "feat/native-watch"],
        GitRunOptions {
            cwd: Some(repo.path()),
            ..Default::default()
        },
    )
    .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(4), rx.recv())
        .await
        .expect("timed out waiting for native .git event")
        .expect("broadcast closed");
    assert_eq!(ev.mode, WatchMode::NativeEvent);
    assert_eq!(ev.source, GitChangeSource::NativeEvent);
    assert!(store.is_stale(repo.path()));

    shutdown.cancel();
}
