//! Black-box integration tests for Slice 6 Ticket 05:
//! - Non-destructive SQLite persistence in `agent_storage_meta` (`workflow:*` keys) preserving the
//!   locked 11-module / 28-table schema and `min_reader_version`
//! - Static cycle-safety validation via `lyrel.workflow.yaml.validate.request`
//! - Triggers-as-Code discovery (`.lyrel/triggers/` preferred, `.paseo/triggers/` fallback) and
//!   `is_forbidden_trigger_project_root` path guard
//! - All 4 conflict policies (`signal`, `queue`, `ignore`, `cancel_previous`)
//! - 5 step kinds (`agent`, `integration`, `wait_workflow`, `gate`, `sleep`), strict `outcome` vs
//!   `engineResult` projection (never matching `*`), and synchronous `publish_output` re-entrancy guard
//! - `PARKED_RETRY_MS = 60_000` retry scheduler + wakeable `advance()` trigger
//! - Restart persistence & recovery of definitions, runs, attempts, published outputs, and gates
//! - Full 7 inbound / 8 outbound `lyrel.workflow.*` Session RPCs with `AuthorizationService` checks
//!   and live `lyrel.workflow.run.update` WebSocket broadcast.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::access::{
    AccessMode, AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
};
use lyrel_daemon::authorization::PermissionPreset;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::http_server::{DaemonHttpServer, HttpServerConfig, SharedDaemonState};
use lyrel_daemon::owned_subscriptions::SessionDelivery;
use lyrel_daemon::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
use lyrel_daemon::workflows_runtime::{
    PARKED_RETRY_MS, WorkflowClockSource, WorkflowRuntime, WorkflowRuntimeConfig,
};
use lyrel_daemon::ws_transport::ServerTimingConfig;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_workflows::machine::{
    AgentExecutionRequest, AgentExecutionResult, IntegrationExecutionRequest,
    IntegrationExecutionResult,
};
use lyrel_workflows::yaml::compile_workflow_yaml;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone, Default)]
struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    fn new(start_ms: u64) -> Self {
        Self(Arc::new(AtomicU64::new(start_ms)))
    }

    fn advance_ms(&self, delta_ms: u64) -> u64 {
        self.0.fetch_add(delta_ms, Ordering::AcqRel) + delta_ms
    }
}

impl WorkflowClockSource for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

async fn start_server(
    home: &TempDir,
    workflows_override: Option<Arc<WorkflowRuntime>>,
) -> (DaemonHttpServer, Arc<SharedDaemonState>) {
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
    let limiter = Arc::new(PasswordAttemptLimiter::new(
        PasswordAttemptLimiterConfig::default(),
    ));
    let access = Arc::new(AccessService::new(
        Arc::clone(&db),
        home.path().to_path_buf(),
        "srv_slice6_t05".to_owned(),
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
    if let Some(wf) = workflows_override {
        state = state.with_workflows(wf);
    }
    let state = Arc::new(state);
    let config = HttpServerConfig {
        server_id: "srv_slice6_t05".to_owned(),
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

async fn recv_session_matching<F>(ws: &mut WsStream, mut pred: F) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .expect("timed out waiting for matching session message");
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for ws frame")
            .expect("ws stream ended unexpectedly")
            .expect("ws frame error");
        let Message::Text(text) = msg else {
            continue;
        };
        let env: Value = serde_json::from_str(&text).expect("valid JSON text frame");
        if env["type"] == "session" {
            let inner = env["message"].clone();
            if pred(&inner) {
                return inner;
            }
        }
    }
}

async fn recv_session_pair<F1, F2>(ws: &mut WsStream, mut p1: F1, mut p2: F2) -> (Value, Value)
where
    F1: FnMut(&Value) -> bool,
    F2: FnMut(&Value) -> bool,
{
    let mut r1 = None;
    let mut r2 = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while r1.is_none() || r2.is_none() {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .expect("timed out waiting for matching session message pair");
        let msg = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("timed out waiting for ws frame")
            .expect("ws stream ended unexpectedly")
            .expect("ws frame error");
        let Message::Text(text) = msg else {
            continue;
        };
        let env: Value = serde_json::from_str(&text).expect("valid JSON text frame");
        if env["type"] == "session" {
            let inner = env["message"].clone();
            if r1.is_none() && p1(&inner) {
                r1 = Some(inner);
            } else if r2.is_none() && p2(&inner) {
                r2 = Some(inner);
            }
        }
    }
    (r1.unwrap(), r2.unwrap())
}

async fn send_session(ws: &mut WsStream, message: Value) {
    let env = json!({
        "type": "session",
        "message": message,
    });
    ws.send(Message::Text(env.to_string().into()))
        .await
        .unwrap();
}

async fn connect_open_ws(addr: SocketAddr, client_id: &str) -> WsStream {
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": {
            "owned_subscriptions": true,
            "evolvable_hello_rejection": true,
        }
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let admitted = recv_json(&mut ws).await;
    assert_eq!(admitted["type"], "session");
    assert_eq!(admitted["message"]["payload"]["status"], "server_info");
    ws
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
    assert_eq!(admitted["message"]["payload"]["status"], "server_info");
    ws
}

#[tokio::test]
async fn yaml_validate_rejects_unbounded_cycle_and_self_max_loops_and_accepts_bounded() {
    let home = TempDir::new().unwrap();
    let (server, _state) = start_server(&home, None).await;
    let mut ws = connect_open_ws(server.local_addr(), "wf-validate").await;

    // Unbounded cycle must fail
    let unbounded = r#"
id: unbounded-cycle
on:
  manual: {}
initial: a
states:
  a:
    kind: agent
    prompt: "step a"
    on:
      ok: b
  b:
    kind: agent
    prompt: "step b"
    on:
      ok: a
"#;
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.yaml.validate.request",
            "requestId": "val-1",
            "yaml": unbounded,
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "val-1").await;
    assert_eq!(resp["type"], "lyrel.workflow.yaml.validate.response");
    assert_eq!(resp["payload"]["valid"], false);
    assert!(
        !resp["payload"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Self-referencing on_max_loops_exceeded must fail
    let self_escape = r#"
id: self-escape
on:
  manual: {}
initial: loop_step
states:
  loop_step:
    kind: agent
    prompt: "retry"
    max_loops: 3
    on:
      ok: loop_step
    on_max_loops_exceeded: loop_step
"#;
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.yaml.validate.request",
            "requestId": "val-2",
            "yaml": self_escape,
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "val-2").await;
    assert_eq!(resp["payload"]["valid"], false);

    // Bounded cycle with distinct exit target must pass
    let bounded = r#"
id: bounded-cycle
on:
  manual: {}
initial: loop_step
states:
  loop_step:
    kind: agent
    prompt: "retry"
    max_loops: 2
    on:
      ok: loop_step
    on_max_loops_exceeded: done
"#;
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.yaml.validate.request",
            "requestId": "val-3",
            "yaml": bounded,
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "val-3").await;
    assert_eq!(resp["payload"]["valid"], true);
    assert_eq!(resp["payload"]["workflowId"], "bounded-cycle");

    server.shutdown().await;
}

