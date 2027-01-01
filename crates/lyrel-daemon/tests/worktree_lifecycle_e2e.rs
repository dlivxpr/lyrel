//! Black-box WebSocket + real temporary Git repository integration tests for Slice 2 Ticket 06:
//! - Unified `git` CLI runner & decoupled `WorkspaceKind` vs `WorkspaceIsolation`
//! - Managed worktrees under `$LYREL_HOME/worktrees/` with atomic `lyrel/worktree.json`
//!   (read-compatible with `paseo/worktree.json`) and external worktree preservation
//! - Pure-Rust `.worktreeinclude` copy hook (`worktree.untrusted`, pathspec magic injection,
//!   tracked/unignored skips, target parent & leaf symlink/junction rejection)
//! - `lyrel.json` / `paseo.json` `256 KiB` cap, symlink rejection, optimistic lock
//!   (`stale_project_config`), and `worktree.setup` / `worktree.teardown` execution
//! - 3-class `WorkspaceBacking` safe Archive workspace (`directory.not_empty`, dirty check,
//!   unborn HEAD fallback, nested worktree refusal, missing ownership proof & shared reference
//!   `directoryLeftBehind`)
//! - `refs/lyrel/kept-commits/<sha>` protection (plus `refs/paseo/kept-commits/` recognition)
//!   and `workspace.recovery.inspect` / `workspace.recovery.restore` / `workspace.archive.undo`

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
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::workspaces::{WorkspaceKind, WorkspaceRecord};
use lyrel_daemon::worktree_include::apply_worktree_include;
use lyrel_daemon::worktrees::{
    BACKING_MANAGED_DIRECTORY, PASEO_WORKTREE_MARKER_REL, WorktreeOwnershipMarker,
    inspect_worktree_dirty, read_worktree_ownership_marker,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

async fn start_server(home: &TempDir) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_ticket06_test".to_owned(),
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
    let config = HttpServerConfig {
        server_id: "srv_ticket06_test".to_owned(),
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

async fn connect_and_admit(
    addr: SocketAddr,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>> {
    let url = format!("ws://{addr}/ws");
    let (mut ws, _) = connect_async(&url).await.expect("ws connect");
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "test-client-06",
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
        .expect("timeout waiting server_info")
        .expect("stream closed")
        .expect("ws frame");
    assert!(frame.into_text().unwrap().contains("server_info"));
    ws
}

async fn send_rpc(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    msg: Value,
) -> Value {
    let expected_req_id = msg
        .get("requestId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let envelope = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(envelope.to_string().into()))
        .await
        .unwrap();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timeout waiting rpc response")
            .expect("stream closed")
            .expect("ws frame");
        let v: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
        assert_eq!(v["type"], "session");
        let inner = v["message"].clone();
        // Skip asynchronous status/update pushes if any.
        let ty = inner["type"].as_str().unwrap_or("");
        if matches!(
            ty,
            "workspace_update"
                | "project.update"
                | "checkout_status_update"
                | "directory_sync"
                | "lyrel.fs.directory.update"
                | "agent_attention_required"
                | "terminal_attention_required"
                | "status.usage_report_changed"
        ) {
            continue;
        }
        if let Some(ref exp) = expected_req_id
            && let Some(got) = inner
                .get("requestId")
                .or_else(|| inner.get("payload").and_then(|p| p.get("requestId")))
                .and_then(Value::as_str)
            && got != exp
        {
            continue;
        }
        return inner;
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .env("GIT_AUTHOR_NAME", "Lyrel Test")
        .env("GIT_AUTHOR_EMAIL", "test@lyrel.local")
        .env("GIT_COMMITTER_NAME", "Lyrel Test")
        .env("GIT_COMMITTER_EMAIL", "test@lyrel.local")
        .output()
        .expect("git spawn");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_git_repo(dir: &Path) {
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Lyrel Test"]);
    git(dir, &["config", "user.email", "test@lyrel.local"]);
    fs::write(dir.join("README.md"), "# Lyrel test repo\n").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-m", "initial commit"]);
}

/// Creates a directory symlink (or NTFS junction on unprivileged Windows).
fn create_dir_link(link_path: &Path, target_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target_dir, link_path).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target_dir, link_path).is_ok() {
            return true;
        }
        // NTFS junction does not require elevated privileges on Windows.
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_path.to_string_lossy(),
                &target_dir.to_string_lossy(),
            ])
            .output();
        status.is_ok_and(|o| o.status.success())
    }
}

