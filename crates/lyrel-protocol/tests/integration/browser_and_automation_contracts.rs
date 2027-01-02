use lyrel_protocol::capabilities::{
    ALL_CLIENT_CAP_KEYS, ALL_SERVER_FEATURE_KEYS, BrowserAutomationHostCapability,
    ClientCapabilities, ServerFeatures,
};
use lyrel_protocol::compat_registry::COMPAT_REGISTRY;
use lyrel_protocol::extension_tags::validate_lyrel_extension_tag;
use lyrel_protocol::session::browser_automation::{
    BROWSER_AUTOMATION_COMMANDS, BROWSER_TOOL_NAMES, BrowserAutomationCommand,
    BrowserAutomationExecuteRequest, BrowserAutomationListTabsArgs, BrowserAutomationNewTabArgs,
    BrowserAutomationTabTarget, is_valid_browser_url, is_valid_element_ref, validate_browser_url,
    validate_element_ref,
};
use lyrel_protocol::session::schedules::{
    self, ScheduleCadence, ScheduleCreateRequest, ScheduleInspectResponsePayload,
    ScheduleListResponsePayload, ScheduleLogsResponsePayload, ScheduleRecord, ScheduleRunLogEntry,
    ScheduleStatus, ScheduleTarget, ScheduleUpdateRequest,
};
use lyrel_protocol::session::tunnels::{
    TunnelExposureState, TunnelStability, WorkspaceScriptTunnel,
};
use lyrel_protocol::session::workflows::{
    self, WorkflowConflictPolicy, WorkflowDefinitionSaveRequest,
    WorkflowDefinitionSaveResponsePayload, WorkflowDefinitionSource, WorkflowDefinitionSummary,
    WorkflowDefinitionsListRequest, WorkflowDefinitionsListResponsePayload, WorkflowDiagnostic,
    WorkflowDiagnosticSeverity, WorkflowGateChoice, WorkflowGateResolveRequest,
    WorkflowGateResolveResponsePayload, WorkflowGateStatus, WorkflowGateSummary,
    WorkflowRunCancelResponsePayload, WorkflowRunIdRequest, WorkflowRunInspectResponsePayload,
    WorkflowRunStatus, WorkflowRunSummary, WorkflowRunTriggerRequest,
    WorkflowRunTriggerResponsePayload, WorkflowRunUpdatePayload, WorkflowRunsListRequest,
    WorkflowRunsListResponsePayload, WorkflowStepAttemptSummary, WorkflowYamlValidateRequest,
    WorkflowYamlValidateResponsePayload, WorkflowsInbound, WorkflowsOutbound,
};
use lyrel_protocol::session::workspaces::{
    ScriptHealthState, ScriptKind, ScriptLifecycleState, ScriptStatusEntry,
    ScriptStatusUpdatePayload, WorkspaceScriptActionResponsePayload,
    WorkspaceScriptListResponsePayload, WorkspaceScriptTunnelResponsePayload,
};
use lyrel_protocol::session::{
    ALL_INBOUND_TAGS, ALL_OUTBOUND_TAGS, decode_session_inbound_json, decode_session_outbound_json,
};
use lyrel_protocol::validation::WireDecodeError;
use serde_json::json;
use std::collections::BTreeSet;

