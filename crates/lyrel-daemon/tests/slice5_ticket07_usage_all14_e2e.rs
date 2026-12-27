//! Offline black-box contract & aggregation tests for Slice 5 Ticket 07:
//! - Remaining 4 standalone sources: `grok`, `kimi`, `minimax`, `zai`
//! - 3 provider-embedded sources: `antigravity`, `mistral-vibe`, `muse`
//! - 14-source aggregation regression (distinct IDs, error isolation, stable Report IDs,
//!   USD < $1 precision, and zero secret leaks).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use lyrel_daemon::daemon_config::DaemonConfigStore;
use lyrel_daemon::proxy::ProxyConfig;
use lyrel_daemon::usage::http::UsageHttpClient;
use lyrel_daemon::usage::service::{ListReportsOptions, UsageService};
use lyrel_daemon::usage::sources::antigravity::AntigravityUsageSource;
use lyrel_daemon::usage::sources::grok::GrokUsageSource;
use lyrel_daemon::usage::sources::kimi::{
    DEFAULT_KIMI_AI_BASE_URL, DEFAULT_KIMI_COM_BASE_URL, KimiUsageSource,
};
use lyrel_daemon::usage::sources::minimax::{
    DEFAULT_MINIMAX_CN_BASE_URL, DEFAULT_MINIMAX_GLOBAL_BASE_URL, MiniMaxUsageSource,
};
use lyrel_daemon::usage::sources::mistral_vibe::MistralVibeUsageSource;
use lyrel_daemon::usage::sources::muse::{MuseSessionUsageReader, MuseUsageSource};
use lyrel_daemon::usage::sources::zai::ZaiUsageSource;
use lyrel_daemon::usage::{
    RateLimitTracker, UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope,
    UsageFetchContext, UsageFuture, UsageProfileCache, UsageSource, compose_report_id,
    sha256_hex_prefix,
};
use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageTone, ProviderUsageUnit,
    UsageEntryReport, UsageProblem, UsageRefresh, UsageReport,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn spawn_fixture_server(router: Router) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr, handle)
}

fn test_ctx(endpoint_overrides: HashMap<String, String>, now_ms: i64) -> UsageFetchContext {
    UsageFetchContext {
        http: UsageHttpClient::new(ProxyConfig::default()),
        now_ms,
        endpoint_overrides,
        cli_overrides: HashMap::new(),
        path_env: None,
        profile_cache: Arc::new(UsageProfileCache::new()),
        rate_limiter: Arc::new(RateLimitTracker::new()),
    }
}

