//! Offline contract tests for multi-**Forge** integration and auto-archive-on-merge:
//! - Multi-**Forge** `ForgeService` trait & `ForgeRegistry` (5 brands / 3 adapter families)
//! - Local fake `gh` / `glab` / `tea` binaries compiled with `rustc` (`shell: false`, zero internet)
//! - Local loopback HTTP fixture verifying ZERO anonymous probes to unknown remote hosts
//! - `forgeWeb` fork parent resolution & `COMPAT` mirrors (`status.github`, `checkout.github.*`, `github_search_*`)
//! - All Forge Session RPCs + `forge_checkout` **Branch off / Check out** managed **Worktree**
//! - `auto-archive-on-merge` all 5 safety gates (1 positive + dedicated negative test per gate)

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use lyrel_daemon::auto_archive::{
    AutoArchiveCoordinator, AutoArchiveGateFailure, AutoArchiveInput,
};
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::forge::github::GraphQlBudgetConfig;
use lyrel_daemon::forge::{
    ForgeCliConfig, ForgeCliExecutable, ForgeError, ForgeRegistry, ForgeRemoteRef,
    probe_http_json_guarded,
};
use lyrel_daemon::git_cli::{GitRunOptions, find_kept_commit_ref, head_commit, run_git_checked};
use lyrel_daemon::http::DaemonHttpServer;
use lyrel_daemon::workspaces::WorkspaceRegistry;
use lyrel_daemon::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

struct FakeForgeBins {
    _dir: TempDir,
    gh: PathBuf,
    glab: PathBuf,
    tea: PathBuf,
}

fn fake_bins() -> &'static FakeForgeBins {
    static BINS: OnceLock<FakeForgeBins> = OnceLock::new();
    BINS.get_or_init(|| FakeForgeBins {
        _dir: TempDir::new().unwrap(),
        gh: crate::support::cached_fake("gh"),
        glab: crate::support::cached_fake("glab"),
        tea: crate::support::cached_fake("tea"),
    })
}

fn forge_config_with_fakes(budget: GraphQlBudgetConfig) -> ForgeCliConfig {
    let bins = fake_bins();
    ForgeCliConfig {
        gh: ForgeCliExecutable::with_prefix(&bins.gh, Vec::new()),
        glab: ForgeCliExecutable::with_prefix(&bins.glab, Vec::new()),
        tea: ForgeCliExecutable::with_prefix(&bins.tea, Vec::new()),
        timeout: Duration::from_secs(10),
        probe_timeout: Duration::from_secs(3),
        host_overrides: Default::default(),
        github_graphql_budget: budget,
    }
}