#[tokio::test]
async fn triggers_loading_prefers_lyrel_falls_back_to_paseo_and_blocks_forbidden_roots() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let paseo_dir = project.path().join(".paseo").join("triggers");
    fs::create_dir_all(&paseo_dir).unwrap();
    fs::write(
        paseo_dir.join("legacy.yaml"),
        r#"
name: legacy-paseo-wf
on:
  manual: {}
run:
  prompt: "legacy run"
"#,
    )
    .unwrap();

    let (server, state) = start_server(&home, None).await;
    let mut ws = connect_open_ws(server.local_addr(), "wf-triggers").await;

    // Fallback to .paseo/triggers/
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "def-1",
            "projectRoot": project.path().to_string_lossy(),
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "def-1").await;
    assert_eq!(resp["type"], "lyrel.workflow.definitions.list.response");
    let defs = resp["payload"]["definitions"].as_array().unwrap();
    let legacy = defs.iter().find(|d| d["id"] == "legacy-paseo-wf").unwrap();
    assert_eq!(legacy["source"], "paseo_triggers");
    assert_eq!(legacy["valid"], true);

    // Add .lyrel/triggers/ with one valid and one invalid YAML -> preferred over .paseo/triggers/
    let lyrel_dir = project.path().join(".lyrel").join("triggers");
    fs::create_dir_all(&lyrel_dir).unwrap();
    fs::write(
        lyrel_dir.join("primary.yaml"),
        r#"
id: primary-lyrel-wf
on:
  manual: {}
initial: ask
states:
  ask:
    kind: gate
    title: "Approve deploy?"
    choices:
      - id: approve
        label: "Approve"
      - id: reject
        label: "Reject"
    on:
      approve: done
      reject: cancelled
"#,
    )
    .unwrap();
    fs::write(
        lyrel_dir.join("broken.yaml"),
        "id: broken\non:\n  manual: {}\ninitial: missing\nstates: {}\n",
    )
    .unwrap();

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "def-2",
            "projectRoot": project.path().to_string_lossy(),
        }),
    )
    .await;
    let resp = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "def-2").await;
    let defs = resp["payload"]["definitions"].as_array().unwrap();
    let primary = defs.iter().find(|d| d["id"] == "primary-lyrel-wf").unwrap();
    assert_eq!(primary["source"], "lyrel_triggers");
    assert_eq!(primary["valid"], true);
    assert!(
        defs.iter()
            .any(|d| d["source"] == "lyrel_triggers" && d["valid"] == false),
        "broken YAML should be surfaced with valid=false: {defs:?}"
    );

    // Forbidden projectRoot ($LYREL_HOME) must be rejected with path_forbidden
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "def-3",
            "projectRoot": state.lyrel_home.to_string_lossy(),
        }),
    )
    .await;
    let err = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "def-3").await;
    assert_eq!(err["type"], "rpc_error");
    assert_eq!(err["payload"]["code"], "path_forbidden");

    server.shutdown().await;
}

#[tokio::test]
async fn schema_remains_locked_and_state_persists_across_restart_including_gate_resolve_and_broadcast()
 {
    let home = TempDir::new().unwrap();
    let db_path = home.path().join("lyrel.db");

    // Record baseline table list & schema_versions before any workflow operations.
    let (baseline_tables, baseline_versions) = {
        let db = DaemonDatabase::open(&db_path).unwrap();
        let tables: Vec<String> = db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name ASC",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap();
        let versions: Vec<(String, i64, i64)> = db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT module, version, min_reader_version FROM schema_versions ORDER BY module ASC",
                )?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap();
        (tables, versions)
    };
    // 10 versioned modules in schema_versions (+ 'database' metadata = 11 modules) and 28 tables.
    assert_eq!(baseline_versions.len(), 10);
    assert_eq!(baseline_tables.len(), 28);

    let gate_yaml = r#"
id: release-approval
on:
  manual: {}
initial: approval
states:
  approval:
    kind: gate
    title: "Release v1.0?"
    summary: "All checks green"
    recommended: approve
    choices:
      - id: approve
        label: "Approve"
      - id: reject
        label: "Reject"
    on:
      approve: done
      reject: cancelled
