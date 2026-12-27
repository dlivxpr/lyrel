//! Offline black-box WebSocket + real temporary Git repository integration tests for Slice 3
//! Ticket 04: Checkout/Git Session RPCs, single-commit diff, binary `diff` (`0x40`–`0x42`)
//! subscriptions, `compare`-key aggregation, `RecordCache`, `FileObserverService` recomputation,
//! UTF-16 syntax highlighting, and `256 KiB` batching.

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::diff_service::{
    CompareSpec, DiffServiceConfig, compute_diff_revision, encode_revision_frames,
    highlight_line_utf16,
};
use lyrel_daemon::file_guard::DaemonStateGuard;
use lyrel_daemon::git_cli::{GitRunOptions, run_git_checked};
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::binary::diff::{
    DiffContentKind, DiffFrame, DiffHighlightStyle, decode_diff_frame,
};
use lyrel_protocol::limits::{DIFF_BATCH_BYTES, WS_PROTOCOL_VERSION};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn start_test_server(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_s3_04_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let state = Arc::new(
        SharedDaemonState::initialize_with_providers(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
            Vec::new(),
        )
        .expect("SharedDaemonState::initialize_with_providers"),
    );
    let config = HttpServerConfig {
        server_id: "srv_s3_04_test".to_owned(),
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

async fn connect_admitted(addr: SocketAddr, client_id: &str) -> WsStream {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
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
    assert!(txt.contains("server_info"), "expected server_info: {txt}");
    ws
}

async fn send_session(ws: &mut WsStream, msg: Value) {
    let env = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
}

async fn rpc_wait(ws: &mut WsStream, msg: Value, request_id: &str) -> (Value, Vec<DiffFrame>) {
    send_session(ws, msg).await;
    let mut bin_frames = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remain.is_zero(), "timed out waiting for {request_id}");
        let raw = tokio::time::timeout(remain, ws.next())
            .await
            .expect("ws timeout")
            .expect("ws stream ended")
            .expect("ws frame err");
        match raw {
            Message::Text(txt) => {
                let env: Value = serde_json::from_str(&txt).unwrap();
                let inner = env.get("message").unwrap_or(&env);
                if inner
                    .get("payload")
                    .and_then(|p| p.get("requestId"))
                    .and_then(Value::as_str)
                    == Some(request_id)
                {
                    return (inner.clone(), bin_frames);
                }
            }
            Message::Binary(bin) => {
                bin_frames.push(decode_diff_frame(&bin).expect("valid diff frame"));
            }
            _ => {}
        }
    }
}