#[tokio::test]
async fn grok_parses_top_level_and_nested_auth_json_and_handles_rejected() {
    let temp = TempDir::new().unwrap();
    let grok_dir = temp.path().join(".grok");
    std::fs::create_dir_all(&grok_dir).unwrap();

    let mode = Arc::new(AtomicUsize::new(0)); // 0 = ok, 1 = 401
    let seen_tokens = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

    #[derive(Clone)]
    struct GrokState {
        mode: Arc<AtomicUsize>,
        seen_tokens: Arc<std::sync::Mutex<Vec<String>>>,
    }
    let st = GrokState {
        mode: Arc::clone(&mode),
        seen_tokens: Arc::clone(&seen_tokens),
    };

    let router = Router::new()
        .route(
            "/v1/billing",
            get(
                |State(st): State<GrokState>, headers: HeaderMap| async move {
                    assert_eq!(
                        headers
                            .get("x-xai-token-auth")
                            .and_then(|v| v.to_str().ok()),
                        Some("xai-grok-cli")
                    );
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    st.seen_tokens.lock().unwrap().push(auth);
                    if st.mode.load(Ordering::SeqCst) == 1 {
                        return (StatusCode::UNAUTHORIZED, "bad grok token").into_response();
                    }
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "config": {
                                "creditUsagePercent": 37.5,
                                "currentPeriod": {
                                    "type": "monthly",
                                    "end": "2027-01-15T00:00:00Z"
                                },
                                "monthlyLimit": { "val": "100.0" },
                                "used": { "val": "37.5" }
                            }
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .with_state(st);
    let (addr, _) = spawn_fixture_server(router).await;
    let mut overrides = HashMap::new();
    overrides.insert("grok".to_owned(), format!("http://{addr}"));
    let ctx = test_ctx(overrides, 1_760_000_000_000);

    // 1. Top-level access_token
    let top_tok = "grok-top-secret-aaa";
    std::fs::write(
        grok_dir.join("auth.json"),
        serde_json::to_vec(&json!({ "access_token": top_tok })).unwrap(),
    )
    .unwrap();
    let mut scope = UsageDiscoveryScope::empty();
    scope.home_dir = Some(temp.path().to_path_buf());
    let accs = GrokUsageSource.discover(&scope).accounts;
    assert_eq!(accs.len(), 1);
    match GrokUsageSource.fetch(&accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.windows.len(), 1);
            assert!((avail.windows[0].used_pct.unwrap() - 37.5).abs() < 1e-6);
            assert_eq!(
                avail.windows[0].resets_at.as_deref(),
                Some("2027-01-15T00:00:00Z")
            );
            let bals = avail.balances.unwrap();
            assert_eq!(bals[0].unit, ProviderUsageUnit::Credits);
            assert!((bals[0].used.unwrap() - 37.5).abs() < 1e-6);
            assert!((bals[0].limit.unwrap() - 100.0).abs() < 1e-6);
        }
        other => panic!("expected grok available, got {other:?}"),
    }

    // 2. Nested https://auth.x.ai::* .key
    let nested_tok = "grok-nested-secret-bbb";
    std::fs::write(
        grok_dir.join("auth.json"),
        serde_json::to_vec(&json!({
            "https://auth.x.ai::user-1": { "key": nested_tok }
        }))
        .unwrap(),
    )
    .unwrap();
    let nested_accs = GrokUsageSource.discover(&scope).accounts;
    assert_eq!(nested_accs.len(), 1);
    match GrokUsageSource.fetch(&nested_accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert!((avail.windows[0].used_pct.unwrap() - 37.5).abs() < 1e-6);
        }
        other => panic!("expected grok nested available, got {other:?}"),
    }

    // 3. 401 -> unavailable/rejected, zero secret leak
    mode.store(1, Ordering::SeqCst);
    let rej = GrokUsageSource.fetch(&nested_accs[0], &ctx).await;
    assert!(matches!(
        rej,
        UsageReport::Unavailable {
            problem: UsageProblem::Rejected { status: 401, .. }
        }
    ));
    assert!(!serde_json::to_string(&rej).unwrap().contains(nested_tok));

    let seen = seen_tokens.lock().unwrap().clone();
    assert!(seen.iter().any(|h| h == &format!("Bearer {top_tok}")));
    assert!(seen.iter().any(|h| h == &format!("Bearer {nested_tok}")));
}

#[tokio::test]
async fn kimi_distinguishes_regions_prefers_latest_expires_and_handles_expired_and_rejected() {
    let temp = TempDir::new().unwrap();
    let kimi_dir = temp.path().join(".kimi-code").join("credentials");
    std::fs::create_dir_all(&kimi_dir).unwrap();

    // Older credential vs newer credential
    std::fs::write(
        kimi_dir.join("kimi-code-env-0000111122223333.json"),
        serde_json::to_vec(&json!({
            "access_token": "kimi-older-tok",
            "expires_at": 1_800_000_000_i64,
            "region": "com"
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        kimi_dir.join("kimi-code.json"),
        serde_json::to_vec(&json!({
            "access_token": "kimi-newer-ai-tok",
            "expires_at": 1_900_000_000_i64,
            "region": "ai"
        }))
        .unwrap(),
    )
    .unwrap();

    let mode = Arc::new(AtomicUsize::new(0));
    let mode_srv = Arc::clone(&mode);
    let router = Router::new().route(
        "/coding/v1/usages",
        get(move |headers: HeaderMap| {
            let m = mode_srv.load(Ordering::SeqCst);
            async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert_eq!(auth, "Bearer kimi-newer-ai-tok");
                if m == 1 {
                    return (StatusCode::FORBIDDEN, "rejected").into_response();
                }
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "usage": { "limit": 100, "used": 25, "remaining": 75, "resetTime": "2027-01-01T00:00:00Z" },
                        "limits": [{
                            "detail": { "limit": 50, "used": 40, "remaining": 10, "resetAt": "2026-12-27T18:00:00Z" },
                            "window": { "duration": 5, "timeUnit": "TIME_UNIT_HOUR" }
                        }]
                    })),
                )
                    .into_response()
            }
        }),
    );
    let (addr, _) = spawn_fixture_server(router).await;

    let mut scope = UsageDiscoveryScope::empty();
    scope.home_dir = Some(temp.path().to_path_buf());
    let accs = KimiUsageSource.discover(&scope).accounts;
    assert_eq!(accs.len(), 1);
    assert_eq!(accs[0].secret("region"), Some("ai"));
    assert_eq!(accs[0].secret("base_url"), Some(DEFAULT_KIMI_AI_BASE_URL));

    // Also verify `.com` region selection via env
    let mut com_scope = UsageDiscoveryScope::empty();
    com_scope
        .env
        .insert("KIMI_API_KEY".to_owned(), "kimi-com-env-tok".to_owned());
    let com_accs = KimiUsageSource.discover(&com_scope).accounts;
    assert_eq!(
        com_accs[0].secret("base_url"),
        Some(DEFAULT_KIMI_COM_BASE_URL)
    );

    let mut overrides = HashMap::new();
    overrides.insert("kimi".to_owned(), format!("http://{addr}"));
    let ctx = test_ctx(overrides, 1_760_000_000_000);

    match KimiUsageSource.fetch(&accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.windows.len(), 2);
            assert!((avail.windows[0].used_pct.unwrap() - 25.0).abs() < 1e-6);
            assert!((avail.windows[1].used_pct.unwrap() - 80.0).abs() < 1e-6);
            assert_eq!(avail.windows[1].duration_seconds, Some(5 * 3600));
        }
        other => panic!("expected kimi available, got {other:?}"),
    }

    // Expired token -> unavailable/expired without hitting network
    let expired_ctx = test_ctx(HashMap::new(), 2_000_000_000_000);
    assert!(matches!(
        KimiUsageSource.fetch(&accs[0], &expired_ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::Expired { .. }
        }
    ));

    // 403 -> unavailable/rejected
    mode.store(1, Ordering::SeqCst);
    assert!(matches!(
        KimiUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::Rejected { status: 403, .. }
        }
    ));
}