"#;

    let (run_id, gate_id) = {
        let (server, state) = start_server(&home, None).await;
        let compiled = compile_workflow_yaml(gate_yaml).unwrap();
        state
            .workflows
            .register_daemon_workflow(compiled.ir)
            .unwrap();

        let mut ws = connect_open_ws(server.local_addr(), "wf-restart-1").await;
        send_session(
            &mut ws,
            json!({
                "type": "lyrel.workflow.runs.trigger.request",
                "requestId": "trig-1",
                "workflowId": "release-approval",
                "subjectKey": "rel-1",
            }),
        )
        .await;

        let (update, resp) = recv_session_pair(
            &mut ws,
            |m| m["type"] == "lyrel.workflow.run.update",
            |m| m["payload"]["requestId"] == "trig-1",
        )
        .await;
        assert_eq!(update["payload"]["run"]["status"], "waiting");
        assert_eq!(resp["type"], "lyrel.workflow.runs.trigger.response");
        assert_eq!(resp["payload"]["accepted"], true);
        assert_eq!(resp["payload"]["decision"], "started");
        let run = &resp["payload"]["run"];
        let run_id = run["id"].as_str().unwrap().to_owned();
        let gates = run["openGates"].as_array().unwrap();
        assert_eq!(gates.len(), 1);
        let gate_id = gates[0]["id"].as_str().unwrap().to_owned();
        assert_eq!(gates[0]["title"], "Release v1.0?");
        assert_eq!(gates[0]["recommended"], "approve");
        assert_eq!(gates[0]["status"], "open");

        server.shutdown().await;
        (run_id, gate_id)
    };

    // Verify zero schema changes: same tables, same schema_versions, workflow:* keys in agent_storage_meta.
    {
        let db = DaemonDatabase::open(&db_path).unwrap();
        let after_tables: Vec<String> = db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name ASC",
                )?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap();
        let after_versions: Vec<(String, i64, i64)> = db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT module, version, min_reader_version FROM schema_versions ORDER BY module ASC",
                )?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap();
        let wf_keys: i64 = db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM agent_storage_meta WHERE key LIKE 'workflow:%'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(after_tables, baseline_tables);
        assert_eq!(after_versions, baseline_versions);
        assert!(
            wf_keys >= 3,
            "expected workflow:* keys in agent_storage_meta"
        );
    }

    // Reopen fresh daemon instance against the same lyrel.db and resolve the persisted gate!
    {
        let (server, _state) = start_server(&home, None).await;
        let mut ws = connect_open_ws(server.local_addr(), "wf-restart-2").await;

        send_session(
            &mut ws,
            json!({
                "type": "lyrel.workflow.runs.inspect.request",
                "requestId": "insp-1",
                "runId": run_id,
            }),
        )
        .await;
        let resp = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "insp-1").await;
        assert_eq!(resp["type"], "lyrel.workflow.runs.inspect.response");
        assert_eq!(resp["payload"]["run"]["status"], "waiting");
        assert_eq!(resp["payload"]["run"]["openGates"][0]["id"], gate_id);

        send_session(
            &mut ws,
            json!({
                "type": "lyrel.workflow.gate.resolve.request",
                "requestId": "res-1",
                "gateId": gate_id,
                "choice": "approve",
                "note": "LGTM",
                "actor": "reviewer",
            }),
        )
        .await;
        let (update, resp) = recv_session_pair(
            &mut ws,
            |m| {
                m["type"] == "lyrel.workflow.run.update"
                    && m["payload"]["run"]["id"] == run_id
                    && m["payload"]["run"]["status"] == "done"
            },
            |m| m["payload"]["requestId"] == "res-1",
        )
        .await;
        assert_eq!(update["payload"]["run"]["status"], "done");
        assert_eq!(resp["type"], "lyrel.workflow.gate.resolve.response");
        assert_eq!(resp["payload"]["gate"]["status"], "resolved");
        assert_eq!(resp["payload"]["gate"]["choice"], "approve");
        assert_eq!(resp["payload"]["gate"]["note"], "LGTM");
        assert_eq!(resp["payload"]["gate"]["actor"], "reviewer");
        assert_eq!(resp["payload"]["run"]["status"], "done");
        assert_eq!(resp["payload"]["run"]["attempts"][0]["outcome"], "approve");
        assert!(resp["payload"]["run"]["attempts"][0]["engineResult"].is_null());

        server.shutdown().await;
    }
}

#[tokio::test]
async fn conflict_policies_ignore_signal_queue_and_cancel_previous() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home, None).await;
    let mut ws = connect_open_ws(server.local_addr(), "wf-conflicts").await;

    for policy in ["ignore", "signal", "queue", "cancel_previous"] {
        let yaml = format!(
            r#"
id: conflict-{policy}
on:
  manual: {{}}
subject:
  key: "{{{{ event.subj }}}}"
  on_conflict: {policy}
initial: hold
states:
  hold:
    kind: gate
    title: "Hold"
    choices:
      - id: approve
        label: "Approve"
    on:
      approve: done
"#
        );
        state
            .workflows
            .register_daemon_workflow(compile_workflow_yaml(&yaml).unwrap().ir)
            .unwrap();
    }

    // 1. ignore
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-ign-1",
            "workflowId": "conflict-ignore",
            "eventPayload": { "subj": "s1" },
        }),
    )
    .await;
    let r1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-ign-1").await;
    let id1 = r1["payload"]["run"]["id"].as_str().unwrap().to_owned();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-ign-2",
            "workflowId": "conflict-ignore",
            "eventPayload": { "subj": "s1" },
        }),
    )
    .await;
    let r2 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-ign-2").await;
    assert_eq!(r2["payload"]["accepted"], false);
    assert_eq!(r2["payload"]["decision"], "ignored");
    assert_eq!(r2["payload"]["run"]["id"], id1);

    // 2. signal
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-sig-1",
            "workflowId": "conflict-signal",
            "eventPayload": { "subj": "s2" },
        }),
    )
    .await;
    let s1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-sig-1").await;
    let sid1 = s1["payload"]["run"]["id"].as_str().unwrap().to_owned();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-sig-2",
            "workflowId": "conflict-signal",
            "eventPayload": { "subj": "s2" },
        }),
    )
    .await;
    let s2 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-sig-2").await;
    assert_eq!(s2["payload"]["accepted"], true);
    assert_eq!(s2["payload"]["decision"], "signal");
    assert_eq!(s2["payload"]["run"]["id"], sid1);

    // 3. queue -> resolves first, dequeues second automatically!
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-q-1",
            "workflowId": "conflict-queue",
            "eventPayload": { "subj": "s3" },
        }),
    )
    .await;
    let q1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-q-1").await;
    let q1_gate = q1["payload"]["run"]["openGates"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-q-2",
            "workflowId": "conflict-queue",
            "eventPayload": { "subj": "s3" },
        }),
    )
    .await;
    let q2 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-q-2").await;
    let q2_id = q2["payload"]["run"]["id"].as_str().unwrap().to_owned();
    assert_eq!(q2["payload"]["accepted"], true);
    assert_eq!(q2["payload"]["decision"], "queued");
    assert_eq!(q2["payload"]["run"]["status"], "queued");

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.gate.resolve.request",
            "requestId": "c-q-res",
            "gateId": q1_gate,
            "choice": "approve",
        }),
    )
    .await;
    let _ = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-q-res").await;
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.inspect.request",
            "requestId": "c-q-insp",
            "runId": q2_id,
        }),
    )
    .await;
    let q2_after =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-q-insp").await;
    assert_eq!(q2_after["payload"]["run"]["status"], "waiting");
    assert_eq!(
        q2_after["payload"]["run"]["openGates"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 4. cancel_previous
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-cp-1",
            "workflowId": "conflict-cancel_previous",
            "eventPayload": { "subj": "s4" },
        }),
    )
    .await;
    let cp1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-cp-1").await;
    let cp1_id = cp1["payload"]["run"]["id"].as_str().unwrap().to_owned();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "c-cp-2",
            "workflowId": "conflict-cancel_previous",
            "eventPayload": { "subj": "s4" },
        }),
    )
    .await;
    let cp2 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-cp-2").await;
    assert_eq!(cp2["payload"]["accepted"], true);
    assert_eq!(cp2["payload"]["decision"], "replaced");
    assert_ne!(cp2["payload"]["run"]["id"], cp1_id);
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.inspect.request",
            "requestId": "c-cp-insp",
            "runId": cp1_id,
        }),
    )
    .await;
    let cp1_after =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "c-cp-insp").await;
    assert_eq!(cp1_after["payload"]["run"]["status"], "cancelled");

    server.shutdown().await;
}