async fn recv_diff_revision(ws: &mut WsStream, timeout: Duration) -> (Vec<DiffFrame>, Vec<usize>) {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut frames = Vec::new();
    let mut raw_sizes = Vec::new();
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remain.is_zero(), "timed out waiting for DiffFrame::End");
        let raw = tokio::time::timeout(remain, ws.next())
            .await
            .expect("timeout waiting for binary diff frame")
            .expect("stream closed")
            .expect("ws error");
        if let Message::Binary(bin) = raw {
            raw_sizes.push(bin.len());
            let decoded = decode_diff_frame(&bin).expect("valid diff binary frame");
            let is_end = matches!(decoded, DiffFrame::End(_));
            frames.push(decoded);
            if is_end {
                return (frames, raw_sizes);
            }
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    run_git_checked(
        args,
        GitRunOptions {
            cwd: Some(dir),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("git {args:?} failed: {e}"))
    .stdout_lossy()
    .trim()
    .to_owned()
}

fn init_repo(dir: &Path, branch: &str) -> String {
    git(dir, &["init", &format!("--initial-branch={branch}")]);
    git(dir, &["config", "user.email", "dev@lyrel.local"]);
    git(dir, &["config", "user.name", "Lyrel Dev"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    fs::write(dir.join("README.md"), "hello\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "initial commit"]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn utf16_highlight_runs_cover_emoji_surrogates_cjk_and_bom() {
    let lines = [
        ("", "rs"),
        (
            "\u{feff}let msg = \"你好 🚀🦀👨‍👩‍👧‍👦 café\"; // comment 🎉",
            "rs",
        ),
        ("const fn = (x: number) => 42; // 日本語", "ts"),
        ("# Heading 🚀 中文", "md"),
        ("def greet(): return 'héllo 🌍' # note", "py"),
    ];
    for (line, ext) in lines {
        let runs = highlight_line_utf16(line, ext);
        let expected_u16 = line.encode_utf16().count() as u64;
        let sum: u64 = runs.iter().map(|r| r.length).sum();
        assert!(
            runs.iter().all(|r| r.length >= 1),
            "zero-length run in {line:?}"
        );
        assert_eq!(
            sum, expected_u16,
            "UTF-16 run sum mismatch for {line:?}: runs={runs:?}"
        );
    }
    let md_runs = highlight_line_utf16("# Heading 🚀 中文", "md");
    assert_eq!(md_runs.len(), 1);
    assert_eq!(md_runs[0].style, DiffHighlightStyle::Heading);
}

#[tokio::test]
async fn checkout_status_refresh_and_runtime_store_stale_semantics() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path(), "main");

    let (server, state) = start_test_server(&home).await;
    let mut ws = connect_admitted(server.local_addr(), "c-status").await;

    state
        .git_runtime_store
        .register_workspace("ws-1", repo.path());
    assert!(state.git_runtime_store.mark_stale(repo.path()));
    // Forge-only snapshot MUST NOT clear staleCwds.
    state
        .git_runtime_store
        .upsert_forge_snapshot(repo.path(), json!({ "pr": null }));
    assert!(state.git_runtime_store.is_stale(repo.path()));

    fs::write(repo.path().join("README.md"), "modified\n").unwrap();
    fs::write(repo.path().join("new.txt"), "untracked\n").unwrap();

    let (resp, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.refresh.request",
            "cwd": repo.path().to_string_lossy(),
            "requestId": "req-refresh-1",
        }),
        "req-refresh-1",
    )
    .await;
    assert_eq!(resp["type"], "checkout.refresh.response");
    assert_eq!(resp["payload"]["refreshed"], true);
    assert_eq!(resp["payload"]["meta"]["refreshed"], true);
    assert_eq!(resp["payload"]["meta"]["isStale"], false);
    assert_eq!(resp["payload"]["branch"], "main");
    assert_eq!(resp["payload"]["isDirty"], true);
    assert!(!state.git_runtime_store.is_stale(repo.path()));

    let (st_resp, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_status_request",
            "cwd": repo.path().to_string_lossy(),
            "requestId": "req-status-1",
        }),
        "req-status-1",
    )
    .await;
    assert_eq!(st_resp["type"], "checkout_status_response");
    assert!(
        st_resp["payload"]["unstaged"]
            .as_array()
            .unwrap()
            .contains(&json!("README.md"))
    );
    assert!(
        st_resp["payload"]["untracked"]
            .as_array()
            .unwrap()
            .contains(&json!("new.txt"))
    );

    server.shutdown().await;
}

