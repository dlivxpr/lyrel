//! Black-box integration tests for schedules cron and logs:
//! - Single-file atomic JSON persistence under `$LYREL_HOME/schedules/<8hex>.json` (NOT SQLite)
//! - Dual ID validation (ASCII allowlist + canonical containment + symlink rejection)
//! - Pure Rust 5-field cron evaluator with DOM/DOW OR semantics, 400-year `146_097`-day bound,
//!   and IANA timezone / DST spring-forward & fall-back via `chrono-tz`
//! - `COMPAT(scheduleEveryMs)` wire parsing compatibility (`2027-01-17`)
//! - Idempotent dedup by normalized `(name, targetIdentity)` excluding `archiveOnFinish`
//! - Loop convergence (`maxRuns` & `expiresAt`)
//! - Plugin readiness cutoff gate (`plugins_ready`), `recoverInterruptedRuns`, and
//!   `sweepOrphanedSchedules` (`ScheduleTargetGoneError`)
//! - All 9 in / 9 out `schedule/*` Session RPCs + `AuthorizationService` enforcement
//! - `schedules_*` tools wired on internal `/_internal/mcp/agents` and external `/mcp`

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::agents::CreateAgentInput;
use lyrel_daemon::agents::ToolPolicy;
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::context::ServerTimingConfig;
use lyrel_daemon::context::SharedDaemonState;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http::{DaemonHttpServer, HttpServerConfig};
use lyrel_daemon::mcp_tools::{ExternalMcpCaller, handle_external_mcp_json_rpc};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::schedules::{
    PersistedScheduleFile, PluginsReadyGate, ScheduleClock, ScheduleService, next_cron_run_after,
};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::schedules::{
    ScheduleCadence, ScheduleRecord, ScheduleRunLogEntry, ScheduleStatus, ScheduleTarget,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
struct ManualClock {
    now: Arc<Mutex<DateTime<Utc>>>,
}

impl ManualClock {
    fn new(iso: &str) -> Self {
        let dt = DateTime::parse_from_rfc3339(iso)
            .expect("valid RFC3339")
            .with_timezone(&Utc);
        Self {
            now: Arc::new(Mutex::new(dt)),
        }
    }

    fn set(&self, iso: &str) {
        let dt = DateTime::parse_from_rfc3339(iso)
            .expect("valid RFC3339")
            .with_timezone(&Utc);
        *self.now.lock().unwrap() = dt;
    }
}

impl ScheduleClock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.lock().unwrap()
    }
}

async fn start_server_with_options(
    home: &TempDir,
    gate: Option<PluginsReadyGate>,
    clock: Option<Arc<dyn ScheduleClock>>,
    tick_interval: Option<Duration>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_schedules_test".to_owned(),
        keypair,
        limiter,
        Arc::new(NoopSignInPluginHook),
    ));
    let mut state = SharedDaemonState::initialize(
        db,
        access,
        Arc::new(ActiveSessionRegistry::new()),
        Arc::new(SessionDelivery::new()),
        home.path().to_path_buf(),
    )
    .expect("SharedDaemonState::initialize should succeed");

    if let Some(g) = gate {
        state = state.with_schedule_plugins_ready_gate(g);
    }
    if let Some(c) = clock {
        state.schedules.set_clock_for_test(c);
    }
    if let Some(interval) = tick_interval {
        state.schedules.set_tick_interval_for_test(interval);
    }
    let state = Arc::new(state);

    let config = HttpServerConfig {
        server_id: "srv_schedules_test".to_owned(),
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
        .expect("server bind should succeed");
    (server, state)
}

async fn recv_json(ws: &mut WsStream) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for ws frame")
        .expect("ws stream ended unexpectedly")
        .expect("ws frame error");
    match msg {
        Message::Text(text) => serde_json::from_str(&text).expect("valid JSON text frame"),
        other => panic!("expected text frame, got {other:?}"),
    }
}

async fn recv_for_request_id(ws: &mut WsStream, expected_id: &str) -> Value {
    loop {
        let frame = recv_json(ws).await;
        if frame
            .pointer("/message/payload/requestId")
            .and_then(Value::as_str)
            == Some(expected_id)
            || frame.pointer("/message/requestId").and_then(Value::as_str) == Some(expected_id)
        {
            return frame;
        }
    }
}