#[tokio::test]
async fn parked_retry_60s_gate_expiry_engine_result_isolation_and_unknown_integration() {
    let home = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let clock = ManualClock::new(1_000_000);
    let agent_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&agent_calls);

    let wf_runtime = Arc::new(
        WorkflowRuntime::new(
            Arc::clone(&db),
            WorkflowRuntimeConfig {
                parked_retry_ms: PARKED_RETRY_MS,
                scheduler_poll_interval: Duration::from_millis(20),
            },
        )
        .unwrap()
        .with_clock(Arc::new(clock.clone()))
        .with_agent_handler(Arc::new(move |_req: AgentExecutionRequest| {
            let n = calls_ref.fetch_add(1, Ordering::AcqRel) + 1;
            if n == 1 {
                AgentExecutionResult::Pending {
                    reason: "rate_limited".to_owned(),
                    retry_after_ms: PARKED_RETRY_MS,
                }
            } else {
                AgentExecutionResult::Completed {
                    outcome: Some("ok".to_owned()),
                    output: None,
                }
            }
        })),
    );

    // 1. PARKED_RETRY_MS = 60_000 retry behavior
    let retry_yaml = r#"
id: parked-retry-wf
on:
  manual: {}
initial: work
states:
  work:
    kind: agent
    prompt: "do work"
    on:
      ok: done
"#;
    wf_runtime
        .register_daemon_workflow(compile_workflow_yaml(retry_yaml).unwrap().ir)
        .unwrap();
    let (run, _) = wf_runtime
        .trigger(
            "parked-retry-wf",
            None,
            Map::new(),
            BTreeMap::new(),
            Value::Null,
            String::new(),
        )
        .unwrap();
    assert_eq!(
        run.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Waiting
    );
    assert_eq!(agent_calls.load(Ordering::Acquire), 1);

    // Advance by 59_999ms -> still parked
    clock.advance_ms(PARKED_RETRY_MS - 1);
    wf_runtime.tick_now().unwrap();
    assert_eq!(agent_calls.load(Ordering::Acquire), 1);

    // Advance last 1ms -> wakes and completes!
    clock.advance_ms(1);
    wf_runtime.tick_now().unwrap();
    assert_eq!(agent_calls.load(Ordering::Acquire), 2);
    let done = wf_runtime.inspect_run(&run.id).unwrap();
    assert_eq!(
        done.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Done
    );

    // 2. Gate expiry + skipped: engineResult set, outcome is None, NEVER matches `*` wildcard
    let gate_timeout_yaml = r#"
id: gate-expiry-wf
on:
  manual: {}
initial: maybe_skip
states:
  maybe_skip:
    kind: gate
    when: "false"
    title: "Never"
    choices:
      - id: approve
        label: "Approve"
    on:
      "*": cancelled
    on_skipped: wait_approval
  wait_approval:
    kind: gate
    title: "Timed gate"
    timeout: 5s
    choices:
      - id: approve
        label: "Approve"
    on:
      "*": cancelled
    on_timeout: done
"#;
    wf_runtime
        .register_daemon_workflow(compile_workflow_yaml(gate_timeout_yaml).unwrap().ir)
        .unwrap();
    let (grun, _) = wf_runtime
        .trigger(
            "gate-expiry-wf",
            None,
            Map::new(),
            BTreeMap::new(),
            Value::Null,
            String::new(),
        )
        .unwrap();
    assert_eq!(
        grun.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Waiting
    );
    assert_eq!(grun.current_state, "wait_approval");
    assert_eq!(grun.attempts[0].engine_result.as_deref(), Some("skipped"));
    assert!(grun.attempts[0].outcome.is_none());

    clock.advance_ms(5_000);
    wf_runtime.tick_now().unwrap();
    let gdone = wf_runtime.inspect_run(&grun.id).unwrap();
    // Took on_timeout -> done, NOT `*` -> cancelled!
    assert_eq!(
        gdone.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Done
    );
    assert_eq!(
        gdone.attempts[1].engine_result.as_deref(),
        Some("timed_out")
    );
    assert!(gdone.attempts[1].outcome.is_none());

    // 3. Unknown external integration returns clear error semantics
    let intg_yaml = r#"
