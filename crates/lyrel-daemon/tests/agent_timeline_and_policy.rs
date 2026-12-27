//! Behavioral tests for `agent_types`, `agent_timeline` (both backends), `agent_queue`,
//! `provider_snapshots`, `heartbeat`, and `ToolPolicy` / `convert_legacy_options`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lyrel_daemon::agent_queue::{
    AGENT_BATCH_MAX_WINDOW, AGENT_BATCH_QUIET_WINDOW, AgentBatchWindow, AgentMessageQueueStore,
    EnqueueMessageInput, MAX_QUEUE_ITEMS_PER_AGENT, QueueError, QueueUrgency,
};
use lyrel_daemon::agent_timeline::{
    AgentTimelineBackend, ForkCursorBoundary, ITEM_BUDGET, MAX_DEPTH, MemoryTimelineBackend,
    PLUGIN_TIMELINE_DATA_MAX_BYTES, SqliteTimelineBackend, TOOL_CALL_BUDGET, TimelineAppendInput,
    TimelineCursor, TimelineFetchDirection, TimelineFetchOptions, TimelineScope,
    WHOLE_TURNS_SOFT_TARGET, derive_legacy_wire_epoch, json_serialized_bytes,
    limit_timeline_item_content, select_fork_context_rows, validate_plugin_timeline_data_size,
};
use lyrel_daemon::agent_types::{
    AgentStatus, ToolPolicy, ToolPolicyDecision, UnmatchedToolPolicy, convert_legacy_options,
};
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::heartbeat::{CreateHeartbeatInput, HeartbeatStore, UpdateHeartbeatInput};
use lyrel_daemon::mock_providers::{MOCK_PROVIDER_ID, MockProviderClient, MockSlowProviderClient};
use lyrel_daemon::provider_snapshots::{
    ProviderSnapshotManager, compute_catalog_content_hash, snapshot_cache_key,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

#[test]
fn agent_status_state_machine_transitions() {
    assert!(AgentStatus::Initializing.can_transition_to(AgentStatus::Idle));
    assert!(AgentStatus::Initializing.can_transition_to(AgentStatus::Error));
    assert!(AgentStatus::Initializing.can_transition_to(AgentStatus::Closed));
    assert!(!AgentStatus::Initializing.can_transition_to(AgentStatus::Running));
    assert!(AgentStatus::Idle.can_transition_to(AgentStatus::Running));
    assert!(AgentStatus::Running.can_transition_to(AgentStatus::Idle));
    assert!(AgentStatus::Running.can_transition_to(AgentStatus::Error));
    assert!(AgentStatus::Running.can_transition_to(AgentStatus::Closed));
    assert!(!AgentStatus::Closed.can_transition_to(AgentStatus::Running));
}

#[test]
fn tool_policy_requires_deny_message_and_subagent_never_inherits_preapproved() {
    let invalid_empty = ToolPolicy {
        preapproved: vec!["read_file".to_owned()],
        unmatched: UnmatchedToolPolicy::Deny,
        deny_message: None,
    };
    assert!(invalid_empty.validate().is_err());

    let invalid_blank = ToolPolicy {
        preapproved: vec![],
        unmatched: UnmatchedToolPolicy::Deny,
        deny_message: Some("   \t  ".to_owned()),
    };
    assert!(invalid_blank.validate().is_err());

    let valid_deny = ToolPolicy {
        preapproved: vec!["read_file".to_owned()],
        unmatched: UnmatchedToolPolicy::Deny,
        deny_message: Some("Blocked by policy.".to_owned()),
    };
    assert_eq!(
        valid_deny.evaluate("read_file").unwrap(),
        ToolPolicyDecision::Allow
    );
    assert_eq!(
        valid_deny.evaluate("shell").unwrap(),
        ToolPolicyDecision::Deny {
            message: "Blocked by policy.".to_owned()
        }
    );

    let sub = valid_deny.derive_for_subagent().unwrap();
    assert!(
        sub.preapproved.is_empty(),
        "subagent must NEVER inherit preapproved"
    );
    assert_eq!(sub.unmatched, UnmatchedToolPolicy::Deny);
    assert_eq!(
        sub.evaluate("read_file").unwrap(),
        ToolPolicyDecision::Deny {
            message: "Blocked by policy.".to_owned()
        }
    );

    // Even when parent is Allow/Ask, subagent defaults to unmatched: Deny without preapproved.
    let parent_ask = ToolPolicy {
        preapproved: vec!["shell".to_owned()],
        unmatched: UnmatchedToolPolicy::Ask,
        deny_message: None,
    };
    let sub_from_ask = parent_ask.derive_for_subagent().unwrap();
    assert!(sub_from_ask.preapproved.is_empty());
    assert_eq!(sub_from_ask.unmatched, UnmatchedToolPolicy::Deny);
    assert!(
        sub_from_ask
            .deny_message
            .as_deref()
            .is_some_and(|s| !s.is_empty())
    );
}

#[test]
fn convert_legacy_options_normalizes_codex_fast_mode() {
    let mut opts = BTreeMap::new();
    opts.insert("fast_mode".to_owned(), json!(true));
    let out = convert_legacy_options("codex", &opts).unwrap();
    assert_eq!(out.get("service_tier"), Some(&json!("fast")));
    assert!(!out.contains_key("fast_mode"));

    opts.insert("fast_mode".to_owned(), json!(false));
    assert_eq!(
        convert_legacy_options("codex", &opts)
            .unwrap()
            .get("service_tier"),
        Some(&json!("default"))
    );

    opts.insert("fast_mode".to_owned(), Value::Null);
    assert_eq!(
        convert_legacy_options("codex", &opts)
            .unwrap()
            .get("service_tier"),
        Some(&Value::Null)
    );

    // Explicit service_tier wins over legacy fast_mode.
    opts.insert("fast_mode".to_owned(), json!(true));
    opts.insert("service_tier".to_owned(), json!("default"));
    let out = convert_legacy_options("codex", &opts).unwrap();
    assert_eq!(out.get("service_tier"), Some(&json!("default")));
    assert!(!out.contains_key("fast_mode"));

    // Malformed legacy value rejected.
    let mut bad = BTreeMap::new();
    bad.insert("fast_mode".to_owned(), json!("yes"));
    assert!(convert_legacy_options("codex", &bad).is_err());

    // Non-codex providers untouched.
    assert_eq!(convert_legacy_options("mock", &opts).unwrap(), opts);
}

#[test]
fn truncation_enforces_utf8_byte_budgets_idempotently_and_handles_data_urls_arrays_and_depth() {
    // Multi-byte UTF-8 tool call > 64 KiB.
    let large_cjk = "你好世界🚀\n\"".repeat(12_000);
    let tool_item = json!({
        "type": "tool_call",
        "callId": "c1",
        "name": "read_file",
        "status": "completed",
        "output": large_cjk,
    });
    let once = limit_timeline_item_content(&tool_item);
    let twice = limit_timeline_item_content(&once);
    assert_eq!(once, twice, "truncation must be idempotent");
    let once_bytes = json_serialized_bytes(&once);
    assert!(
        once_bytes <= TOOL_CALL_BUDGET,
        "got {once_bytes} > {TOOL_CALL_BUDGET}"
    );
    assert!(once["output"].as_str().unwrap().contains("…[truncated "));

    // Regular assistant item > 256 KiB.
    let huge_text = "x".repeat(300 * 1024);
    let msg_item = json!({
        "type": "assistant_message",
        "text": huge_text,
    });
    let m1 = limit_timeline_item_content(&msg_item);
    let m2 = limit_timeline_item_content(&m1);
    assert_eq!(m1, m2);
    assert!(json_serialized_bytes(&m1) <= ITEM_BUDGET);

    // Oversized data: URL replaced whole (never partial prefix).
    let data_url = format!("data:image/png;base64,{}", "A".repeat(80 * 1024));
    let data_item = json!({
        "type": "tool_call",
        "callId": "img",
        "status": "completed",
        "output": data_url,
    });
    let d_trunc = limit_timeline_item_content(&data_item);
    let out_str = d_trunc["output"].as_str().unwrap();
    assert!(
        !out_str.starts_with("data:"),
        "partial data URL must not leak"
    );
    assert!(out_str.starts_with("…[truncated "));

    // Array tail trimming without sentinel.
    let arr: Vec<Value> = (0..500)
        .map(|i| json!(format!("item-{i:04}-{}", "z".repeat(200))))
        .collect();
    let arr_item = json!({
        "type": "tool_call",
        "callId": "arr",
        "status": "completed",
        "items": arr,
    });
    let a_trunc = limit_timeline_item_content(&arr_item);
    let kept = a_trunc["items"].as_array().unwrap();
    assert!(!kept.is_empty() && kept.len() < 500);
    assert!(
        !kept
            .last()
            .unwrap()
            .as_str()
            .unwrap()
            .contains("…[truncated"),
        "array tail trimming must not insert a sentinel element"
    );

    // Deep nesting > MAX_DEPTH (64) yields depth sentinel.
    let mut nested = json!("leaf");
    for _ in 0..(MAX_DEPTH + 10) {
        nested = json!({ "a": nested });
    }
    let deep_item = json!({
        "type": "tool_call",
        "callId": "deep",
        "status": "completed",
        "output": "y".repeat(70 * 1024),
        "deep": nested,
    });
    let deep_trunc = limit_timeline_item_content(&deep_item);
    let deep_json = serde_json::to_string(&deep_trunc).unwrap();
    assert!(deep_json.contains("…[truncated]"));
    assert!(json_serialized_bytes(&deep_trunc) <= TOOL_CALL_BUDGET);

    // Plugin data budget (64 KiB) rejected cleanly.
    let bad_plugin = json!({ "blob": "p".repeat(PLUGIN_TIMELINE_DATA_MAX_BYTES + 100) });
    assert!(validate_plugin_timeline_data_size(&bad_plugin).is_err());
    assert!(validate_plugin_timeline_data_size(&json!({ "ok": true })).is_ok());
}

fn exercise_backend_rewind_whole_turns_echo_and_child_scope(backend: &dyn AgentTimelineBackend) {
    let root = TimelineScope::root("agent_1");
    let child = TimelineScope::child("agent_1", "sub_1");

    // Append 45 complete turns (2 rows each = 90 rows) to verify wholeTurns soft target 40.
    for t in 1..=45 {
        let tid = format!("turn_{t}");
        backend
            .append(
                &root,
                TimelineAppendInput {
                    provider: "mock".to_owned(),
                    item: json!({ "type": "user_message", "text": format!("prompt {t}") }),
                    turn_id: Some(tid.clone()),
                    turn_trigger: true,
                    identity: None,
                    client_message_id: Some(format!("cmid_{t}")),
                    timestamp: "2026-12-26T00:00:00Z".to_owned(),
                },
            )
            .unwrap();
        backend
            .append(
                &root,
                TimelineAppendInput {
                    provider: "mock".to_owned(),
                    item: json!({
                        "type": "assistant_message",
                        "messageId": format!("amsg_{t}"),
                        "text": format!("reply {t}"),
                        "deliveryStatus": if t == 45 { "pending" } else { "settled" },
                    }),
                    turn_id: Some(tid),
                    turn_trigger: false,
                    identity: None,
                    client_message_id: None,
                    timestamp: "2026-12-26T00:00:01Z".to_owned(),
                },
            )
            .unwrap();
    }

    // clientMessageId foreground echo alignment.
    let found = backend.find_by_client_message_id(&root, "cmid_42").unwrap();
    assert!(found.is_some());
    assert_eq!(found.unwrap().item["text"], "prompt 42");

    // wholeTurns soft target 40 returns turns 6..=45 (80 rows) and has_older = true.
    let page = backend
        .fetch_page(
            &root,
            &TimelineFetchOptions {
                direction: TimelineFetchDirection::Tail,
                cursor: None,
                limit: None,
                whole_turns: true,
                supports_rewind_operations: true,
            },
        )
        .unwrap();
    assert_eq!(page.rows.len(), WHOLE_TURNS_SOFT_TARGET * 2);
    assert!(page.has_older);
    assert_eq!(page.rows[0].item["text"], "prompt 6");

    // Post-restart unsettled deliveries become unknown.
    let marked = backend.mark_unsettled_unknown(&root).unwrap();
    assert_eq!(marked, 1);
    let after_mark = backend
        .fetch_page(&root, &TimelineFetchOptions::default())
        .unwrap();
    assert_eq!(
        after_mark.rows.last().unwrap().item["deliveryStatus"],
        "unknown"
    );

    // Append-only Rewind NEVER deletes physical rows.
    let before_physical = backend.physical_row_count(&root).unwrap();
    assert_eq!(before_physical, 90);
    let base_epoch = backend.epoch(&root).unwrap();
    let retirement = backend.rewind(&root, 81).unwrap();
    assert_eq!(retirement.retire_from_seq, 81);
    assert_eq!(backend.physical_row_count(&root).unwrap(), before_physical);

    // Legacy client without rewind support receives a newly derived wire epoch & stale reset.
    let legacy_page = backend
        .fetch_page(
            &root,
            &TimelineFetchOptions {
                direction: TimelineFetchDirection::After,
                cursor: Some(TimelineCursor {
                    epoch: base_epoch.clone(),
                    seq: 80,
                    retirement_count: None,
                }),
                limit: Some(50),
                whole_turns: false,
                supports_rewind_operations: false,
            },
        )
        .unwrap();
    assert_eq!(legacy_page.epoch, derive_legacy_wire_epoch(&base_epoch, 1));
    assert!(legacy_page.stale_cursor);
    assert!(legacy_page.reset);

    // Child scope isolation.
    backend
        .set_child_descriptor(&child, json!({ "title": "Explorer" }), false)
        .unwrap();
    backend
        .append(
            &child,
            TimelineAppendInput {
                provider: "mock".to_owned(),
                item: json!({ "type": "assistant_message", "text": "child note" }),
                turn_id: Some("ct1".to_owned()),
                turn_trigger: false,
                identity: None,
                client_message_id: None,
                timestamp: "2026-12-26T00:00:02Z".to_owned(),
            },
        )
        .unwrap();
    let children = backend.list_child_scopes("agent_1").unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].subagent_id, "sub_1");
    assert_eq!(children[0].active_count, 1);
}