#[tokio::test]
async fn minimax_handles_cn_region_status_codes_and_base_resp_error() {
    let temp = TempDir::new().unwrap();
    let mmx_dir = temp.path().join(".mmx");
    std::fs::create_dir_all(&mmx_dir).unwrap();
    std::fs::write(
        mmx_dir.join("config.json"),
        serde_json::to_vec(&json!({
            "region": "cn",
            "oauth": { "access_token": "mmx-cn-secret-123" }
        }))
        .unwrap(),
    )
    .unwrap();

    let mode = Arc::new(AtomicUsize::new(0)); // 0 = ok, 1 = base_resp != 0, 2 = empty windows
    let mode_srv = Arc::clone(&mode);
    let router = Router::new().route(
        "/v1/token_plan/remains",
        get(move || {
            let m = mode_srv.load(Ordering::SeqCst);
            async move {
                match m {
                    0 => (
                        StatusCode::OK,
                        axum::Json(json!({
                            "base_resp": { "status_code": 0, "status_msg": "success" },
                            "model_remains": [{
                                "model_name": "MiniMax-M1",
                                "current_interval_total_count": 100,
                                "current_interval_usage_count": 40,
                                "end_time": 1_800_000_000_000_i64,
                                "current_interval_status": 2,
                                "current_weekly_total_count": 1000,
                                "current_weekly_usage_count": 750,
                                "weekly_end_time": 1_800_500_000_000_i64,
                                "current_weekly_status": 3
                            }]
                        })),
                    )
                        .into_response(),
                    1 => (
                        StatusCode::OK,
                        axum::Json(json!({
                            "base_resp": { "status_code": 1004, "status_msg": "no token plan" }
                        })),
                    )
                        .into_response(),
                    _ => (
                        StatusCode::OK,
                        axum::Json(json!({
                            "base_resp": { "status_code": 0 },
                            "model_remains": []
                        })),
                    )
                        .into_response(),
                }
            }
        }),
    );
    let (addr, _) = spawn_fixture_server(router).await;

    let mut scope = UsageDiscoveryScope::empty();
    scope.home_dir = Some(temp.path().to_path_buf());
    let accs = MiniMaxUsageSource.discover(&scope).accounts;
    assert_eq!(accs.len(), 1);
    assert_eq!(
        accs[0].secret("base_url"),
        Some(DEFAULT_MINIMAX_CN_BASE_URL)
    );

    let mut global_scope = UsageDiscoveryScope::empty();
    global_scope
        .env
        .insert("MINIMAX_API_KEY".to_owned(), "mmx-global-key".to_owned());
    let gaccs = MiniMaxUsageSource.discover(&global_scope).accounts;
    assert_eq!(
        gaccs[0].secret("base_url"),
        Some(DEFAULT_MINIMAX_GLOBAL_BASE_URL)
    );

    let mut overrides = HashMap::new();
    overrides.insert("minimax".to_owned(), format!("http://{addr}"));
    let ctx = test_ctx(overrides, 1_760_000_000_000);

    match MiniMaxUsageSource.fetch(&accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.windows.len(), 2);
            assert_eq!(avail.windows[0].tone, Some(ProviderUsageTone::Danger));
            assert_eq!(avail.windows[1].tone, Some(ProviderUsageTone::Default));
            assert!((avail.windows[0].used_pct.unwrap() - 60.0).abs() < 1e-6);
            assert!((avail.windows[1].used_pct.unwrap() - 25.0).abs() < 1e-6);
        }
        other => panic!("expected minimax available, got {other:?}"),
    }

    mode.store(1, Ordering::SeqCst);
    assert!(matches!(
        MiniMaxUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::NoQuota { .. }
        }
    ));

    mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        MiniMaxUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::NoQuota { .. }
        }
    ));
}