/// Attempts to create a file symlink; returns `false` if OS denies privilege (unprivileged Windows).
fn try_create_file_symlink(link_path: &Path, target_file: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target_file, link_path).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target_file, link_path).is_ok()
    }
}

fn hook_command_touch(marker_path: &Path) -> String {
    let p = marker_path.to_string_lossy();
    #[cfg(windows)]
    {
        format!("cmd /C echo hook-ok > \"{p}\"")
    }
    #[cfg(not(windows))]
    {
        format!("sh -c 'echo hook-ok > \"{p}\"'")
    }
}

#[tokio::test]
async fn worktree_isolation_decoupling_discovery_and_external_preservation() {
    let home = TempDir::new().unwrap();
    let plain_dir = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();
    let ext_wt_parent = TempDir::new().unwrap();
    let ext_wt_dir = ext_wt_parent.path().join("external-wt");

    init_git_repo(repo_dir.path());
    git(repo_dir.path(), &["branch", "feat/existing"]);
    git(
        repo_dir.path(),
        &[
            "worktree",
            "add",
            &ext_wt_dir.to_string_lossy(),
            "feat/existing",
        ],
    );
    fs::write(ext_wt_dir.join("external-marker.txt"), "do not delete").unwrap();

    let (server, _state) = start_server(&home).await;
    let mut ws = connect_and_admit(server.local_addr()).await;

    // 1. Plain directory -> kind = "directory".
    let r_plain = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-plain",
            "source": { "cwd": plain_dir.path().to_string_lossy() }
        }),
    )
    .await;
    assert_eq!(r_plain["payload"]["workspace"]["kind"], "directory");

    // 2. Main Git checkout -> kind = "local_checkout" (NOT "directory"), archive keeps dir intact.
    let r_checkout = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-checkout",
            "source": {
                "isolation": "project_directory",
                "cwd": repo_dir.path().to_string_lossy()
            }
        }),
    )
    .await;
    assert_eq!(r_checkout["payload"]["workspace"]["kind"], "local_checkout");
    let checkout_ws_id = r_checkout["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r_arch_checkout = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-arch-checkout",
            "workspaceId": checkout_ws_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_arch_checkout["payload"]["directoryRemoved"], false);
    assert!(repo_dir.path().is_dir());

    // 3. Branch suggestions & validation.
    let r_branches = send_rpc(
        &mut ws,
        json!({
            "type": "branch_suggestions_request",
            "requestId": "req-branches",
            "cwd": repo_dir.path().to_string_lossy()
        }),
    )
    .await;
    let branches = r_branches["payload"]["branches"].as_array().unwrap();
    assert!(branches.iter().any(|b| b == "main"));
    assert!(branches.iter().any(|b| b == "feat/existing"));

    let r_val_ok = send_rpc(
        &mut ws,
        json!({
            "type": "validate_branch_request",
            "requestId": "req-val-ok",
            "cwd": repo_dir.path().to_string_lossy(),
            "branch": "feat/new-slice"
        }),
    )
    .await;
    assert_eq!(r_val_ok["payload"]["valid"], true);
    let r_val_bad = send_rpc(
        &mut ws,
        json!({
            "type": "validate_branch_request",
            "requestId": "req-val-bad",
            "cwd": repo_dir.path().to_string_lossy(),
            "branch": "bad..branch name"
        }),
    )
    .await;
    assert_eq!(r_val_bad["payload"]["valid"], false);

    // 4. Managed new_worktree (Branch off).
    let r_new_wt = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-new-wt",
            "source": {
                "isolation": "new_worktree",
                "repoRoot": repo_dir.path().to_string_lossy(),
                "baseRef": "main",
                "branchAction": "branch_off",
                "branchName": "feat/managed-wt"
            }
        }),
    )
    .await;
    assert_eq!(r_new_wt["type"], "workspace.create.response", "{r_new_wt}");
    let managed_ws = &r_new_wt["payload"]["workspace"];
    assert_eq!(managed_ws["kind"], "worktree");
    assert_eq!(managed_ws["backing"], "worktree");
    assert_eq!(managed_ws["branch"], "feat/managed-wt");
    let managed_cwd = PathBuf::from(managed_ws["cwd"].as_str().unwrap());
    let expected_worktrees_root =
        lyrel_daemon::file_guard::resolve_best_effort(&home.path().join("worktrees"));
    assert!(
        managed_cwd.starts_with(&expected_worktrees_root),
        "managed_cwd {} should start with {}",
        managed_cwd.display(),
        expected_worktrees_root.display()
    );
    let marker = read_worktree_ownership_marker(&managed_cwd).expect("lyrel/worktree.json");
    assert_eq!(marker.managed_by, "lyrel");

    // 5. Managed new_worktree (Check out existing branch).
    git(repo_dir.path(), &["branch", "feat/checkout-me"]);
    let r_co_wt = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-co-wt",
            "source": {
                "isolation": "new_worktree",
                "repoRoot": repo_dir.path().to_string_lossy(),
                "baseRef": "feat/checkout-me",
                "branchAction": "check_out"
            }
        }),
    )
    .await;
    assert_eq!(r_co_wt["payload"]["workspace"]["kind"], "worktree");
    assert_eq!(
        r_co_wt["payload"]["workspace"]["branch"],
        "feat/checkout-me"
    );

    // 6. Discover worktrees: main + external (managed=false) + 2 managed (managed=true).
    let r_list = send_rpc(
        &mut ws,
        json!({
            "type": "checkout.worktrees.list.request",
            "requestId": "req-wt-list",
            "cwd": repo_dir.path().to_string_lossy()
        }),
    )
    .await;
    let listed = r_list["payload"]["worktrees"].as_array().unwrap();
    assert_eq!(listed.len(), 4);
    assert_eq!(listed.iter().filter(|w| w["managed"] == true).count(), 2);

    // 7. Attach existing external worktree & verify force archive NEVER deletes it.
    let r_ext = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-ext",
            "source": {
                "isolation": "existing_worktree",
                "path": ext_wt_dir.to_string_lossy()
            }
        }),
    )
    .await;
    assert_eq!(r_ext["payload"]["workspace"]["kind"], "worktree");
    assert_eq!(
        r_ext["payload"]["workspace"]["backing"],
        "external_worktree"
    );
    let ext_ws_id = r_ext["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let r_arch_ext = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-arch-ext",
            "workspaceId": ext_ws_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_arch_ext["payload"]["directoryRemoved"], false);
    assert!(ext_wt_dir.is_dir());
    assert_eq!(
        fs::read_to_string(ext_wt_dir.join("external-marker.txt")).unwrap(),
        "do not delete"
    );

    server.shutdown().await;
}