#[test]
fn browser_automation_command_and_tool_constants_match_contract() {
    assert_eq!(BROWSER_AUTOMATION_COMMANDS.len(), 22);
    let cmd_set: BTreeSet<&str> = BROWSER_AUTOMATION_COMMANDS.iter().copied().collect();
    assert_eq!(cmd_set.len(), 22, "duplicate browser command name");

    assert_eq!(BROWSER_TOOL_NAMES.len(), 23);
    let tool_set: BTreeSet<&str> = BROWSER_TOOL_NAMES.iter().copied().collect();
    assert_eq!(tool_set.len(), 23, "duplicate browser tool name");
    assert!(tool_set.contains("browser_list_hosts"));
    for cmd in BROWSER_AUTOMATION_COMMANDS {
        let expected_tool = format!("browser_{cmd}");
        assert!(
            tool_set.contains(expected_tool.as_str()),
            "missing browser tool {expected_tool}"
        );
    }

    let sample_commands = [
        BrowserAutomationCommand::ListTabs {
            args: BrowserAutomationListTabsArgs {},
        },
        BrowserAutomationCommand::NewTab {
            args: BrowserAutomationNewTabArgs {
                url: Some("https://example.test".to_owned()),
            },
        },
        BrowserAutomationCommand::Snapshot {
            args: BrowserAutomationTabTarget {
                browser_id: "tab-1".to_owned(),
            },
        },
        BrowserAutomationCommand::Click {
            args: json!({"browserId": "tab-1", "ref": "@e1"}),
        },
        BrowserAutomationCommand::Fill {
            args: json!({"browserId": "tab-1", "ref": "@e2", "value": "hi"}),
        },
        BrowserAutomationCommand::Wait {
            args: json!({"browserId": "tab-1", "text": "Ready"}),
        },
        BrowserAutomationCommand::Type {
            args: json!({"browserId": "tab-1", "text": "abc"}),
        },
        BrowserAutomationCommand::Keypress {
            args: json!({"browserId": "tab-1", "key": "Enter"}),
        },
        BrowserAutomationCommand::Navigate {
            args: json!({"browserId": "tab-1", "url": "https://example.test/next"}),
        },
        BrowserAutomationCommand::Back {
            args: BrowserAutomationTabTarget {
                browser_id: "tab-1".to_owned(),
            },
        },
        BrowserAutomationCommand::Forward {
            args: BrowserAutomationTabTarget {
                browser_id: "tab-1".to_owned(),
            },
        },
        BrowserAutomationCommand::Reload {
            args: BrowserAutomationTabTarget {
                browser_id: "tab-1".to_owned(),
            },
        },
        BrowserAutomationCommand::Screenshot {
            args: json!({"browserId": "tab-1"}),
        },
        BrowserAutomationCommand::Upload {
            args: json!({"browserId": "tab-1", "ref": "@e3", "paths": ["a.txt"]}),
        },
        BrowserAutomationCommand::Select {
            args: json!({"browserId": "tab-1", "ref": "@e4", "value": "opt"}),
        },
        BrowserAutomationCommand::Hover {
            args: json!({"browserId": "tab-1", "ref": "@e5"}),
        },
        BrowserAutomationCommand::Drag {
            args: json!({"browserId": "tab-1", "from": "@e6", "to": "@e7"}),
        },
        BrowserAutomationCommand::Logs {
            args: json!({"browserId": "tab-1"}),
        },
        BrowserAutomationCommand::Evaluate {
            args: json!({"browserId": "tab-1", "script": "document.title"}),
        },
        BrowserAutomationCommand::Scroll {
            args: json!({"browserId": "tab-1", "deltaY": 200}),
        },
        BrowserAutomationCommand::Resize {
            args: json!({"browserId": "tab-1", "width": 1280, "height": 720}),
        },
        BrowserAutomationCommand::CloseTab {
            args: BrowserAutomationTabTarget {
                browser_id: "tab-1".to_owned(),
            },
        },
    ];
    let matched: BTreeSet<&str> = sample_commands
        .iter()
        .map(BrowserAutomationCommand::name)
        .collect();
    assert_eq!(matched, cmd_set);
}

#[test]
fn browser_url_and_element_ref_validators_enforce_boundaries() {
    for valid in [
        "http://localhost:3000",
        "http://127.0.0.1:8080/health?ok=1",
        "https://example.test/path#frag",
        "HTTPS://[::1]:8443/app",
        "http://[::1]:8080",
        "http://user:pass@example.com:8080/ok",
    ] {
        assert!(is_valid_browser_url(valid), "expected valid url: {valid}");
        assert!(validate_browser_url(valid).is_ok());
    }

    for invalid in [
        "",
        "example.test",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,<h1>x</h1>",
        "chrome://settings",
        "http://",
        "https:///missing-host",
        "http://@",
        "http://user:pass@",
        "http://user:pass@:8080",
        "http://[]",
        "http://[::1",
        "http://example.test/with space",
        "https://example.test/\nnewline",
    ] {
        assert!(
            !is_valid_browser_url(invalid),
            "expected invalid url: {invalid}"
        );
        assert!(validate_browser_url(invalid).is_err());
    }

    for valid in ["@e0", "@e1", "@e42", "@e12345"] {
        assert!(is_valid_element_ref(valid), "expected valid ref: {valid}");
        assert!(validate_element_ref(valid).is_ok());
    }

    for invalid in ["", "@e", "e1", "@1", "@E1", "@e1a", "@e-1", " @e1", "@e1\n"] {
        assert!(
            !is_valid_element_ref(invalid),
            "expected invalid ref: {invalid}"
        );
        assert!(validate_element_ref(invalid).is_err());
    }
}