#[tokio::test]
async fn zai_parses_subscription_handles_http_200_rejected_and_empty_data() {
    let temp = TempDir::new().unwrap();
    let cfg_dir = temp.path().join("glm-acp-agent");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("credentials.json"),
        serde_json::to_vec(&json!({ "z_ai_api_key": "zai-cred-secret-777" })).unwrap(),
    )
    .unwrap();

    let mode = Arc::new(AtomicUsize::new(0)); // 0 = ok, 1 = 200 success:false code:401, 2 = empty
    let mode_srv = Arc::clone(&mode);
    let router = Router::new().route(
        "/api/biz/subscription/list",
        get(move || {
            let m = mode_srv.load(Ordering::SeqCst);
            async move {
                match m {
                    0 => (
                        StatusCode::OK,
                        axum::Json(json!({
                            "success": true,
                            "data": [{
                                "productName": "GLM Coding Pro",
                                "status": "ACTIVE",
                                "valid": true,
                                "purchaseTime": "2026-12-01T00:00:00Z"
                            }]
                        })),
                    ),
                    1 => (
                        StatusCode::OK,
                        axum::Json(
                            json!({ "success": false, "code": 401, "msg": "invalid api key" }),
                        ),
                    ),
                    _ => (
                        StatusCode::OK,
                        axum::Json(json!({ "success": true, "data": [] })),
                    ),
                }
            }
        }),
    );
    let (addr, _) = spawn_fixture_server(router).await;

    let mut scope = UsageDiscoveryScope::empty();
    scope.xdg_config_home = Some(temp.path().to_path_buf());
    let accs = ZaiUsageSource.discover(&scope).accounts;
    assert_eq!(accs.len(), 1);

    let mut overrides = HashMap::new();
    overrides.insert("zai".to_owned(), format!("http://{addr}"));
    let ctx = test_ctx(overrides, 1_760_000_000_000);

    match ZaiUsageSource.fetch(&accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("GLM Coding Pro"));
            let details = avail.details.unwrap();
            assert!(
                details
                    .iter()
                    .any(|d| d.id == "status" && d.value == "ACTIVE")
            );
            assert!(details.iter().any(|d| d.id == "valid" && d.value == "true"));
            assert!(
                details
                    .iter()
                    .any(|d| d.id == "purchase_time" && d.value == "2026-12-01T00:00:00Z")
            );
        }
        other => panic!("expected zai available, got {other:?}"),
    }

    mode.store(1, Ordering::SeqCst);
    assert!(matches!(
        ZaiUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::Rejected { status: 401, .. }
        }
    ));

    mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        ZaiUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::NoQuota { .. }
        }
    ));
}

