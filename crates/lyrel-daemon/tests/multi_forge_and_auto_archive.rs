//! Offline contract tests for Slice 3 Ticket 05:
//! - Multi-**Forge** `ForgeService` trait & `ForgeRegistry` (5 brands / 3 adapter families)
//! - Local fake `gh` / `glab` / `tea` binaries compiled with `rustc` (`shell: false`, zero internet)
//! - Local loopback HTTP fixture verifying ZERO anonymous probes to unknown remote hosts
//! - `forgeWeb` fork parent resolution & `COMPAT` mirrors (`status.github`, `checkout.github.*`, `github_search_*`)
//! - All Forge Session RPCs + `forge_checkout` **Branch off / Check out** managed **Worktree**
//! - `auto-archive-on-merge` all 5 safety gates (1 positive + dedicated negative test per gate)

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::auto_archive::{
    AutoArchiveCoordinator, AutoArchiveGateFailure, AutoArchiveInput,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::forge::github::GraphQlBudgetConfig;
use lyrel_daemon::forge::{
    ForgeCliConfig, ForgeCliExecutable, ForgeError, ForgeRegistry, ForgeRemoteRef,
    probe_http_json_guarded,
};
use lyrel_daemon::git_cli::{GitRunOptions, find_kept_commit_ref, head_commit, run_git_checked};
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::workspaces::WorkspaceRegistry;
use lyrel_daemon::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

struct FakeForgeBins {
    _dir: TempDir,
    gh: PathBuf,
    glab: PathBuf,
    tea: PathBuf,
}

fn compile_fake_bin(dir: &Path, name: &str, src: &str) -> PathBuf {
    let src_path = dir.join(format!("{name}.rs"));
    fs::write(&src_path, src).expect("write fake binary source");
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let out_path = dir.join(exe_name);
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(rustc)
        .arg("--edition=2024")
        .arg(&src_path)
        .arg("-o")
        .arg(&out_path)
        .output()
        .expect("invoke rustc to compile fake CLI");
    assert!(
        output.status.success(),
        "failed to compile {name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    out_path
}

const FAKE_GH_SRC: &str = r##"
use std::env;
use std::fs;
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        if let Ok(hosts) = env::var("FAKE_GH_AUTH_HOSTS") {
            for h in hosts.split(',').filter(|s| !s.trim().is_empty()) {
                println!("  Logged in to {} account alice (keyring)", h.trim());
            }
        } else {
            println!("  Logged in to github.com account alice (keyring)");
            println!("  Logged in to ghe.internal.example account alice (keyring)");
        }
        return;
    }
    if args.len() >= 2 && args[0] == "repo" && args[1] == "view" {
        let repo = args.get(2).cloned().unwrap_or_default();
        let is_fork = repo.starts_with("forker/");
        if is_fork {
            println!(r#"{{"nameWithOwner":"{repo}","isFork":true,"parent":{{"nameWithOwner":"upstream/core"}}}}"#);
        } else {
            println!(r#"{{"nameWithOwner":"{repo}","isFork":false,"parent":null}}"#);
        }
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "view" {
        let host = env::var("GH_HOST").unwrap_or_else(|_| "github.com".to_owned());
        if let Ok(file_path) = env::var("FAKE_GH_PR_VIEW_FILE") {
            if let Ok(body) = fs::read_to_string(&file_path) {
                print!("{body}");
                return;
            }
        }
        let num = args.get(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(42);
        let head_sha = env::var("FAKE_GH_HEAD_SHA")
            .unwrap_or_else(|_| "1111111111111111111111111111111111111111".to_owned());
        let state = env::var("FAKE_GH_PR_STATE").unwrap_or_else(|_| "OPEN".to_owned());
        let is_timeline = args.iter().any(|a| a.contains("comments,reviews"));
        if is_timeline {
            println!(r#"{{"number":{num},"title":"Add feature","state":"{state}","url":"https://{host}/upstream/core/pull/{num}","comments":[{{"body":"LGTM"}}],"reviews":[{{"state":"APPROVED"}}],"commits":[{{"oid":"{head_sha}"}}]}}"#);
            return;
        }
        println!(r#"{{"number":{num},"title":"Add feature","url":"https://{host}/upstream/core/pull/{num}","state":"{state}","isDraft":false,"headRefName":"feat/demo","headRefOid":"{head_sha}","baseRefName":"main","mergeable":"MERGEABLE","autoMergeRequest":{{"mergeMethod":"SQUASH"}},"author":{{"login":"alice"}},"statusCheckRollup":[{{"name":"manual-deploy","status":"waiting_for_approval","conclusion":"","databaseId":101,"detailsUrl":"https://{host}/checks/101"}},{{"name":"lint","status":"completed","conclusion":"action_required","databaseId":102,"detailsUrl":"https://{host}/checks/102"}},{{"name":"audit","status":"completed","conclusion":"warning","databaseId":103,"detailsUrl":"https://{host}/checks/103"}}]}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "create" {
        println!("https://github.com/upstream/core/pull/99");
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "merge" {
        let joined = args.join(" ");
        println!("merged: {joined}");
        return;
    }
    if args.len() >= 2 && args[0] == "api" {
        println!(r#"{{"id":101,"name":"manual-deploy","status":"waiting_for_approval","conclusion":"action_required","output":{{"title":"Needs review","summary":"Approve deploy"}}}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "search" && args[1] == "prs" {
        println!(r#"[{{"number":42,"title":"Add feature","url":"https://github.com/upstream/core/pull/42","state":"open","isDraft":false}}]"#);
        return;
    }
    eprintln!("unexpected fake gh args: {:?}", args);
    std::process::exit(2);
}
"##;

const FAKE_GLAB_SRC: &str = r##"
use std::env;
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        println!("  Logged in to gitlab.com as bob");
        println!("  Logged in to git.corp.internal as bob");
        return;
    }
    if args.len() >= 2 && args[0] == "api" {
        let path = args.iter().find(|a| a.starts_with("projects/")).cloned().unwrap_or_default();
        if path.contains("/notes") {
            println!(r#"[{{"id":1,"body":"Ship it!","author":{{"username":"bob"}}}}]"#);
            return;
        }
        if path.contains("/jobs/") {
            println!(r#"{{"id":555,"name":"security-scan","status":"failed","allow_failure":true,"web_url":"https://gitlab.com/org/app/-/jobs/555"}}"#);
            return;
        }
        if path.contains("/merge_requests/") && args.iter().any(|a| a == "PUT") {
            println!(r#"{{"merge_when_pipeline_succeeds":false}}"#);
            return;
        }
        if path.contains("forker%2Fapp") {
            println!(r#"{{"path_with_namespace":"forker/app","forked_from_project":{{"path_with_namespace":"upstream/app"}}}}"#);
            return;
        }
        println!(r#"{{"path_with_namespace":"upstream/app","forked_from_project":null}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "list" {
        let host = env::var("GITLAB_HOST").unwrap_or_else(|_| "gitlab.com".to_owned());
        println!(r#"[{{"iid":7,"title":"Refactor pipeline","web_url":"https://{host}/upstream/app/-/merge_requests/7","state":"opened","draft":false,"source_branch":"feat/gl","target_branch":"main","sha":"2222222222222222222222222222222222222222","detailed_merge_status":"mergeable","merge_when_pipeline_succeeds":true,"author":{{"username":"bob"}},"jobs":[{{"id":555,"name":"security-scan","status":"failed","allow_failure":true,"web_url":"https://{host}/jobs/555"}},{{"id":556,"name":"deploy-prod","status":"manual","allow_failure":false,"web_url":"https://{host}/jobs/556"}}]}}]"#);
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "view" {
        let num = args.get(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(7);
        println!(r#"{{"iid":{num},"source_branch":"feat/gl","sha":"2222222222222222222222222222222222222222"}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "create" {
        println!(r#"{{"iid":8,"web_url":"https://gitlab.com/upstream/app/-/merge_requests/8"}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "merge" {
        let joined = args.join(" ");
        println!("mr merged: {joined}");
        return;
    }
    eprintln!("unexpected fake glab args: {:?}", args);
    std::process::exit(2);
}
"##;

const FAKE_TEA_SRC: &str = r##"
use std::env;
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "login" && args[1] == "list" {
        let extra = env::var("FAKE_TEA_EXTRA_URL").unwrap_or_default();
        if !extra.is_empty() {
            println!(r#"[{{"name":"gitea","url":"https://gitea.com"}},{{"name":"forgejo","url":"https://next.forgejo.org"}},{{"name":"codeberg","url":"https://codeberg.org"}},{{"name":"local","url":"{extra}"}}]"#);
        } else {
            println!(r#"[{{"name":"gitea","url":"https://gitea.com"}},{{"name":"forgejo","url":"https://next.forgejo.org"}},{{"name":"codeberg","url":"https://codeberg.org"}}]"#);
        }
        return;
    }
    if args.len() >= 2 && args[0] == "api" {
        let endpoint = args.iter().find(|a| a.starts_with('/')).cloned().unwrap_or_default();
        if endpoint.contains("/timeline") {
            println!(r#"[{{"id":10,"type":"comment","body":"Looks great"}}]"#);
            return;
        }
        if endpoint.contains("/statuses") {
            println!(r#"[{{"id":20,"context":"ci/build","status":"warning","description":"minor lint"}}]"#);
            return;
        }
        if endpoint.contains("/issues?type=pulls") {
            println!(r#"[{{"number":15,"title":"Fix tea bug","html_url":"https://codeberg.org/org/repo/pulls/15"}}]"#);
            return;
        }
        if endpoint.contains("/merge") {
            println!(r#"{{"ok":true}}"#);
            return;
        }
        if endpoint.contains("forker/") {
            println!(r#"{{"full_name":"forker/lib","fork":true,"parent":{{"full_name":"upstream/lib"}}}}"#);
            return;
        }
        println!(r#"{{"full_name":"upstream/lib","fork":false,"parent":null}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" && args[1] == "list" {
        println!(r#"[{{"number":15,"title":"Fix tea bug","html_url":"https://codeberg.org/upstream/lib/pulls/15","state":"open","draft":false,"merged":false,"head":{{"ref":"feat/tea","sha":"3333333333333333333333333333333333333333"}},"base":{{"ref":"main"}},"mergeable":true,"user":{{"login":"carol"}},"statuses":[{{"id":20,"context":"ci/build","status":"warning","description":"minor lint"}}]}}]"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" && args[1] == "create" {
        println!(r#"{{"number":16,"html_url":"https://codeberg.org/upstream/lib/pulls/16"}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" && args[1] == "merge" {
        println!("tea merged: {}", args.join(" "));
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" {
        println!(r#"{{"number":15,"head":{{"ref":"feat/tea","sha":"3333333333333333333333333333333333333333"}}}}"#);
        return;
    }
    eprintln!("unexpected fake tea args: {:?}", args);
    std::process::exit(2);
}
"##;

fn fake_bins() -> &'static FakeForgeBins {
    static BINS: OnceLock<FakeForgeBins> = OnceLock::new();
    BINS.get_or_init(|| {
        let dir = TempDir::new().expect("create fake forge CLI dir");
        let gh = compile_fake_bin(dir.path(), "fake_gh", FAKE_GH_SRC);
        let glab = compile_fake_bin(dir.path(), "fake_glab", FAKE_GLAB_SRC);
        let tea = compile_fake_bin(dir.path(), "fake_tea", FAKE_TEA_SRC);
        FakeForgeBins {
            _dir: dir,
            gh,
            glab,
            tea,
        }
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
    fs::create_dir_all(dir).unwrap();
    let opts = GitRunOptions {
        cwd: Some(dir),
        ..Default::default()
    };
    run_git_checked(["init", "-b", "main"], opts.clone()).unwrap();
    run_git_checked(["config", "user.name", "Lyrel Test"], opts.clone()).unwrap();
    run_git_checked(["config", "user.email", "test@lyrel.local"], opts.clone()).unwrap();
    run_git_checked(["remote", "add", "origin", remote_url], opts.clone()).unwrap();
    fs::write(dir.join("README.md"), "hello\n").unwrap();
    run_git_checked(["add", "README.md"], opts.clone()).unwrap();
    run_git_checked(["commit", "-m", "initial"], opts.clone()).unwrap();
    head_commit(dir).unwrap().unwrap()
}

async fn start_server(
    home: &TempDir,
    forge_registry: Arc<ForgeRegistry>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_s3_05_test".to_owned(),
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
        .expect("init state")
        .with_forge_registry(forge_registry),
    );
    let config = HttpServerConfig {
        server_id: "srv_s3_05_test".to_owned(),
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
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "cli_s3_05_test",
        "clientType": "browser",
        "capabilities": { "ownedSubscriptions": true }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(frame.into_text().unwrap().contains("server_info"));
    ws
}

async fn send_rpc(ws: &mut WsStream, msg: Value, request_id: &str) -> Value {
    let env = json!({ "type": "session", "message": msg });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remain.is_zero(), "timed out waiting for {request_id}");
        let raw = tokio::time::timeout(remain, ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Text(txt) = raw else { continue };
        let val: Value = serde_json::from_str(&txt).unwrap();
        let inner = val.get("message").unwrap_or(&val);
        let matches = inner.get("requestId").and_then(Value::as_str) == Some(request_id)
            || inner
                .get("payload")
                .and_then(|p| p.get("requestId"))
                .and_then(Value::as_str)
                == Some(request_id);
        if matches {
            return inner.clone();
        }
    }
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
    let pr_url = "https://github.com/upstream/core/pull/77";

    // Compile a tiny stateful fake `gh` binary returning a MERGED PR matching the worktree HEAD SHA.
    let bin_dir = TempDir::new().unwrap();
    let gh_src = r##"
use std::env;
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        println!("  Logged in to github.com account alice (keyring)");
        return;
    }
    if args.len() >= 2 && args[0] == "repo" && args[1] == "view" {
        println!(r#"{{"nameWithOwner":"upstream/core","isFork":false,"parent":null}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "view" {
        println!(r#"{{"number":77,"title":"Done","url":"__PR_URL__","state":"MERGED","isDraft":false,"headRefName":"feat/auto-archive","headRefOid":"__SHA__","baseRefName":"main","mergeable":"MERGEABLE","author":{{"login":"alice"}},"statusCheckRollup":[]}}"#);
        return;
    }
    std::process::exit(2);
}
"##
    .replace("__PR_URL__", pr_url)
    .replace("__SHA__", &sha);
    let fake_gh = compile_fake_bin(bin_dir.path(), "fake_gh_merged", &gh_src);
    let mut cfg = forge_config_with_fakes(GraphQlBudgetConfig::default());
    cfg.gh = ForgeCliExecutable::with_prefix(fake_gh, Vec::new());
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
    let unauth_gh_src = r#"
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        eprintln!("You are not logged into any GitHub hosts. To log in, run: gh auth login");
        std::process::exit(1);
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "view" {
        eprintln!("To get started with GitHub CLI, please run:  gh auth login");
        std::process::exit(4);
    }
    if args.len() >= 1 && args[0] == "api" {
        std::process::exit(1);
    }
    std::process::exit(2);
}
"#;
    let fake_unauth_gh = compile_fake_bin(bin_dir.path(), "fake_unauth_gh", unauth_gh_src);
    let mut cfg = forge_config_with_fakes(GraphQlBudgetConfig::default());
    cfg.gh = ForgeCliExecutable::with_prefix(fake_unauth_gh, Vec::new());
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