#[test]
fn browser_host_capability_and_reverse_rpc_strict_roundtrip() {
    assert!(ALL_CLIENT_CAP_KEYS.contains(&"browser_host"));

    let caps: ClientCapabilities = serde_json::from_value(json!({
        "browser_host": {
            "supportedCommands": BROWSER_AUTOMATION_COMMANDS,
            "label": "Lyrel Desktop",
            "instanceId": "inst-1"
        }
    }))
    .unwrap();
    let bh: &BrowserAutomationHostCapability = caps.browser_host.as_ref().unwrap();
    assert_eq!(bh.host_kind, "browser host");
    assert_eq!(bh.supported_commands.len(), 22);
    assert_eq!(bh.label.as_deref(), Some("Lyrel Desktop"));
    assert_eq!(bh.instance_id.as_deref(), Some("inst-1"));

    let caps_json = serde_json::to_value(&caps).unwrap();
    let caps_roundtrip: ClientCapabilities = serde_json::from_value(caps_json).unwrap();
    assert_eq!(caps_roundtrip, caps);

    // Reverse RPC request round-trip through stage-2 outbound decoder.
    let exec_req = BrowserAutomationExecuteRequest {
        kind: "browser.automation.execute.request".to_owned(),
        subscription_id: Some("sub-br-1".to_owned()),
        request_id: "req-br-exec-42".to_owned(),
        agent_id: Some("agt-1".to_owned()),
        cwd: Some("/repo".to_owned()),
        workspace_id: Some("wks-1".to_owned()),
        command: BrowserAutomationCommand::NewTab {
            args: BrowserAutomationNewTabArgs {
                url: Some("https://example.test".to_owned()),
            },
        },
    };
    let raw = serde_json::to_string(&exec_req).unwrap();
    let decoded = decode_session_outbound_json(&raw).unwrap();
    assert_eq!(decoded.wire_type(), "browser.automation.execute.request");
    assert_eq!(serde_json::to_string(&decoded).unwrap(), raw);

    // Strict rejection on all 4 allowlisted structs.
    for bad in [
        r#"{"type":"browser.automation.execute.request","requestId":"r1","command":{"command":"list_tabs","args":{}},"extra":true}"#,
        r#"{"type":"browser.automation.execute.request","requestId":"r1","command":{"command":"list_tabs","args":{"extra":1}}}"#,
        r#"{"type":"browser.automation.execute.request","requestId":"r1","command":{"command":"new_tab","args":{"url":"https://example.test","extra":1}}}"#,
        r#"{"type":"browser.automation.execute.request","requestId":"r1","command":{"command":"snapshot","args":{"browserId":"t1","extra":1}}}"#,
    ] {
        let err = decode_session_outbound_json(bad).unwrap_err();
        assert!(
            matches!(err, WireDecodeError::Malformed { .. }),
            "raw={bad} err={err:?}"
        );
    }

    // Host register accepts forward-compatible extra fields (not deny_unknown_fields).
    let reg = decode_session_inbound_json(
        r#"{"type":"browser.host.register.request","requestId":"r1","hostKind":"desktop","supportedCommands":["list_tabs"],"futureFlag":true}"#,
    )
    .unwrap();
    assert_eq!(reg.wire_type(), "browser.host.register.request");
}