#[tokio::test]
async fn antigravity_is_manual_parses_sorted_buckets_and_degrades_api_key_mode() {
    assert_eq!(
        AntigravityUsageSource.refresh_policy(),
        UsageRefresh::Manual
    );

    let temp = TempDir::new().unwrap();
    let src_path = temp.path().join("fake_agy.rs");
    let bin_path = temp.path().join(if cfg!(windows) {
        "fake_agy.exe"
    } else {
        "fake_agy"
    });
    std::fs::write(
        &src_path,
        r##"
fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert!(args.windows(2).any(|w| w == ["-p", "/usage"]), "missing -p /usage: {:?}", args);
    assert!(args.windows(2).any(|w| w == ["--output-format", "json"]), "missing --output-format json: {:?}", args);
    println!(r#"{{"command":{{"data":{{"groups":[{{"name":"Gemini","buckets":[{{"id":"wk","name":"Weekly","window":"weekly","remaining_fraction":0.7,"reset_time":0}},{{"id":"5h","name":"5-Hour","window":"5h","remaining_fraction":0.4,"reset_time":1800000000}}]}}]}}}}}}"#);
}
"##,
    )
    .unwrap();
    let st = std::process::Command::new("rustc")
        .arg(&src_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .expect("rustc must compile fake_agy");
    assert!(st.success());

    let agy_home = temp.path().join("agy-home");
    let mut scope = UsageDiscoveryScope::empty();
    scope.env.insert(
        "ANTIGRAVITY_HOME".to_owned(),
        agy_home.to_string_lossy().into_owned(),
    );
    scope
        .cli_overrides
        .insert("antigravity".to_owned(), bin_path.clone());
    let accs = AntigravityUsageSource.discover(&scope).accounts;
    assert_eq!(accs.len(), 1);
    let expected_hash = sha256_hex_prefix(agy_home.to_string_lossy().as_bytes(), 8);
    assert!(accs[0].account_key.contains(&expected_hash));

    let mut ctx = test_ctx(HashMap::new(), 1_760_000_000_000);
    ctx.cli_overrides.insert("antigravity".to_owned(), bin_path);

    match AntigravityUsageSource.fetch(&accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.windows.len(), 2);
            // Sorted shortest-first: 5h before weekly
            assert_eq!(avail.windows[0].id, "5h");
            assert!((avail.windows[0].used_pct.unwrap() - 60.0).abs() < 1e-6);
            assert!(avail.windows[0].resets_at.is_some());
            assert_eq!(avail.windows[1].id, "wk");
            assert!((avail.windows[1].used_pct.unwrap() - 30.0).abs() < 1e-6);
            assert!(avail.windows[1].resets_at.is_none()); // reset_time <= 0 -> None
        }
        other => panic!("expected antigravity available, got {other:?}"),
    }

    // API key mode -> honest unavailable/no_quota
    let mut api_scope = UsageDiscoveryScope::empty();
    api_scope.env.insert(
        "GEMINI_API_KEY".to_owned(),
        "AIza-fake-gemini-key".to_owned(),
    );
    let api_accs = AntigravityUsageSource.discover(&api_scope).accounts;
    assert_eq!(api_accs.len(), 1);
    let api_report = AntigravityUsageSource.fetch(&api_accs[0], &ctx).await;
    assert!(matches!(
        api_report,
        UsageReport::Unavailable {
            problem: UsageProblem::NoQuota { .. }
        }
    ));
    assert!(
        !serde_json::to_string(&api_report)
            .unwrap()
            .contains("AIza-fake-gemini-key")
    );
}