id: unknown-intg-wf
on:
  manual: {}
initial: ext
states:
  ext:
    kind: integration
    integration: slack
    step: post_message
    on:
      ok: done
"#;
    wf_runtime
        .register_daemon_workflow(compile_workflow_yaml(intg_yaml).unwrap().ir)
        .unwrap();
    let (irun, _) = wf_runtime
        .trigger(
            "unknown-intg-wf",
            None,
            Map::new(),
            BTreeMap::new(),
            Value::Null,
            String::new(),
        )
        .unwrap();
    assert_eq!(
        irun.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Failed
    );
    let reason = irun.terminal_reason.unwrap_or_default();
    assert!(
        reason.contains("slack") && reason.contains("post_message"),
        "expected clear integration error, got: {reason}"
    );
}

#[tokio::test]
async fn synchronous_publish_output_reentrancy_and_wait_workflow_chain_do_not_deadlock() {
    let home = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let wf_runtime =
        Arc::new(WorkflowRuntime::new(Arc::clone(&db), WorkflowRuntimeConfig::default()).unwrap());

    let rt_hook = Arc::downgrade(&wf_runtime);
    wf_runtime_install_nested_hook(
        &wf_runtime,
        Arc::new(move |req: IntegrationExecutionRequest| {
            // Synchronously trigger nested publish_output while inside the runtime!
            if req.integration == "nested"
                && let Some(rt) = rt_hook.upgrade()
            {
                let mut payload = Map::new();
                payload.insert("outcome".to_owned(), Value::String("ok".to_owned()));
                let _ = rt.publish_output("wf-b", "k2", payload);
            }
            IntegrationExecutionResult::Completed {
                outcome: "ok".to_owned(),
                output: None,
            }
        }),
    );

    let wf_a = r#"
id: wf-a
on:
  manual: {}
initial: wait_b
states:
  wait_b:
    kind: wait_workflow
    workflow: wf-b
    output_key: "k1"
    on:
      ok: fire_nested
  fire_nested:
    kind: integration
    integration: nested
    step: trigger
    on:
      ok: done
"#;
    let wf_c = r#"
id: wf-c
on:
  manual: {}
initial: wait_k2
states:
  wait_k2:
    kind: wait_workflow
    workflow: wf-b
    output_key: "k2"
    on:
      ok: done
"#;
    wf_runtime
        .register_daemon_workflow(compile_workflow_yaml(wf_a).unwrap().ir)
        .unwrap();
    wf_runtime
        .register_daemon_workflow(compile_workflow_yaml(wf_c).unwrap().ir)
        .unwrap();

    let (run_a, _) = wf_runtime
        .trigger(
            "wf-a",
            None,
            Map::new(),
            BTreeMap::new(),
            Value::Null,
            String::new(),
        )
        .unwrap();
    let (run_c, _) = wf_runtime
        .trigger(
            "wf-c",
            None,
            Map::new(),
            BTreeMap::new(),
            Value::Null,
            String::new(),
        )
        .unwrap();
    assert_eq!(
        run_a.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Waiting
    );
    assert_eq!(
        run_c.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Waiting
    );

    let mut payload = Map::new();
    payload.insert("outcome".to_owned(), Value::String("ok".to_owned()));
    wf_runtime.publish_output("wf-b", "k1", payload).unwrap();

    assert_eq!(
        wf_runtime.inspect_run(&run_a.id).unwrap().status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Done
    );
    assert_eq!(
        wf_runtime.inspect_run(&run_c.id).unwrap().status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Done
    );
}

fn wf_runtime_install_nested_hook(
    rt: &Arc<WorkflowRuntime>,
    handler: Arc<dyn Fn(IntegrationExecutionRequest) -> IntegrationExecutionResult + Send + Sync>,
) {
    rt.set_integration_handler(handler);
}

#[tokio::test]
async fn sleep_and_wakeable_advance_complete_run_and_cancel_closes_open_gates() {
    let home = TempDir::new().unwrap();
    let clock = ManualClock::new(50_000);
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let wf_runtime = Arc::new(
        WorkflowRuntime::new(
            db,
            WorkflowRuntimeConfig {
                parked_retry_ms: PARKED_RETRY_MS,
                scheduler_poll_interval: Duration::from_millis(15),
            },
        )
        .unwrap()
        .with_clock(Arc::new(clock.clone())),
    );
    let sleep_yaml = r#"
id: sleep-wf
on:
  manual: {}
initial: snooze
states:
  snooze:
    kind: sleep
    duration: 2s
    on:
      done: done
"#;
    let (server, state) = start_server(&home, Some(Arc::clone(&wf_runtime))).await;
    state
        .workflows
        .register_daemon_workflow(compile_workflow_yaml(sleep_yaml).unwrap().ir)
        .unwrap();

    let (run, _) = state
        .workflows
        .trigger(
            "sleep-wf",
            None,
            Map::new(),
            BTreeMap::new(),
            Value::Null,
            String::new(),
        )
        .unwrap();
    assert_eq!(
        run.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Waiting
    );

    // Advance clock and wake scheduler immediately via advance()
    clock.advance_ms(2_000);
    state.workflows.advance(&run.id).unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if state.workflows.inspect_run(&run.id).unwrap().status
                == lyrel_protocol::session::workflows::WorkflowRunStatus::Done
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("sleep workflow should wake and complete promptly");

    // Cancel flow via RPC
    let gate_yaml = r#"
id: cancel-wf
on:
  manual: {}
initial: g
states:
  g:
    kind: gate
    title: "Cancel me"
    choices:
      - id: ok
        label: "OK"
    on:
      ok: done
"#;
    state
        .workflows
        .register_daemon_workflow(compile_workflow_yaml(gate_yaml).unwrap().ir)
        .unwrap();
    let mut ws = connect_open_ws(server.local_addr(), "wf-cancel").await;
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "can-trig",
            "workflowId": "cancel-wf",
        }),
    )
    .await;
    let tr = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "can-trig").await;
    let crun_id = tr["payload"]["run"]["id"].as_str().unwrap().to_owned();

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.cancel.request",
            "requestId": "can-req",
            "runId": crun_id,
        }),
    )
    .await;
    let cr = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "can-req").await;
    assert_eq!(cr["type"], "lyrel.workflow.runs.cancel.response");
    assert_eq!(cr["payload"]["run"]["status"], "cancelled");
    assert!(
        cr["payload"]["run"]["openGates"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // runs.list filter check
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.list.request",
            "requestId": "list-can",
            "workflowId": "cancel-wf",
            "status": "cancelled",
        }),
    )
    .await;
    let lr = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "list-can").await;
    assert_eq!(lr["type"], "lyrel.workflow.runs.list.response");
    assert_eq!(lr["payload"]["runs"].as_array().unwrap().len(), 1);

    server.shutdown().await;
}