async fn send_session_msg(ws: &mut WsStream, message: Value) {
    ws.send(Message::Text(
        json!({ "type": "session", "message": message })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
}

async fn connect_device(
    addr: SocketAddr,
    client_id: &str,
    seed: [u8; 32],
    invite: Option<&str>,
) -> WsStream {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let pub_b64 = ed25519_public_key_b64(&seed);
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "device": { "alg": "ed25519", "publicKeyB64": pub_b64, "label": client_id },
        "capabilities": { "owned_subscriptions": true, "evolvable_hello_rejection": true }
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
    let sig_b64 = sign_device_auth(&seed, server_id, daemon_pk, nonce);
    ws.send(Message::Text(
        json!({ "type": "hello.proof", "alg": "ed25519", "signatureB64": sig_b64 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let admitted = recv_json(&mut ws).await;
    assert_eq!(admitted["type"], "session", "unexpected: {admitted}");
    assert_eq!(
        admitted["message"]["payload"]["status"], "server_info",
        "unexpected: {admitted}"
    );
    ws
}

async fn setup_owner_ws(
    home: &TempDir,
    gate: Option<PluginsReadyGate>,
    clock: Option<Arc<dyn ScheduleClock>>,
    tick_interval: Option<Duration>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>, WsStream) {
    let (server, state) = start_server_with_options(home, gate, clock, tick_interval).await;
    state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .unwrap();
    let owner_invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "Owner".to_owned(),
                permissions: PermissionPreset::Owner.expand(),
            },
            Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();
    let ws = connect_device(
        server.local_addr(),
        "owner-dev",
        [1u8; 32],
        Some(&owner_invite.token),
    )
    .await;
    (server, state, ws)
}

async fn create_mock_agent(state: &Arc<SharedDaemonState>, cwd: &str) -> String {
    let created = state
        .agents
        .create_agent(CreateAgentInput {
            id: None,
            provider: "mock".to_owned(),
            cwd: cwd.to_owned(),
            workspace_id: None,
            title: Some("Schedule Test Agent".to_owned()),
            model: None,
            mode: None,
            thinking: None,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            background: false,
            internal: false,
            parent_agent_id: None,
        })
        .await
        .expect("create mock agent");
    created.id
}

#[test]
fn cron_evaluator_dom_dow_or_and_400_year_bound() {
    // 2026-01-01 is Thursday (dow=4).
    let after = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

    // Both dom=15 and dow=1 (Monday) are non-wildcard => OR semantics.
    // First match after 2026-01-01 00:00Z is Monday 2026-01-05 09:00Z (not Jan 15).
    let next = next_cron_run_after("0 9 15 * 1", None, after).unwrap();
    assert_eq!(next, Utc.with_ymd_and_hms(2026, 1, 5, 9, 0, 0).unwrap());

    // Only dom=15 non-wildcard (dow=*) => matches Jan 15.
    let next_dom = next_cron_run_after("0 9 15 * *", None, after).unwrap();
    assert_eq!(
        next_dom,
        Utc.with_ymd_and_hms(2026, 1, 15, 9, 0, 0).unwrap()
    );

    // Step and list syntax + Sunday=7 alias.
    let next_sun = next_cron_run_after("15,45 10-12/2 * * 7", None, after).unwrap();
    assert_eq!(
        next_sun,
        Utc.with_ymd_and_hms(2026, 1, 4, 10, 15, 0).unwrap()
    );

    // Impossible date (Feb 30) must terminate cleanly at 400-year 146_097-day bound.
    let err = next_cron_run_after("0 0 30 2 *", None, after).unwrap_err();
    assert_eq!(err.code(), "invalid_cron");

    // Leap day Feb 29 must succeed within 4 years.
    let leap = next_cron_run_after("0 0 29 2 *", None, after).unwrap();
    assert_eq!(leap, Utc.with_ymd_and_hms(2028, 2, 29, 0, 0, 0).unwrap());

    // Invalid expressions rejected.
    for bad in [
        "",
        "0 0 * *",
        "0 0 0 * * *",
        "*/0 * * * *",
        "60 * * * *",
        "0 24 * * *",
        "0 0 32 * *",
        "0 0 * 13 *",
        "0 0 * * 8",
        "10-5 * * * *",
    ] {
        assert!(
            next_cron_run_after(bad, None, after).is_err(),
            "expected '{bad}' to be rejected"
        );
    }

    // Invalid timezone rejected.
    let tz_err = next_cron_run_after("0 9 * * *", Some("Mars/Olympus_Mons"), after).unwrap_err();
    assert_eq!(tz_err.code(), "invalid_timezone");
}

#[test]
fn cron_evaluator_handles_dst_spring_forward_and_fall_back() {
    // DST spring-forward in America/New_York: 2026-03-08 02:00 EST -> 03:00 EDT.
    // 02:30 local does NOT exist on 2026-03-08; must skip cleanly without panicking.
    let before_spring = Utc.with_ymd_and_hms(2026, 3, 8, 6, 0, 0).unwrap(); // 01:00 EST
    let spring_next = next_cron_run_after("30 2 * * *", Some("America/New_York"), before_spring)
        .expect("spring-forward cron must skip non-existent local time");
    // Next existing 02:30 America/New_York is 2026-03-09 02:30 EDT = 06:30 UTC.
    assert_eq!(
        spring_next,
        Utc.with_ymd_and_hms(2026, 3, 9, 6, 30, 0).unwrap()
    );

    // DST fall-back in America/New_York: 2026-11-01 02:00 EDT -> 01:00 EST.
    // 01:30 local occurs twice: 05:30Z (EDT) and 06:30Z (EST).
    // Deterministic earliest resolution selects 05:30Z first.
    let before_fallback = Utc.with_ymd_and_hms(2026, 11, 1, 4, 0, 0).unwrap(); // 00:00 EDT
    let first = next_cron_run_after("30 1 * * *", Some("America/New_York"), before_fallback)
        .expect("fall-back first run");
    assert_eq!(first, Utc.with_ymd_and_hms(2026, 11, 1, 5, 30, 0).unwrap());

    // Computing next run AFTER the first firing MUST NOT fire a duplicate at 06:30Z EST!
    let second = next_cron_run_after("30 1 * * *", Some("America/New_York"), first)
        .expect("fall-back second run");
    assert_eq!(second, Utc.with_ymd_and_hms(2026, 11, 2, 6, 30, 0).unwrap());

    // Monotonic progress for every-minute cron across the fall-back boundary.
    let minute_after_first_pass = Utc.with_ymd_and_hms(2026, 11, 1, 5, 59, 0).unwrap(); // 01:59 EDT
    let next_min = next_cron_run_after(
        "* * * * *",
        Some("America/New_York"),
        minute_after_first_pass,
    )
    .expect("every-minute cron across fall-back");
    assert_eq!(
        next_min,
        Utc.with_ymd_and_hms(2026, 11, 1, 6, 0, 0).unwrap()
    );
    let next_min_2 = next_cron_run_after("* * * * *", Some("America/New_York"), next_min)
        .expect("every-minute cron in second pass");
    assert_eq!(
        next_min_2,
        Utc.with_ymd_and_hms(2026, 11, 1, 6, 1, 0).unwrap()
    );
}

#[tokio::test]
async fn schedule_rpc_crud_atomic_file_persistence_and_no_sqlite_table() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let (server, state, mut ws) = setup_owner_ws(&home, None, None, None).await;
    let agent_id = create_mock_agent(&state, &project_dir.path().to_string_lossy()).await;

    // 1. schedule/create (5-field cron + IANA timezone)
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/create",
            "requestId": "sc-create-1",
            "name": "Daily Standup",
            "prompt": "Summarize yesterday's work",
            "cadence": { "kind": "cron", "expression": "0 9 * * 1-5", "timezone": "UTC" },
            "target": { "kind": "existing_agent", "agentId": agent_id },
            "maxRuns": 3,
            "archiveOnFinish": false
        }),
    )
    .await;
    let created_resp = recv_for_request_id(&mut ws, "sc-create-1").await;
    assert_eq!(
        created_resp["message"]["type"], "schedule/create/response",
        "unexpected: {created_resp}"
    );
    assert_eq!(created_resp["message"]["payload"]["deduplicated"], false);
    let schedule_id = created_resp["message"]["payload"]["schedule"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(schedule_id.len(), 8);
    assert!(
        schedule_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "expected 8 lowercase hex id, got {schedule_id}"
    );

    // Verify atomic JSON file on disk under $LYREL_HOME/schedules/<8hex>.json
    let schedule_path = home
        .path()
        .join("schedules")
        .join(format!("{schedule_id}.json"));
    assert!(
        schedule_path.is_file(),
        "expected {}",
        schedule_path.display()
    );
    let disk_json: Value =
        serde_json::from_str(&fs::read_to_string(&schedule_path).unwrap()).unwrap();
    assert_eq!(disk_json["id"], schedule_id);
    assert_eq!(disk_json["name"], "Daily Standup");
    assert_eq!(disk_json["maxRuns"], 3);

    // Verify NO SQLite schedules table exists
    let has_sql_table: i64 = state
        .database
        .read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE '%schedule%'",
                    [],
                    |r| r.get(0),
                )
                .unwrap())
        })
        .unwrap();
    assert_eq!(has_sql_table, 0, "schedules MUST NOT be stored in SQLite");

    // 2. Idempotent dedup: same normalized (name, targetIdentity), different archiveOnFinish
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/create",
            "requestId": "sc-create-dedup",
            "name": "  daily standup  ",
            "prompt": "Updated summary prompt",
            "cadence": { "kind": "cron", "expression": "30 9 * * 1-5", "timezone": "UTC" },
            "target": { "kind": "existing_agent", "agentId": agent_id },
            "maxRuns": 2,
            "archiveOnFinish": true
        }),
    )
    .await;
    let dedup_resp = recv_for_request_id(&mut ws, "sc-create-dedup").await;
    assert_eq!(dedup_resp["message"]["type"], "schedule/create/response");
    assert_eq!(dedup_resp["message"]["payload"]["deduplicated"], true);
    assert_eq!(
        dedup_resp["message"]["payload"]["schedule"]["id"],
        schedule_id
    );
    assert_eq!(
        dedup_resp["message"]["payload"]["schedule"]["prompt"],
        "Updated summary prompt"
    );
    assert_eq!(
        dedup_resp["message"]["payload"]["schedule"]["archiveOnFinish"],
        true
    );

    // 3. schedule/list (must still contain only 1 schedule)
    send_session_msg(
        &mut ws,
        json!({ "type": "schedule/list", "requestId": "sc-list-1" }),
    )
    .await;
    let list_resp = recv_for_request_id(&mut ws, "sc-list-1").await;
    assert_eq!(list_resp["message"]["type"], "schedule/list/response");
    assert_eq!(
        list_resp["message"]["payload"]["schedules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 4. schedule/inspect
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/inspect",
            "requestId": "sc-inspect-1",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let inspect_resp = recv_for_request_id(&mut ws, "sc-inspect-1").await;
    assert_eq!(inspect_resp["message"]["type"], "schedule/inspect/response");
    assert_eq!(
        inspect_resp["message"]["payload"]["schedule"]["id"],
        schedule_id
    );

    // 5. schedule/update
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/update",
            "requestId": "sc-update-1",
            "scheduleId": schedule_id,
            "prompt": "Final prompt",
            "maxRuns": 2
        }),
    )
    .await;
    let update_resp = recv_for_request_id(&mut ws, "sc-update-1").await;
    assert_eq!(update_resp["message"]["type"], "schedule/update/response");
    assert_eq!(
        update_resp["message"]["payload"]["schedule"]["prompt"],
        "Final prompt"
    );

    // 6. schedule/pause -> schedule/resume
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/pause",
            "requestId": "sc-pause-1",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let pause_resp = recv_for_request_id(&mut ws, "sc-pause-1").await;
    assert_eq!(pause_resp["message"]["type"], "schedule/pause/response");
    assert_eq!(
        pause_resp["message"]["payload"]["schedule"]["status"],
        "paused"
    );

    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/resume",
            "requestId": "sc-resume-1",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let resume_resp = recv_for_request_id(&mut ws, "sc-resume-1").await;
    assert_eq!(resume_resp["message"]["type"], "schedule/resume/response");
    assert_eq!(
        resume_resp["message"]["payload"]["schedule"]["status"],
        "active"
    );

    // 7. schedule/run-once (twice => hits maxRuns=2 => Loop convergence Completed)
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/run-once",
            "requestId": "sc-run-1",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let run1 = recv_for_request_id(&mut ws, "sc-run-1").await;
    assert_eq!(
        run1["message"]["type"], "schedule/run-once/response",
        "unexpected: {run1}"
    );
    assert_eq!(run1["message"]["payload"]["schedule"]["runCount"], 1);
    assert_eq!(run1["message"]["payload"]["schedule"]["status"], "active");

    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/run-once",
            "requestId": "sc-run-2",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let run2 = recv_for_request_id(&mut ws, "sc-run-2").await;
    assert_eq!(run2["message"]["type"], "schedule/run-once/response");
    assert_eq!(run2["message"]["payload"]["schedule"]["runCount"], 2);
    assert_eq!(
        run2["message"]["payload"]["schedule"]["status"],
        "completed"
    );
    assert!(run2["message"]["payload"]["schedule"]["nextRunAt"].is_null());

    // 8. schedule/logs
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/logs",
            "requestId": "sc-logs-1",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let logs_resp = recv_for_request_id(&mut ws, "sc-logs-1").await;
    assert_eq!(logs_resp["message"]["type"], "schedule/logs/response");
    let logs = logs_resp["message"]["payload"]["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0]["status"], "succeeded");
    assert_eq!(logs[1]["status"], "succeeded");

    // 9. schedule/delete
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/delete",
            "requestId": "sc-del-1",
            "scheduleId": schedule_id
        }),
    )
    .await;
    let del_resp = recv_for_request_id(&mut ws, "sc-del-1").await;
    assert_eq!(del_resp["message"]["type"], "schedule/delete/response");
    assert_eq!(del_resp["message"]["payload"]["deleted"], true);
    assert!(!schedule_path.exists());

    // 10. COMPAT(scheduleEveryMs) wire compatibility (remove after 2027-01-17)
    send_session_msg(
        &mut ws,
        json!({
            "type": "schedule/create",
            "requestId": "sc-legacy-every",
            "name": "Legacy Interval",
            "prompt": "legacy tick",
            "cadence": { "kind": "every_ms", "everyMs": 60000 },
            "target": { "kind": "existing_agent", "agentId": agent_id },
            "runOnCreate": true,
            "maxRuns": 1
        }),
    )
    .await;
    let legacy_resp = recv_for_request_id(&mut ws, "sc-legacy-every").await;
    assert_eq!(
        legacy_resp["message"]["type"], "schedule/create/response",
        "unexpected: {legacy_resp}"
    );
    assert_eq!(
        legacy_resp["message"]["payload"]["schedule"]["cadence"]["kind"],
        "every_ms"
    );
    assert_eq!(legacy_resp["message"]["payload"]["schedule"]["runCount"], 1);
    assert_eq!(
        legacy_resp["message"]["payload"]["schedule"]["status"],
        "completed"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn schedule_dual_id_validation_blocks_traversal_and_symlinks() {
    let home = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let secret_file = outside.path().join("outside.json");
    fs::write(&secret_file, b"{}").unwrap();

    let (server, state, mut ws) = setup_owner_ws(&home, None, None, None).await;

    for bad_id in [
        "",
        "../outside",
        "..\\outside",
        "a/b",
        "a\\b",
        "C:\\temp\\x",
        "foo.json",
        "bad id",
        "bad$id",
    ] {
        send_session_msg(
            &mut ws,
            json!({
                "type": "schedule/inspect",
                "requestId": format!("bad-{bad_id}"),
                "scheduleId": bad_id
            }),
        )
        .await;
        let err = recv_for_request_id(&mut ws, &format!("bad-{bad_id}")).await;
        assert_eq!(
            err["message"]["type"], "rpc_error",
            "bad_id='{bad_id}' should be rejected, got {err}"
        );
        assert_eq!(
            err["message"]["payload"]["code"], "invalid_schedule_id",
            "bad_id='{bad_id}' got {err}"
        );
    }

    // Attempt symlink containment test where OS allows creating symlinks without elevation.
    let schedules_dir = home.path().join("schedules");
    fs::create_dir_all(&schedules_dir).unwrap();
    let link_path = schedules_dir.join("deadbeef.json");
    #[cfg(unix)]
    let link_created = std::os::unix::fs::symlink(&secret_file, &link_path).is_ok();
    #[cfg(windows)]
    let link_created = std::os::windows::fs::symlink_file(&secret_file, &link_path).is_ok();

    if link_created {
        let res = state.schedules.inspect("deadbeef");
        assert!(
            res.is_err(),
            "symlink escaping schedules dir must be rejected"
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn plugin_ready_gate_blocks_ticking_then_recovers_and_sweeps_orphans() {
    let home = TempDir::new().unwrap();
    let valid_dir = TempDir::new().unwrap();
    let missing_dir = valid_dir.path().join("does-not-exist-cwd");

    let clock = Arc::new(ManualClock::new("2026-06-01T10:00:00Z"));
    let gate = PluginsReadyGate::pending();

    // Pre-seed two persisted schedule files on disk before daemon startup:
    // 1) Active schedule with leftover "running" log whose existing_agent is missing (orphan).
    // 2) Active schedule with missing new_agent cwd (orphan).
    // 3) Active due schedule with valid existing_agent (created below).
    let schedules_dir = home.path().join("schedules");
    fs::create_dir_all(&schedules_dir).unwrap();

    let orphan_agent_file = PersistedScheduleFile {
        version: 1,
        record: ScheduleRecord {
            id: "aaaa1111".to_owned(),
            name: Some("Orphan Agent".to_owned()),
            prompt: "ping".to_owned(),
            cadence: ScheduleCadence::EveryMs { every_ms: 1_000 },
            target: ScheduleTarget::ExistingAgent {
                agent_id: "agt_deleted_missing".to_owned(),
            },
            status: ScheduleStatus::Active,
            run_count: 1,
            max_runs: None,
            expires_at: None,
            archive_on_finish: None,
            next_run_at: Some("2026-06-01T09:59:00Z".to_owned()),
            last_run_at: Some("2026-06-01T09:58:00Z".to_owned()),
            last_error: None,
        },
        logs: vec![ScheduleRunLogEntry {
            run_id: "run_interrupted_1".to_owned(),
            status: "running".to_owned(),
            started_at: "2026-06-01T09:58:00Z".to_owned(),
            finished_at: None,
            agent_id: None,
            error: None,
        }],
        last_error_code: None,
        created_at: "2026-06-01T09:00:00Z".to_owned(),
        updated_at: "2026-06-01T09:58:00Z".to_owned(),
    };
    fs::write(
        schedules_dir.join("aaaa1111.json"),
        serde_json::to_vec_pretty(&orphan_agent_file).unwrap(),
    )
    .unwrap();

    let orphan_cwd_file = PersistedScheduleFile {
        version: 1,
        record: ScheduleRecord {
            id: "bbbb2222".to_owned(),
            name: Some("Orphan Cwd".to_owned()),
            prompt: "ping".to_owned(),
            cadence: ScheduleCadence::Cron {
                expression: "* * * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
            },
            target: ScheduleTarget::NewAgent {
                cwd: missing_dir.to_string_lossy().into_owned(),
                provider: Some("mock".to_owned()),
                model: None,
                mode_id: None,
            },
            status: ScheduleStatus::Active,
            run_count: 0,
            max_runs: None,
            expires_at: None,
            archive_on_finish: None,
            next_run_at: Some("2026-06-01T09:59:00Z".to_owned()),
            last_run_at: None,
            last_error: None,
        },
        logs: Vec::new(),
        last_error_code: None,
        created_at: "2026-06-01T09:00:00Z".to_owned(),
        updated_at: "2026-06-01T09:00:00Z".to_owned(),
    };
    fs::write(
        schedules_dir.join("bbbb2222.json"),
        serde_json::to_vec_pretty(&orphan_cwd_file).unwrap(),
    )
    .unwrap();

    let (server, state) = start_server_with_options(
        &home,
        Some(gate.clone()),
        Some(clock.clone()),
        Some(Duration::from_millis(20)),
    )
    .await;

    let live_agent_id = create_mock_agent(&state, &valid_dir.path().to_string_lossy()).await;
    let due_file = PersistedScheduleFile {
        version: 1,
        record: ScheduleRecord {
            id: "cccc3333".to_owned(),
            name: Some("Live Due".to_owned()),
            prompt: "run after plugins ready".to_owned(),
            cadence: ScheduleCadence::EveryMs { every_ms: 60_000 },
            target: ScheduleTarget::ExistingAgent {
                agent_id: live_agent_id,
            },
            status: ScheduleStatus::Active,
            run_count: 0,
            max_runs: Some(1),
            expires_at: None,
            archive_on_finish: None,
            next_run_at: Some("2026-06-01T09:59:30Z".to_owned()),
            last_run_at: None,
            last_error: None,
        },
        logs: Vec::new(),
        last_error_code: None,
        created_at: "2026-06-01T09:00:00Z".to_owned(),
        updated_at: "2026-06-01T09:00:00Z".to_owned(),
    };
    fs::write(
        schedules_dir.join("cccc3333.json"),
        serde_json::to_vec_pretty(&due_file).unwrap(),
    )
    .unwrap();

    // Wait several tick intervals while plugins_ready gate is STILL held closed.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        state.schedules.tick_count(),
        0,
        "must NOT tick before plugins_ready"
    );
    assert_eq!(
        state.schedules.inspect("aaaa1111").unwrap().status,
        ScheduleStatus::Active,
        "must not sweep before gate release"
    );
    assert_eq!(
        state.schedules.logs("aaaa1111").unwrap()[0].status,
        "running",
        "must not mutate interrupted log before gate release"
    );
    assert_eq!(
        state.schedules.inspect("cccc3333").unwrap().run_count,
        0,
        "must NOT fire due schedule before plugins_ready"
    );

    // Release the plugin readiness gate!
    gate.release();

    // Wait for recovery + sweep + first due execution deterministically.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let live = state.schedules.inspect("cccc3333").unwrap();
        if live.run_count >= 1 && live.status == ScheduleStatus::Completed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for due schedule after plugins_ready release: {live:?}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Verify recoverInterruptedRuns converged the leftover running log.
    let orphan_agent_logs = state.schedules.logs("aaaa1111").unwrap();
    assert_eq!(orphan_agent_logs[0].status, "interrupted");
    assert!(orphan_agent_logs[0].finished_at.is_some());

    // Verify sweepOrphanedSchedules marked both orphaned schedules permanently Completed with ScheduleTargetGoneError.
    let orphan_agent_raw: Value =
        serde_json::from_str(&fs::read_to_string(schedules_dir.join("aaaa1111.json")).unwrap())
            .unwrap();
    assert_eq!(orphan_agent_raw["status"], "completed");
    assert_eq!(orphan_agent_raw["lastErrorCode"], "ScheduleTargetGoneError");

    let orphan_cwd_raw: Value =
        serde_json::from_str(&fs::read_to_string(schedules_dir.join("bbbb2222.json")).unwrap())
            .unwrap();
    assert_eq!(orphan_cwd_raw["status"], "completed");
    assert_eq!(orphan_cwd_raw["lastErrorCode"], "ScheduleTargetGoneError");

    // Advance clock past expiry to test expiresAt convergence via tick.
    clock.set("2026-06-02T10:00:00Z");
    let exp_rec = state
        .schedules
        .create(lyrel_daemon::schedules::CreateScheduleInput {
            name: Some("Expiring".to_owned()),
            prompt: "tick me".to_owned(),
            cadence: ScheduleCadence::Cron {
                expression: "0 * * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
            },
            target: ScheduleTarget::NewAgent {
                cwd: valid_dir.path().to_string_lossy().into_owned(),
                provider: Some("mock".to_owned()),
                model: None,
                mode_id: None,
            },
            max_runs: None,
            expires_at: Some("2026-06-02T09:00:00Z".to_owned()),
            archive_on_finish: None,
        })
        .unwrap()
        .record;
    let _ = state.schedules.tick_once(clock.now()).await;
    assert_eq!(
        state.schedules.inspect(&exp_rec.id).unwrap().status,
        ScheduleStatus::Completed
    );

    server.shutdown().await;
}

#[tokio::test]
async fn schedule_authorization_and_mcp_tools_are_enforced() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let (server, state) = start_server_with_options(&home, None, None, None).await;
    state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .unwrap();

    // Viewer lacks AutomationManage -> denied on schedule/* Session RPCs.
    let viewer_invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "Viewer".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();
    let mut viewer_ws = connect_device(
        server.local_addr(),
        "viewer-dev",
        [2u8; 32],
        Some(&viewer_invite.token),
    )
    .await;
    send_session_msg(
        &mut viewer_ws,
        json!({ "type": "schedule/list", "requestId": "v-list" }),
    )
    .await;
    let v_err = recv_for_request_id(&mut viewer_ws, "v-list").await;
    assert_eq!(v_err["message"]["type"], "rpc_error");
    assert_eq!(v_err["message"]["payload"]["code"], "permission_denied");

    // External MCP tool wiring: canonical `create_schedule` / `list_schedules` both enforce AutomationManage.
    let reader = ExternalMcpCaller {
        credential_id: Some("cred-r".to_owned()),
        auth_kind: None,
        permissions: vec![DaemonPermission::DaemonRead],
    };
    let manager = ExternalMcpCaller {
        credential_id: Some("cred-m".to_owned()),
        auth_kind: None,
        permissions: vec![
            DaemonPermission::DaemonRead,
            DaemonPermission::AutomationManage,
        ],
    };

    // Reader (DaemonRead only) cannot invoke create_schedule or list_schedules.
    let denied_create = handle_external_mcp_json_rpc(
        &state.tool_catalog,
        &reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "create_schedule",
                "arguments": {
                    "cron": "0 9 * * *",
                    "prompt": "hello",
                    "provider": "claude",
                    "cwd": project_dir.path().to_string_lossy()
                }
            }
        }),
    );
    let lyrel_daemon::mcp_tools::McpHttpReply::Json(denied_create_val) = denied_create else {
        panic!("expected JSON reply");
    };
    assert!(
        denied_create_val.get("error").is_some(),
        "expected reader denied on create_schedule: {denied_create_val}"
    );

    let denied_list = handle_external_mcp_json_rpc(
        &state.tool_catalog,
        &reader,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "list_schedules", "arguments": {} }
        }),
    );
    let lyrel_daemon::mcp_tools::McpHttpReply::Json(denied_list_val) = denied_list else {
        panic!("expected JSON reply");
    };
    assert!(
        denied_list_val.get("error").is_some(),
        "expected reader denied on list_schedules: {denied_list_val}"
    );

    // Manager creates via canonical create_schedule -> real file on disk!
    let created = handle_external_mcp_json_rpc(
        &state.tool_catalog,
        &manager,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "create_schedule",
                "arguments": {
                    "name": "MCP Schedule",
                    "cron": "0 9 * * *",
                    "prompt": "check status",
                    "provider": "claude",
                    "cwd": project_dir.path().to_string_lossy()
                }
            }
        }),
    );
    let lyrel_daemon::mcp_tools::McpHttpReply::Json(created_val) = created else {
        panic!("expected JSON reply");
    };
    assert_eq!(
        created_val["result"]["isError"], false,
        "unexpected: {created_val}"
    );
    let created_id = created_val["result"]["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Manager lists via canonical list_schedules -> sees the real persisted schedule!
    let listed = handle_external_mcp_json_rpc(
        &state.tool_catalog,
        &manager,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "list_schedules", "arguments": {} }
        }),
    );
    let lyrel_daemon::mcp_tools::McpHttpReply::Json(listed_val) = listed else {
        panic!("expected JSON reply");
    };
    assert_eq!(listed_val["result"]["isError"], false);
    let items = listed_val["result"]["structuredContent"]["schedules"]
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], created_id);

    // Ensure ScheduleService::new works standalone without SQLite.
    let _standalone = ScheduleService::new(home.path().to_path_buf());

    server.shutdown().await;
}