#[tokio::test]
async fn mistral_vibe_parses_budgets_refuses_redirects_and_rejects_bad_headers() {
    let temp = TempDir::new().unwrap();
    let vibe_dir = temp.path().join("vibe");
    std::fs::create_dir_all(&vibe_dir).unwrap();
    std::fs::write(
        vibe_dir.join(".env"),
        "MISTRAL_API_KEY=\"mistral-secret-key-555\"\n",
    )
    .unwrap();
    std::fs::write(
        vibe_dir.join("oidc_tokens.json"),
        serde_json::to_vec(&json!({
            "access_token": "oidc-tok-1",
            "organization_id": "org-123",
            "workspace_id": "ws-456"
        }))
        .unwrap(),
    )
    .unwrap();

    let leak_hits = Arc::new(AtomicUsize::new(0));
    let leak_hits_srv = Arc::clone(&leak_hits);
    let leak_router = Router::new().route(
        "/steal",
        get(move || {
            let h = Arc::clone(&leak_hits_srv);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, "leaked")
            }
        }),
    );
    let (leak_addr, _) = spawn_fixture_server(leak_router).await;
    let leak_url = format!("http://{leak_addr}/steal");

    let mode = Arc::new(AtomicUsize::new(0)); // 0 = ok, 1 = 302, 2 = 403, 3 = 401
    let mode_srv = Arc::clone(&mode);
    let router = Router::new()
        .route(
            "/v1/users/me/workspaces",
            get(|| async {
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "items": [{ "id": "ws-discovered", "organization_id": "org-discovered" }]
                    })),
                )
            }),
        )
        .route(
            "/v1/billing/budget",
            get(move |headers: HeaderMap| {
                let m = mode_srv.load(Ordering::SeqCst);
                let target = leak_url.clone();
                async move {
                    match m {
                        0 => {
                            let has_org = headers.contains_key("x-external-organization-id");
                            let has_ws = headers.contains_key("x-external-workspace-id");
                            let _ = (has_org, has_ws);
                            (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "vibe_budget": {
                                        "usage_percentage": 42.0,
                                        "reset_at": "2027-01-01T00:00:00Z",
                                        "payg_enabled": true
                                    },
                                    "api_budget": {
                                        "usage_percentage": 18.5,
                                        "reset_at": "2027-01-01T00:00:00Z"
                                    }
                                })),
                            )
                                .into_response()
                        }
                        1 => Response::builder()
                            .status(StatusCode::FOUND)
                            .header("Location", target)
                            .body(axum::body::Body::empty())
                            .unwrap(),
                        2 => (StatusCode::FORBIDDEN, "forbidden").into_response(),
                        _ => (StatusCode::UNAUTHORIZED, "unauthorized").into_response(),
                    }
                }
            }),
        );
    let (addr, _) = spawn_fixture_server(router).await;

    let mut scope = UsageDiscoveryScope::empty();
    scope.env.insert(
        "VIBE_HOME".to_owned(),
        vibe_dir.to_string_lossy().into_owned(),
    );
    let accs = MistralVibeUsageSource.discover(&scope).accounts;
    assert!(!accs.is_empty());

    let mut overrides = HashMap::new();
    overrides.insert("mistral-vibe".to_owned(), format!("http://{addr}"));
    let ctx = test_ctx(overrides, 1_760_000_000_000);

    // 1. Happy path parses both vibe_budget and api_budget
    match MistralVibeUsageSource.fetch(&accs[0], &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.windows.len(), 2);
            assert!(
                avail
                    .windows
                    .iter()
                    .any(|w| w.id == "monthly" && w.short_label.as_deref() == Some("mo"))
            );
            assert!(
                avail
                    .windows
                    .iter()
                    .any(|w| w.id == "api_monthly" && w.short_label.as_deref() == Some("API"))
            );
        }
        other => panic!("expected mistral-vibe available, got {other:?}"),
    }

    // 2. 302 redirect refused, zero Bearer leak
    mode.store(1, Ordering::SeqCst);
    let redir = MistralVibeUsageSource.fetch(&accs[0], &ctx).await;
    assert!(matches!(redir, UsageReport::Error { .. }));
    assert_eq!(leak_hits.load(Ordering::SeqCst), 0);
    assert!(
        !serde_json::to_string(&redir)
            .unwrap()
            .contains("mistral-secret-key-555")
    );

    // 3. 403 -> no_quota; 401 -> rejected
    mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        MistralVibeUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::NoQuota { .. }
        }
    ));
    mode.store(3, Ordering::SeqCst);
    assert!(matches!(
        MistralVibeUsageSource.fetch(&accs[0], &ctx).await,
        UsageReport::Unavailable {
            problem: UsageProblem::Rejected { status: 401, .. }
        }
    ));

    // 4. Invalid header characters (CR/LF injection) rejected before HTTP
    let mut bad_scope = UsageDiscoveryScope::empty();
    bad_scope.env.insert(
        "MISTRAL_API_KEY".to_owned(),
        "bad\r\nX-Injected: 1".to_owned(),
    );
    let bad_accs = MistralVibeUsageSource.discover(&bad_scope).accounts;
    assert_eq!(bad_accs.len(), 1);
    let bad_res = MistralVibeUsageSource.fetch(&bad_accs[0], &ctx).await;
    match bad_res {
        UsageReport::Error { error, .. } => {
            assert!(!error.contains("X-Injected"));
        }
        other => panic!("expected error for invalid header char, got {other:?}"),
    }
}

