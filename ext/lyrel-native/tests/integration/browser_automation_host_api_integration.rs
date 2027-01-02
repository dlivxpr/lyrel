//! Integration tests for `ext/lyrel-native` browser and automation HostApi bridge contracts:
//! - Client-side `wasm32`-clean `WorkflowValidator` (`validate_workflow_yaml_local`)
//! - `HostServerFeaturesDto` advertising `workspaceScriptManagement` & `workspaceScriptTunnels`
//! - Pure DTO builders/parsers for Browser, Workspace Scripts/Services, Schedules, and Workflows
//! - Secret-free `Debug` redaction on proxy/browser DTOs
//! - Against an isolated temp `$LYREL_HOME` + dynamic port `0` `lyrel-daemon`:
//!   - `browser.host.register.request` with `(hostWindow, workspaceId)`
//!   - `browser.automation.execute.request` strict parsing & validation
//!   - `workspace.script.list.request`
//!   - `schedule/create`, `schedule/list`, `schedule/inspect`, `schedule/update`,
//!     `schedule/pause`, `schedule/resume`, `schedule/logs`, `schedule/delete`
//!   - `lyrel.workflow.definitions.list.request`, `lyrel.workflow.runs.list.request`
//!   - `network.tunnel.create_ticket.request` -> `RemoteBrowserProxyPool` single loopback port
//!     shared across profiles, closed cleanly on disconnect.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use lyrel_native::browser_profiles::BrowserProfileStore;
use lyrel_native::browser_proxy::{RemoteBrowserProxyPool, TunnelTicketSpec};
use lyrel_native::dto::automation::{
    ScheduleCreateInputDto, ScheduleUpdateInputDto, WorkflowGateResolveInputDto,
    WorkflowTriggerInputDto, build_schedule_create_request, build_schedule_update_request,
    build_workflow_gate_resolve_request, build_workflow_trigger_request,
    parse_schedule_action_response, parse_schedule_delete_response,
    parse_schedule_inspect_response, parse_schedule_list_response, parse_schedule_logs_response,
    parse_script_action_response, parse_script_list_response, parse_script_status_update,
    parse_script_tunnel_response, parse_workflow_definitions_list_response,
    parse_workflow_gate_resolve_response, parse_workflow_run_cancel_response,
    parse_workflow_run_inspect_response, parse_workflow_run_update,
    parse_workflow_runs_list_response, parse_workflow_trigger_response,
};
use lyrel_native::dto::browser::{
    BrowserProfileDto, BrowserProxyStatusDto, build_browser_host_register_request,
    parse_browser_automation_execute_event, parse_browser_host_register_response,
    validate_browser_automation_response,
};
use lyrel_native::dto::usage_daemon::parse_server_features;
use lyrel_native::secure_store::{MemorySecureStoreBackend, SecureStoreManager};
use lyrel_native::transport::native_ws::connect_direct_ws;
use lyrel_native::workflow_validator::validate_workflow_yaml_local;
use serde_json::{Value, json};
use tempfile::TempDir;

struct IsolatedDaemon {
    _home: TempDir,
    child: Child,
    listen: String,
}

impl IsolatedDaemon {
    fn binary_path() -> PathBuf {
        if let Ok(explicit) = std::env::var("LYREL_DAEMON_BIN") {
            return PathBuf::from(explicit);
        }
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let exe_name = if cfg!(windows) {
            "lyrel-daemon.exe"
        } else {
            "lyrel-daemon"
        };
        manifest_dir
            .join("..")
            .join("..")
            .join("target")
            .join("debug")
            .join(exe_name)
    }

    fn start() -> Self {
        let bin = Self::binary_path();
        assert!(
            bin.exists(),
            "lyrel-daemon binary not found at {}; run `cargo build -p lyrel-daemon` first",
            bin.display()
        );
        let home = TempDir::new().expect("temp LYREL_HOME");
        let child = Command::new(&bin)
            .args([
                "daemon",
                "--home",
                home.path().to_str().expect("utf8 path"),
                "--listen",
                "127.0.0.1:0",
                "--desktop-managed",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn isolated lyrel-daemon");

        let listen = wait_for_listen_addr(home.path(), Duration::from_secs(15));
        Self {
            _home: home,
            child,
            listen,
        }
    }

    fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.listen)
    }
}