#[tokio::test]
async fn workflow_rpcs_enforce_authorization_permissions() {
    let home = TempDir::new().unwrap();
    let (server, state) = start_server(&home, None).await;
    state
        .access
        .set_policy(Some(AccessMode::Protected), Some(true))
        .expect("switch to protected mode");
    let gate_yaml = r#"
id: authz-wf
on:
  manual: {}
initial: g
states:
  g:
    kind: gate
    title: "Gate"
    choices:
      - id: approve
        label: "Approve"
    on:
      approve: done
"#;
    state
        .workflows
        .register_daemon_workflow(compile_workflow_yaml(gate_yaml).unwrap().ir)
        .unwrap();

    // Viewer: read-only preset
    let viewer_invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "viewer".to_owned(),
                permissions: PermissionPreset::Viewer.expand(),
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();
    // Automation manager: WorkspaceRead + AutomationManage
    let auto_invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "automator".to_owned(),
                permissions: vec![
                    DaemonPermission::WorkspaceRead,
                    DaemonPermission::AutomationManage,
                ],
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();
    // Zero-permission principal
    let none_invite = state
        .access
        .create_invitation(
            lyrel_daemon::access::InvitationTarget::NewAccount {
                label: "none".to_owned(),
                permissions: vec![],
            },
            chrono::Utc::now() + chrono::Duration::hours(1),
            "owner",
        )
        .unwrap();

    let mut viewer_ws = connect_device(
        server.local_addr(),
        "viewer",
        [11u8; 32],
        Some(&viewer_invite.token),
    )
    .await;
    let mut auto_ws = connect_device(
        server.local_addr(),
        "auto",
        [22u8; 32],
        Some(&auto_invite.token),
    )
    .await;
    let mut none_ws = connect_device(
        server.local_addr(),
        "none",
        [33u8; 32],
        Some(&none_invite.token),
    )
    .await;

    // Zero-permission denied even on reads
    send_session(
        &mut none_ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "n-def",
        }),
    )
    .await;
    let n_err = recv_session_matching(&mut none_ws, |m| m["payload"]["requestId"] == "n-def").await;
    assert_eq!(n_err["type"], "rpc_error");
    assert_eq!(n_err["payload"]["code"], "permission_denied");

    // Viewer allowed on reads
    send_session(
        &mut viewer_ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "v-def",
        }),
    )
    .await;
    let v_ok =
        recv_session_matching(&mut viewer_ws, |m| m["payload"]["requestId"] == "v-def").await;
    assert_eq!(v_ok["type"], "lyrel.workflow.definitions.list.response");

    // Viewer denied on trigger
    send_session(
        &mut viewer_ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "v-trig",
            "workflowId": "authz-wf",
        }),
    )
    .await;
    let v_err =
        recv_session_matching(&mut viewer_ws, |m| m["payload"]["requestId"] == "v-trig").await;
    assert_eq!(v_err["type"], "rpc_error");
    assert_eq!(v_err["payload"]["code"], "permission_denied");

    // Automator allowed on trigger, gate resolve, and cancel
    send_session(
        &mut auto_ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "a-trig",
            "workflowId": "authz-wf",
        }),
    )
    .await;
    let a_ok = recv_session_matching(&mut auto_ws, |m| m["payload"]["requestId"] == "a-trig").await;
    assert_eq!(a_ok["type"], "lyrel.workflow.runs.trigger.response");
    let run_id = a_ok["payload"]["run"]["id"].as_str().unwrap().to_owned();
    let gate_id = a_ok["payload"]["run"]["openGates"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Viewer denied on cancel and gate resolve
    send_session(
        &mut viewer_ws,
        json!({
            "type": "lyrel.workflow.runs.cancel.request",
            "requestId": "v-can",
            "runId": run_id,
        }),
    )
    .await;
    let v_can_err =
        recv_session_matching(&mut viewer_ws, |m| m["payload"]["requestId"] == "v-can").await;
    assert_eq!(v_can_err["payload"]["code"], "permission_denied");

    send_session(
        &mut viewer_ws,
        json!({
            "type": "lyrel.workflow.gate.resolve.request",
            "requestId": "v-gate",
            "gateId": gate_id,
            "choice": "approve",
        }),
    )
    .await;
    let v_gate_err =
        recv_session_matching(&mut viewer_ws, |m| m["payload"]["requestId"] == "v-gate").await;
    assert_eq!(v_gate_err["payload"]["code"], "permission_denied");

    // Automator resolves gate
    send_session(
        &mut auto_ws,
        json!({
            "type": "lyrel.workflow.gate.resolve.request",
            "requestId": "a-gate",
            "gateId": gate_id,
            "choice": "approve",
        }),
    )
    .await;
    let a_gate_ok =
        recv_session_matching(&mut auto_ws, |m| m["payload"]["requestId"] == "a-gate").await;
    assert_eq!(a_gate_ok["type"], "lyrel.workflow.gate.resolve.response");
    assert_eq!(a_gate_ok["payload"]["run"]["status"], "done");
    assert_eq!(
        lyrel_daemon::ws_transport::default_server_features().workflows,
        Some(true)
    );

    server.shutdown().await;
}