#[tokio::test]
async fn muse_groups_by_xdg_config_hash_and_supports_reader_and_ephemeral_cli() {
    struct StubMuseReader;
    impl MuseSessionUsageReader for StubMuseReader {
        fn read_usage<'a>(&'a self) -> UsageFuture<'a, Result<serde_json::Value, String>> {
            Box::pin(async move {
                Ok(json!({
                    "usage": {
                        "observedAtMs": 1_760_000_000_000_i64,
                        "tier": "muse-pro",
                        "window": {
                            "resetsAtMs": 1_760_018_000_000_i64,
                            "usedPercent": 45.0,
                            "windowDurationMins": 300
                        },
                        "weekly": {
                            "resetsAtMs": 1_760_600_000_000_i64,
                            "usedPercent": 12.0
                        }
                    }
                }))
            })
        }
    }

    let temp = TempDir::new().unwrap();
    let xdg_a = temp.path().join("xdg-a");
    let xdg_b = temp.path().join("xdg-b");
    let src = MuseUsageSource::with_reader(Arc::new(StubMuseReader));

    let mut scope_a = UsageDiscoveryScope::empty();
    scope_a.xdg_config_home = Some(xdg_a.clone());
    let mut scope_b = UsageDiscoveryScope::empty();
    scope_b.xdg_config_home = Some(xdg_b);

    let acc_a = src.discover(&scope_a).accounts.pop().unwrap();
    let acc_b = src.discover(&scope_b).accounts.pop().unwrap();
    assert_ne!(acc_a.account_key, acc_b.account_key);
    let expected_hash_a = sha256_hex_prefix(xdg_a.join("muse").to_string_lossy().as_bytes(), 8);
    assert!(acc_a.account_key.contains(&expected_hash_a));

    let ctx = test_ctx(HashMap::new(), 1_760_000_000_000);
    match src.fetch(&acc_a, &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("muse-pro"));
            assert_eq!(avail.windows.len(), 2);
            assert_eq!(avail.windows[0].duration_seconds, Some(300 * 60));
            assert!((avail.windows[0].used_pct.unwrap() - 45.0).abs() < 1e-6);
            assert_eq!(avail.windows[1].short_label.as_deref(), Some("wk"));
            assert!((avail.windows[1].used_pct.unwrap() - 12.0).abs() < 1e-6);
            assert!(avail.details.unwrap().iter().any(|d| d.id == "observed"));
        }
        other => panic!("expected muse reader available, got {other:?}"),
    }

    // Ephemeral CLI `muse serve` JSON-RPC `usage/read`
    let cli_src = temp.path().join("fake_muse.rs");
    let cli_bin = temp.path().join(if cfg!(windows) {
        "fake_muse.exe"
    } else {
        "fake_muse"
    });
    std::fs::write(
        &cli_src,
        r##"
use std::io::{BufRead, Write};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert_eq!(args.get(1).map(String::as_str), Some("serve"));
    let stdin = std::io::stdin();
    let mut line = String::new();
    let _ = stdin.lock().read_line(&mut line);
    assert!(line.contains("usage/read"), "expected usage/read request, got {}", line);
    let mut out = std::io::stdout();
    writeln!(out, r#"{{"jsonrpc":"2.0","id":1,"result":{{"usage":{{"observedAtMs":1760000000000,"tier":"muse-cli","window":{{"resetsAtMs":1760018000000,"usedPercent":33.0,"windowDurationMins":180}},"weekly":{{"resetsAtMs":1760600000000,"usedPercent":11.0}}}}}}}}"#).unwrap();
    out.flush().unwrap();
}
"##,
    )
    .unwrap();
    let st = std::process::Command::new("rustc")
        .arg(&cli_src)
        .arg("-o")
        .arg(&cli_bin)
        .status()
        .expect("rustc must compile fake_muse");
    assert!(st.success());

    let mut cli_scope = UsageDiscoveryScope::empty();
    cli_scope.xdg_config_home = Some(xdg_a);
    cli_scope
        .cli_overrides
        .insert("muse".to_owned(), cli_bin.clone());
    let cli_src_adapter = MuseUsageSource::new();
    let cli_acc = cli_src_adapter.discover(&cli_scope).accounts.pop().unwrap();
    let mut cli_ctx = test_ctx(HashMap::new(), 1_760_000_000_000);
    cli_ctx.cli_overrides.insert("muse".to_owned(), cli_bin);

    match cli_src_adapter.fetch(&cli_acc, &cli_ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("muse-cli"));
            assert!((avail.windows[0].used_pct.unwrap() - 33.0).abs() < 1e-6);
        }
        other => panic!("expected muse CLI available, got {other:?}"),
    }
}