#[test]
fn memory_and_sqlite_timeline_backends_share_identical_contract() {
    let mem = MemoryTimelineBackend::new();
    exercise_backend_rewind_whole_turns_echo_and_child_scope(&mem);

    let dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&dir.path().join("lyrel.db")).unwrap());
    let sql = SqliteTimelineBackend::new(db);
    exercise_backend_rewind_whole_turns_echo_and_child_scope(&sql);
}

#[test]
fn select_fork_context_rows_drops_plugins_and_resets_cross_boundary_tool_calls() {
    let mem = MemoryTimelineBackend::new();
    let scope = TimelineScope::root("fork_src");
    let epoch = mem.epoch(&scope).unwrap();

    mem.append(
        &scope,
        TimelineAppendInput {
            provider: "mock".to_owned(),
            item: json!({ "type": "user_message", "text": "start" }),
            turn_id: Some("t1".to_owned()),
            turn_trigger: true,
            identity: None,
            client_message_id: None,
            timestamp: "2026-12-26T00:00:00Z".to_owned(),
        },
    )
    .unwrap();
    // Identity-merged tool call spanning seq 2..=5.
    mem.append(
        &scope,
        TimelineAppendInput {
            provider: "mock".to_owned(),
            item: json!({ "type": "tool_call", "callId": "tc1", "status": "running", "error": null }),
            turn_id: Some("t1".to_owned()),
            turn_trigger: false,
            identity: Some("tc1".to_owned()),
            client_message_id: None,
            timestamp: "2026-12-26T00:00:01Z".to_owned(),
        },
    )
    .unwrap();
    mem.append(
        &scope,
        TimelineAppendInput {
            provider: "mock".to_owned(),
            item: json!({ "type": "plugin", "id": "p1", "pluginId": "demo", "kind": "card", "version": 1, "data": {} }),
            turn_id: Some("t1".to_owned()),
            turn_trigger: false,
            identity: None,
            client_message_id: None,
            timestamp: "2026-12-26T00:00:02Z".to_owned(),
        },
    )
    .unwrap();
    mem.append(
        &scope,
        TimelineAppendInput {
            provider: "mock".to_owned(),
            item: json!({ "type": "assistant_message", "messageId": "m_cp", "text": "checkpoint" }),
            turn_id: Some("t1".to_owned()),
            turn_trigger: false,
            identity: None,
            client_message_id: None,
            timestamp: "2026-12-26T00:00:03Z".to_owned(),
        },
    )
    .unwrap();
    // Update tc1 after checkpoint -> failed (seq_end becomes 5 while seq_start is 2).
    mem.append(
        &scope,
        TimelineAppendInput {
            provider: "mock".to_owned(),
            item: json!({ "type": "tool_call", "callId": "tc1", "status": "failed", "error": "boom" }),
            turn_id: Some("t1".to_owned()),
            turn_trigger: false,
            identity: Some("tc1".to_owned()),
            client_message_id: None,
            timestamp: "2026-12-26T00:00:04Z".to_owned(),
        },
    )
    .unwrap();

    let rows = mem.all_rows(&scope).unwrap();

    // Epoch mismatch rejected.
    let bad = select_fork_context_rows(
        &rows,
        Some(&ForkCursorBoundary {
            timeline_epoch: epoch.clone(),
            cursor_epoch: "wrong-epoch".to_owned(),
            cursor_seq: 4,
        }),
        None,
    );
    assert!(bad.is_err());

    // Completed-turn fork at seq 4 drops plugin card & resets cross-boundary tc1 to running/null.
    let sel = select_fork_context_rows(
        &rows,
        Some(&ForkCursorBoundary {
            timeline_epoch: epoch,
            cursor_epoch: mem.epoch(&scope).unwrap(),
            cursor_seq: 4,
        }),
        None,
    )
    .unwrap();
    assert_eq!(sel.boundary_seq, Some(4));
    assert!(sel.items.iter().all(|i| i["type"] != "plugin"));
    let tc = sel.items.iter().find(|i| i["callId"] == "tc1").unwrap();
    assert_eq!(tc["status"], "running");
    assert!(tc["error"].is_null());

    // Mid-run fork (no boundary) keeps live head and still drops plugin card.
    let mid = select_fork_context_rows(&rows, None, None).unwrap();
    assert_eq!(mid.boundary_seq, None);
    assert!(mid.items.iter().all(|i| i["type"] != "plugin"));
}