#[tokio::test]
async fn checkout_commit_generates_message_honoring_project_config() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path(), "main");

    fs::write(
        repo.path().join("lyrel.json"),
        serde_json::to_string_pretty(&json!({
            "metadataGeneration": {
                "commitMessage": {
                    "instructions": "Use conventional commits with concise scope."
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(repo.path().join("src")).unwrap();
    fs::write(repo.path().join("src/widget.rs"), "pub fn run() {}\n").unwrap();

    let (server, _state) = start_test_server(&home).await;
    let mut ws = connect_admitted(server.local_addr(), "c-commit").await;

    // 1. Explicit commit with addAll.
    let (r1, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_commit_request",
            "cwd": repo.path().to_string_lossy(),
            "message": "chore: add config",
            "addAll": true,
            "requestId": "req-c1",
        }),
        "req-c1",
    )
    .await;
    assert_eq!(r1["type"], "checkout_commit_response");
    assert_eq!(r1["payload"]["ok"], true);
    assert_eq!(r1["payload"]["generatedMessage"], false);

    // 2. Generated commit message honoring `metadataGeneration.commitMessage`.
    fs::write(repo.path().join("src/helper.rs"), "pub fn help() {}\n").unwrap();
    let (r2, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_commit_request",
            "cwd": repo.path().to_string_lossy(),
            "addAll": true,
            "requestId": "req-c2",
        }),
        "req-c2",
    )
    .await;
    assert_eq!(r2["type"], "checkout_commit_response");
    assert_eq!(r2["payload"]["ok"], true);
    assert_eq!(r2["payload"]["generatedMessage"], true);
    assert_eq!(
        r2["payload"]["metadataInstructions"],
        "Use conventional commits with concise scope."
    );
    let msg = r2["payload"]["message"].as_str().unwrap();
    assert!(
        msg.starts_with("feat(src):"),
        "unexpected generated message: {msg}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn checkout_merge_and_merge_from_base_report_exact_conflict_files() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path(), "main");

    fs::write(repo.path().join("conflict-a.txt"), "base-a\n").unwrap();
    fs::write(repo.path().join("conflict-b.txt"), "base-b\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "add conflict base files"]);

    // Feature branch modifies both files.
    git(repo.path(), &["switch", "-c", "feature"]);
    fs::write(repo.path().join("conflict-a.txt"), "feature-a\n").unwrap();
    fs::write(repo.path().join("conflict-b.txt"), "feature-b\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "feature edits"]);

    // Main branch diverges on both files.
    git(repo.path(), &["switch", "main"]);
    fs::write(repo.path().join("conflict-a.txt"), "main-a\n").unwrap();
    fs::write(repo.path().join("conflict-b.txt"), "main-b\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "main edits"]);

    let (server, _state) = start_test_server(&home).await;
    let mut ws = connect_admitted(server.local_addr(), "c-merge").await;

    let (merge_resp, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_merge_request",
            "cwd": repo.path().to_string_lossy(),
            "branch": "feature",
            "requestId": "req-merge-conflict",
        }),
        "req-merge-conflict",
    )
    .await;
    assert_eq!(merge_resp["type"], "checkout_merge_response");
    assert_eq!(merge_resp["payload"]["ok"], false);
    assert_eq!(merge_resp["payload"]["hasConflicts"], true);
    assert_eq!(merge_resp["payload"]["code"], "merge_conflict");
    assert_eq!(
        merge_resp["payload"]["conflictFiles"],
        json!(["conflict-a.txt", "conflict-b.txt"])
    );

    // Abort and test `checkout_merge_from_base_request` from `feature`.
    git(repo.path(), &["merge", "--abort"]);
    git(repo.path(), &["switch", "feature"]);

    let (mfb_resp, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_merge_from_base_request",
            "cwd": repo.path().to_string_lossy(),
            "requestId": "req-mfb-conflict",
        }),
        "req-mfb-conflict",
    )
    .await;
    assert_eq!(mfb_resp["type"], "checkout_merge_from_base_response");
    assert_eq!(mfb_resp["payload"]["ok"], false);
    assert_eq!(mfb_resp["payload"]["hasConflicts"], true);
    assert_eq!(mfb_resp["payload"]["baseBranch"], "main");
    assert_eq!(
        mfb_resp["payload"]["conflictFiles"],
        json!(["conflict-a.txt", "conflict-b.txt"])
    );

    server.shutdown().await;
}

#[tokio::test]
async fn checkout_pull_push_discard_branch_stash_and_commits() {
    let home = TempDir::new().unwrap();
    let bare = TempDir::new().unwrap();
    git(bare.path(), &["init", "--bare", "--initial-branch=main"]);

    let repo_a = TempDir::new().unwrap();
    init_repo(repo_a.path(), "main");
    let bare_url = bare.path().to_string_lossy().into_owned();
    git(repo_a.path(), &["remote", "add", "origin", &bare_url]);
    git(repo_a.path(), &["push", "-u", "origin", "main"]);

    // Clone repo_b from bare to test pull.
    let repo_b_parent = TempDir::new().unwrap();
    let repo_b = repo_b_parent.path().join("clone");
    git(
        repo_b_parent.path(),
        &["clone", &bare_url, repo_b.to_str().unwrap()],
    );
    git(&repo_b, &["config", "user.email", "b@lyrel.local"]);
    git(&repo_b, &["config", "user.name", "Dev B"]);
    fs::write(repo_b.join("remote.txt"), "from b\n").unwrap();
    git(&repo_b, &["add", "remote.txt"]);
    git(&repo_b, &["commit", "-m", "commit from b"]);
    git(&repo_b, &["push"]);

    let (server, _state) = start_test_server(&home).await;
    let mut ws = connect_admitted(server.local_addr(), "c-ops").await;

    // Pull in repo_a.
    let (pull_r, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_pull_request",
            "cwd": repo_a.path().to_string_lossy(),
            "requestId": "req-pull",
        }),
        "req-pull",
    )
    .await;
    assert_eq!(pull_r["payload"]["ok"], true);
    assert!(repo_a.path().join("remote.txt").exists());

    // Push from repo_a (with binary file for single-commit diff test).
    fs::write(repo_a.path().join("local.txt"), "from a\n").unwrap();
    fs::write(repo_a.path().join("blob.bin"), [0u8, 1, 2, 3, 255, 0, 42]).unwrap();
    git(repo_a.path(), &["add", "."]);
    git(
        repo_a.path(),
        &["commit", "-m", "commit from a with binary"],
    );
    let (push_r, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_push_request",
            "cwd": repo_a.path().to_string_lossy(),
            "requestId": "req-push",
        }),
        "req-push",
    )
    .await;
    assert_eq!(push_r["payload"]["ok"], true);

    // Commits list.
    let (list_r, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.commits.list.request",
            "cwd": repo_a.path().to_string_lossy(),
            "requestId": "req-commits-list",
        }),
        "req-commits-list",
    )
    .await;
    let commits = list_r["payload"]["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 3);
    let head_sha = commits[0]["sha"].as_str().unwrap();
    let root_sha = commits[2]["sha"].as_str().unwrap();

    // Root commit file diff compares against `empty`.
    let (root_diff, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.commits.file_diff.request",
            "cwd": repo_a.path().to_string_lossy(),
            "sha": root_sha,
            "requestId": "req-root-diff",
        }),
        "req-root-diff",
    )
    .await;
    assert_eq!(root_diff["payload"]["isRootCommit"], true);
    assert_eq!(root_diff["payload"]["comparedAgainst"], "empty");
    assert!(root_diff["payload"]["parent"].is_null());
    assert!(
        root_diff["payload"]["diff"]
            .as_str()
            .unwrap()
            .contains("+hello")
    );

    // Binary file skipped in commit diff.
    let (bin_diff, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.commits.file_diff.request",
            "cwd": repo_a.path().to_string_lossy(),
            "sha": head_sha,
            "requestId": "req-bin-diff",
        }),
        "req-bin-diff",
    )
    .await;
    assert_eq!(bin_diff["payload"]["skippedBinary"], true);
    assert!(
        bin_diff["payload"]["binaryFiles"]
            .as_array()
            .unwrap()
            .contains(&json!("blob.bin"))
    );
    assert!(
        bin_diff["payload"]["diff"]
            .as_str()
            .unwrap()
            .contains("+from a")
    );

    // Max bytes cap truncates diff output cleanly.
    let (cap_diff, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.commits.file_diff.request",
            "cwd": repo_a.path().to_string_lossy(),
            "sha": head_sha,
            "path": "local.txt",
            "maxBytes": 20,
            "requestId": "req-cap-diff",
        }),
        "req-cap-diff",
    )
    .await;
    assert_eq!(cap_diff["payload"]["truncated"], true);
    assert_eq!(cap_diff["payload"]["diffTooLarge"], true);
    assert!(cap_diff["payload"]["diff"].as_str().unwrap().len() <= 20);

    // Switch & rename branch.
    let (sw_r, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_switch_branch_request",
            "cwd": repo_a.path().to_string_lossy(),
            "branch": "topic/one",
            "requestId": "req-sw",
        }),
        "req-sw",
    )
    .await;
    assert_eq!(sw_r["payload"]["ok"], true);
    assert_eq!(sw_r["payload"]["created"], true);
    assert_eq!(sw_r["payload"]["branch"], "topic/one");

    let (ren_r, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.rename_branch.request",
            "cwd": repo_a.path().to_string_lossy(),
            "branch": "topic/renamed",
            "requestId": "req-ren",
        }),
        "req-ren",
    )
    .await;
    assert_eq!(ren_r["payload"]["ok"], true);
    assert_eq!(ren_r["payload"]["previousBranch"], "topic/one");
    assert_eq!(ren_r["payload"]["branch"], "topic/renamed");

    // Stash save / list / pop + invalid selector rejection.
    fs::write(repo_a.path().join("README.md"), "stashed\n").unwrap();
    let (st_save, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "stash_save_request",
            "cwd": repo_a.path().to_string_lossy(),
            "message": "wip stash",
            "requestId": "req-st-save",
        }),
        "req-st-save",
    )
    .await;
    assert_eq!(st_save["payload"]["saved"], true);

    let (st_list, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "stash_list_request",
            "cwd": repo_a.path().to_string_lossy(),
            "requestId": "req-st-list",
        }),
        "req-st-list",
    )
    .await;
    assert_eq!(st_list["payload"]["stashes"].as_array().unwrap().len(), 1);

    let (st_bad, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "stash_pop_request",
            "cwd": repo_a.path().to_string_lossy(),
            "ref": "--exec=whoami",
            "requestId": "req-st-bad",
        }),
        "req-st-bad",
    )
    .await;
    assert_eq!(st_bad["payload"]["code"], "invalid_stash_ref");

    let (st_pop, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "stash_pop_request",
            "cwd": repo_a.path().to_string_lossy(),
            "ref": "stash@{0}",
            "requestId": "req-st-pop",
        }),
        "req-st-pop",
    )
    .await;
    assert_eq!(st_pop["payload"]["ok"], true);
    assert_eq!(
        fs::read_to_string(repo_a.path().join("README.md")).unwrap(),
        "stashed\n"
    );

    // Discard tracked + untracked + reject traversal.
    fs::write(repo_a.path().join("scratch.tmp"), "temp\n").unwrap();
    let (disc_bad, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.discard_changes.request",
            "cwd": repo_a.path().to_string_lossy(),
            "paths": ["../escape.txt"],
            "requestId": "req-disc-bad",
        }),
        "req-disc-bad",
    )
    .await;
    assert!(disc_bad["type"].as_str().unwrap().contains("error"));

    let (disc_ok, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.discard_changes.request",
            "cwd": repo_a.path().to_string_lossy(),
            "paths": ["README.md", "scratch.tmp"],
            "requestId": "req-disc-ok",
        }),
        "req-disc-ok",
    )
    .await;
    assert_eq!(disc_ok["payload"]["ok"], true);
    assert_eq!(
        fs::read_to_string(repo_a.path().join("README.md")).unwrap(),
        "hello\n"
    );
    assert!(!repo_a.path().join("scratch.tmp").exists());

    // Reject `$LYREL_HOME` directory access on checkout_status_request.
    let (forbidden, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout_status_request",
            "cwd": home.path().to_string_lossy(),
            "requestId": "req-forbidden-home",
        }),
        "req-forbidden-home",
    )
    .await;
    assert!(forbidden["type"].as_str().unwrap().contains("error"));

    server.shutdown().await;
}