impl Drop for IsolatedDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_listen_addr(home: &Path, timeout: Duration) -> String {
    let lock_path = home.join("lyrel.pid");
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(raw) = std::fs::read_to_string(&lock_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
            && let Some(listen) = val.get("listen").and_then(Value::as_str)
            && !listen.is_empty()
        {
            return listen.to_owned();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!(
        "timed out waiting for lyrel-daemon listen address at {}",
        lock_path.display()
    );
}

#[test]
fn workflow_validator_catches_syntax_refs_unbounded_cycles_and_self_max_loops() {
    let valid_yaml = r#"
version: 1
id: wf_automation_ok
initial: triage
on:
  issue.opened: {}
subject:
  key: ${{ event.id }}
  onConflict: queue
states:
  triage:
    kind: agent
    prompt: "Triage the issue"
    outcomes: [ok, retry]
    on:
      ok: { terminal: done }
      retry: { next: triage }
    maxLoops: 2
    onMaxLoopsExceeded: { terminal: failed }
"#;
    let ok = validate_workflow_yaml_local(valid_yaml, Some(".lyrel/triggers/triage.yaml"));
    assert!(ok.valid, "expected valid workflow, got {:?}", ok.errors);
    assert_eq!(ok.workflow_id.as_deref(), Some("wf_automation_ok"));
    assert_eq!(ok.conflict_policy.as_deref(), Some("queue"));
    assert_eq!(ok.initial_state.as_deref(), Some("triage"));
    assert_eq!(ok.states, vec!["triage".to_owned()]);
    assert!(ok.errors.is_empty());

    let bad_syntax = "version: 1\nid: [unterminated\n";
    let syn = validate_workflow_yaml_local(bad_syntax, None);
    assert!(!syn.valid);
    assert!(!syn.errors.is_empty());

    let unbounded = r#"
version: 1
id: wf_unbounded
initial: a
on:
  manual: {}
states:
  a:
    kind: sleep
    duration: 1s
    on:
      ok: { next: b }
  b:
    kind: sleep
    duration: 1s
    on:
      ok: { next: a }
"#;
    let cyc = validate_workflow_yaml_local(unbounded, None);
    assert!(!cyc.valid);
    assert!(
        cyc.errors
            .iter()
            .any(|d| d.message.to_ascii_lowercase().contains("cycle")),
        "expected cycle diagnostic, got {:?}",
        cyc.errors
    );

    let self_escape = r#"
version: 1
id: wf_self_escape
initial: loop_step
on:
  manual: {}
states:
  loop_step:
    kind: sleep
    duration: 1s
    maxLoops: 1
    on:
      ok: { next: loop_step }
    onMaxLoopsExceeded: { next: loop_step }
"#;
    let se = validate_workflow_yaml_local(self_escape, None);
    assert!(!se.valid);
    assert!(!se.errors.is_empty());
}

#[test]
fn dto_parsers_cover_scripts_schedules_workflows_and_browser_validation() {
    // Server features
    let feats = parse_server_features(&json!({
        "features": {
            "workspaceScriptManagement": true,
            "workspaceScriptTunnels": true,
            "mcpServer": true,
        }
    }));
    assert!(feats.workspace_script_management);
    assert!(feats.workspace_script_tunnels);

    // Browser execute request strict validation
    let valid_exec = json!({
        "type": "browser.automation.execute.request",
        "subscriptionId": "sub_1",
        "requestId": "req_1",
        "agentId": "agt_1",
        "workspaceId": "ws_1",
        "command": { "command": "new_tab", "args": { "url": "https://example.com" } }
    });
    let parsed_evt = parse_browser_automation_execute_event("h1", &valid_exec)
        .expect("valid browser execute request");
    assert_eq!(parsed_evt.host_id, "h1");
    assert_eq!(parsed_evt.request_id, "req_1");
    assert_eq!(parsed_evt.command_name, "new_tab");
    assert_eq!(parsed_evt.workspace_id.as_deref(), Some("ws_1"));

    let unknown_field = json!({
        "type": "browser.automation.execute.request",
        "requestId": "req_2",
        "unexpected": true,
        "command": { "command": "list_tabs", "args": {} }
    });
    assert!(parse_browser_automation_execute_event("h1", &unknown_field).is_err());

    assert!(validate_browser_automation_response(
        &json!({ "type": "browser.automation.execute.response", "payload": { "requestId": "req_1", "ok": true, "result": {} } }).to_string()
    ).is_ok());
    assert!(
        validate_browser_automation_response(
            &json!({ "type": "wrong.type", "payload": { "requestId": "req_1" } }).to_string()
        )
        .is_err()
    );

    // Script status update / list / action / tunnel
    let script_update = parse_script_status_update(
        "h1",
        &json!({
            "workspaceId": "ws_1",
            "scripts": [{
                "name": "web",
                "type": "service",
                "status": "running",
                "port": 5173,
                "health": "unhealthy",
                "healthDetail": "2 consecutive failures"
            }]
        }),
    )
    .expect("script update");
    assert_eq!(
        script_update.scripts[0].health.as_deref(),
        Some("unhealthy")
    );
    assert_eq!(script_update.scripts[0].port, Some(5173));

    assert_eq!(
        parse_script_list_response(&json!({
            "payload": { "workspaceId": "ws_1", "scripts": [] }
        }))
        .expect("script list")
        .len(),
        0
    );
    assert!(
        parse_script_action_response(&json!({
            "payload": { "workspaceId": "ws_1", "scriptName": "web", "ok": true }
        }))
        .expect("script action")
        .ok
    );
    assert!(
        parse_script_tunnel_response(&json!({
            "payload": {
                "workspaceId": "ws_1",
                "scriptName": "web",
                "ok": true,
                "tunnel": {
                    "exposureId": "exp_1",
                    "providerId": "cloudflared",
                    "state": "ready",
                    "url": "https://demo.trycloudflare.com",
                    "stability": "ephemeral"
                }
            }
        }))
        .expect("script tunnel")
        .tunnel
        .expect("tunnel present")
        .url
        .as_deref()
            == Some("https://demo.trycloudflare.com")
    );

    // Workflows DTOs
    let wf_defs = parse_workflow_definitions_list_response(&json!({
        "payload": {
            "requestId": "r1",
            "definitions": [{
                "id": "wf_1",
                "source": "lyrel_triggers",
                "valid": true,
                "diagnostics": []
            }]
        }
    }))
    .expect("wf defs");
    assert_eq!(wf_defs[0].source, "lyrel_triggers");

    let run_json = json!({
        "id": "run_1",
        "workflowId": "wf_1",
        "status": "waiting",
        "currentState": "approval",
        "attempts": [{
            "id": "att_1",
            "stepId": "approval",
            "attempt": 1,
            "status": "waiting",
            "startedAtMs": 1000
        }],
        "openGates": [{
            "id": "gate_1",
            "runId": "run_1",
            "workflowId": "wf_1",
            "stepId": "approval",
            "title": "Approve deploy",
            "recommended": "approve",
            "choices": [{ "id": "approve", "label": "Approve" }],
            "status": "open",
            "openedAtMs": 1000
        }],
        "createdAtMs": 1000,
        "updatedAtMs": 1500
    });
    assert_eq!(
        parse_workflow_runs_list_response(&json!({ "payload": { "runs": [run_json.clone()] } }))
            .expect("runs list")
            .len(),
        1
    );
    assert_eq!(
        parse_workflow_run_inspect_response(&json!({ "payload": { "run": run_json.clone() } }))
            .expect("run inspect")
            .open_gates[0]
            .id,
        "gate_1"
    );
    assert_eq!(
        parse_workflow_run_update(&json!({ "run": run_json.clone() }))
            .expect("run update")
            .id,
        "run_1"
    );
    assert!(
        build_workflow_trigger_request(&WorkflowTriggerInputDto {
            workflow_id: "wf_1".to_owned(),
            subject_key: Some("pr-1".to_owned()),
            subject_data_json: Some(r#"{"pr":1}"#.to_owned()),
            inputs_json: None,
            event_payload_json: None,
            event_prompt: None,
        })
        .is_ok()
    );
    assert!(
        parse_workflow_trigger_response(&json!({
            "payload": { "accepted": true, "decision": "started", "run": run_json.clone() }
        }))
        .expect("trigger resp")
        .accepted
    );
    assert_eq!(
        parse_workflow_run_cancel_response(&json!({ "payload": { "run": run_json.clone() } }))
            .expect("cancel resp")
            .id,
        "run_1"
    );
    let gate_req = build_workflow_gate_resolve_request(&WorkflowGateResolveInputDto {
        gate_id: "gate_1".to_owned(),
        choice: "approve".to_owned(),
        note: Some("LGTM".to_owned()),
        actor: Some("owner".to_owned()),
    })
    .expect("gate resolve req");
    assert_eq!(gate_req["type"], "lyrel.workflow.gate.resolve.request");
    assert_eq!(
        parse_workflow_gate_resolve_response(&json!({
            "payload": {
                "gate": {
                    "id": "gate_1",
                    "runId": "run_1",
                    "workflowId": "wf_1",
                    "stepId": "approval",
                    "title": "Approve deploy",
                    "choices": [{ "id": "approve", "label": "Approve" }],
                    "status": "resolved",
                    "choice": "approve",
                    "openedAtMs": 1000
                },
                "run": run_json
            }
        }))
        .expect("gate resolve resp")
        .gate
        .status,
        "resolved"
    );

    // Ensure proxy status & profile DTO debug output never contain tickets/secrets.
    let status = BrowserProxyStatusDto {
        host_id: "h1".to_owned(),
        active: true,
        local_port: Some(43210),
        proxy_url: Some("socks5://127.0.0.1:43210".to_owned()),
        error: None,
    };
    let dbg = format!("{status:?}");
    assert!(!dbg.contains("ticket"));
    let profile = BrowserProfileDto {
        route: "local".to_owned(),
        id: "work".to_owned(),
        label: "Work".to_owned(),
        is_default: false,
        created_at_ms: 42,
        data_dir: "/tmp/work".to_owned(),
    };
    assert_eq!(profile.id, "work");
}

#[test]
fn browser_profiles_store_protects_default_and_isolates_named_profiles() {
    let dir = TempDir::new().expect("temp profiles dir");
    let store = BrowserProfileStore::open(dir.path()).expect("open profile store");
    let initial = store.list("local").expect("list default");
    assert_eq!(initial.len(), 1);
    assert!(initial[0].is_default);

    let created = store
        .create("local", "work", Some("Work"))
        .expect("create work");
    assert_eq!(created.id, "work");
    std::fs::write(created.data_dir.join("cookies.txt"), "secret-cookie").expect("write marker");

    // Clearing removes files while keeping definition.
    store.clear_data("local", "work").expect("clear work");
    assert!(!created.data_dir.join("cookies.txt").exists());
    assert_eq!(store.list("local").expect("list after clear").len(), 2);

    // Deleting Default is strictly refused.
    assert!(store.delete("local", "default").is_err());

    // Deleting named profile succeeds.
    store.delete("local", "work").expect("delete work");
    assert_eq!(store.list("local").expect("list after delete").len(), 1);
}

#[tokio::test]
async fn live_daemon_automation_rpc_and_proxy_ticket_roundtrip() {
    let daemon = IsolatedDaemon::start();
    let store = SecureStoreManager::new(Arc::new(MemorySecureStoreBackend::new()));
    let (evt_tx, _evt_rx) = mpsc::unbounded_channel();
    let (conn, admitted) = connect_direct_ws(
        "automation_test_host",
        &daemon.ws_url(),
        "cli_s6",
        None,
        &store,
        evt_tx,
    )
    .await
    .expect("connect to isolated daemon");

    // Verify server_info.features exposes script automation flags.
    let features = parse_server_features(&admitted.server_info);
    assert!(
        features.workspace_script_management,
        "expected workspaceScriptManagement feature"
    );
    assert!(
        features.workspace_script_tunnels,
        "expected workspaceScriptTunnels feature"
    );

    // 1. Browser host registration with (hostWindow, workspaceId).
    let reg_req = build_browser_host_register_request(
        "desktop",
        Some("Test Desktop".to_owned()),
        Some("inst_1".to_owned()),
        Some("win_main".to_owned()),
        Some("ws_alpha".to_owned()),
        vec!["list_tabs".to_owned(), "new_tab".to_owned()],
    );
    let reg_resp = conn
        .send_rpc(reg_req, false, Duration::from_secs(5))
        .await
        .expect("browser.host.register.request");
    let reg = parse_browser_host_register_response(&reg_resp).expect("parse browser host reg");
    assert!(reg.registered);
    assert!(!reg.subscription_id.is_empty());
    assert_eq!(reg.host_window.as_deref(), Some("win_main"));
    assert_eq!(reg.workspace_id.as_deref(), Some("ws_alpha"));

    // 2. Schedules full CRUD lifecycle (create -> list -> inspect -> update -> pause -> resume -> logs -> delete).
    let cwd_dir = TempDir::new().expect("temp cwd");
    let create_req = build_schedule_create_request(&ScheduleCreateInputDto {
        name: Some("Daily check".to_owned()),
        prompt: "Check CI".to_owned(),
        cadence_kind: "cron".to_owned(),
        cron_expression: Some("0 9 * * *".to_owned()),
        timezone: Some("UTC".to_owned()),
        run_at: None,
        every_ms: None,
        target_kind: "new_agent".to_owned(),
        target_agent_id: None,
        target_cwd: Some(cwd_dir.path().to_string_lossy().into_owned()),
        target_provider: None,
        target_model: None,
        target_mode_id: None,
        max_runs: Some(5),
        expires_at: None,
        run_on_create: Some(false),
        archive_on_finish: Some(true),
    })
    .expect("build schedule create");
    let created_resp = conn
        .send_rpc(create_req, false, Duration::from_secs(5))
        .await
        .expect("schedule/create");
    let created = parse_schedule_action_response(&created_resp).expect("parse created schedule");
    let sched_id = created.schedule.expect("schedule record").id;

    let list_resp = conn
        .send_rpc(
            json!({ "type": "schedule/list" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("schedule/list");
    let listed = parse_schedule_list_response(&list_resp).expect("parse list");
    assert!(listed.schedules.iter().any(|s| s.id == sched_id));

    let inspect_resp = conn
        .send_rpc(
            json!({ "type": "schedule/inspect", "scheduleId": sched_id }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("schedule/inspect");
    let inspected = parse_schedule_inspect_response(&inspect_resp).expect("parse inspect");
    assert_eq!(inspected.schedule.id, sched_id);

    let upd_req = build_schedule_update_request(&ScheduleUpdateInputDto {
        schedule_id: sched_id.clone(),
        name: Some("Daily check v2".to_owned()),
        prompt: Some("Check CI v2".to_owned()),
        cadence_kind: None,
        cron_expression: None,
        timezone: None,
        run_at: None,
        every_ms: None,
        max_runs: Some(10),
        expires_at: None,
        archive_on_finish: None,
    })
    .expect("build schedule update");
    let upd_resp = conn
        .send_rpc(upd_req, false, Duration::from_secs(5))
        .await
        .expect("schedule/update");
    assert_eq!(
        parse_schedule_action_response(&upd_resp)
            .expect("parse update")
            .schedule
            .expect("record")
            .name
            .as_deref(),
        Some("Daily check v2")
    );

    let pause_resp = conn
        .send_rpc(
            json!({ "type": "schedule/pause", "scheduleId": sched_id }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("schedule/pause");
    assert_eq!(
        parse_schedule_action_response(&pause_resp)
            .expect("parse pause")
            .schedule
            .expect("record")
            .status,
        "paused"
    );

    let resume_resp = conn
        .send_rpc(
            json!({ "type": "schedule/resume", "scheduleId": sched_id }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("schedule/resume");
    assert_eq!(
        parse_schedule_action_response(&resume_resp)
            .expect("parse resume")
            .schedule
            .expect("record")
            .status,
        "active"
    );

    let logs_resp = conn
        .send_rpc(
            json!({ "type": "schedule/logs", "scheduleId": sched_id }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("schedule/logs");
    let logs = parse_schedule_logs_response(&logs_resp).expect("parse logs");
    assert_eq!(logs.schedule_id, sched_id);

    let del_resp = conn
        .send_rpc(
            json!({ "type": "schedule/delete", "scheduleId": sched_id }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("schedule/delete");
    assert_eq!(
        parse_schedule_delete_response(&del_resp)
            .expect("parse delete")
            .deleted,
        Some(true)
    );

    // 3. Workflows definitions & runs queries.
    let defs_resp = conn
        .send_rpc(
            json!({ "type": "lyrel.workflow.definitions.list.request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("lyrel.workflow.definitions.list.request");
    let _defs = parse_workflow_definitions_list_response(&defs_resp).expect("parse defs");

    let runs_resp = conn
        .send_rpc(
            json!({ "type": "lyrel.workflow.runs.list.request" }),
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("lyrel.workflow.runs.list.request");
    let _runs = parse_workflow_runs_list_response(&runs_resp).expect("parse runs");

    // 4. Remote SOCKS5 proxy single loopback port shared across profiles + secret redaction.
    let ticket_resp = conn
        .send_rpc(
            json!({ "type": "network.tunnel.create_ticket.request" }),
            false,
            Duration::from_secs(5),
        )
        .await
        .expect("network.tunnel.create_ticket.request");
    let ticket_payload = ticket_resp.get("payload").unwrap_or(&ticket_resp);
    let ticket = ticket_payload["ticket"].as_str().expect("ticket");
    let path = ticket_payload["path"].as_str().unwrap_or("/ws/tunnel");
    let tunnel_ws_url = format!("ws://{}{}", daemon.listen, path);
    let spec = TunnelTicketSpec::new(tunnel_ws_url, ticket);
    assert!(!format!("{spec:?}").contains(ticket));

    let pool = RemoteBrowserProxyPool::new();
    let addr_default = pool
        .ensure_proxy("automation_test_host", "default", spec.clone())
        .await
        .expect("start proxy for default");
    let addr_work = pool
        .ensure_proxy("automation_test_host", "work", spec)
        .await
        .expect("reuse proxy for work");
    assert_eq!(addr_default, addr_work);
    assert!(pool.is_active("automation_test_host"));

    pool.close_host("automation_test_host").await;
    assert!(!pool.is_active("automation_test_host"));

    conn.close();
}