struct LoopbackProbeFixture {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackProbeFixture {
    fn start(json_body: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback fixture");
        let addr = listener.local_addr().expect("fixture addr");
        listener.set_nonblocking(true).expect("set nonblocking");
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_bg = Arc::clone(&hits);
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        hits_bg.fetch_add(1, Ordering::AcqRel);
                        let mut buf = [0u8; 2048];
                        let _ = stream.read(&mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
                            json_body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::Acquire)
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }
}

impl Drop for LoopbackProbeFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn init_git_repo(dir: &Path, remote_url: &str) -> String {
    crate::support::seed_git_repo(dir);
    let opts = GitRunOptions {
        cwd: Some(dir),
        ..Default::default()
    };
    run_git_checked(["remote", "add", "origin", remote_url], opts).unwrap();
    head_commit(dir).unwrap().unwrap()
}

async fn start_server(
    home: &TempDir,
    forge_registry: Arc<ForgeRegistry>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let base = Arc::try_unwrap(crate::support::build_daemon_state(
        home.path(),
        "srv_s3_05_test",
        None,
        None,
    ))
    .ok()
    .expect("unique Arc");
    let state = Arc::new(base.with_forge_registry(forge_registry));
    let server = crate::support::start_http_server(Arc::clone(&state), "srv_s3_05_test").await;
    (server, state)
}

async fn connect_ws(addr: SocketAddr) -> WsStream {
    crate::support::connect_ws(addr, "cli_s3_05_test").await
}

async fn send_rpc(ws: &mut WsStream, msg: Value, request_id: &str) -> Value {
    crate::support::send_and_wait_req(ws, msg, request_id, Duration::from_secs(10)).await
}

#[tokio::test]
async fn all_five_brands_forge_web_compat_mirrors_and_rpcs() {
    let home = TempDir::new().unwrap();
    let repos = TempDir::new().unwrap();
    let registry = Arc::new(ForgeRegistry::new(forge_config_with_fakes(
        GraphQlBudgetConfig::default(),
    )));
    assert_eq!(
        registry.registered_brands(),
        vec!["codeberg", "forgejo", "gitea", "github", "gitlab"]
    );

    let (server, _state) = start_server(&home, registry).await;
    let mut ws = connect_ws(server.local_addr()).await;

    // 1. GitHub fork repository -> forgeWeb resolves upstream/core + status.github COMPAT mirror.
    let gh_repo = repos.path().join("gh-fork");
    init_git_repo(&gh_repo, "https://github.com/forker/core.git");
    let cwd_gh = gh_repo.to_string_lossy().into_owned();

    let status = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_status_request", "requestId": "gh_st", "cwd": cwd_gh }),
        "gh_st",
    )
    .await;
    assert_eq!(status["type"], "checkout_pr_status_response");
    let p = &status["payload"];
    assert_eq!(p["forge"], "github");
    assert_eq!(p["adapterFamily"], "github");
    assert_eq!(p["changeRequestAbbrev"], "PR");
    assert_eq!(p["changeRequestNumberPrefix"], "#");
    assert_eq!(p["forgeWeb"]["host"], "github.com");
    assert_eq!(p["forgeWeb"]["referenceRepository"], "upstream/core");
    assert_eq!(p["pullRequest"]["reference"], "#42");
    assert_eq!(p["github"]["repository"], "forker/core");
    assert_eq!(
        p["github"]["forgeWeb"]["referenceRepository"],
        "upstream/core"
    );
    let checks = p["pullRequest"]["checks"].as_array().unwrap();
    assert!(
        checks[0]["traits"]
            .as_array()
            .unwrap()
            .contains(&json!("manual"))
    );
    assert!(
        checks[1]["traits"]
            .as_array()
            .unwrap()
            .contains(&json!("action_required"))
    );
    assert!(
        checks[2]["traits"]
            .as_array()
            .unwrap()
            .contains(&json!("warning"))
    );

    // Timeline, create, merge, set_auto_merge (forge + github compat), get_check_details (forge + compat), search (forge + compat).
    let tl = send_rpc(
        &mut ws,
        json!({ "type": "pull_request_timeline_request", "requestId": "gh_tl", "cwd": cwd_gh, "number": 42 }),
        "gh_tl",
    )
    .await;
    assert_eq!(tl["type"], "pull_request_timeline_response");
    assert_eq!(tl["payload"]["reference"], "#42");