#[tokio::test]
async fn diff_subscribe_utf16_highlights_aggregation_watcher_and_cleanup() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path(), "main");

    fs::write(
        repo.path().join("app.rs"),
        "fn main() {\n    let s = \"hello\";\n}\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("other.rs"),
        "pub fn stable() -> u32 { 1 }\n",
    )
    .unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "add rs files"]);

    // Modify app.rs with BOM, CJK, and surrogate-pair emoji; add binary file.
    fs::write(
        repo.path().join("app.rs"),
        "fn main() {\n    let s = \"\u{feff}你好 🚀🦀👨‍👩‍👧‍👦 café\"; // 注释 🎉\n}\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("img.bin"),
        [0u8, 0x89, b'P', b'N', b'G', 0, 1],
    )
    .unwrap();

    let (server, state) = start_test_server(&home).await;
    let mut ws1 = connect_admitted(server.local_addr(), "c-diff-1").await;
    let mut ws2 = connect_admitted(server.local_addr(), "c-diff-2").await;

    // Client 1 subscribes via `diff.subscribe.request`.
    let (sub1_resp, _) = rpc_wait(
        &mut ws1,
        json!({
            "type": "diff.subscribe.request",
            "requestId": "req-diff-sub-1",
            "cwd": repo.path().to_string_lossy(),
            "base": "HEAD",
            "head": "WORKTREE",
            "highlight": true,
        }),
        "req-diff-sub-1",
    )
    .await;
    assert_eq!(sub1_resp["type"], "diff.subscribe.response");
    let sub1_id = sub1_resp["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let (frames1, _) = recv_diff_revision(&mut ws1, Duration::from_secs(5)).await;
    assert!(frames1.len() >= 3, "expected Begin + Bodies + End");

    let begin1 = match &frames1[0] {
        DiffFrame::Begin(b) => b,
        other => panic!("expected Begin, got {other:?}"),
    };
    assert_eq!(begin1.base_revision, 0);
    assert_eq!(begin1.revision, 1);
    let bin_entry = begin1.entries.iter().find(|e| e.path == "img.bin").unwrap();
    assert_eq!(bin_entry.content, DiffContentKind::Binary);
    assert!(!bin_entry.body);

    // Verify UTF-16 highlight run sums on the emoji/CJK/BOM line.
    let mut verified_emoji_line = false;
    for f in &frames1 {
        if let DiffFrame::Bodies(bodies) = f {
            for file in &bodies.files {
                assert_ne!(file.path, "img.bin", "binary body must never be streamed");
                for h in &file.hunks {
                    for line in &h.lines {
                        if line.content.contains("🚀") {
                            let runs = line.runs.as_ref().expect("highlight runs present");
                            let sum: u64 = runs.iter().map(|r| r.length).sum();
                            assert_eq!(sum, line.content.encode_utf16().count() as u64);
                            verified_emoji_line = true;
                        }
                    }
                }
            }
        }
    }
    assert!(verified_emoji_line, "expected emoji line with UTF-16 runs");

    // Client 2 subscribes with IDENTICAL compare spec -> aggregated into 1 group!
    let (sub2_resp, _) = rpc_wait(
        &mut ws2,
        json!({
            "type": "diff.subscribe.request",
            "requestId": "req-diff-sub-2",
            "cwd": repo.path().to_string_lossy(),
            "base": "HEAD",
            "head": "WORKTREE",
            "highlight": true,
        }),
        "req-diff-sub-2",
    )
    .await;
    assert_eq!(
        sub2_resp["payload"]["compareKey"],
        sub1_resp["payload"]["compareKey"]
    );
    let (_frames2, _) = recv_diff_revision(&mut ws2, Duration::from_secs(5)).await;
    let stats = state.diff_service.stats();
    assert_eq!(stats.active_groups, 1);
    assert_eq!(stats.active_subscriptions, 2);

    // Modify other.rs on disk -> FileObserverService triggers incremental revision push!
    fs::write(
        repo.path().join("other.rs"),
        "pub fn stable() -> u32 { 2 }\n",
    )
    .unwrap();
    let (inc_frames, _) = recv_diff_revision(&mut ws1, Duration::from_secs(10)).await;
    let inc_begin = match &inc_frames[0] {
        DiffFrame::Begin(b) => b,
        other => panic!("expected incremental Begin, got {other:?}"),
    };
    assert_eq!(inc_begin.base_revision, 1);
    assert!(inc_begin.revision >= 2);
    // app.rs was unchanged -> body=false (reused from RecordCache!).
    let app_inc = inc_begin
        .entries
        .iter()
        .find(|e| e.path == "app.rs")
        .unwrap();
    assert!(!app_inc.body);
    let other_inc = inc_begin
        .entries
        .iter()
        .find(|e| e.path == "other.rs")
        .unwrap();
    assert!(other_inc.body);

    // Explicit unsubscribe sends NO response frame.
    send_session(
        &mut ws1,
        json!({
            "type": "diff.unsubscribe.request",
            "subscriptionId": sub1_id,
        }),
    )
    .await;
    let no_reply = tokio::time::timeout(Duration::from_millis(250), ws1.next()).await;
    assert!(
        no_reply.is_err(),
        "diff.unsubscribe.request must not send a response frame"
    );

    // Wait for ws1 unsubscribe to settle.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while state.diff_service.stats().active_subscriptions != 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(state.diff_service.stats().active_groups, 1);

    // Disconnect ws2 -> owned_subscriptions automatically cleans up remaining group!
    drop(ws2);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while state.diff_service.stats().active_groups != 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(state.diff_service.stats().active_subscriptions, 0);

    server.shutdown().await;
}

