//! Offline black-box integration tests for Slice 5 Ticket 06:
//! - Pure-Rust `UsageSource` trait + `UsageService` + `Check usage` (`usage.enabled`) gate
//! - Safe proxy-routed HTTP client with strict redirect refusal & zero secret leakage
//! - First 7 core standalone sources: `claude`, `codex`, `copilot`, `cursor`, `omp`,
//!   `opencode-go`, `openrouter-host`
//! - `claude` 429 per-locator backoff preserving `lastSuccessful` + `refreshDeferred` (30m grace)
//! - Streaming `usage.list_reports.update` (fast before slow) + `.response`,
//!   `status.usage_report_changed`, legacy `provider.usage.list.request`,
//!   and `get_daemon_config_request` / `set_daemon_config_request` preserving unknown keys.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::{SinkExt, StreamExt};
use lyrel_daemon::access::{
    AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::daemon_config::DaemonConfigStore;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::proxy::ProxyConfig;
use lyrel_daemon::usage::http::{UsageHttpClient, UsageHttpError, UsageHttpRequest};
use lyrel_daemon::usage::service::{ListReportsOptions, TRANSIENT_BACKOFF_GRACE_MS, UsageService};
use lyrel_daemon::usage::sources::claude::ClaudeUsageSource;
use lyrel_daemon::usage::sources::codex::CodexUsageSource;
use lyrel_daemon::usage::sources::copilot::CopilotUsageSource;
use lyrel_daemon::usage::sources::cursor::CursorUsageSource;
use lyrel_daemon::usage::sources::omp::{OMP_MAX_STDERR_BYTES, run_omp_usage};
use lyrel_daemon::usage::sources::opencode_go::OpenCodeGoUsageSource;
use lyrel_daemon::usage::sources::openrouter_host::OpenRouterHostUsageSource;
use lyrel_daemon::usage::{
    RateLimitTracker, UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope,
    UsageFetchContext, UsageFuture, UsageProfileCache, UsageSource,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageUnit, ProviderUsageWindow, UsageEntryReport, UsageProblem,
    UsageRefresh, UsageReport,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn spawn_fixture_server(router: Router) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr, handle)
}

fn test_ctx(
    endpoint_overrides: HashMap<String, String>,
    now_ms: i64,
    rate_limiter: Arc<RateLimitTracker>,
) -> UsageFetchContext {
    UsageFetchContext {
        http: UsageHttpClient::new(ProxyConfig::default()),
        now_ms,
        endpoint_overrides,
        cli_overrides: HashMap::new(),
        path_env: None,
        profile_cache: Arc::new(UsageProfileCache::new()),
        rate_limiter,
    }
}