    let created = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_create_request", "requestId": "gh_cr", "cwd": cwd_gh, "title": "New PR", "body": "desc" }),
        "gh_cr",
    )
    .await;
    assert_eq!(created["payload"]["ok"], true);

    let merged = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_merge_request", "requestId": "gh_mg", "cwd": cwd_gh, "number": 42, "method": "squash" }),
        "gh_mg",
    )
    .await;
    assert_eq!(merged["payload"]["ok"], true);

    for (tag, resp_tag, req_id) in [
        (
            "checkout.forge.set_auto_merge.request",
            "checkout.forge.set_auto_merge.response",
            "gh_am_f",
        ),
        (
            "checkout.github.set_auto_merge.request",
            "checkout.github.set_auto_merge.response",
            "gh_am_c",
        ),
    ] {
        let resp = send_rpc(
            &mut ws,
            json!({ "type": tag, "requestId": req_id, "cwd": cwd_gh, "number": 42, "enabled": true, "method": "squash" }),
            req_id,
        )
        .await;
        assert_eq!(resp["type"], resp_tag);
        assert_eq!(resp["payload"]["ok"], true);
    }

    for (tag, resp_tag, req_id) in [
        (
            "checkout.forge.get_check_details.request",
            "checkout.forge.get_check_details.response",
            "gh_cd_f",
        ),
        (
            "checkout.github.get_check_details.request",
            "checkout.github.get_check_details.response",
            "gh_cd_c",
        ),
    ] {
        let resp = send_rpc(
            &mut ws,
            json!({ "type": tag, "requestId": req_id, "cwd": cwd_gh, "checkId": "101" }),
            req_id,
        )
        .await;
        assert_eq!(resp["type"], resp_tag);
        assert!(
            resp["payload"]["traits"]
                .as_array()
                .unwrap()
                .contains(&json!("action_required"))
        );
    }

    for (tag, resp_tag, req_id) in [
        ("forge.search.request", "forge.search.response", "gh_sr_f"),
        ("github_search_request", "github_search_response", "gh_sr_c"),
    ] {
        let resp = send_rpc(
            &mut ws,
            json!({ "type": tag, "requestId": req_id, "cwd": cwd_gh, "query": "feature" }),
            req_id,
        )
        .await;
        assert_eq!(resp["type"], resp_tag);
        assert_eq!(resp["payload"]["results"].as_array().unwrap().len(), 1);
    }

    // 2. GHES authenticated host -> resolves to GitHub adapter with ghes=true.
    let ghes_repo = repos.path().join("ghes-repo");
    init_git_repo(&ghes_repo, "https://ghe.internal.example/corp/service.git");
    let ghes_st = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_status_request", "requestId": "ghes_st", "cwd": ghes_repo.to_string_lossy() }),
        "ghes_st",
    )
    .await;
    assert_eq!(ghes_st["payload"]["forge"], "github");
    assert_eq!(ghes_st["payload"]["forgeSpecific"]["ghes"], true);
    assert_eq!(ghes_st["payload"]["host"], "ghe.internal.example");

    // 3. GitLab fork -> `!` prefix, MR abbrev, NO status.github mirror, fork parent resolved.
    let gl_repo = repos.path().join("gl-fork");
    init_git_repo(&gl_repo, "https://gitlab.com/forker/app.git");
    let gl_st = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_status_request", "requestId": "gl_st", "cwd": gl_repo.to_string_lossy() }),
        "gl_st",
    )
    .await;
    let gp = &gl_st["payload"];
    assert_eq!(gp["forge"], "gitlab");
    assert_eq!(gp["changeRequestAbbrev"], "MR");
    assert_eq!(gp["changeRequestNumberPrefix"], "!");
    assert_eq!(gp["pullRequest"]["reference"], "!7");
    assert_eq!(gp["forgeWeb"]["referenceRepository"], "upstream/app");
    assert!(gp.get("github").is_none());
    let gl_checks = gp["pullRequest"]["checks"].as_array().unwrap();
    assert!(
        gl_checks[0]["traits"]
            .as_array()
            .unwrap()
            .contains(&json!("warning"))
    );
    assert!(
        gl_checks[1]["traits"]
            .as_array()
            .unwrap()
            .contains(&json!("manual"))
    );

    // Self-hosted GitLab authenticated host.
    let gl_self = repos.path().join("gl-self");
    init_git_repo(&gl_self, "https://git.corp.internal/platform/api.git");
    let gl_self_st = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_status_request", "requestId": "gl_self", "cwd": gl_self.to_string_lossy() }),
        "gl_self",
    )
    .await;
    assert_eq!(gl_self_st["payload"]["forge"], "gitlab");
    assert_eq!(gl_self_st["payload"]["forgeSpecific"]["selfHosted"], true);

    // 4. Shared Gitea family: gitea, forgejo, codeberg preserve top-level brand id while
    //    `forgeSpecific.forge` is ALWAYS `"gitea"`.
    for (dir_name, remote_url, expected_brand) in [
        ("gitea-repo", "https://gitea.com/forker/lib.git", "gitea"),
        (
            "forgejo-repo",
            "https://next.forgejo.org/forker/lib.git",
            "forgejo",
        ),
        (
            "codeberg-repo",
            "https://codeberg.org/forker/lib.git",
            "codeberg",
        ),
    ] {
        let dir = repos.path().join(dir_name);
        init_git_repo(&dir, remote_url);
        let req_id = format!("tea_{expected_brand}");
        let resp = send_rpc(
            &mut ws,
            json!({ "type": "checkout_pr_status_request", "requestId": req_id, "cwd": dir.to_string_lossy() }),
            &req_id,
        )
        .await;
        let tp = &resp["payload"];
        assert_eq!(
            tp["forge"], expected_brand,
            "top-level forge brand mismatch"
        );
        assert_eq!(tp["adapterFamily"], "gitea");
        assert_eq!(
            tp["forgeSpecific"]["forge"], "gitea",
            "adapter family marker must be gitea"
        );
        assert_eq!(tp["pullRequest"]["forgeSpecific"]["forge"], "gitea");
        assert_eq!(tp["forgeWeb"]["referenceRepository"], "upstream/lib");
        assert_eq!(tp["pullRequest"]["reference"], "#15");
        assert!(tp.get("github").is_none());
    }
}