#[test]
fn workspaces_script_service_health_and_tunnel_dtos_roundtrip() {
    // server_info.features supports workspaceScriptManagement and workspaceScriptTunnels.
    assert!(ALL_SERVER_FEATURE_KEYS.contains(&"workspaceScriptManagement"));
    assert!(ALL_SERVER_FEATURE_KEYS.contains(&"workspaceScriptTunnels"));
    let features: ServerFeatures = serde_json::from_value(json!({
        "workspaceScriptManagement": true,
        "workspaceScriptTunnels": true
    }))
    .unwrap();
    assert_eq!(features.workspace_script_management, Some(true));
    assert_eq!(features.workspace_script_tunnels, Some(true));
    let feat_json = serde_json::to_value(&features).unwrap();
    assert_eq!(feat_json["workspaceScriptManagement"], true);
    assert_eq!(feat_json["workspaceScriptTunnels"], true);

    // Golden Paseo script_status_update payload decodes cleanly with minimal fields.
    let minimal: ScriptStatusUpdatePayload = serde_json::from_value(json!({
        "workspaceId": "wks_1",
        "scripts": [
            { "name": "dev", "status": "running" }
        ]
    }))
    .unwrap();
    assert_eq!(minimal.workspace_id, "wks_1");
    assert_eq!(minimal.scripts.len(), 1);
    assert_eq!(minimal.scripts[0].name, "dev");
    assert_eq!(minimal.scripts[0].status, ScriptLifecycleState::Running);
    assert_eq!(minimal.scripts[0].kind, None);
    assert_eq!(minimal.scripts[0].health, None);
    assert_eq!(minimal.scripts[0].tunnel, None);

    // Full service entry with health state and tunnel round-trips losslessly.
    let full_entry = ScriptStatusEntry {
        name: "api".to_owned(),
        kind: Some(ScriptKind::Service),
        status: ScriptLifecycleState::Running,
        command: Some("cargo run".to_owned()),
        port: Some(4123),
        pid: Some(9876),
        health: Some(ScriptHealthState::Healthy),
        health_detail: Some("tcp ready".to_owned()),
        exit_code: None,
        error: None,
        started_at: Some("2026-12-27T10:00:00Z".to_owned()),
        updated_at: Some("2026-12-27T10:00:05Z".to_owned()),
        tunnel: Some(WorkspaceScriptTunnel {
            exposure_id: "exp-1".to_owned(),
            provider_id: "cloudflared".to_owned(),
            state: TunnelExposureState::Ready,
            url: Some("https://api.trycloudflare.com".to_owned()),
            stability: Some(TunnelStability::Ephemeral),
            detail: None,
            error: None,
        }),
    };
    let list_resp = WorkspaceScriptListResponsePayload {
        request_id: "req-s-1".to_owned(),
        workspace_id: "wks_1".to_owned(),
        scripts: vec![full_entry.clone()],
    };
    let list_json = serde_json::to_value(&list_resp).unwrap();
    assert_eq!(list_json["scripts"][0]["type"], "service");
    assert_eq!(list_json["scripts"][0]["health"], "healthy");
    assert_eq!(list_json["scripts"][0]["tunnel"]["exposureId"], "exp-1");
    let list_back: WorkspaceScriptListResponsePayload = serde_json::from_value(list_json).unwrap();
    assert_eq!(list_back, list_resp);

    // All 3 health states round-trip.
    for (raw, expected) in [
        ("\"pending\"", ScriptHealthState::Pending),
        ("\"healthy\"", ScriptHealthState::Healthy),
        ("\"unhealthy\"", ScriptHealthState::Unhealthy),
    ] {
        let parsed: ScriptHealthState = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
    }

    // Unknown fields ignored; malformed health enum rejected.
    let forward: ScriptStatusEntry = serde_json::from_value(json!({
        "name": "worker",
        "status": "stopped",
        "futureField": 123
    }))
    .unwrap();
    assert_eq!(forward.status, ScriptLifecycleState::Stopped);
    assert!(
        serde_json::from_value::<ScriptStatusEntry>(json!({
            "name": "worker",
            "status": "running",
            "health": "broken"
        }))
        .is_err()
    );

    // Action & tunnel response DTOs round-trip.
    let action_resp = WorkspaceScriptActionResponsePayload {
        request_id: "req-s-2".to_owned(),
        workspace_id: "wks_1".to_owned(),
        script_name: "api".to_owned(),
        ok: true,
        script: Some(full_entry.clone()),
        terminal_id: Some("term-9".to_owned()),
        error: None,
    };
    let action_json = serde_json::to_value(&action_resp).unwrap();
    assert_eq!(
        serde_json::from_value::<WorkspaceScriptActionResponsePayload>(action_json).unwrap(),
        action_resp
    );

    let tunnel_resp = WorkspaceScriptTunnelResponsePayload {
        request_id: "req-s-3".to_owned(),
        workspace_id: "wks_1".to_owned(),
        script_name: "api".to_owned(),
        ok: true,
        tunnel: full_entry.tunnel,
        error: None,
    };
    let tunnel_json = serde_json::to_value(&tunnel_resp).unwrap();
    assert_eq!(
        serde_json::from_value::<WorkspaceScriptTunnelResponsePayload>(tunnel_json).unwrap(),
        tunnel_resp
    );

    // Stage-2 session dispatch round-trip for all 6 script/tunnel requests & 7 outbound tags.
    for req_json in [
        r#"{"type":"start_workspace_script_request","workspaceId":"w1","scriptName":"dev","requestId":"r1"}"#,
        r#"{"type":"workspace.script.list.request","workspaceId":"w1","requestId":"r2"}"#,
        r#"{"type":"workspace.script.start.request","workspaceId":"w1","scriptName":"api","requestId":"r3"}"#,
        r#"{"type":"workspace.script.stop.request","workspaceId":"w1","scriptName":"api","requestId":"r4"}"#,
        r#"{"type":"workspace.script.tunnel.open.request","workspaceId":"w1","scriptName":"api","providerId":"cloudflared","requestId":"r5"}"#,
        r#"{"type":"workspace.script.tunnel.close.request","workspaceId":"w1","scriptName":"api","requestId":"r6"}"#,
    ] {
        let msg = decode_session_inbound_json(req_json).unwrap();
        let reencoded = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            decode_session_inbound_json(&reencoded).unwrap().wire_type(),
            msg.wire_type()
        );
    }

    for out_json in [
        r#"{"type":"start_workspace_script_response","payload":{"requestId":"r1","workspaceId":"w1","scriptName":"dev","ok":true}}"#,
        r#"{"type":"workspace.script.list.response","payload":{"requestId":"r2","workspaceId":"w1","scripts":[]}}"#,
        r#"{"type":"workspace.script.start.response","payload":{"requestId":"r3","workspaceId":"w1","scriptName":"api","ok":true}}"#,
        r#"{"type":"workspace.script.stop.response","payload":{"requestId":"r4","workspaceId":"w1","scriptName":"api","ok":true}}"#,
        r#"{"type":"workspace.script.tunnel.open.response","payload":{"requestId":"r5","workspaceId":"w1","scriptName":"api","ok":true}}"#,
        r#"{"type":"workspace.script.tunnel.close.response","payload":{"requestId":"r6","workspaceId":"w1","scriptName":"api","ok":true}}"#,
        r#"{"type":"script_status_update","payload":{"workspaceId":"w1","scripts":[{"name":"api","status":"running","health":"pending"}]}}"#,
    ] {
        let msg = decode_session_outbound_json(out_json).unwrap();
        let reencoded = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            decode_session_outbound_json(&reencoded)
                .unwrap()
                .wire_type(),
            msg.wire_type()
        );
    }
}