#[test]
fn message_queue_enforces_cap_100_held_state_batch_window_and_restart_unknown() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&dir.path().join("lyrel.db")).unwrap());
    let store = AgentMessageQueueStore::new(db);

    for i in 0..MAX_QUEUE_ITEMS_PER_AGENT {
        store
            .enqueue(EnqueueMessageInput {
                recipient_id: "agt_q".to_owned(),
                id: Some(format!("q_{i}")),
                text: format!("msg {i}"),
                attachments: Vec::new(),
                source: None,
                urgency: if i == 0 {
                    Some(QueueUrgency::Steer)
                } else {
                    None
                },
                author: None,
            })
            .unwrap();
    }
    let overflow = store.enqueue(EnqueueMessageInput {
        recipient_id: "agt_q".to_owned(),
        id: Some("q_overflow".to_owned()),
        text: "too many".to_owned(),
        attachments: Vec::new(),
        source: None,
        urgency: None,
        author: None,
    });
    assert!(matches!(overflow, Err(QueueError::QueueFull)));

    // set_held(true) preserves all 100 items.
    store.set_held("agt_q", true).unwrap();
    let listed = store.list("agt_q").unwrap();
    assert_eq!(listed.len(), MAX_QUEUE_ITEMS_PER_AGENT);
    assert!(listed.iter().all(|m| m.held));

    // Promote moves last item to front.
    store.promote("agt_q", "q_99").unwrap();
    assert_eq!(store.list("agt_q").unwrap()[0].id, "q_99");

    // Withdraw removes one item.
    assert!(store.withdraw("agt_q", "q_50").unwrap());
    assert_eq!(store.list("agt_q").unwrap().len(), 99);

    // Post-restart dispatching items surface as unknown.
    store.mark_dispatching("agt_q", "q_99").unwrap();
    let unsettled = store.reconcile_unsettled_after_restart().unwrap();
    assert_eq!(unsettled.len(), 1);
    assert_eq!(unsettled[0].delivery_status.as_deref(), Some("unknown"));

    // Agent batching window: 2s quiet / 10s max.
    let t0 = Instant::now();
    let mut win = AgentBatchWindow::new(t0);
    assert!(!win.is_ready(t0 + Duration::from_millis(1900)));
    assert!(win.is_ready(t0 + AGENT_BATCH_QUIET_WINDOW));
    win.record(t0 + Duration::from_secs(9));
    assert!(!win.is_ready(t0 + Duration::from_millis(9900)));
    assert!(win.is_ready(t0 + AGENT_BATCH_MAX_WINDOW));
}