#[tokio::test]
async fn diff_batching_256kib_checkout_diff_get_and_omitted_limits() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path(), "main");

    // Create 6 files of ~70 KiB each (~420 KiB total) so 256 KiB batching produces >= 2 Bodies frames.
    let line = "pub fn generated_payload_line() -> &'static str { \"0123456789abcdef0123456789abcdef\" }\n";
    let file_content = line.repeat(850); // ~75 KiB per file
    for idx in 0..6 {
        fs::write(repo.path().join(format!("big_{idx}.rs")), &file_content).unwrap();
    }

    let (server, _state) = start_test_server(&home).await;
    let mut ws = connect_admitted(server.local_addr(), "c-batch").await;

    let (sub_resp, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "subscribe_checkout_diff_request",
            "cwd": repo.path().to_string_lossy(),
            "compare": { "mode": "working_tree", "highlight": true },
            "requestId": "req-chk-sub",
        }),
        "req-chk-sub",
    )
    .await;
    assert_eq!(sub_resp["type"], "subscribe_checkout_diff_response");
    let sub_id = sub_resp["payload"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();

    let (frames, sizes) = recv_diff_revision(&mut ws, Duration::from_secs(10)).await;
    let mut bodies_count = 0usize;
    let mut files_received = 0usize;
    for (frame, size) in frames.iter().zip(sizes.iter()) {
        if let DiffFrame::Bodies(b) = frame {
            bodies_count += 1;
            files_received += b.files.len();
            assert!(
                *size <= DIFF_BATCH_BYTES,
                "Bodies frame exceeded 256 KiB batch limit: {size}"
            );
        }
    }
    assert!(
        bodies_count >= 2,
        "expected >= 2 batched 0x41 Bodies frames, got {bodies_count}"
    );
    assert_eq!(files_received, 6);

    // Unsubscribe checkout diff produces no response.
    send_session(
        &mut ws,
        json!({
            "type": "unsubscribe_checkout_diff_request",
            "subscriptionId": sub_id,
        }),
    )
    .await;

    // One-shot `checkout.diff.get.request`.
    let (get_resp, _) = rpc_wait(
        &mut ws,
        json!({
            "type": "checkout.diff.get.request",
            "cwd": repo.path().to_string_lossy(),
            "compare": { "mode": "working_tree", "highlight": false },
            "requestId": "req-chk-get",
        }),
        "req-chk-get",
    )
    .await;
    assert_eq!(get_resp["type"], "checkout.diff.get.response");
    assert_eq!(get_resp["payload"]["entries"].as_array().unwrap().len(), 6);

    // Verify `omitted` and `diffTooLarge` encoding with tight limits.
    let guard = DaemonStateGuard::new(home.path().to_path_buf());
    let spec = CompareSpec::from_checkout_diff(
        &lyrel_protocol::session::checkout_forge::CheckoutDiffRequest {
            cwd: repo.path().to_string_lossy().into_owned(),
            compare: json!({ "mode": "working_tree", "highlight": false }),
            request_id: "r".to_owned(),
            subscription_id: None,
        },
        &guard,
    )
    .unwrap();
    let mut cache = std::collections::BTreeMap::new();
    let tight_cfg = DiffServiceConfig {
        batch_bytes: DIFF_BATCH_BYTES,
        max_single_file_body_bytes: 100 * 1024,
        max_total_body_bytes: 150 * 1024,
        recompute_debounce: Duration::from_millis(50),
    };
    let rev = compute_diff_revision(&spec, 1, &mut cache, &tight_cfg, &guard);
    assert!(rev.diff_too_large);
    assert!(!rev.omitted.is_empty());
    let encoded = encode_revision_frames(0, 0, &rev, &tight_cfg);
    let last = decode_diff_frame(encoded.last().unwrap()).unwrap();
    match last {
        DiffFrame::End(end) => {
            assert!(end.diff_too_large);
            assert!(!end.omitted.is_empty());
        }
        other => panic!("expected End frame, got {other:?}"),
    }

    server.shutdown().await;
}