#[test]
fn schedule_9_in_9_out_cadence_and_compat_roundtrip() {
    let sched_in: Vec<&str> = schedules::INBOUND_TAGS
        .iter()
        .copied()
        .filter(|t| t.starts_with("schedule/"))
        .collect();
    let sched_out: Vec<&str> = schedules::OUTBOUND_TAGS
        .iter()
        .copied()
        .filter(|t| t.starts_with("schedule/"))
        .collect();
    assert_eq!(sched_in.len(), 9);
    assert_eq!(sched_out.len(), 9);

    // Verify COMPAT(scheduleEveryMs) expiry window stays 2027-01-17.
    let compat_entry = COMPAT_REGISTRY
        .iter()
        .find(|e| e.marker == "scheduleEveryMs")
        .expect("missing COMPAT(scheduleEveryMs)");
    assert_eq!(compat_entry.remove_after, "2027-01-17");

    // Typed cadence round-trip: cron, once, and legacy everyMs.
    let cron: ScheduleCadence =
        serde_json::from_value(json!({"kind":"cron","expression":"0 9 * * 1-5","timezone":"UTC"}))
            .unwrap();
    assert!(!cron.is_legacy_every_ms());
    assert!(cron.validate().is_ok());
    assert_eq!(
        serde_json::from_value::<ScheduleCadence>(serde_json::to_value(&cron).unwrap()).unwrap(),
        cron
    );

    let once: ScheduleCadence =
        serde_json::from_value(json!({"kind":"once","runAt":"2027-01-01T00:00:00Z"})).unwrap();
    assert!(!once.is_legacy_every_ms());
    assert!(once.validate().is_ok());
    assert_eq!(
        serde_json::from_value::<ScheduleCadence>(serde_json::to_value(&once).unwrap()).unwrap(),
        once
    );

    let legacy_every: ScheduleCadence =
        serde_json::from_value(json!({"kind":"every_ms","everyMs":60_000})).unwrap();
    assert!(legacy_every.is_legacy_every_ms());
    assert!(legacy_every.validate().is_ok());
    assert_eq!(
        serde_json::from_value::<ScheduleCadence>(serde_json::to_value(&legacy_every).unwrap())
            .unwrap(),
        legacy_every
    );

    // Invalid cadences rejected.
    assert!(
        ScheduleCadence::Cron {
            expression: "   ".to_owned(),
            timezone: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        ScheduleCadence::Once {
            run_at: String::new(),
        }
        .validate()
        .is_err()
    );
    assert!(ScheduleCadence::EveryMs { every_ms: 0 }.validate().is_err());

    // Create & update requests parse cadence and archiveOnFinish cleanly.
    let create: ScheduleCreateRequest = serde_json::from_value(json!({
        "requestId": "req-sch-1",
        "prompt": "Run checks",
        "name": "Morning Check",
        "cadence": {"kind": "every_ms", "everyMs": 300_000},
        "target": {"kind": "existing_agent", "agentId": "agt-1"},
        "maxRuns": 5,
        "expiresAt": "2027-01-15T00:00:00Z",
        "archiveOnFinish": true
    }))
    .unwrap();
    assert_eq!(create.parse_cadence().unwrap(), legacy_every_ms(300_000));
    assert_eq!(create.archive_on_finish, Some(true));
    let create_json = serde_json::to_value(&create).unwrap();
    assert_eq!(create_json["archiveOnFinish"], true);

    let create_default: ScheduleCreateRequest = serde_json::from_value(json!({
        "requestId": "req-sch-1b",
        "prompt": "Run checks",
        "cadence": {"kind": "cron", "expression": "0 9 * * *"},
        "target": {"kind": "existing_agent", "agentId": "agt-1"}
    }))
    .unwrap();
    assert_eq!(create_default.archive_on_finish, None);
    assert!(
        serde_json::to_value(&create_default)
            .unwrap()
            .get("archiveOnFinish")
            .is_none()
    );

    let update: ScheduleUpdateRequest = serde_json::from_value(json!({
        "requestId": "req-sch-2",
        "scheduleId": "a1b2c3d4",
        "cadence": {"kind": "cron", "expression": "*/15 * * * *", "timezone": "Asia/Shanghai"},
        "archiveOnFinish": false
    }))
    .unwrap();
    assert!(matches!(
        update.parse_cadence().unwrap(),
        Some(ScheduleCadence::Cron { .. })
    ));
    assert_eq!(update.archive_on_finish, Some(false));
    assert_eq!(
        serde_json::to_value(&update).unwrap()["archiveOnFinish"],
        false
    );

    // All 9 inbound and 9 outbound schedule/* tags round-trip through dispatcher.
    for raw in [
        r#"{"type":"schedule/create","requestId":"r1","prompt":"hi","cadence":{"kind":"cron","expression":"0 * * * *"},"target":{"kind":"new_agent","cwd":"/repo"}}"#,
        r#"{"type":"schedule/list","requestId":"r2"}"#,
        r#"{"type":"schedule/inspect","requestId":"r3","scheduleId":"deadbeef"}"#,
        r#"{"type":"schedule/logs","requestId":"r4","scheduleId":"deadbeef"}"#,
        r#"{"type":"schedule/pause","requestId":"r5","scheduleId":"deadbeef"}"#,
        r#"{"type":"schedule/resume","requestId":"r6","scheduleId":"deadbeef"}"#,
        r#"{"type":"schedule/delete","requestId":"r7","scheduleId":"deadbeef"}"#,
        r#"{"type":"schedule/run-once","requestId":"r8","scheduleId":"deadbeef"}"#,
        r#"{"type":"schedule/update","requestId":"r9","scheduleId":"deadbeef","maxRuns":3}"#,
    ] {
        let msg = decode_session_inbound_json(raw).unwrap();
        let re = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            decode_session_inbound_json(&re).unwrap().wire_type(),
            msg.wire_type()
        );
    }
    for tag in &sched_out {
        let raw = format!(r#"{{"type":"{tag}","payload":{{"requestId":"r1"}}}}"#);
        let msg = decode_session_outbound_json(&raw).unwrap();
        assert_eq!(msg.wire_type(), *tag);
    }

    // Schedule record, log, and response payload DTOs round-trip.
    let record = ScheduleRecord {
        id: "a1b2c3d4".to_owned(),
        name: Some("Morning Check".to_owned()),
        prompt: "Run checks".to_owned(),
        cadence: cron,
        target: ScheduleTarget::ExistingAgent {
            agent_id: "agt-1".to_owned(),
        },
        status: ScheduleStatus::Active,
        run_count: 1,
        max_runs: Some(10),
        expires_at: None,
        archive_on_finish: Some(true),
        next_run_at: Some("2026-12-28T09:00:00Z".to_owned()),
        last_run_at: Some("2026-12-27T09:00:00Z".to_owned()),
        last_error: None,
    };
    let list_payload = ScheduleListResponsePayload {
        request_id: "r2".to_owned(),
        schedules: vec![record.clone()],
    };
    let inspect_payload = ScheduleInspectResponsePayload {
        request_id: "r3".to_owned(),
        schedule: record,
    };
    let logs_payload = ScheduleLogsResponsePayload {
        request_id: "r4".to_owned(),
        schedule_id: "a1b2c3d4".to_owned(),
        logs: vec![ScheduleRunLogEntry {
            run_id: "run-1".to_owned(),
            status: "succeeded".to_owned(),
            started_at: "2026-12-27T09:00:00Z".to_owned(),
            finished_at: Some("2026-12-27T09:00:12Z".to_owned()),
            agent_id: Some("agt-1".to_owned()),
            error: None,
        }],
    };
    assert_eq!(
        serde_json::from_value::<ScheduleListResponsePayload>(
            serde_json::to_value(&list_payload).unwrap()
        )
        .unwrap(),
        list_payload
    );
    assert_eq!(
        serde_json::from_value::<ScheduleInspectResponsePayload>(
            serde_json::to_value(&inspect_payload).unwrap()
        )
        .unwrap(),
        inspect_payload
    );
    assert_eq!(
        serde_json::from_value::<ScheduleLogsResponsePayload>(
            serde_json::to_value(&logs_payload).unwrap()
        )
        .unwrap(),
        logs_payload
    );
}

fn legacy_every_ms(ms: u64) -> ScheduleCadence {
    ScheduleCadence::EveryMs { every_ms: ms }
}

#[test]
fn lyrel_workflow_extension_tags_and_dtos_roundtrip_without_affecting_paseo_parity() {
    assert_eq!(workflows::INBOUND_TAGS.len(), 8);
    assert_eq!(workflows::OUTBOUND_TAGS.len(), 9);

    // Every lyrel.workflow.* tag passes validate_lyrel_extension_tag and stays out of Paseo 288/322 sets.
    assert_eq!(ALL_INBOUND_TAGS.len(), 288);
    assert_eq!(ALL_OUTBOUND_TAGS.len(), 322);
    for &tag in workflows::INBOUND_TAGS {
        assert!(
            validate_lyrel_extension_tag(tag).is_ok(),
            "invalid inbound tag: {tag}"
        );
        assert!(
            !ALL_INBOUND_TAGS.contains(&tag),
            "extension tag leaked into Paseo ALL_INBOUND_TAGS: {tag}"
        );
    }
    for &tag in workflows::OUTBOUND_TAGS {
        assert!(
            validate_lyrel_extension_tag(tag).is_ok(),
            "invalid outbound tag: {tag}"
        );
        assert!(
            !ALL_OUTBOUND_TAGS.contains(&tag),
            "extension tag leaked into Paseo ALL_OUTBOUND_TAGS: {tag}"
        );
    }

    // All 8 inbound messages round-trip through workflows::decode_inbound.
    let inbound_cases = [
        WorkflowsInbound::DefinitionsListRequest(WorkflowDefinitionsListRequest {
            request_id: "wf-1".to_owned(),
            project_root: Some("/repo".to_owned()),
        }),
        WorkflowsInbound::DefinitionSaveRequest(WorkflowDefinitionSaveRequest {
            request_id: "wf-1b".to_owned(),
            project_root: "/repo".to_owned(),
            filename: "demo.yaml".to_owned(),
            yaml: "id: demo\n".to_owned(),
            overwrite: true,
        }),
        WorkflowsInbound::YamlValidateRequest(WorkflowYamlValidateRequest {
            request_id: "wf-2".to_owned(),
            yaml: "id: demo\n".to_owned(),
            source_path: Some(".lyrel/triggers/demo.yaml".to_owned()),
        }),
        WorkflowsInbound::RunsListRequest(WorkflowRunsListRequest {
            request_id: "wf-3".to_owned(),
            workflow_id: Some("demo".to_owned()),
            status: Some(WorkflowRunStatus::Waiting),
            limit: Some(50),
        }),
        WorkflowsInbound::RunsInspectRequest(WorkflowRunIdRequest {
            request_id: "wf-4".to_owned(),
            run_id: "run-42".to_owned(),
        }),
        WorkflowsInbound::RunsTriggerRequest(WorkflowRunTriggerRequest {
            request_id: "wf-5".to_owned(),
            workflow_id: "demo".to_owned(),
            subject_key: Some("pr:12".to_owned()),
            subject_data: Some(json!({"number": 12})),
            inputs: Some(json!({"branch": "main"})),
            event_payload: None,
            event_prompt: Some("Review PR 12".to_owned()),
        }),
        WorkflowsInbound::RunsCancelRequest(WorkflowRunIdRequest {
            request_id: "wf-6".to_owned(),
            run_id: "run-42".to_owned(),
        }),
        WorkflowsInbound::GateResolveRequest(WorkflowGateResolveRequest {
            request_id: "wf-7".to_owned(),
            gate_id: "gate-9".to_owned(),
            choice: "approve".to_owned(),
            note: Some("Looks good".to_owned()),
            actor: Some("owner".to_owned()),
        }),
    ];
    for (msg, expected_tag) in inbound_cases.iter().zip(workflows::INBOUND_TAGS.iter()) {
        assert_eq!(msg.wire_type(), *expected_tag);
        let raw = serde_json::to_string(msg).unwrap();
        let decoded = workflows::decode_inbound(expected_tag, &raw)
            .unwrap()
            .expect("expected decoded workflow inbound");
        assert_eq!(decoded, *msg);
    }

    // Forward-compatible extra fields ignored on inbound requests.
    let extra_raw = r#"{"type":"lyrel.workflow.definitions.list.request","requestId":"wf-x","futureField":true}"#;
    assert!(
        workflows::decode_inbound("lyrel.workflow.definitions.list.request", extra_raw)
            .unwrap()
            .is_some()
    );

    // Non-matching tag returns Ok(None); malformed known tag returns Err(Malformed).
    assert!(
        workflows::decode_inbound(
            "fetch_workspaces_request",
            r#"{"type":"fetch_workspaces_request"}"#
        )
        .unwrap()
        .is_none()
    );
    let err = workflows::decode_inbound(
        "lyrel.workflow.gate.resolve.request",
        r#"{"type":"lyrel.workflow.gate.resolve.request","requestId":"r1"}"#,
    )
    .unwrap_err();
    assert!(matches!(err, WireDecodeError::Malformed { .. }));

    // Shared DTO fixtures.
    let def_summary = WorkflowDefinitionSummary {
        id: "demo".to_owned(),
        name: Some("Demo Workflow".to_owned()),
        source: WorkflowDefinitionSource::LyrelTriggers,
        source_path: Some(".lyrel/triggers/demo.yaml".to_owned()),
        on_conflict: Some(WorkflowConflictPolicy::Queue),
        valid: true,
        diagnostics: vec![WorkflowDiagnostic {
            severity: WorkflowDiagnosticSeverity::Warning,
            code: "unused_input".to_owned(),
            path: "inputs.extra".to_owned(),
            line: Some(3),
            column: Some(1),
            message: "unused".to_owned(),
        }],
    };
    let gate_summary = WorkflowGateSummary {
        id: "gate-9".to_owned(),
        run_id: "run-42".to_owned(),
        workflow_id: "demo".to_owned(),
        step_id: "approve_deploy".to_owned(),
        title: "Deploy to prod?".to_owned(),
        summary: Some("All checks passed".to_owned()),
        recommended: Some("approve".to_owned()),
        choices: vec![
            WorkflowGateChoice {
                id: "approve".to_owned(),
                label: "Approve".to_owned(),
            },
            WorkflowGateChoice {
                id: "reject".to_owned(),
                label: "Reject".to_owned(),
            },
        ],
        status: WorkflowGateStatus::Open,
        choice: None,
        note: None,
        actor: None,
        opened_at_ms: 1_700_000_000_000,
        expires_at_ms: Some(1_700_000_300_000),
        resolved_at_ms: None,
    };
    let run_summary = WorkflowRunSummary {
        id: "run-42".to_owned(),
        workflow_id: "demo".to_owned(),
        status: WorkflowRunStatus::Waiting,
        current_state: "approve_deploy".to_owned(),
        subject_key: Some("pr:12".to_owned()),
        terminal_reason: None,
        attempts: vec![WorkflowStepAttemptSummary {
            id: "att-1".to_owned(),
            step_id: "approve_deploy".to_owned(),
            attempt: 1,
            status: "waiting".to_owned(),
            outcome: None,
            engine_result: None,
            error: None,
            started_at_ms: 1_700_000_000_000,
            ended_at_ms: None,
        }],
        open_gates: vec![gate_summary.clone()],
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_001_000,
    };

    // All 9 outbound messages round-trip through workflows::decode_outbound.
    let outbound_cases = [
        WorkflowsOutbound::DefinitionsListResponse {
            payload: WorkflowDefinitionsListResponsePayload {
                request_id: "wf-1".to_owned(),
                definitions: vec![def_summary.clone()],
            },
        },
        WorkflowsOutbound::DefinitionSaveResponse {
            payload: WorkflowDefinitionSaveResponsePayload {
                request_id: "wf-1b".to_owned(),
                definition: def_summary,
            },
        },
        WorkflowsOutbound::YamlValidateResponse {
            payload: WorkflowYamlValidateResponsePayload {
                request_id: "wf-2".to_owned(),
                valid: true,
                workflow_id: Some("demo".to_owned()),
                diagnostics: vec![],
            },
        },
        WorkflowsOutbound::RunsListResponse {
            payload: WorkflowRunsListResponsePayload {
                request_id: "wf-3".to_owned(),
                runs: vec![run_summary.clone()],
            },
        },
        WorkflowsOutbound::RunsInspectResponse {
            payload: WorkflowRunInspectResponsePayload {
                request_id: "wf-4".to_owned(),
                run: run_summary.clone(),
            },
        },
        WorkflowsOutbound::RunsTriggerResponse {
            payload: WorkflowRunTriggerResponsePayload {
                request_id: "wf-5".to_owned(),
                accepted: true,
                decision: "started".to_owned(),
                run: Some(run_summary.clone()),
            },
        },
        WorkflowsOutbound::RunsCancelResponse {
            payload: WorkflowRunCancelResponsePayload {
                request_id: "wf-6".to_owned(),
                run: run_summary.clone(),
            },
        },
        WorkflowsOutbound::GateResolveResponse {
            payload: Box::new(WorkflowGateResolveResponsePayload {
                request_id: "wf-7".to_owned(),
                gate: WorkflowGateSummary {
                    status: WorkflowGateStatus::Resolved,
                    choice: Some("approve".to_owned()),
                    resolved_at_ms: Some(1_700_000_010_000),
                    ..gate_summary
                },
                run: run_summary.clone(),
            }),
        },
        WorkflowsOutbound::RunUpdate {
            payload: WorkflowRunUpdatePayload { run: run_summary },
        },
    ];
    for (msg, expected_tag) in outbound_cases.iter().zip(workflows::OUTBOUND_TAGS.iter()) {
        assert_eq!(msg.wire_type(), *expected_tag);
        let raw = serde_json::to_string(msg).unwrap();
        let decoded = workflows::decode_outbound(expected_tag, &raw)
            .unwrap()
            .expect("expected decoded workflow outbound");
        assert_eq!(decoded, *msg);
    }

    // Invalid run status enum rejected cleanly.
    let bad_status = workflows::decode_inbound(
        "lyrel.workflow.runs.list.request",
        r#"{"type":"lyrel.workflow.runs.list.request","requestId":"wf-bad","status":"bogus"}"#,
    )
    .unwrap_err();
    assert!(matches!(bad_status, WireDecodeError::Malformed { .. }));
}