#[tokio::test]
async fn claude_happy_path_profile_cache_suppression_401_and_429_backoff_grace() {
    let temp = TempDir::new().unwrap();
    let creds_dir = temp.path().join(".claude");
    std::fs::create_dir_all(&creds_dir).unwrap();
    let secret_token = "sk-ant-oauth-test-secret-claude-12345";
    std::fs::write(
        creds_dir.join(".credentials.json"),
        serde_json::to_vec(&json!({
            "claudeAiOauth": {
                "accessToken": secret_token,
                "expiresAt": 4_102_444_800_000_i64,
                "subscriptionType": "max"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    #[derive(Clone)]
    struct FixtureState {
        mode: Arc<AtomicUsize>, // 0 = 200, 1 = 429, 2 = 401
        profile_hits: Arc<AtomicUsize>,
        saw_beta: Arc<AtomicBool>,
    }

    let fstate = FixtureState {
        mode: Arc::new(AtomicUsize::new(0)),
        profile_hits: Arc::new(AtomicUsize::new(0)),
        saw_beta: Arc::new(AtomicBool::new(false)),
    };

    let router = Router::new()
        .route(
            "/api/oauth/usage",
            get(
                move |State(st): State<FixtureState>, headers: HeaderMap| async move {
                if headers
                    .get("anthropic-beta")
                    .and_then(|v| v.to_str().ok())
                    == Some("oauth-2025-04-20")
                {
                    st.saw_beta.store(true, Ordering::SeqCst);
                }
                match st.mode.load(Ordering::SeqCst) {
                    0 => (
                        StatusCode::OK,
                        axum::Json(json!({
                            "five_hour": { "utilization": 42.5, "resets_at": "2026-12-27T18:00:00Z" },
                            "seven_day": { "utilization": 15.0, "resets_at": "2027-01-01T00:00:00Z" },
                            "extra_usage": { "monthly_limit": 5000, "used_credits": 123 }
                        })),
                    )
                        .into_response(),
                    1 => Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header("Retry-After", "120")
                        .body(axum::body::Body::from(format!("rate limited {secret_token}")))
                        .unwrap(),
                    _ => (StatusCode::UNAUTHORIZED, "unauthorized").into_response(),
                }
            }),
        )
        .route(
            "/api/oauth/profile",
            get(|State(st): State<FixtureState>| async move {
                st.profile_hits.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    axum::Json(json!({ "account": { "subscription_type": "claude_max" } })),
                )
            }),
        )
        .with_state(fstate.clone());
    let (addr, _server) = spawn_fixture_server(router).await;
    let base = format!("http://{addr}");

    // Env suppression checks.
    for (k, v) in [
        ("ANTHROPIC_API_KEY", "sk-suppressed"),
        ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ("ANTHROPIC_BASE_URL", "https://custom.proxy.invalid"),
    ] {
        let mut suppressed = UsageDiscoveryScope::empty();
        suppressed.home_dir = Some(temp.path().to_path_buf());
        suppressed.env.insert(k.to_owned(), v.to_owned());
        assert!(
            ClaudeUsageSource.discover(&suppressed).accounts.is_empty(),
            "Claude discovery must be suppressed when {k}={v}"
        );
    }

    let now = Arc::new(AtomicI64::new(1_760_000_000_000));
    let now_clone = Arc::clone(&now);
    let home = temp.path().to_path_buf();
    let base_clone = base.clone();
    let config = Arc::new(DaemonConfigStore::open(temp.path()));
    let limiter = Arc::new(RateLimitTracker::with_jitter(|_| 0));
    let svc = UsageService::with_options(
        vec![Arc::new(ClaudeUsageSource)],
        config,
        None,
        UsageHttpClient::new(ProxyConfig::default()),
        Arc::new(move || {
            let mut scope = UsageDiscoveryScope::empty();
            scope.home_dir = Some(home.clone());
            scope
                .endpoint_overrides
                .insert("claude".to_owned(), base_clone.clone());
            scope.now_ms = Some(now_clone.load(Ordering::SeqCst));
            scope
        }),
        limiter,
    );

    // 1. Happy path + profile fetched once.
    let mut out1 = Vec::new();
    svc.list_reports(ListReportsOptions::default(), |e| out1.push(e))
        .await
        .unwrap();
    assert_eq!(out1.len(), 1);
    assert!(fstate.saw_beta.load(Ordering::SeqCst));
    assert_eq!(fstate.profile_hits.load(Ordering::SeqCst), 1);
    match &out1[0].report {
        UsageEntryReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("claude_max"));
            assert_eq!(avail.windows.len(), 2);
            assert_eq!(avail.windows[0].short_label.as_deref(), Some("5h"));
            let extra = avail.balances.as_ref().unwrap();
            assert!((extra[0].used.unwrap() - 1.23).abs() < 1e-6);
            assert!((extra[0].limit.unwrap() - 50.0).abs() < 1e-6);
        }
        other => panic!("expected available, got {other:?}"),
    }

    // 2. Second fetch hits 24h profile cache.
    let mut out2 = Vec::new();
    svc.list_reports(ListReportsOptions::default(), |e| out2.push(e))
        .await
        .unwrap();
    assert_eq!(fstate.profile_hits.load(Ordering::SeqCst), 1);

    // 3. 429 within 30m grace keeps lastSuccessful + refreshDeferred, zero token leak.
    fstate.mode.store(1, Ordering::SeqCst);
    now.fetch_add(60_000, Ordering::SeqCst);
    let mut out3 = Vec::new();
    svc.list_reports(ListReportsOptions::default(), |e| out3.push(e))
        .await
        .unwrap();
    assert_eq!(out3.len(), 1);
    let serialized = serde_json::to_string(&out3[0]).unwrap();
    assert!(!serialized.contains(secret_token));
    assert!(matches!(out3[0].report, UsageEntryReport::Available(_)));
    assert_eq!(
        out3[0].refresh_deferred.as_ref().map(|d| d.reason.as_str()),
        Some("rate_limited")
    );
    assert!(out3[0].last_successful.is_some());

    // 4. Advance past 30m grace window (still inside 60m escalation or fresh 429) -> promotes to error, retains lastSuccessful.
    now.fetch_add(TRANSIENT_BACKOFF_GRACE_MS + 60_000, Ordering::SeqCst);
    let mut out4 = Vec::new();
    svc.list_reports(ListReportsOptions::default(), |e| out4.push(e))
        .await
        .unwrap();
    assert!(matches!(out4[0].report, UsageEntryReport::Error { .. }));
    assert!(out4[0].last_successful.is_some());

    // 5. Direct fetch returning 401 -> unavailable/rejected.
    fstate.mode.store(2, Ordering::SeqCst);
    let mut scope = UsageDiscoveryScope::empty();
    scope.home_dir = Some(temp.path().to_path_buf());
    let acc = ClaudeUsageSource.discover(&scope).accounts.pop().unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("claude".to_owned(), base);
    let ctx = test_ctx(
        overrides,
        now.load(Ordering::SeqCst),
        Arc::new(RateLimitTracker::new()),
    );
    let rejected = ClaudeUsageSource.fetch(&acc, &ctx).await;
    assert!(matches!(
        rejected,
        UsageReport::Unavailable {
            problem: UsageProblem::Rejected { status: 401, .. }
        }
    ));
}

#[tokio::test]
async fn codex_copilot_and_cursor_contracts_incl_encrypted_cursor_unavailable() {
    let temp = TempDir::new().unwrap();

    // --- Codex ---
    let codex_dir = temp.path().join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    std::fs::write(
        codex_dir.join("auth.json"),
        serde_json::to_vec(&json!({
            "tokens": { "access_token": "codex-tok-123", "account_id": "acct_42" }
        }))
        .unwrap(),
    )
    .unwrap();

    let codex_router = Router::new().route(
        "/backend-api/wham/usage",
        get(|headers: HeaderMap| async move {
            assert_eq!(
                headers.get("chatgpt-account-id").and_then(|v| v.to_str().ok()),
                Some("acct_42")
            );
            (
                StatusCode::OK,
                axum::Json(json!({
                    "plan_type": "pro",
                    "rate_limit": {
                        "primary_window": { "used_percent": 30.0, "reset_at": 1_800_000_000, "limit_window_seconds": 18000 },
                        "secondary_window": { "used_percent": 60.0, "reset_at": 1_800_500_000, "limit_window_seconds": 604800 }
                    },
                    "credits": { "balance": "12.3456" }
                })),
            )
        }),
    );
    let (codex_addr, _) = spawn_fixture_server(codex_router).await;
    let mut scope = UsageDiscoveryScope::empty();
    scope.home_dir = Some(temp.path().to_path_buf());
    let codex_acc = CodexUsageSource.discover(&scope).accounts.pop().unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("codex".to_owned(), format!("http://{codex_addr}"));
    let ctx = test_ctx(
        overrides,
        1_760_000_000_000,
        Arc::new(RateLimitTracker::new()),
    );
    match CodexUsageSource.fetch(&codex_acc, &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("pro"));
            assert_eq!(avail.windows.len(), 2);
            let cr = avail.balances.unwrap();
            assert!((cr[0].remaining.unwrap() - 12.3456).abs() < 1e-6);
        }
        other => panic!("expected codex available, got {other:?}"),
    }

    // --- Copilot ---
    let gh_dir = temp.path().join(".config").join("gh");
    std::fs::create_dir_all(&gh_dir).unwrap();
    std::fs::write(
        gh_dir.join("hosts.yml"),
        "github.com:\n  user: octocat\n  oauth_token: gho_test_token_123\n",
    )
    .unwrap();
    let copilot_router = Router::new().route(
        "/copilot_internal/user",
        get(|headers: HeaderMap| async move {
            assert_eq!(
                headers.get("authorization").and_then(|v| v.to_str().ok()),
                Some("token gho_test_token_123")
            );
            (
                StatusCode::OK,
                axum::Json(json!({
                    "copilot_plan": "individual_pro",
                    "quota_reset_date_utc": "2027-01-01T00:00:00Z",
                    "quota_snapshots": {
                        "premium_interactions": { "percent_remaining": 72.5, "unlimited": false, "has_quota": true, "entitlement": 300 },
                        "chat": { "percent_remaining": 100.0, "unlimited": true, "has_quota": false }
                    }
                })),
            )
        }),
    );
    let (copilot_addr, _) = spawn_fixture_server(copilot_router).await;
    let copilot_acc = CopilotUsageSource.discover(&scope).accounts.pop().unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("copilot".to_owned(), format!("http://{copilot_addr}"));
    let ctx = test_ctx(
        overrides,
        1_760_000_000_000,
        Arc::new(RateLimitTracker::new()),
    );
    match CopilotUsageSource.fetch(&copilot_acc, &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.windows.len(), 1); // unlimited chat skipped
            assert!((avail.windows[0].used_pct.unwrap() - 27.5).abs() < 1e-6);
        }
        other => panic!("expected copilot available, got {other:?}"),
    }

    // --- Cursor plaintext happy path ---
    let cursor_dir = temp.path().join(".cursor");
    std::fs::create_dir_all(&cursor_dir).unwrap();
    std::fs::write(
        cursor_dir.join("auth.json"),
        serde_json::to_vec(&json!({ "accessToken": "cursor-plain-tok" })).unwrap(),
    )
    .unwrap();
    let cursor_router = Router::new().route(
        "/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
        post(|headers: HeaderMap, body: Bytes| async move {
            assert_eq!(
                headers
                    .get("connect-protocol-version")
                    .and_then(|v| v.to_str().ok()),
                Some("1")
            );
            assert_eq!(body.as_ref(), b"{}");
            (
                StatusCode::OK,
                axum::Json(json!({
                    "planLabel": "Pro",
                    "billingCycleEnd": "2027-01-15T00:00:00Z",
                    "planUsage": {
                        "totalPercentUsed": 48.0,
                        "apiPercentUsed": 22.0,
                        "totalSpend": 960,
                        "limit": 2000,
                        "remaining": 1040
                    }
                })),
            )
        }),
    );
    let (cursor_addr, _) = spawn_fixture_server(cursor_router).await;
    let cursor_acc = CursorUsageSource.discover(&scope).accounts.pop().unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("cursor".to_owned(), format!("http://{cursor_addr}"));
    let ctx = test_ctx(
        overrides,
        1_760_000_000_000,
        Arc::new(RateLimitTracker::new()),
    );
    match CursorUsageSource.fetch(&cursor_acc, &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("Pro"));
            assert!((avail.windows[0].used_pct.unwrap() - 48.0).abs() < 1e-6);
            let spend = avail.balances.unwrap();
            assert!((spend[0].used.unwrap() - 9.60).abs() < 1e-6);
        }
        other => panic!("expected cursor available, got {other:?}"),
    }

    // --- Cursor encrypted credential (state.vscdb) -> honest unavailable ---
    let enc_home = TempDir::new().unwrap();
    let db_dir = enc_home
        .path()
        .join(".config")
        .join("Cursor")
        .join("User")
        .join("globalStorage");
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("state.vscdb");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
            [
                "cursorAuth/accessToken",
                "cursor-safe-storage:v1:encryptedblob",
            ],
        )
        .unwrap();
    }
    let mut enc_scope = UsageDiscoveryScope::empty();
    enc_scope.home_dir = Some(enc_home.path().to_path_buf());
    let enc_acc = CursorUsageSource
        .discover(&enc_scope)
        .accounts
        .pop()
        .expect("encrypted cursor credential should surface unavailable entry");
    let enc_report = CursorUsageSource.fetch(&enc_acc, &ctx).await;
    match enc_report {
        UsageReport::Unavailable {
            problem: UsageProblem::NoQuota { detail },
        } => assert!(detail.contains("cursor-safe-storage")),
        other => panic!("expected honest unavailable for encrypted cursor token, got {other:?}"),
    }
}