#[tokio::test]
async fn workflow_definition_create_get_edit_delete_daemon_and_project_triggers() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let (server, _state) = start_server(&home, None).await;
    let mut ws = connect_open_ws(server.local_addr(), "wf-crud").await;

    let daemon_yaml_v1 = r#"
id: daemon-crud-wf
on:
  manual: {}
initial: ask
states:
  ask:
    kind: gate
    title: "Deploy v1?"
    choices:
      - id: yes
        label: "Yes"
    on:
      yes: done
"#;
    // 1. Create daemon-persisted workflow (projectRoot: "")
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.save.request",
            "requestId": "crud-save-1",
            "projectRoot": "",
            "filename": "daemon.yaml",
            "yaml": daemon_yaml_v1,
            "overwrite": true
        }),
    )
    .await;
    let save1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-save-1").await;
    assert_eq!(save1["type"], "lyrel.workflow.definition.save.response");
    assert_eq!(save1["payload"]["definition"]["id"], "daemon-crud-wf");
    assert_eq!(save1["payload"]["definition"]["source"], "daemon");

    // 2. Get editable YAML back
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.get.request",
            "requestId": "crud-get-1",
            "workflowId": "daemon-crud-wf"
        }),
    )
    .await;
    let get1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-get-1").await;
    assert_eq!(get1["type"], "lyrel.workflow.definition.get.response");
    assert!(get1["payload"]["yaml"].as_str().unwrap().contains("Deploy v1?"));

    // 3. Edit daemon workflow (overwrite: true)
    let daemon_yaml_v2 = daemon_yaml_v1.replace("Deploy v1?", "Deploy v2?");
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.save.request",
            "requestId": "crud-save-2",
            "projectRoot": "",
            "filename": "daemon.yaml",
            "yaml": daemon_yaml_v2,
            "overwrite": true
        }),
    )
    .await;
    let save2 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-save-2").await;
    assert_eq!(save2["type"], "lyrel.workflow.definition.save.response");

    // 4. Create project trigger in .lyrel/triggers/
    let proj_yaml = r#"
id: proj-crud-wf
on:
  manual: {}
initial: ask
states:
  ask:
    kind: gate
    title: "Project gate"
    choices:
      - id: ok
        label: "OK"
    on:
      ok: done
"#;
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.save.request",
            "requestId": "crud-proj-save",
            "projectRoot": project.path().to_string_lossy(),
            "filename": "proj-crud.yml",
            "yaml": proj_yaml,
            "overwrite": true
        }),
    )
    .await;
    let psave = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-proj-save").await;
    assert_eq!(psave["type"], "lyrel.workflow.definition.save.response");
    assert!(project.path().join(".lyrel/triggers/proj-crud.yml").is_file());

    // 5. Delete both definitions and verify removal from disk + list
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.delete.request",
            "requestId": "crud-del-daemon",
            "workflowId": "daemon-crud-wf"
        }),
    )
    .await;
    let del1 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-del-daemon").await;
    assert_eq!(del1["payload"]["deleted"], true);

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.delete.request",
            "requestId": "crud-del-proj",
            "workflowId": "proj-crud-wf",
            "projectRoot": project.path().to_string_lossy()
        }),
    )
    .await;
    let del2 = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-del-proj").await;
    assert_eq!(del2["payload"]["deleted"], true);
    assert!(!project.path().join(".lyrel/triggers/proj-crud.yml").exists());

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "crud-list-after",
            "projectRoot": project.path().to_string_lossy()
        }),
    )
    .await;
    let after = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "crud-list-after").await;
    assert!(after["payload"]["definitions"].as_array().unwrap().is_empty());

    server.shutdown().await;
}

#[tokio::test]
async fn workflow_runtime_recovers_interrupted_running_runs_on_restart_and_dequeues_next() {
    let home = TempDir::new().unwrap();
    let yaml = r#"
id: restart-recovery-wf
on:
  manual: {}
subject:
  key: "{{ event.subj }}"
  on_conflict: queue
initial: work
states:
  work:
    kind: agent
    prompt: "Run task"
    on:
      ok: done
"#;

    let (run1_id, run2_id) = {
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
        // Agent handler keeps run1 in Running state (`AttemptStatus::Running`) as if daemon crashed mid-step.
        let rt = WorkflowRuntime::new(Arc::clone(&db), WorkflowRuntimeConfig::default())
            .unwrap()
            .with_agent_handler(Arc::new(|req| AgentExecutionResult::Running {
                execution_id: req.execution_id,
            }));
        rt.register_daemon_workflow(compile_workflow_yaml(yaml).unwrap().ir)
            .unwrap();
        let (r1, d1) = rt
            .trigger(
                "restart-recovery-wf",
                None,
                Map::new(),
                BTreeMap::new(),
                json!({ "subj": "same" }),
                String::new(),
            )
            .unwrap();
        assert_eq!(d1, "started");
        let (r2, d2) = rt
            .trigger(
                "restart-recovery-wf",
                None,
                Map::new(),
                BTreeMap::new(),
                json!({ "subj": "same" }),
                String::new(),
            )
            .unwrap();
        assert_eq!(d2, "queued");
        (r1.id, r2.id)
    };

    // Reopen fresh WorkflowRuntime against the same database!
    let db2 = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let rt2 = WorkflowRuntime::new(db2, WorkflowRuntimeConfig::default()).unwrap();

    let recovered1 = rt2.inspect_run(&run1_id).unwrap();
    assert_eq!(
        recovered1.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Failed
    );
    assert_eq!(
        recovered1.terminal_reason.as_deref(),
        Some("interrupted_by_restart")
    );
    assert_eq!(recovered1.attempts[0].status, "failed");
    assert_eq!(
        recovered1.attempts[0].error.as_deref(),
        Some("Interrupted by daemon restart")
    );

    // Queued run2 behind run1 must have been dequeued and started automatically!
    let dequeued2 = rt2.inspect_run(&run2_id).unwrap();
    assert_ne!(
        dequeued2.status,
        lyrel_protocol::session::workflows::WorkflowRunStatus::Queued
    );
}