#[test]
fn github_account_graphql_batch_budget_enforced() {
    let registry = ForgeRegistry::new(forge_config_with_fakes(GraphQlBudgetConfig {
        max_batch_size: 2,
        max_points_per_window: 3,
        window: Duration::from_secs(60),
    }));
    let budget = registry.github_budget();
    let batches = budget.chunk_batch(vec!["a/1", "a/2", "a/3", "a/4", "a/5"]);
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0].len(), 2);
    assert_eq!(batches[2].len(), 1);

    assert!(budget.try_consume("github.com", 2).is_ok());
    assert!(budget.try_consume("github.com", 1).is_ok());
    let err = budget.try_consume("github.com", 1).unwrap_err();
    assert_eq!(err.code(), "forge_budget_exhausted");
}

#[tokio::test]
async fn unknown_remote_host_receives_zero_anonymous_http_probes() {
    let fixture = LoopbackProbeFixture::start(r#"{"version":"9.0.0+forgejo"}"#);
    let unknown_remote_url = format!("{}/secret/repo.git", fixture.base_url());
    let parsed = ForgeRemoteRef::parse_remote_url("origin", &unknown_remote_url).unwrap();

    // Direct guarded probe must hard-reject BEFORE connecting.
    let err = probe_http_json_guarded(&parsed, "/api/v1/version", &[], Duration::from_secs(2))
        .unwrap_err();
    assert!(matches!(err, ForgeError::ProbeBlocked(_)));
    assert_eq!(
        fixture.hits(),
        0,
        "unknown remote host MUST receive 0 HTTP requests"
    );

    // Full WebSocket `checkout_pr_status_request` must also send ZERO HTTP requests.
    let home = TempDir::new().unwrap();
    let repos = TempDir::new().unwrap();
    let dir = repos.path().join("unknown-host");
    init_git_repo(&dir, &unknown_remote_url);
    let registry = Arc::new(ForgeRegistry::new(forge_config_with_fakes(
        GraphQlBudgetConfig::default(),
    )));
    let (server, _state) = start_server(&home, registry).await;
    let mut ws = connect_ws(server.local_addr()).await;

    let resp = send_rpc(
        &mut ws,
        json!({ "type": "checkout_pr_status_request", "requestId": "unk_st", "cwd": dir.to_string_lossy() }),
        "unk_st",
    )
    .await;
    assert_eq!(resp["payload"]["probeBlocked"], true);
    assert_eq!(resp["payload"]["authenticated"], false);
    assert_eq!(
        fixture.hits(),
        0,
        "unknown remote host MUST receive 0 HTTP probes via WS RPC"
    );

    // Contrast: once the host IS in authenticated_hosts, the guarded probe is permitted and succeeds.
    let val = probe_http_json_guarded(
        &parsed,
        "/api/v1/version",
        std::slice::from_ref(&parsed.host),
        Duration::from_secs(2),
    )
    .expect("authenticated host probe should succeed");
    assert_eq!(val["version"], "9.0.0+forgejo");
    assert_eq!(fixture.hits(), 1);
}

#[tokio::test]
async fn forge_checkout_creates_managed_worktree_from_change_request() {
    let home = TempDir::new().unwrap();
    let tmp = TempDir::new().unwrap();

    // Create a local bare repo serving as `origin` with `refs/pull/42/head` populated.
    let bare = tmp.path().join("origin.git");
    fs::create_dir_all(&bare).unwrap();
    run_git_checked(
        ["init", "--bare", "-b", "main"],
        GitRunOptions {
            cwd: Some(&bare),
            ..Default::default()
        },
    )
    .unwrap();

    let repo = tmp.path().join("local");
    init_git_repo(&repo, "https://github.com/upstream/core.git");
    let opts = GitRunOptions {
        cwd: Some(&repo),
        ..Default::default()
    };
    run_git_checked(
        ["remote", "add", "bare", bare.to_str().unwrap()],
        opts.clone(),
    )
    .unwrap();
    run_git_checked(["push", "bare", "main"], opts.clone()).unwrap();
    run_git_checked(["checkout", "-b", "feat/demo"], opts.clone()).unwrap();
    fs::write(repo.join("pr_file.txt"), "from pr 42\n").unwrap();
    run_git_checked(["add", "pr_file.txt"], opts.clone()).unwrap();
    run_git_checked(["commit", "-m", "pr 42 commit"], opts.clone()).unwrap();
    run_git_checked(["push", "bare", "HEAD:refs/pull/42/head"], opts.clone()).unwrap();
    run_git_checked(["checkout", "main"], opts.clone()).unwrap();

    let registry = Arc::new(ForgeRegistry::new(forge_config_with_fakes(
        GraphQlBudgetConfig::default(),
    )));
    let (server, _state) = start_server(&home, registry).await;
    let mut ws = connect_ws(server.local_addr()).await;

    let resp = send_rpc(
        &mut ws,
        json!({
            "type": "create_paseo_worktree_request",
            "requestId": "fc_wt",
            "repoRoot": repo.to_string_lossy(),
            "branchAction": "branch_off",
            "branchName": "review-pr-42",
            "forgeCheckout": {
                "number": 42,
                "fetchRemote": "bare"
            }
        }),
        "fc_wt",
    )
    .await;
    assert_eq!(
        resp["type"], "create_paseo_worktree_response",
        "resp={resp}"
    );
    let wt_cwd = resp["payload"]["workspace"]["cwd"].as_str().unwrap();
    assert!(Path::new(wt_cwd).join("pr_file.txt").is_file());
    assert_eq!(resp["payload"]["forgeCheckout"]["reference"], "#42");
    assert_eq!(
        resp["payload"]["forgeCheckout"]["fetchRef"],
        "refs/pull/42/head"
    );
}

fn setup_managed_worktree() -> (
    TempDir,
    TempDir,
    Arc<WorkspaceRegistry>,
    String,
    String,
    PathBuf,
) {
    let home = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();
    let repo = repo_dir.path().join("repo");
    init_git_repo(&repo, "https://github.com/upstream/core.git");

    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let workspaces = Arc::new(WorkspaceRegistry::new(db));
    let outcome = create_workspace(
        home.path(),
        &workspaces,
        CreateWorkspaceOptions {
            explicit_id: None,
            project_id: None,
            isolation: WorkspaceIsolation::NewWorktree {
                repo_root: repo.clone(),
                base_ref: "main".to_owned(),
                branch_action: BranchAction::BranchOff,
                branch_name: Some("feat/auto-archive".to_owned()),
            },
            title: None,
            background: false,
            internal: false,
        },
    )
    .unwrap();
    let ws_id = outcome.workspace.workspace_id;
    let wt_path = PathBuf::from(&outcome.workspace.cwd);
    let head_sha = head_commit(&wt_path).unwrap().unwrap();
    (home, repo_dir, workspaces, ws_id, head_sha, repo)
}

#[test]
fn auto_archive_five_gates_positive_and_every_negative() {
    let pr_url = "https://github.com/upstream/core/pull/42".to_owned();

    // --- Gate 1 negative: open -> open ---
    {
        let (home, _repo_dir, workspaces, ws_id, sha, _repo) = setup_managed_worktree();
        let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let dec = coord
            .evaluate_and_archive(
                &workspaces,
                &AutoArchiveInput {
                    workspace_id: ws_id.clone(),
                    previous_pr_state: Some("open".to_owned()),
                    current_pr_state: Some("open".to_owned()),
                    pr_url: Some(pr_url.clone()),
                    pr_head_sha: Some(sha.clone()),
                    forge_error: None,
                    git_head_sha: Some(sha),
                    is_dirty: false,
                    ahead_of_origin: Some(0),
                    behind_of_origin: Some(0),
                },
            )
            .unwrap();
        assert!(!dec.archived);
        assert_eq!(
            dec.blocked_by,
            vec![AutoArchiveGateFailure::NotOpenToMergedOrForgeError]
        );
        assert!(
            workspaces
                .get(&ws_id)
                .unwrap()
                .unwrap()
                .archived_at
                .is_none()
        );
    }

    // --- Gate 1 negative: open -> merged WITH forge.error ---
    {
        let (home, _repo_dir, workspaces, ws_id, sha, _repo) = setup_managed_worktree();
        let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let dec = coord
            .evaluate_and_archive(
                &workspaces,
                &AutoArchiveInput {
                    workspace_id: ws_id.clone(),
                    previous_pr_state: Some("open".to_owned()),
                    current_pr_state: Some("merged".to_owned()),
                    pr_url: Some(pr_url.clone()),
                    pr_head_sha: Some(sha.clone()),
                    forge_error: Some("rate limited".to_owned()),
                    git_head_sha: Some(sha),
                    is_dirty: false,
                    ahead_of_origin: Some(0),
                    behind_of_origin: Some(0),
                },
            )
            .unwrap();
        assert!(!dec.archived);
        assert_eq!(
            dec.blocked_by,
            vec![AutoArchiveGateFailure::NotOpenToMergedOrForgeError]
        );
    }

    // --- Gate 2 negative: headSha mismatch ---
    {
        let (home, _repo_dir, workspaces, ws_id, sha, _repo) = setup_managed_worktree();
        let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let dec = coord
            .evaluate_and_archive(
                &workspaces,
                &AutoArchiveInput {
                    workspace_id: ws_id.clone(),
                    previous_pr_state: Some("open".to_owned()),
                    current_pr_state: Some("merged".to_owned()),
                    pr_url: Some(pr_url.clone()),
                    pr_head_sha: Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned()),
                    forge_error: None,
                    git_head_sha: Some(sha),
                    is_dirty: false,
                    ahead_of_origin: Some(0),
                    behind_of_origin: Some(0),
                },
            )
            .unwrap();
        assert!(!dec.archived);
        assert_eq!(
            dec.blocked_by,
            vec![AutoArchiveGateFailure::HeadShaMismatch]
        );
    }

    // --- Gate 3 negative: dirty OR ahead != 0 OR behind != 0 ---
    for (is_dirty, ahead, behind) in [
        (true, Some(0), Some(0)),
        (false, Some(1), Some(0)),
        (false, Some(0), Some(2)),
    ] {
        let (home, _repo_dir, workspaces, ws_id, sha, _repo) = setup_managed_worktree();
        let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let dec = coord
            .evaluate_and_archive(
                &workspaces,
                &AutoArchiveInput {
                    workspace_id: ws_id.clone(),
                    previous_pr_state: Some("open".to_owned()),
                    current_pr_state: Some("merged".to_owned()),
                    pr_url: Some(pr_url.clone()),
                    pr_head_sha: Some(sha.clone()),
                    forge_error: None,
                    git_head_sha: Some(sha),
                    is_dirty,
                    ahead_of_origin: ahead,
                    behind_of_origin: behind,
                },
            )
            .unwrap();
        assert!(!dec.archived);
        assert_eq!(
            dec.blocked_by,
            vec![AutoArchiveGateFailure::DirtyOrUnsynced]
        );
    }

    // --- Gate 4 negative: plain external directory (not managed worktree) ---
    {
        let home = TempDir::new().unwrap();
        let ext_dir = TempDir::new().unwrap();
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
        let workspaces = Arc::new(WorkspaceRegistry::new(db));
        let ext_ws = workspaces
            .create_directory_workspace(None, ext_dir.path(), None, false, false)
            .unwrap();
        let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let sha = "1111111111111111111111111111111111111111".to_owned();
        let dec = coord
            .evaluate_and_archive(
                &workspaces,
                &AutoArchiveInput {
                    workspace_id: ext_ws.workspace_id,
                    previous_pr_state: Some("open".to_owned()),
                    current_pr_state: Some("merged".to_owned()),
                    pr_url: Some(pr_url.clone()),
                    pr_head_sha: Some(sha.clone()),
                    forge_error: None,
                    git_head_sha: Some(sha),
                    is_dirty: false,
                    ahead_of_origin: None,
                    behind_of_origin: None,
                },
            )
            .unwrap();
        assert!(!dec.archived);
        assert_eq!(
            dec.blocked_by,
            vec![AutoArchiveGateFailure::NotManagedWorktree]
        );
    }

    // --- Positive case (with null ahead/behind) + Gate 5 negative (duplicate PR URL) ---
    {
        let (home, _repo_dir, workspaces, ws_id, sha, repo) = setup_managed_worktree();
        let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let input = AutoArchiveInput {
            workspace_id: ws_id.clone(),
            previous_pr_state: Some("open".to_owned()),
            current_pr_state: Some("merged".to_owned()),
            pr_url: Some(pr_url.clone()),
            pr_head_sha: Some(sha.clone()),
            forge_error: None,
            git_head_sha: Some(sha.clone()),
            is_dirty: false,
            ahead_of_origin: None,
            behind_of_origin: None,
        };
        let dec = coord.evaluate_and_archive(&workspaces, &input).unwrap();
        assert!(dec.archived, "expected all 5 gates to pass: {dec:?}");
        assert!(dec.directory_removed);
        assert!(
            find_kept_commit_ref(&repo, &sha).is_some(),
            "refs/lyrel/kept-commits/ must exist"
        );
        assert!(
            workspaces
                .get(&ws_id)
                .unwrap()
                .unwrap()
                .archived_at
                .is_some()
        );

        // Reload coordinator from disk and unarchive workspace -> Gate 5 MUST STILL block same PR URL.
        workspaces.unarchive(&ws_id).unwrap();
        let reloaded = AutoArchiveCoordinator::new(home.path().to_path_buf());
        let dec2 = reloaded.evaluate_and_archive(&workspaces, &input).unwrap();
        assert!(!dec2.archived);
        assert!(
            dec2.blocked_by
                .contains(&AutoArchiveGateFailure::AlreadyAutoArchivedForPr)
        );
    }
}