#[tokio::test]
async fn opencode_go_fallback_openrouter_host_usd_precision_and_redirect_refused() {
    let temp = TempDir::new().unwrap();
    let leak_hits = Arc::new(AtomicUsize::new(0));
    let leak_hits_srv = Arc::clone(&leak_hits);
    let leak_router = Router::new().route(
        "/leak",
        get(move || {
            let hits = Arc::clone(&leak_hits_srv);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, "leaked")
            }
        }),
    );
    let (leak_addr, _) = spawn_fixture_server(leak_router).await;
    let leak_url = format!("http://{leak_addr}/leak");

    // --- OpenCode Go primary 404 -> fallback /zen/go/v1/usage ---
    let data_dir = temp.path().join(".local").join("share").join("opencode");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(
        data_dir.join("auth.json"),
        serde_json::to_vec(&json!({ "opencode-go": { "key": "ocg-secret-key-999" } })).unwrap(),
    )
    .unwrap();

    let oc_mode = Arc::new(AtomicUsize::new(0)); // 0 = fallback, 1 = redirect
    let oc_mode_srv = Arc::clone(&oc_mode);
    let leak_url_oc = leak_url.clone();
    let oc_router = Router::new()
        .route(
            "/console/api/go/status",
            get(move || {
                let mode = oc_mode_srv.load(Ordering::SeqCst);
                let target = leak_url_oc.clone();
                async move {
                    if mode == 1 {
                        Response::builder()
                            .status(StatusCode::FOUND)
                            .header("Location", target)
                            .body(axum::body::Body::empty())
                            .unwrap()
                    } else {
                        (StatusCode::NOT_FOUND, "not found").into_response()
                    }
                }
            }),
        )
        .route(
            "/zen/go/v1/usage",
            get(|| async {
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "plan": "go-plus",
                        "usage": {
                            "rolling": { "percent": 25.0, "resetsAt": "2026-12-27T18:00:00Z" },
                            "weekly": { "percent": 40.0, "resetsAt": "2027-01-01T00:00:00Z" }
                        }
                    })),
                )
            }),
        );
    let (oc_addr, _) = spawn_fixture_server(oc_router).await;
    let mut scope = UsageDiscoveryScope::empty();
    scope.home_dir = Some(temp.path().to_path_buf());
    let oc_acc = OpenCodeGoUsageSource
        .discover(&scope)
        .accounts
        .pop()
        .unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("opencode-go".to_owned(), format!("http://{oc_addr}"));
    let ctx = test_ctx(
        overrides.clone(),
        1_760_000_000_000,
        Arc::new(RateLimitTracker::new()),
    );
    match OpenCodeGoUsageSource.fetch(&oc_acc, &ctx).await {
        UsageReport::Available(avail) => {
            assert_eq!(avail.plan_label.as_deref(), Some("go-plus"));
            assert_eq!(avail.windows.len(), 2);
        }
        other => panic!("expected opencode-go fallback available, got {other:?}"),
    }

    // 302 redirect refused without leaking Authorization header to target listener.
    oc_mode.store(1, Ordering::SeqCst);
    match OpenCodeGoUsageSource.fetch(&oc_acc, &ctx).await {
        UsageReport::Error { error, .. } => assert!(error.contains("302")),
        other => panic!("expected redirect error, got {other:?}"),
    }
    assert_eq!(leak_hits.load(Ordering::SeqCst), 0);

    // --- OpenRouter Host: exact ID, < $1 4-decimal precision, redirect refused ---
    assert_eq!(OpenRouterHostUsageSource.id(), "openrouter-host");
    let or_mode = Arc::new(AtomicUsize::new(0));
    let or_mode_srv = Arc::clone(&or_mode);
    let leak_url_or = leak_url.clone();
    let or_router = Router::new()
        .route(
            "/api/v1/key",
            get(move || {
                let mode = or_mode_srv.load(Ordering::SeqCst);
                let target = leak_url_or.clone();
                async move {
                    if mode == 1 {
                        Response::builder()
                            .status(StatusCode::FOUND)
                            .header("Location", target)
                            .body(axum::body::Body::empty())
                            .unwrap()
                    } else {
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "data": {
                                    "label": "dev-key",
                                    "usage_daily": 0.0123,
                                    "usage_weekly": 0.4567,
                                    "usage_monthly": 2.5
                                }
                            })),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route(
            "/api/v1/credits",
            get(|| async {
                (
                    StatusCode::OK,
                    axum::Json(json!({
                        "data": { "total_credits": 10.0, "total_usage": 9.9877 }
                    })),
                )
            }),
        );
    let (or_addr, _) = spawn_fixture_server(or_router).await;
    let mut or_scope = UsageDiscoveryScope::empty();
    or_scope.env.insert(
        "OPENROUTER_API_KEY".to_owned(),
        "sk-or-api-secret-111".to_owned(),
    );
    or_scope.env.insert(
        "OPENROUTER_MANAGEMENT_KEY".to_owned(),
        "sk-or-mgmt-secret-222".to_owned(),
    );
    let or_accounts = OpenRouterHostUsageSource.discover(&or_scope).accounts;
    assert_eq!(or_accounts.len(), 2);
    let mut or_overrides = HashMap::new();
    or_overrides.insert("openrouter-host".to_owned(), format!("http://{or_addr}"));
    let or_ctx = test_ctx(
        or_overrides,
        1_760_000_000_000,
        Arc::new(RateLimitTracker::new()),
    );

    let key_report = OpenRouterHostUsageSource
        .fetch(&or_accounts[0], &or_ctx)
        .await;
    match key_report {
        UsageReport::Available(avail) => {
            let bals = avail.balances.unwrap();
            assert_eq!(bals[0].unit, ProviderUsageUnit::Usd);
            assert!((bals[0].used.unwrap() - 0.0123).abs() < 1e-6);
            assert!((bals[1].used.unwrap() - 0.4567).abs() < 1e-6);
        }
        other => panic!("expected openrouter key available, got {other:?}"),
    }
    let credits_report = OpenRouterHostUsageSource
        .fetch(&or_accounts[1], &or_ctx)
        .await;
    match credits_report {
        UsageReport::Available(avail) => {
            let bals = avail.balances.unwrap();
            assert!((bals[0].remaining.unwrap() - 0.0123).abs() < 1e-6);
        }
        other => panic!("expected openrouter credits available, got {other:?}"),
    }

    or_mode.store(1, Ordering::SeqCst);
    match OpenRouterHostUsageSource
        .fetch(&or_accounts[0], &or_ctx)
        .await
    {
        UsageReport::Error { error, .. } => assert!(error.contains("302")),
        other => panic!("expected redirect error, got {other:?}"),
    }
    assert_eq!(leak_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn omp_subprocess_parses_json_caps_output_and_kills_on_timeout() {
    let temp = TempDir::new().unwrap();
    let src_path = temp.path().join("fake_omp.rs");
    let bin_path = temp.path().join(if cfg!(windows) {
        "fake_omp.exe"
    } else {
        "fake_omp"
    });
    std::fs::write(
        &src_path,
        r##"
use std::io::Write;
fn main() {
    let mode = std::env::var("FAKE_OMP_MODE").unwrap_or_else(|_| "ok".to_owned());
    match mode.as_str() {
        "sleep" => {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        "big_stdout" => {
            let chunk = vec![b'a'; 64 * 1024];
            let mut out = std::io::stdout();
            for _ in 0..80 {
                if out.write_all(&chunk).is_err() {
                    break;
                }
            }
        }
        _ => {
            println!(r#"{{"generatedAt":"2026-12-27T12:00:00Z","reports":[{{"provider":"openai","limits":[{{"id":"5h","label":"5-hour","scope":{{"shared":true}},"amount":{{"usedFraction":0.42}},"window":{{"durationSeconds":18000,"resetsAt":"2026-12-27T17:00:00Z"}}}}]}}],"accountsWithoutUsage":[{{"provider":"demo","email":"a@b.c"}}]}}"#);
        }
    }
}
"##,
    )
    .unwrap();
    let status = std::process::Command::new("rustc")
        .arg(&src_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .expect("rustc must be available for fake omp binary");
    assert!(status.success());

    // 1. Happy path
    let json = run_omp_usage(
        &bin_path,
        Duration::from_secs(5),
        4 * 1024 * 1024,
        OMP_MAX_STDERR_BYTES,
    )
    .await
    .expect("fake omp happy path should succeed");
    assert_eq!(json["reports"][0]["provider"], "openai");

    // 2. Output cap (using smaller cap to run fast without relying on env race)
    let err = run_omp_usage(&bin_path, Duration::from_secs(5), 64, OMP_MAX_STDERR_BYTES)
        .await
        .unwrap_err();
    assert!(err.contains("limit"));

    // 3. Timeout kills hung subprocess cleanly (dedicated binary to avoid env mutation races)
    let sleep_src = temp.path().join("fake_omp_sleep.rs");
    let sleep_bin = temp.path().join(if cfg!(windows) {
        "fake_omp_sleep.exe"
    } else {
        "fake_omp_sleep"
    });
    std::fs::write(
        &sleep_src,
        "fn main() { std::thread::sleep(std::time::Duration::from_secs(30)); }",
    )
    .unwrap();
    let st = std::process::Command::new("rustc")
        .arg(&sleep_src)
        .arg("-o")
        .arg(&sleep_bin)
        .status()
        .expect("rustc must compile fake_omp_sleep");
    assert!(st.success());
    let start = Instant::now();
    let timeout_err = run_omp_usage(
        &sleep_bin,
        Duration::from_millis(250),
        4 * 1024 * 1024,
        OMP_MAX_STDERR_BYTES,
    )
    .await
    .unwrap_err();
    assert!(timeout_err.contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(5));

    // 4. Overflow kills a child that stays alive after exceeding stdout cap promptly (not waiting for full timeout)
    let overflow_hang_src = temp.path().join("fake_omp_overflow_hang.rs");
    let overflow_hang_bin = temp.path().join(if cfg!(windows) {
        "fake_omp_overflow_hang.exe"
    } else {
        "fake_omp_overflow_hang"
    });
    std::fs::write(
        &overflow_hang_src,
        "use std::io::Write;\nfn main() { let mut out = std::io::stdout(); let buf = vec![b'x'; 65536]; let _ = out.write_all(&buf); let _ = out.flush(); std::thread::sleep(std::time::Duration::from_secs(30)); }",
    )
    .unwrap();
    let st = std::process::Command::new("rustc")
        .arg(&overflow_hang_src)
        .arg("-o")
        .arg(&overflow_hang_bin)
        .status()
        .expect("rustc must compile fake_omp_overflow_hang");
    assert!(st.success());
    let overflow_start = Instant::now();
    let overflow_err = run_omp_usage(&overflow_hang_bin, Duration::from_secs(10), 1024, 1024)
        .await
        .unwrap_err();
    assert!(overflow_err.contains("limit"));
    assert!(
        overflow_start.elapsed() < Duration::from_secs(4),
        "overflow must kill child immediately instead of waiting for full timeout (took {:?})",
        overflow_start.elapsed()
    );
}

#[tokio::test]
async fn proxy_config_routes_http_requests_and_redacts_secrets() {
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let recorded_req = Arc::new(Mutex::new(String::new()));
    let recorded_srv = Arc::clone(&recorded_req);

    tokio::spawn(async move {
        if let Ok((mut stream, _)) = proxy_listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            *recorded_srv.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = "HTTP/1.1 302 Found\r\nLocation: http://evil.invalid/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    // Empty `no_proxy` forces loopback through proxy for verification.
    let proxy = ProxyConfig {
        http_proxy: Some(format!("http://{proxy_addr}")),
        https_proxy: None,
        no_proxy: Vec::new(),
    };
    let client = UsageHttpClient::new(proxy);
    let err = client
        .send(
            UsageHttpRequest::get("http://example.invalid/quota")
                .header("Authorization", "Bearer super-secret-proxy-tok"),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        err,
        UsageHttpError::RedirectRefused { status: 302 }
    ));
    assert!(!err.sanitized_message().contains("super-secret-proxy-tok"));
    let captured = recorded_req.lock().unwrap().clone();
    assert!(captured.starts_with("GET http://example.invalid/quota HTTP/1.1"));
}

struct StubTimedSource {
    id: &'static str,
    delay: Duration,
    refresh: UsageRefresh,
    discover_count: Arc<AtomicUsize>,
    fetch_count: Arc<AtomicUsize>,
}

impl UsageSource for StubTimedSource {
    fn id(&self) -> &'static str {
        self.id
    }

    fn label(&self) -> &'static str {
        self.id
    }

    fn refresh_policy(&self) -> UsageRefresh {
        self.refresh
    }

    fn discover(&self, _scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        self.discover_count.fetch_add(1, Ordering::SeqCst);
        UsageDiscoveryResult {
            accounts: vec![UsageAccountRef::with_token(
                format!("{}-acct", self.id),
                Some(format!("{} acct", self.id)),
                format!("{}-loc", self.id),
                "tok-stub",
            )],
            login_errors: Vec::new(),
        }
    }

    fn fetch<'a>(
        &'a self,
        _account: &'a UsageAccountRef,
        _ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        let delay = self.delay;
        let fetch_count = Arc::clone(&self.fetch_count);
        let id = self.id;
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            fetch_count.fetch_add(1, Ordering::SeqCst);
            UsageReport::Available(AvailableUsageReport {
                plan_label: Some(format!("{id}-plan")),
                observed_at: Some("2026-12-27T12:00:00Z".to_owned()),
                windows: vec![ProviderUsageWindow {
                    id: "w1".to_owned(),
                    label: "Main".to_owned(),
                    short_label: Some("main".to_owned()),
                    summary: Some(true),
                    used_pct: Some(25.0),
                    remaining_pct: Some(75.0),
                    resets_at: None,
                    duration_seconds: None,
                    runs_out_at: None,
                    shortfall_pct: None,
                    tone: None,
                }],
                balances: None,
                details: None,
            })
        })
    }
}

async fn connect_ws(port: u16) -> (WsStream, Value) {
    let url = format!("ws://127.0.0.1:{port}/ws");
    let (mut ws, _) = connect_async(&url).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": "slice5-ticket06-client",
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let server_info = recv_until(&mut ws, Duration::from_secs(5), |v| {
        v.get("type").and_then(Value::as_str) == Some("session")
            && v.pointer("/message/type").and_then(Value::as_str) == Some("status")
            && v.pointer("/message/payload/status").and_then(Value::as_str) == Some("server_info")
    })
    .await;
    (ws, server_info)
}

async fn send_session(ws: &mut WsStream, message: Value) {
    let env = json!({ "type": "session", "message": message });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
}

async fn recv_until<F>(ws: &mut WsStream, timeout: Duration, mut pred: F) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for expected WS message"
        );
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("WS recv timeout")
            .expect("WS stream ended")
            .expect("WS frame error");
        if let Message::Text(text) = frame
            && let Ok(val) = serde_json::from_str::<Value>(&text)
            && pred(&val)
        {
            return val;
        }
    }
}