#[tokio::test]
async fn all_14_default_sources_registered_with_error_isolation_stable_ids_and_usd_precision() {
    let temp = TempDir::new().unwrap();
    let config = Arc::new(DaemonConfigStore::open(temp.path()));
    let prod_svc = UsageService::new(config.clone(), None, ProxyConfig::default());
    let ids = prod_svc.source_ids();

    let expected = [
        "claude",
        "codex",
        "copilot",
        "cursor",
        "grok",
        "kimi",
        "minimax",
        "omp",
        "opencode-go",
        "openrouter-host",
        "zai",
        "antigravity",
        "mistral-vibe",
        "muse",
    ];
    assert_eq!(ids.len(), 14, "expected all 14 sources, got {ids:?}");
    let unique: std::collections::HashSet<&str> = ids.iter().copied().collect();
    assert_eq!(unique.len(), 14, "source IDs must be distinct: {ids:?}");
    for req_id in expected {
        assert!(unique.contains(req_id), "missing source ID {req_id}");
    }

    // Wrap 14 stubbed sources matching the 14 real IDs: 1 fails with secret in error,
    // remaining 13 succeed including USD < $1 precision.
    struct WrapperSource {
        id: &'static str,
        fail: bool,
        secret: &'static str,
    }
    impl UsageSource for WrapperSource {
        fn id(&self) -> &'static str {
            self.id
        }
        fn label(&self) -> &'static str {
            self.id
        }
        fn discover(&self, _scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
            UsageDiscoveryResult {
                accounts: vec![UsageAccountRef::with_token(
                    format!("{}-acct-1", self.id),
                    Some(format!("{} acct", self.id)),
                    format!("{}-loc-1", self.id),
                    self.secret,
                )],
                login_errors: Vec::new(),
            }
        }
        fn fetch<'a>(
            &'a self,
            _account: &'a UsageAccountRef,
            _ctx: &'a UsageFetchContext,
        ) -> UsageFuture<'a, UsageReport> {
            let fail = self.fail;
            let secret = self.secret;
            Box::pin(async move {
                if fail {
                    UsageReport::Error {
                        error: lyrel_daemon::usage::redact_secrets(
                            &format!("upstream failed with Bearer {secret}"),
                            &[secret],
                        ),
                        retry_at: None,
                    }
                } else {
                    UsageReport::Available(AvailableUsageReport {
                        plan_label: Some("ok".to_owned()),
                        observed_at: Some("2026-12-27T12:00:00Z".to_owned()),
                        windows: Vec::new(),
                        balances: Some(vec![ProviderUsageBalance {
                            id: "spend".to_owned(),
                            label: "Spend".to_owned(),
                            short_label: Some("usd".to_owned()),
                            used: Some(0.0123),
                            remaining: Some(0.9877),
                            limit: Some(1.0),
                            unit: ProviderUsageUnit::Usd,
                            resets_at: None,
                            tone: None,
                        }]),
                        details: None,
                    })
                }
            })
        }
    }

    let secret_val = "sk-ultra-secret-token-xyz-9999";
    let sources: Vec<Arc<dyn UsageSource>> = expected
        .iter()
        .enumerate()
        .map(|(i, id)| {
            Arc::new(WrapperSource {
                id,
                fail: i == 0, // claude fails; other 13 must still stream
                secret: secret_val,
            }) as Arc<dyn UsageSource>
        })
        .collect();

    let svc = UsageService::with_options(
        sources,
        config,
        None,
        UsageHttpClient::new(ProxyConfig::default()),
        Arc::new(UsageDiscoveryScope::empty),
        Arc::new(RateLimitTracker::new()),
    );

    let mut run1 = Vec::new();
    svc.list_reports(ListReportsOptions::default(), |e| run1.push(e))
        .await
        .unwrap();
    assert_eq!(run1.len(), 14);

    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    for entry in &run1 {
        let json = serde_json::to_string(entry).unwrap();
        assert!(
            !json.contains(secret_val),
            "secret leaked in {}",
            entry.source_id
        );
        assert_eq!(
            entry.id,
            compose_report_id(&entry.source_id, &format!("{}-acct-1", entry.source_id))
        );
        match &entry.report {
            UsageEntryReport::Available(avail) => {
                ok_count += 1;
                let spend = &avail.balances.as_ref().unwrap()[0];
                assert!((spend.used.unwrap() - 0.0123).abs() < 1e-6);
            }
            UsageEntryReport::Error { .. } => err_count += 1,
            other => panic!("unexpected report variant: {other:?}"),
        }
    }
    assert_eq!(ok_count, 13);
    assert_eq!(err_count, 1);

    // Report IDs stay strictly identical across runs.
    let mut run2 = Vec::new();
    svc.list_reports(ListReportsOptions::default(), |e| run2.push(e))
        .await
        .unwrap();
    let ids1: std::collections::BTreeSet<String> = run1.into_iter().map(|e| e.id).collect();
    let ids2: std::collections::BTreeSet<String> = run2.into_iter().map(|e| e.id).collect();
    assert_eq!(ids1, ids2);
}