#[tokio::test]
async fn ws_pr_status_triggers_auto_archive_on_open_to_merged_transition() {
    let (home, _repo_dir, workspaces, ws_id, sha, repo) = setup_managed_worktree();
    let wt_path = PathBuf::from(workspaces.get(&ws_id).unwrap().unwrap().cwd);
    drop(workspaces);
    let pr_url = "https://github.com/upstream/core/pull/77";

    // Compile a tiny stateful fake `gh` binary returning a MERGED PR matching the worktree HEAD SHA.
    let bin_dir = TempDir::new().unwrap();
    let body_path = bin_dir.path().join("merged-pr.json");
    fs::write(&body_path, format!(r#"{{"number":77,"title":"Done","url":"{pr_url}","state":"MERGED","isDraft":false,"headRefName":"feat/auto-archive","headRefOid":"{sha}","baseRefName":"main","mergeable":"MERGEABLE","author":{{"login":"alice"}},"statusCheckRollup":[]}}"#)).unwrap();
    let fake_gh = crate::support::cached_fake("gh");
    let mut cfg = forge_config_with_fakes(GraphQlBudgetConfig::default());
    cfg.gh = ForgeCliExecutable::with_prefix(
        fake_gh,
        vec![
            "--fake-gh-pr-view-file".to_owned(),
            body_path.to_string_lossy().into_owned(),
        ],
    );
    let registry = Arc::new(ForgeRegistry::new(cfg));
    // Seed previous state as `open` for this worktree + PR URL.
    registry.record_and_swap_pr_state(&wt_path, Some("open".to_owned()), Some(pr_url.to_owned()));

    let (server, state) = start_server(&home, registry).await;
    let mut ws = connect_ws(server.local_addr()).await;

    let resp = send_rpc(
        &mut ws,
        json!({
            "type": "checkout_pr_status_request",
            "requestId": "aa_ws",
            "cwd": wt_path.to_string_lossy()
        }),
        "aa_ws",
    )
    .await;
    assert_eq!(resp["type"], "checkout_pr_status_response");
    assert_eq!(resp["payload"]["pullRequest"]["state"], "merged");
    assert_eq!(
        resp["payload"]["autoArchivedWorkspaces"],
        json!([ws_id]),
        "expected ws_id in autoArchivedWorkspaces: {resp}"
    );
    assert!(
        state
            .workspaces
            .get(&ws_id)
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
    assert!(find_kept_commit_ref(&repo, &sha).is_some());
}

#[test]
fn auto_archive_fails_closed_when_history_json_is_corrupt() {
    let (home, _repo_dir, workspaces, ws_id, sha, _repo) = setup_managed_worktree();
    let history_path = home.path().join("forge").join("auto-archive-history.json");
    fs::create_dir_all(history_path.parent().unwrap()).unwrap();
    fs::write(&history_path, b"{corrupt json").unwrap();

    let coord = AutoArchiveCoordinator::new(home.path().to_path_buf());
    let dec = coord
        .evaluate_and_archive(
            &workspaces,
            &AutoArchiveInput {
                workspace_id: ws_id.clone(),
                previous_pr_state: Some("open".to_owned()),
                current_pr_state: Some("merged".to_owned()),
                pr_url: Some("https://github.com/upstream/core/pull/88".to_owned()),
                pr_head_sha: Some(sha.clone()),
                forge_error: None,
                git_head_sha: Some(sha),
                is_dirty: false,
                ahead_of_origin: Some(0),
                behind_of_origin: Some(0),
            },
        )
        .unwrap();
    assert!(!dec.archived);
    assert_eq!(
        dec.blocked_by,
        vec![AutoArchiveGateFailure::AlreadyAutoArchivedForPr]
    );
    assert!(
        workspaces
            .get(&ws_id)
            .unwrap()
            .unwrap()
            .archived_at
            .is_none()
    );
}

#[tokio::test]
async fn unauthenticated_cloud_host_and_missing_cli_report_authenticated_false() {
    let home = TempDir::new().unwrap();
    let repos = TempDir::new().unwrap();
    let bin_dir = TempDir::new().unwrap();

    // Fake `gh` returning empty `auth status` and `gh auth login` prompt on `pr view`.
    let fake_unauth_gh = crate::support::cached_fake("gh");
    let mut cfg = forge_config_with_fakes(GraphQlBudgetConfig::default());
    cfg.gh = ForgeCliExecutable::with_prefix(fake_unauth_gh, vec!["--fake-gh-unauth".to_owned()]);
    // Non-existent glab executable -> CliUnavailable must also yield authenticated: false.
    cfg.glab = ForgeCliExecutable::with_prefix(
        bin_dir.path().join("definitely-missing-glab-cli"),
        Vec::new(),
    );
    let registry = Arc::new(ForgeRegistry::new(cfg));
    let (server, _state) = start_server(&home, registry).await;
    let mut ws = connect_ws(server.local_addr()).await;

    let gh_repo = repos.path().join("gh-unauth");
    init_git_repo(&gh_repo, "https://github.com/upstream/core.git");
    let gh_status = send_rpc(
        &mut ws,
        json!({
            "type": "checkout_pr_status_request",
            "requestId": "unauth_gh",
            "cwd": gh_repo.to_string_lossy()
        }),
        "unauth_gh",
    )
    .await;
    assert_eq!(gh_status["payload"]["forge"], "github");
    assert_eq!(gh_status["payload"]["authenticated"], false);
    assert_eq!(gh_status["payload"]["probeBlocked"], false);

    let gl_repo = repos.path().join("gl-missing-cli");
    init_git_repo(&gl_repo, "https://gitlab.com/upstream/app.git");
    let gl_status = send_rpc(
        &mut ws,
        json!({
            "type": "checkout_pr_status_request",
            "requestId": "unauth_gl",
            "cwd": gl_repo.to_string_lossy()
        }),
        "unauth_gl",
    )
    .await;
    assert_eq!(gl_status["payload"]["forge"], "gitlab");
    assert_eq!(gl_status["payload"]["authenticated"], false);
}