#[tokio::test]
async fn managed_worktree_project_root_allowed_while_daemon_internal_dirs_still_forbidden() {
    let home = TempDir::new().unwrap();
    let (server, _state) = start_server(&home, None).await;
    let mut ws = connect_open_ws(server.local_addr(), "wf-wt").await;

    // Seed a managed worktree checkout at $LYREL_HOME/worktrees/<proj>/<wt> with a trigger file
    let worktree_dir = home.path().join("worktrees").join("proj_1").join("wt_1");
    let wt_triggers = worktree_dir.join(".lyrel").join("triggers");
    fs::create_dir_all(&wt_triggers).unwrap();
    fs::write(
        wt_triggers.join("wt-flow.yml"),
        "id: wt-flow\non:\n  manual: {}\ninitial: ask\nstates:\n  ask:\n    kind: gate\n    title: \"WT gate\"\n    choices:\n      - id: ok\n        label: \"OK\"\n    on:\n      ok: done\n",
    )
    .unwrap();

    let worktree_str = worktree_dir.to_string_lossy().into_owned();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "req-wt-list",
            "projectRoot": worktree_str
        }),
    )
    .await;
    let list_res =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "req-wt-list").await;
    assert_eq!(list_res["type"], "lyrel.workflow.definitions.list.response");
    assert!(
        list_res["payload"]["definitions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "wt-flow"),
        "managed worktree should list triggers and daemon workflows: {list_res}"
    );

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.get.request",
            "requestId": "req-wt-get",
            "workflowId": "wt-flow",
            "projectRoot": worktree_dir.to_string_lossy()
        }),
    )
    .await;
    let get_res =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "req-wt-get").await;
    assert_eq!(get_res["type"], "lyrel.workflow.definition.get.response");
    assert_eq!(get_res["payload"]["definition"]["id"], "wt-flow");

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "req-wt-trigger",
            "workflowId": "wt-flow",
            "projectRoot": worktree_dir.to_string_lossy(),
            "inputs": {},
            "subject": {}
        }),
    )
    .await;
    let trig_res =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "req-wt-trigger").await;
    assert_eq!(trig_res["type"], "lyrel.workflow.runs.trigger.response");
    assert_eq!(trig_res["payload"]["decision"], "started");

    // Daemon-internal roots & incomplete worktree prefixes must remain forbidden
    for (idx, forbidden_root) in [
        home.path().to_path_buf(),
        home.path().join("schedules"),
        home.path().join("workspaces"),
        home.path().join("worktrees"),
        home.path().join("worktrees").join("proj_1"),
    ]
    .into_iter()
    .enumerate()
    {
        fs::create_dir_all(&forbidden_root).ok();
        let req_id = format!("req-forbidden-list-{idx}");
        send_session(
            &mut ws,
            json!({
                "type": "lyrel.workflow.definitions.list.request",
                "requestId": req_id,
                "projectRoot": forbidden_root.to_string_lossy()
            }),
        )
        .await;
        let err = recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == req_id).await;
        assert_eq!(
            err["type"],
            "rpc_error",
            "expected path_forbidden for {}: {err}",
            forbidden_root.display()
        );
        assert_eq!(
            err["payload"]["code"],
            "path_forbidden",
            "expected path_forbidden for {}: {err}",
            forbidden_root.display()
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn bom_prefixed_trigger_yaml_lists_gets_and_triggers_cleanly() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let (server, _state) = start_server(&home, None).await;
    let mut ws = connect_open_ws(server.local_addr(), "wf-bom").await;

    let triggers_dir = project.path().join(".lyrel").join("triggers");
    fs::create_dir_all(&triggers_dir).unwrap();
    fs::write(
        triggers_dir.join("bom-flow.yml"),
        "\u{FEFF}id: bom-trigger-flow\non:\n  manual: {}\ninitial: ask\nstates:\n  ask:\n    kind: gate\n    title: \"BOM gate\"\n    choices:\n      - id: ok\n        label: \"OK\"\n    on:\n      ok: done\n",
    )
    .unwrap();

    let project_str = project.path().to_string_lossy().into_owned();
    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definitions.list.request",
            "requestId": "req-bom-list",
            "projectRoot": project_str
        }),
    )
    .await;
    let list_res =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "req-bom-list").await;
    assert_eq!(list_res["type"], "lyrel.workflow.definitions.list.response");
    let defs = list_res["payload"]["definitions"].as_array().unwrap();
    let found = defs
        .iter()
        .find(|d| d["id"] == "bom-trigger-flow")
        .expect("BOM-prefixed workflow should be listed");
    assert_eq!(found["valid"], true);

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.definition.get.request",
            "requestId": "req-bom-get",
            "workflowId": "bom-trigger-flow",
            "projectRoot": project.path().to_string_lossy()
        }),
    )
    .await;
    let get_res =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "req-bom-get").await;
    assert_eq!(get_res["type"], "lyrel.workflow.definition.get.response");
    let returned_yaml = get_res["payload"]["yaml"].as_str().unwrap();
    assert!(!returned_yaml.starts_with('\u{FEFF}'));
    assert!(returned_yaml.contains("id: bom-trigger-flow"));

    send_session(
        &mut ws,
        json!({
            "type": "lyrel.workflow.runs.trigger.request",
            "requestId": "req-bom-trigger",
            "workflowId": "bom-trigger-flow",
            "projectRoot": project.path().to_string_lossy(),
            "inputs": {},
            "subject": {}
        }),
    )
    .await;
    let trig_res =
        recv_session_matching(&mut ws, |m| m["payload"]["requestId"] == "req-bom-trigger").await;
    assert_eq!(trig_res["type"], "lyrel.workflow.runs.trigger.response");
    assert_eq!(trig_res["payload"]["decision"], "started");

    server.shutdown().await;
}