#[tokio::test]
async fn heartbeat_scheduler_fires_on_cron_survives_restart_and_disables_on_archive() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new("2026-07-01T10:00:00Z"));
    let (server, state, mut ws) = setup_owner_ws(
        &home,
        None,
        Some(clock.clone()),
        Some(Duration::from_millis(20)),
    )
    .await;
    state.agents.set_heartbeat_clock_for_test(clock.clone());
    state
        .agents
        .set_heartbeat_tick_interval_for_test(Duration::from_millis(20));

    let agent_id = create_mock_agent(&state, &project_dir.path().to_string_lossy()).await;

    // 1. Create an enabled every-minute heartbeat via lyrel.heartbeat.create.request
    send_session_msg(
        &mut ws,
        json!({
            "type": "lyrel.heartbeat.create.request",
            "requestId": "hb-create-1",
            "agentId": agent_id,
            "label": "Progress Pulse",
            "cron": "* * * * *",
            "prompt": "Report status",
            "enabled": true
        }),
    )
    .await;
    let hb_resp = recv_for_request_id(&mut ws, "hb-create-1").await;
    assert_eq!(
        hb_resp["message"]["type"],
        "lyrel.heartbeat.create.response"
    );
    let hb_id = hb_resp["message"]["payload"]["heartbeat"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        hb_resp["message"]["payload"]["heartbeat"]["nextTriggerAt"].as_str(),
        Some("2026-07-01T10:01:00.000Z"),
        "nextTriggerAt should be computed on create"
    );

    // 2. Advance clock past the next minute boundary and tick deterministically
    clock.set("2026-07-01T10:01:05Z");
    let fired = state
        .agents
        .tick_heartbeats_once(clock.now())
        .await
        .unwrap();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].id, hb_id);
    assert_eq!(fired[0].trigger_count, 1);

    // Re-ticking within the same minute slot must NOT double-fire
    let fired_again = state
        .agents
        .tick_heartbeats_once(clock.now())
        .await
        .unwrap();
    assert!(fired_again.is_empty());

    // Verify persisted state via lyrel.heartbeat.list.request
    send_session_msg(
        &mut ws,
        json!({
            "type": "lyrel.heartbeat.list.request",
            "requestId": "hb-list-1",
            "agentId": agent_id
        }),
    )
    .await;
    let list_resp = recv_for_request_id(&mut ws, "hb-list-1").await;
    let hbs = list_resp["message"]["payload"]["heartbeats"]
        .as_array()
        .unwrap();
    assert_eq!(hbs.len(), 1);
    assert_eq!(hbs[0]["triggerCount"], 1);
    assert!(hbs[0]["lastTriggeredAt"].is_string());

    server.shutdown().await;

    // 3. Restart daemon against the same home/db -> heartbeat survives and background scheduler fires next slot!
    let clock2 = Arc::new(ManualClock::new("2026-07-01T10:02:05Z"));
    let db2 = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair2 = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter2 = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access2 = Arc::new(AccessService::new(
        Arc::clone(&db2),
        home.path().to_path_buf(),
        "srv_schedules_test".to_owned(),
        keypair2,
        limiter2,
        Arc::new(NoopSignInPluginHook),
    ));
    let state2 = Arc::new(
        SharedDaemonState::initialize(
            db2,
            access2,
            Arc::new(ActiveSessionRegistry::new()),
            Arc::new(SessionDelivery::new()),
            home.path().to_path_buf(),
        )
        .unwrap(),
    );
    state2.agents.set_heartbeat_clock_for_test(clock2.clone());
    state2
        .agents
        .set_heartbeat_tick_interval_for_test(Duration::from_millis(20));
    let server2 = DaemonHttpServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&state2),
        HttpServerConfig {
            server_id: "srv_schedules_test".to_owned(),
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

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let items = state2.agents.heartbeats().list(&agent_id).unwrap();
        if items[0].trigger_count >= 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for background heartbeat scheduler after restart: {items:?}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 4. Archiving the agent disables its heartbeats so they stop firing
    state2.agents.archive_agent(&agent_id).await.unwrap();
    let after_archive = state2.agents.heartbeats().list(&agent_id).unwrap();
    assert!(!after_archive[0].enabled);
    assert!(after_archive[0].next_trigger_at.is_none());

    server2.shutdown().await;
}