#[test]
fn worktree_include_copies_ignored_untracked_and_blocks_attacks() {
    let repo = TempDir::new().unwrap();
    let wt_parent = TempDir::new().unwrap();
    let wt = wt_parent.path().join("wt");
    let outside = TempDir::new().unwrap();

    init_git_repo(repo.path());
    fs::write(
        repo.path().join(".gitignore"),
        ".env\nlocal/\ntracked.ign\nsymlink-dir/\n",
    )
    .unwrap();
    fs::write(repo.path().join("tracked.ign"), "committed").unwrap();
    git(repo.path(), &["add", ".gitignore"]);
    git(repo.path(), &["add", "-f", "tracked.ign"]);
    git(
        repo.path(),
        &["commit", "-m", "add gitignore and tracked ignored file"],
    );

    fs::write(
        repo.path().join(".worktreeinclude"),
        ".env\nlocal/**\ntracked.ign\nREADME.md\nsymlink-dir/evil.txt\n",
    )
    .unwrap();
    fs::write(repo.path().join(".env"), "SECRET=123\n").unwrap();
    fs::create_dir_all(repo.path().join("local/sub")).unwrap();
    fs::write(repo.path().join("local/sub/cache.txt"), "cached").unwrap();
    fs::create_dir_all(repo.path().join("symlink-dir")).unwrap();
    fs::write(repo.path().join("symlink-dir/evil.txt"), "payload").unwrap();

    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-b",
            "feat/inc",
            &wt.to_string_lossy(),
            "main",
        ],
    );

    // Place a symlink/junction inside target parent directory pointing OUTSIDE worktree!
    let target_link_dir = wt.join("symlink-dir");
    assert!(
        create_dir_link(&target_link_dir, outside.path()),
        "failed to create directory link/junction for security test"
    );

    let report = apply_worktree_include(repo.path(), &wt, false).unwrap();
    assert!(!report.skipped_untrusted);

    // Valid ignored untracked files copied.
    assert_eq!(fs::read_to_string(wt.join(".env")).unwrap(), "SECRET=123\n");
    assert_eq!(
        fs::read_to_string(wt.join("local/sub/cache.txt")).unwrap(),
        "cached"
    );
    // Tracked file rejected even though matched by .gitignore & .worktreeinclude.
    assert!(
        report
            .rejected
            .iter()
            .any(|r| r.relative_path == "tracked.ign" && r.reason == "path_is_tracked"),
        "expected tracked.ign rejection, got {:?}",
        report.rejected
    );
    // Unignored file README.md skipped (not overwritten).
    assert!(!report.copied.iter().any(|c| c.relative_path == "README.md"));
    // Target parent symlink/junction STRICTLY rejected; outside dir remains untouched.
    assert!(!outside.path().join("evil.txt").exists());
    assert!(
        report
            .rejected
            .iter()
            .any(|r| r.relative_path == "symlink-dir/evil.txt"
                && r.reason == "target_parent_symlink"),
        "expected target_parent_symlink rejection, got {:?}",
        report.rejected
    );

    // Optional file-leaf symlink test when OS allows file symlinks.
    let wt2 = wt_parent.path().join("wt2");
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-b",
            "feat/inc2",
            &wt2.to_string_lossy(),
            "main",
        ],
    );
    let victim = outside.path().join("victim.txt");
    fs::write(&victim, "original").unwrap();
    if try_create_file_symlink(&wt2.join(".env"), &victim) {
        let rep2 = apply_worktree_include(repo.path(), &wt2, false).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
        assert!(
            rep2.rejected
                .iter()
                .any(|r| r.relative_path == ".env" && r.reason == "target_leaf_symlink"),
            "expected target_leaf_symlink rejection, got {:?}",
            rep2.rejected
        );
    }

    // `worktree.untrusted = true` skips completely.
    let wt3 = wt_parent.path().join("wt3");
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-b",
            "feat/inc3",
            &wt3.to_string_lossy(),
            "main",
        ],
    );
    git(repo.path(), &["config", "worktree.untrusted", "true"]);
    let rep3 = apply_worktree_include(repo.path(), &wt3, false).unwrap();
    assert!(rep3.skipped_untrusted);
    assert!(rep3.copied.is_empty());
    assert!(!wt3.join(".env").exists());

    // Pathspec magic injection test: `./` prefix ensures literal handling (no git error).
    git(repo.path(), &["config", "worktree.untrusted", "false"]);
    #[cfg(unix)]
    {
        fs::write(repo.path().join(".gitignore"), ".env\n:(top)secret\n").unwrap();
        git(repo.path(), &["add", ".gitignore"]);
        git(
            repo.path(),
            &["commit", "-m", "ignore pathspec magic filename"],
        );
        fs::write(repo.path().join(".worktreeinclude"), ":(top)secret\n").unwrap();
        fs::write(repo.path().join(":(top)secret"), "magic-name").unwrap();
        let wt4 = wt_parent.path().join("wt4");
        git(
            repo.path(),
            &[
                "worktree",
                "add",
                "-b",
                "feat/inc4",
                &wt4.to_string_lossy(),
                "main",
            ],
        );
        let rep4 = apply_worktree_include(repo.path(), &wt4, false).unwrap();
        assert!(
            rep4.copied
                .iter()
                .any(|c| c.relative_path == ":(top)secret")
        );
    }
}