#[tokio::test]
async fn ws_streaming_order_manual_not_fetched_status_event_and_check_usage_gate() {
    let home = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_s5_t06".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));

    let daemon_config = Arc::new(DaemonConfigStore::open(home.path()));
    // Seed an unknown key to verify Ticket 04's future keys are preserved untouched.
    daemon_config
        .apply_patch(&json!({ "daemon": { "mcpServer": { "enabled": false } } }))
        .unwrap();

    let fast_discover = Arc::new(AtomicUsize::new(0));
    let fast_fetch = Arc::new(AtomicUsize::new(0));
    let slow_discover = Arc::new(AtomicUsize::new(0));
    let slow_fetch = Arc::new(AtomicUsize::new(0));
    let manual_discover = Arc::new(AtomicUsize::new(0));
    let manual_fetch = Arc::new(AtomicUsize::new(0));

    let sources: Vec<Arc<dyn UsageSource>> = vec![
        Arc::new(StubTimedSource {
            id: "slow-src",
            delay: Duration::from_millis(250),
            refresh: UsageRefresh::Automatic,
            discover_count: Arc::clone(&slow_discover),
            fetch_count: Arc::clone(&slow_fetch),
        }),
        Arc::new(StubTimedSource {
            id: "fast-src",
            delay: Duration::from_millis(5),
            refresh: UsageRefresh::Automatic,
            discover_count: Arc::clone(&fast_discover),
            fetch_count: Arc::clone(&fast_fetch),
        }),
        Arc::new(StubTimedSource {
            id: "manual-src",
            delay: Duration::from_millis(5),
            refresh: UsageRefresh::Manual,
            discover_count: Arc::clone(&manual_discover),
            fetch_count: Arc::clone(&manual_fetch),
        }),
    ];

    let usage = Arc::new(UsageService::with_options(
        sources,
        Arc::clone(&daemon_config),
        None,
        UsageHttpClient::new(ProxyConfig::default()),
        Arc::new(UsageDiscoveryScope::empty),
        Arc::new(RateLimitTracker::new()),
    ));

    let state = Arc::new(
        SharedDaemonState::initialize(
            db,
            access,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .unwrap()
        .with_daemon_config(Arc::clone(&daemon_config))
        .with_usage_service(Arc::clone(&usage)),
    );

    let config = HttpServerConfig {
        server_id: "srv_s5_t06".to_owned(),
        worker_pid: std::process::id(),
        allowed_hosts: HashSet::new(),
        allowed_origins: HashSet::new(),
        bearer_token: None,
        internal_token: None,
        ws_timing: ServerTimingConfig::default(),
        static_dir: None,
    };
    let server =
        DaemonHttpServer::bind("127.0.0.1:0".parse::<SocketAddr>().unwrap(), state, config)
            .await
            .unwrap();
    let port = server.local_addr().port();

    let (mut ws, server_info) = connect_ws(port).await;
    let features = server_info.pointer("/message/payload/features").unwrap();
    assert_eq!(
        features.get("usageSetting").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        features.get("usageSources").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        features.get("usageReportUpdates").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        features.get("providerUsageList").and_then(Value::as_bool),
        Some(true)
    );

    // Subscribe to status.usage_report_changed
    send_session(
        &mut ws,
        json!({
            "type": "session.events.set_subscription.request",
            "requestId": "sub-1",
            "events": ["status.usage_report_changed"]
        }),
    )
    .await;
    let _sub_resp = recv_until(&mut ws, Duration::from_secs(3), |v| {
        v.pointer("/message/type").and_then(Value::as_str)
            == Some("session.events.set_subscription.response")
    })
    .await;

    // Request streaming usage reports
    send_session(
        &mut ws,
        json!({
            "type": "usage.list_reports.request",
            "requestId": "usage-1"
        }),
    )
    .await;

    let mut update_order = Vec::new();
    let mut saw_status_update = false;
    let mut manual_status = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = frame {
            let val: Value = serde_json::from_str(&text).unwrap();
            let msg_type = val.pointer("/message/type").and_then(Value::as_str);
            match msg_type {
                Some("usage.list_reports.update") => {
                    let src_id = val
                        .pointer("/message/payload/report/sourceId")
                        .and_then(Value::as_str)
                        .unwrap()
                        .to_owned();
                    if src_id == "manual-src" {
                        manual_status = val
                            .pointer("/message/payload/report/report/status")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                    }
                    update_order.push(src_id);
                }
                Some("status") => {
                    if val
                        .pointer("/message/payload/status")
                        .and_then(Value::as_str)
                        == Some("usage_report_changed")
                    {
                        saw_status_update = true;
                    }
                }
                Some("usage.list_reports.response") => {
                    assert!(val.pointer("/message/payload/error").unwrap().is_null());
                    break;
                }
                _ => {}
            }
        }
    }

    // Fast source emitted BEFORE slow source, manual source starts as not_fetched without fetching.
    let fast_pos = update_order.iter().position(|s| s == "fast-src").unwrap();
    let slow_pos = update_order.iter().position(|s| s == "slow-src").unwrap();
    assert!(
        fast_pos < slow_pos,
        "fast source must emit before slow source: {update_order:?}"
    );
    assert_eq!(manual_status.as_deref(), Some("not_fetched"));
    assert_eq!(manual_fetch.load(Ordering::SeqCst), 0);
    assert!(saw_status_update);

    // Force-refresh fetches the manual source.
    send_session(
        &mut ws,
        json!({
            "type": "usage.list_reports.request",
            "requestId": "usage-force",
            "forceRefresh": true
        }),
    )
    .await;
    let mut manual_forced_status = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = frame {
            let val: Value = serde_json::from_str(&text).unwrap();
            match val.pointer("/message/type").and_then(Value::as_str) {
                Some("usage.list_reports.update")
                    if val
                        .pointer("/message/payload/report/sourceId")
                        .and_then(Value::as_str)
                        == Some("manual-src") =>
                {
                    manual_forced_status = val
                        .pointer("/message/payload/report/report/status")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                }
                Some("usage.list_reports.response") => break,
                _ => {}
            }
        }
    }
    assert_eq!(manual_forced_status.as_deref(), Some("available"));
    assert_eq!(manual_fetch.load(Ordering::SeqCst), 1);

    // Legacy provider.usage.list.request compat
    send_session(
        &mut ws,
        json!({
            "type": "provider.usage.list.request",
            "requestId": "legacy-1"
        }),
    )
    .await;
    let legacy_resp = recv_until(&mut ws, Duration::from_secs(5), |v| {
        v.pointer("/message/type").and_then(Value::as_str) == Some("provider.usage.list.response")
    })
    .await;
    let providers = legacy_resp
        .pointer("/message/payload/providers")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(providers.len(), 3);

    // Disable Check usage via set_daemon_config_request; preserve unknown sibling key!
    send_session(
        &mut ws,
        json!({
            "type": "set_daemon_config_request",
            "requestId": "cfg-set",
            "config": { "usage": { "enabled": false } }
        }),
    )
    .await;
    let cfg_set_resp = recv_until(&mut ws, Duration::from_secs(3), |v| {
        v.pointer("/message/type").and_then(Value::as_str) == Some("set_daemon_config_response")
    })
    .await;
    assert_eq!(
        cfg_set_resp
            .pointer("/message/payload/config/usage/enabled")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        cfg_set_resp
            .pointer("/message/payload/config/daemon/mcpServer/enabled")
            .and_then(Value::as_bool),
        Some(false)
    );

    let prev_fast_discover = fast_discover.load(Ordering::SeqCst);
    let prev_fast_fetch = fast_fetch.load(Ordering::SeqCst);
    send_session(
        &mut ws,
        json!({
            "type": "usage.list_reports.request",
            "requestId": "usage-disabled"
        }),
    )
    .await;
    let mut disabled_updates = 0usize;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = frame {
            let val: Value = serde_json::from_str(&text).unwrap();
            match val.pointer("/message/type").and_then(Value::as_str) {
                Some("usage.list_reports.update") => disabled_updates += 1,
                Some("usage.list_reports.response") => break,
                _ => {}
            }
        }
    }
    assert_eq!(disabled_updates, 0);
    assert_eq!(fast_discover.load(Ordering::SeqCst), prev_fast_discover);
    assert_eq!(fast_fetch.load(Ordering::SeqCst), prev_fast_fetch);

    // Ensure get_daemon_config_request reflects persisted disabled state
    send_session(
        &mut ws,
        json!({
            "type": "get_daemon_config_request",
            "requestId": "cfg-get"
        }),
    )
    .await;
    let cfg_get_resp = recv_until(&mut ws, Duration::from_secs(3), |v| {
        v.pointer("/message/type").and_then(Value::as_str) == Some("get_daemon_config_response")
    })
    .await;
    assert_eq!(
        cfg_get_resp
            .pointer("/message/payload/config/usage/enabled")
            .and_then(Value::as_bool),
        Some(false)
    );

    server.shutdown().await;
}