#[tokio::test]
async fn provider_snapshot_manager_hash_excludes_fetched_at_and_cancels_mock_slow() {
    let mgr = ProviderSnapshotManager::new(vec![
        Arc::new(MockProviderClient::new()),
        Arc::new(MockSlowProviderClient::enabled()),
    ])
    .with_timeout(Duration::from_millis(150));

    assert_eq!(snapshot_cache_key(None), "global");
    assert_eq!(snapshot_cache_key(Some("/tmp/repo")), "cwd:/tmp/repo");

    let e1 = mgr
        .refresh_provider(MOCK_PROVIDER_ID, None, CancellationToken::new())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    let e2 = mgr
        .refresh_provider(MOCK_PROVIDER_ID, None, CancellationToken::new())
        .await
        .unwrap();
    assert_ne!(e1.fetched_at, e2.fetched_at);
    assert_eq!(e1.content_hash, e2.content_hash);
    assert_eq!(
        e1.content_hash,
        compute_catalog_content_hash(e1.catalog.as_ref().unwrap())
    );

    // knownHashes triggers compact refOnly transfer.
    let compact = mgr
        .get_snapshot(
            None,
            None,
            std::slice::from_ref(&e1.content_hash),
            Some(&[MOCK_PROVIDER_ID.to_owned()]),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(compact.entries[0].ref_only);
    assert!(compact.entries[0].catalog.is_none());

    // ETag not_modified.
    let nm = mgr
        .get_snapshot(
            None,
            Some(&compact.etag),
            &[],
            Some(&[MOCK_PROVIDER_ID.to_owned()]),
            false,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(nm.not_modified);
    assert!(nm.entries.is_empty());

    // mock-slow stalls until timeout cleanly.
    let slow_res = mgr
        .refresh_provider("mock-slow", None, CancellationToken::new())
        .await
        .unwrap();
    assert!(!slow_res.available);
    assert!(
        slow_res
            .error
            .as_deref()
            .unwrap_or("")
            .contains("timed out")
    );
}

#[test]
fn heartbeat_store_crud_and_trigger_tracking() {
    let dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&dir.path().join("lyrel.db")).unwrap());
    let store = HeartbeatStore::new(db);

    let created = store
        .create(CreateHeartbeatInput {
            agent_id: "agt_hb".to_owned(),
            label: "Check CI".to_owned(),
            cron: "*/5 * * * *".to_owned(),
            prompt: "Summarize build health".to_owned(),
            enabled: true,
        })
        .unwrap();
    assert_eq!(store.list("agt_hb").unwrap().len(), 1);
    assert!(store.list("other_agent").unwrap().is_empty());

    let updated = store
        .update(
            "agt_hb",
            &created.id,
            UpdateHeartbeatInput {
                label: Some("Check nightly CI".to_owned()),
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.label, "Check nightly CI");
    assert!(!updated.enabled);

    let triggered = store.mark_triggered("agt_hb", &created.id).unwrap();
    assert_eq!(triggered.trigger_count, 1);
    assert!(triggered.last_triggered_at.is_some());

    assert!(store.delete("agt_hb", &created.id).unwrap());
    assert!(store.list("agt_hb").unwrap().is_empty());
}