#[tokio::test]
async fn project_config_fallback_optimistic_lock_caps_and_setup_teardown_hooks() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_git_repo(repo.path());

    let (server, _state) = start_server(&home).await;
    let mut ws = connect_and_admit(server.local_addr()).await;

    // 1. Legacy `paseo.json` fallback when `lyrel.json` is absent.
    fs::write(
        repo.path().join("paseo.json"),
        json!({ "worktree": { "setup": ["echo legacy"] } }).to_string(),
    )
    .unwrap();
    let r_read_legacy = send_rpc(
        &mut ws,
        json!({
            "type": "read_project_config_request",
            "requestId": "req-cfg-legacy",
            "repoRoot": repo.path().to_string_lossy()
        }),
    )
    .await;
    assert_eq!(r_read_legacy["payload"]["ok"], true);
    assert_eq!(
        r_read_legacy["payload"]["config"]["worktree"]["setup"][0],
        "echo legacy"
    );

    // 2. `lyrel.json` takes precedence over `paseo.json`.
    let setup_marker = home.path().join("setup-ran.txt");
    let teardown_marker = home.path().join("teardown-ran.txt");
    let lyrel_cfg = json!({
        "worktree": {
            "setup": [hook_command_touch(&setup_marker)],
            "teardown": [hook_command_touch(&teardown_marker)],
            "teardownTimeoutMs": 5000,
            "servicePorts": { "range": "3000-3010" }
        },
        "customKey": { "preserved": true }
    });
    fs::write(repo.path().join("lyrel.json"), lyrel_cfg.to_string()).unwrap();
    let r_read = send_rpc(
        &mut ws,
        json!({
            "type": "read_project_config_request",
            "requestId": "req-cfg-lyrel",
            "repoRoot": repo.path().to_string_lossy()
        }),
    )
    .await;
    assert_eq!(r_read["payload"]["ok"], true);
    assert_eq!(r_read["payload"]["config"]["customKey"]["preserved"], true);
    let rev1 = r_read["payload"]["revision"].clone();

    // 3. Stale-write conflict when writing with expectedRevision: null on existing file.
    let r_stale_null = send_rpc(
        &mut ws,
        json!({
            "type": "write_project_config_request",
            "requestId": "req-cfg-stale-null",
            "repoRoot": repo.path().to_string_lossy(),
            "config": { "customKey": { "preserved": false } },
            "expectedRevision": null
        }),
    )
    .await;
    assert_eq!(r_stale_null["payload"]["ok"], false);
    assert_eq!(
        r_stale_null["payload"]["error"]["code"],
        "stale_project_config"
    );

    // 4. Stale-write conflict when disk changed since revision was read.
    let r_stale_rev = send_rpc(
        &mut ws,
        json!({
            "type": "write_project_config_request",
            "requestId": "req-cfg-stale-rev",
            "repoRoot": repo.path().to_string_lossy(),
            "config": { "customKey": { "preserved": false } },
            "expectedRevision": { "mtimeMs": 1.0, "size": 1 }
        }),
    )
    .await;
    assert_eq!(r_stale_rev["payload"]["ok"], false);
    assert_eq!(
        r_stale_rev["payload"]["error"]["code"],
        "stale_project_config"
    );
    assert!(r_stale_rev["payload"]["error"]["currentRevision"].is_object());

    // 5. Optimistic write succeeds with matching revision.
    let r_write_ok = send_rpc(
        &mut ws,
        json!({
            "type": "write_project_config_request",
            "requestId": "req-cfg-write-ok",
            "repoRoot": repo.path().to_string_lossy(),
            "config": lyrel_cfg,
            "expectedRevision": rev1
        }),
    )
    .await;
    assert_eq!(r_write_ok["payload"]["ok"], true, "{r_write_ok}");

    // 6. Setup hook runs on worktree creation; teardown hook runs on archive.
    let r_wt = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-wt-hooks",
            "source": {
                "isolation": "new_worktree",
                "repoRoot": repo.path().to_string_lossy(),
                "baseRef": "main",
                "branchAction": "branch_off",
                "branchName": "feat/hooks"
            }
        }),
    )
    .await;
    assert!(setup_marker.exists(), "worktree.setup should have executed");
    let ws_id = r_wt["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();

    let r_arch = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-wt-arch-hooks",
            "workspaceId": ws_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_arch["payload"]["directoryRemoved"], true);
    assert!(
        teardown_marker.exists(),
        "worktree.teardown should have executed"
    );

    // 7. Oversize `> 256 KiB` config rejected.
    let big = format!("{{\"pad\":\"{}\"}}", "x".repeat(270 * 1024));
    fs::write(repo.path().join("lyrel.json"), big).unwrap();
    let r_big = send_rpc(
        &mut ws,
        json!({
            "type": "read_project_config_request",
            "requestId": "req-cfg-big",
            "repoRoot": repo.path().to_string_lossy()
        }),
    )
    .await;
    assert_eq!(r_big["payload"]["ok"], false);
    assert_eq!(r_big["payload"]["error"]["code"], "invalid_project_config");

    // 8. Symlink `lyrel.json` rejected when OS allows creating file symlinks.
    let real_cfg = home.path().join("outside.json");
    fs::write(&real_cfg, "{}").unwrap();
    let cfg_path = repo.path().join("lyrel.json");
    fs::remove_file(&cfg_path).unwrap();
    if try_create_file_symlink(&cfg_path, &real_cfg) {
        let r_sym = send_rpc(
            &mut ws,
            json!({
                "type": "read_project_config_request",
                "requestId": "req-cfg-sym",
                "repoRoot": repo.path().to_string_lossy()
            }),
        )
        .await;
        assert_eq!(r_sym["payload"]["ok"], false);
        assert_eq!(r_sym["payload"]["error"]["code"], "invalid_project_config");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn safe_archive_3_classes_dirty_unborn_nested_ownership_kept_commits_and_recovery() {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_git_repo(repo.path());

    // Test unborn HEAD dirty fallback (staged + unstaged sum).
    let unborn_repo = TempDir::new().unwrap();
    git(unborn_repo.path(), &["init", "-b", "main"]);
    fs::write(unborn_repo.path().join("staged.txt"), "one\n").unwrap();
    git(unborn_repo.path(), &["add", "staged.txt"]);
    fs::write(unborn_repo.path().join("staged.txt"), "one\ntwo\n").unwrap();
    let unborn_report = inspect_worktree_dirty(unborn_repo.path()).unwrap();
    assert!(unborn_report.unborn_head);
    assert!(unborn_report.dirty);
    assert_eq!(unborn_report.tracked_files_changed, 2);

    let (server, state) = start_server(&home).await;
    let mut ws = connect_and_admit(server.local_addr()).await;

    // 1. ManagedDirectoryBacking: non-empty non-force returns `directory.not_empty`.
    let managed_dir_id = "ws_managed_dir_01";
    let managed_dir_path = home.path().join("workspaces").join(managed_dir_id);
    fs::create_dir_all(&managed_dir_path).unwrap();
    fs::write(managed_dir_path.join("notes.txt"), "keep").unwrap();
    let now = "2026-12-27T00:00:00.000Z".to_owned();
    state
        .workspaces
        .insert_record(WorkspaceRecord {
            workspace_id: managed_dir_id.to_owned(),
            project_id: None,
            kind: WorkspaceKind::Directory,
            backing: BACKING_MANAGED_DIRECTORY.to_owned(),
            cwd: managed_dir_path.to_string_lossy().into_owned(),
            display_name: managed_dir_id.to_owned(),
            title: None,
            labels: None,
            pinned: false,
            unread: false,
            background: false,
            internal: false,
            created_at: now.clone(),
            updated_at: now,
            archived_at: None,
            last_user_message_at: None,
            repo_root: None,
            branch: None,
            base_ref: None,
            directory_left_behind: None,
            worktree_manager_plugin_id: None,
            recovery: None,
        })
        .unwrap();

    let r_md_warn = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-md-warn",
            "workspaceId": managed_dir_id,
            "force": false
        }),
    )
    .await;
    assert_eq!(r_md_warn["type"], "rpc_error");
    assert_eq!(r_md_warn["payload"]["code"], "directory.not_empty");
    assert!(managed_dir_path.is_dir());

    let r_md_force = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-md-force",
            "workspaceId": managed_dir_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_md_force["payload"]["directoryRemoved"], true);
    assert!(!managed_dir_path.exists());

    // 2. Managed WorktreeBacking: dirty check blocks non-force; kept-commit protects commit;
    //    recovery inspect + restore + undo recreate worktree after branch deletion!
    let r_wt = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-wt-safe",
            "source": {
                "isolation": "new_worktree",
                "repoRoot": repo.path().to_string_lossy(),
                "baseRef": "main",
                "branchAction": "branch_off",
                "branchName": "feat/safe-archive"
            }
        }),
    )
    .await;
    let wt_ws_id = r_wt["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let wt_cwd = PathBuf::from(r_wt["payload"]["workspace"]["cwd"].as_str().unwrap());

    // Add a unique commit + untracked file + binary file.
    fs::write(wt_cwd.join("feature.txt"), "precious work\n").unwrap();
    git(&wt_cwd, &["add", "feature.txt"]);
    git(&wt_cwd, &["commit", "-m", "precious commit"]);
    let precious_sha = git(&wt_cwd, &["rev-parse", "HEAD"]);
    fs::write(wt_cwd.join("untracked.txt"), "draft").unwrap();
    fs::write(wt_cwd.join("blob.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();

    // Non-force archive blocked by dirty check.
    let r_dirty = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-wt-dirty",
            "workspaceId": wt_ws_id,
            "force": false
        }),
    )
    .await;
    assert_eq!(r_dirty["type"], "rpc_error");
    assert_eq!(r_dirty["payload"]["code"], "worktree_dirty");
    assert!(wt_cwd.is_dir());

    // Inspect archive shows dirty warning and willRemoveDirectory = true.
    let r_inspect_arch = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.archive.inspect.request",
            "requestId": "req-wt-arch-inspect",
            "workspaceIds": [wt_ws_id]
        }),
    )
    .await;
    let entry = &r_inspect_arch["payload"]["entries"][0];
    assert_eq!(entry["warningCode"], "worktree_dirty");
    assert_eq!(entry["willRemoveDirectory"], true);
    assert_eq!(entry["dirty"]["untrackedTextFiles"], 1);
    assert_eq!(entry["dirty"]["untrackedSkippedBinaryOrLarge"], 1);

    // Force archive removes managed worktree AFTER writing refs/lyrel/kept-commits/<sha>.
    let r_force = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-wt-force",
            "workspaceId": wt_ws_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_force["payload"]["directoryRemoved"], true, "{r_force}");
    let expected_ref = format!("refs/lyrel/kept-commits/{precious_sha}");
    assert_eq!(r_force["payload"]["keptRef"], expected_ref);
    assert!(!wt_cwd.exists());

    // Even after deleting the branch and running gc, kept-commit ref preserves the commit!
    git(repo.path(), &["branch", "-D", "feat/safe-archive"]);
    git(repo.path(), &["gc", "--prune=now"]);
    assert_eq!(
        git(repo.path(), &["rev-parse", &expected_ref]),
        precious_sha
    );

    // Recovery inspect finds refs/lyrel/kept-commits/<sha>.
    let r_rec_insp = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.recovery.inspect.request",
            "requestId": "req-rec-insp",
            "workspaceId": wt_ws_id
        }),
    )
    .await;
    assert_eq!(r_rec_insp["payload"]["recovery"]["canRestore"], true);
    assert_eq!(
        r_rec_insp["payload"]["recovery"]["restoreMode"],
        "recreate_worktree"
    );
    assert_eq!(r_rec_insp["payload"]["recovery"]["keptRef"], expected_ref);

    // Recovery restore recreates the worktree at managed path with the precious commit intact!
    let r_rec_rest = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.recovery.restore.request",
            "requestId": "req-rec-rest",
            "workspaceId": wt_ws_id
        }),
    )
    .await;
    let restored_cwd = PathBuf::from(r_rec_rest["payload"]["workspace"]["cwd"].as_str().unwrap());
    assert!(restored_cwd.is_dir());
    assert_eq!(
        fs::read_to_string(restored_cwd.join("feature.txt")).unwrap(),
        "precious work\n"
    );
    assert!(r_rec_rest["payload"]["workspace"]["archivedAt"].is_null());

    // Verify legacy `refs/paseo/kept-commits/` is recognized by recovery inspect + archive.undo.
    let r_force2 = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-wt-force-2",
            "workspaceId": wt_ws_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_force2["payload"]["directoryRemoved"], true);
    git(repo.path(), &["update-ref", "-d", &expected_ref]);
    let paseo_ref = format!("refs/paseo/kept-commits/{precious_sha}");
    git(repo.path(), &["update-ref", &paseo_ref, &precious_sha]);

    let r_rec_paseo = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.recovery.inspect.request",
            "requestId": "req-rec-paseo",
            "workspaceId": wt_ws_id
        }),
    )
    .await;
    assert_eq!(r_rec_paseo["payload"]["recovery"]["keptRef"], paseo_ref);
    assert_eq!(r_rec_paseo["payload"]["recovery"]["canRestore"], true);

    let r_undo = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.archive.undo.request",
            "requestId": "req-undo",
            "workspaceId": wt_ws_id
        }),
    )
    .await;
    let undone_cwd = PathBuf::from(r_undo["payload"]["workspace"]["cwd"].as_str().unwrap());
    assert!(undone_cwd.is_dir());
    assert_eq!(
        fs::read_to_string(undone_cwd.join("feature.txt")).unwrap(),
        "precious work\n"
    );

    // 3. Shared active workspace referencing the same worktree -> preserve dir & directoryLeftBehind.
    let r_shared = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-shared",
            "source": {
                "isolation": "existing_worktree",
                "path": undone_cwd.to_string_lossy()
            }
        }),
    )
    .await;
    let shared_id = r_shared["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r_arch_shared = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-arch-shared",
            "workspaceId": wt_ws_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_arch_shared["payload"]["directoryRemoved"], false);
    assert_eq!(r_arch_shared["payload"]["directoryLeftBehind"], true);
    assert_eq!(
        r_arch_shared["payload"]["leftBehindReason"],
        "referenced_by_active_workspace"
    );
    assert!(undone_cwd.is_dir());

    // Archive sibling too (so undone_cwd is no longer shared), remove ownership proof -> leftBehind.
    let git_dir_str = git(&undone_cwd, &["rev-parse", "--absolute-git-dir"]);
    let lyrel_marker = Path::new(&git_dir_str).join("lyrel/worktree.json");
    fs::remove_file(&lyrel_marker).unwrap();
    let r_arch_unowned = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-arch-unowned",
            "workspaceId": shared_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_arch_unowned["payload"]["directoryRemoved"], false);
    assert_eq!(r_arch_unowned["payload"]["directoryLeftBehind"], true);
    assert_eq!(
        r_arch_unowned["payload"]["leftBehindReason"],
        "missing_ownership_proof"
    );
    assert!(undone_cwd.is_dir());

    // Write legacy `paseo/worktree.json` marker and verify read-compat.
    let paseo_marker_path = Path::new(&git_dir_str).join(PASEO_WORKTREE_MARKER_REL);
    fs::create_dir_all(paseo_marker_path.parent().unwrap()).unwrap();
    let legacy_marker = WorktreeOwnershipMarker {
        schema_version: 1,
        worktree_id: "legacy_wt".to_owned(),
        workspace_id: None,
        project_id: None,
        repo_root: repo.path().to_string_lossy().into_owned(),
        worktree_path: undone_cwd.to_string_lossy().into_owned(),
        branch: None,
        base_ref: Some("main".to_owned()),
        created_at: "2026-12-27T00:00:00.000Z".to_owned(),
        managed_by: "paseo".to_owned(),
    };
    fs::write(
        &paseo_marker_path,
        serde_json::to_vec(&legacy_marker).unwrap(),
    )
    .unwrap();
    let read_legacy = read_worktree_ownership_marker(&undone_cwd).expect("paseo marker compat");
    assert_eq!(read_legacy.managed_by, "paseo");

    // 4. Nested linked worktree blocks force archive with `nested_worktree_exists`.
    let r_parent = send_rpc(
        &mut ws,
        json!({
            "type": "workspace.create.request",
            "requestId": "req-wt-parent",
            "source": {
                "isolation": "new_worktree",
                "repoRoot": repo.path().to_string_lossy(),
                "baseRef": "main",
                "branchAction": "branch_off",
                "branchName": "feat/parent-wt"
            }
        }),
    )
    .await;
    let parent_id = r_parent["payload"]["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let parent_cwd = PathBuf::from(r_parent["payload"]["workspace"]["cwd"].as_str().unwrap());
    let nested_dir = parent_cwd.join("nested-sub-wt");
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-b",
            "feat/nested-child",
            &nested_dir.to_string_lossy(),
            "main",
        ],
    );

    let r_nested_err = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-nested-err",
            "workspaceId": parent_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_nested_err["type"], "rpc_error");
    assert_eq!(r_nested_err["payload"]["code"], "nested_worktree_exists");
    assert!(parent_cwd.is_dir());
    assert!(nested_dir.is_dir());

    // Cleanup nested worktree so force archive can succeed cleanly.
    git(
        repo.path(),
        &[
            "worktree",
            "remove",
            "--force",
            &nested_dir.to_string_lossy(),
        ],
    );
    let r_parent_ok = send_rpc(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "requestId": "req-parent-ok",
            "workspaceId": parent_id,
            "force": true
        }),
    )
    .await;
    assert_eq!(r_parent_ok["payload"]["directoryRemoved"], true);

    server.shutdown().await;
}