#[tokio::test]
async fn schedule_dedup_skips_completed_and_new_agent_archive_on_finish_completes_cleanly() {
    let home = TempDir::new().unwrap();
    let project_dir = TempDir::new().unwrap();
    let (server, state) = start_server_with_options(&home, None, None, None).await;

    // 1. Create new_agent schedule with maxRuns=1 and archiveOnFinish=true
    let first = state
        .schedules
        .create(lyrel_daemon::schedules::CreateScheduleInput {
            name: Some("One Shot Build".to_owned()),
            prompt: "Run checks".to_owned(),
            cadence: ScheduleCadence::Cron {
                expression: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
            },
            target: ScheduleTarget::NewAgent {
                cwd: project_dir.path().to_string_lossy().into_owned(),
                provider: Some("mock".to_owned()),
                model: None,
                mode_id: None,
            },
            max_runs: Some(1),
            expires_at: None,
            archive_on_finish: Some(true),
        })
        .unwrap();
    assert!(!first.deduplicated);

    let run = state.schedules.run_once(&first.record.id).await.unwrap();
    assert_eq!(run.run.status, "succeeded");
    assert_eq!(run.record.status, ScheduleStatus::Completed);
    let spawned_agent_id = run.run.agent_id.expect("spawned agentId");
    let spawned_agent = state.agents.get_agent(&spawned_agent_id).unwrap().unwrap();
    assert!(spawned_agent.archived_at.is_some());

    // 2. Creating with the same (name, target) after completion MUST create a new schedule (not update Completed)
    let second = state
        .schedules
        .create(lyrel_daemon::schedules::CreateScheduleInput {
            name: Some("One Shot Build".to_owned()),
            prompt: "Run checks again".to_owned(),
            cadence: ScheduleCadence::Cron {
                expression: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
            },
            target: ScheduleTarget::NewAgent {
                cwd: project_dir.path().to_string_lossy().into_owned(),
                provider: Some("mock".to_owned()),
                model: None,
                mode_id: None,
            },
            max_runs: Some(2),
            expires_at: None,
            archive_on_finish: Some(false),
        })
        .unwrap();
    assert!(!second.deduplicated);
    assert_ne!(second.record.id, first.record.id);
    assert_eq!(second.record.status, ScheduleStatus::Active);

    server.shutdown().await;
}
