//! Behavioral tests for 14-day Creation & Message Receipts, SHA-256-only storage,
//! batched pruning (`2000` / `5000`) protecting `in_flight`/`pending`, and `agent_request_outcome_unknown`.

use std::sync::Arc;
use std::time::Duration;

use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::receipts::{
    CODE_AGENT_REQUEST_KEY_CONFLICT, CODE_AGENT_REQUEST_OUTCOME_UNKNOWN, CREATION_PRUNE_BATCH_SIZE,
    CreationInFlight, CreationKind, CreationPhase, CreationReceiptStore, CreationSnapshot,
    MESSAGE_PRUNE_BATCH_SIZE, MessageReceiptStore, PRUNE_INTERVAL, RECEIPT_RETENTION_MS,
    SendAdmission, fingerprint_request,
};
use serde_json::json;
use tempfile::TempDir;

#[test]
fn receipt_constants_match_spec_14d_6h_2000_5000() {
    assert_eq!(RECEIPT_RETENTION_MS, 14 * 24 * 60 * 60 * 1000);
    assert_eq!(PRUNE_INTERVAL, Duration::from_secs(6 * 60 * 60));
    assert_eq!(CREATION_PRUNE_BATCH_SIZE, 2_000);
    assert_eq!(MESSAGE_PRUNE_BATCH_SIZE, 5_000);
}

#[test]
fn canonical_fingerprint_is_key_order_independent() {
    let a = fingerprint_request(&json!({ "z": 1, "a": { "d": 4, "b": 2 } }));
    let b = fingerprint_request(&json!({ "a": { "b": 2, "d": 4 }, "z": 1 }));
    assert_eq!(a, b);
    assert_eq!(a.len(), 64);
}

#[test]
fn creation_and_message_receipts_never_store_raw_prompts_or_secrets() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&tmp.path().join("lyrel.db")).unwrap());
    let creations = CreationReceiptStore::new(Arc::clone(&db));
    let messages = MessageReceiptStore::new(Arc::clone(&db));

    let secret_prompt = "TOP_SECRET_PROMPT_DO_NOT_PERSIST_98765";
    let api_key = "sk-live-SUPER-SECRET-TOKEN";

    let c_req = json!({
        "kind": "workspace",
        "prompt": secret_prompt,
        "apiKey": api_key,
    });
    creations
        .begin_or_lookup(
            CreationKind::Workspace,
            "idem-ws-1",
            &c_req,
            "ws_1",
            &["ws_1"],
            1_000,
        )
        .unwrap();

    let m_req = json!({
        "text": secret_prompt,
        "token": api_key,
    });
    let adm = messages
        .begin_send("agt_1", "msg_1", &m_req, 1_000)
        .unwrap();
    assert!(matches!(adm, SendAdmission::Proceed { .. }));

    // Verify directly against raw SQLite rows that NEITHER secret appears anywhere in either table.
    let dumped: String = db
        .read(|conn| {
            let mut text = String::new();
            let mut s1 = conn.prepare(
                "SELECT identity, kind, fingerprint, COALESCE(in_flight,''), phase, snapshot_json FROM creation_receipts",
            )?;
            let rows1 = s1.query_map([], |r| {
                Ok(format!(
                    "{}|{}|{}|{}|{}|{}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?
                ))
            })?;
            for row in rows1 {
                text.push_str(&row?);
            }
            let mut s2 = conn.prepare(
                "SELECT receipt_key, agent_id, fingerprint, state FROM message_receipts",
            )?;
            let rows2 = s2.query_map([], |r| {
                Ok(format!(
                    "{}|{}|{}|{}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?
                ))
            })?;
            for row in rows2 {
                text.push_str(&row?);
            }
            Ok(text)
        })
        .unwrap();

    assert!(
        !dumped.contains(secret_prompt),
        "raw prompt leaked into SQLite!"
    );
    assert!(!dumped.contains(api_key), "secret leaked into SQLite!");
}

#[test]
fn uncertain_in_flight_and_pending_receipts_return_unknown_and_are_never_pruned() {
    let tmp = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&tmp.path().join("lyrel.db")).unwrap());
    let creations = CreationReceiptStore::new(Arc::clone(&db));
    let messages = MessageReceiptStore::new(Arc::clone(&db));

    let t0 = 1_000_000i64;
    let after_15_days = t0 + RECEIPT_RETENTION_MS + 24 * 60 * 60 * 1000;

    // 1. Creation receipt left `in_flight` (simulating daemon crash mid-create).
    let req_inflight = json!({ "title": "wip" });
    let begun = creations
        .begin_or_lookup(
            CreationKind::Workspace,
            "idem-inflight",
            &req_inflight,
            "ws_wip",
            &["ws_wip"],
            t0,
        )
        .unwrap();
    assert!(begun.is_new());

    // 2. Creation receipt completed cleanly.
    let req_done = json!({ "title": "done" });
    let done = creations
        .begin_or_lookup(
            CreationKind::Workspace,
            "idem-done",
            &req_done,
            "ws_done",
            &["ws_done"],
            t0,
        )
        .unwrap();
    creations
        .complete(
            &done.identity,
            CreationSnapshot {
                kind: CreationKind::Workspace,
                phase: CreationPhase::Completed,
                resource_id: Some("ws_done".to_owned()),
                error_code: None,
                error_message: None,
            },
            t0,
        )
        .unwrap();

    // 3. Re-calling `in_flight` creation after restart MUST return `agent_request_outcome_unknown`.
    let retry_err = creations
        .begin_or_lookup(
            CreationKind::Workspace,
            "idem-inflight",
            &req_inflight,
            "ws_wip",
            &[],
            t0 + 10,
        )
        .expect_err("in-flight creation retry must fail with unknown outcome");
    assert_eq!(retry_err.code(), CODE_AGENT_REQUEST_OUTCOME_UNKNOWN);
    assert_eq!(retry_err.code(), "agent_request_outcome_unknown");

    // 4. Different payload with same idempotency key returns key conflict.
    let conflict = creations
        .begin_or_lookup(
            CreationKind::Workspace,
            "idem-done",
            &json!({ "title": "DIFFERENT" }),
            "ws_other",
            &[],
            t0 + 10,
        )
        .expect_err("mismatched fingerprint must conflict");
    assert_eq!(conflict.code(), CODE_AGENT_REQUEST_KEY_CONFLICT);

    // 5. Message receipt left `pending` vs `completed`.
    let msg_pending = json!({ "text": "maybe sent" });
    messages
        .begin_send("agt_1", "m_pending", &msg_pending, t0)
        .unwrap();
    let msg_err = messages
        .begin_send("agt_1", "m_pending", &msg_pending, t0 + 10)
        .expect_err("pending message retry must return unknown outcome");
    assert_eq!(msg_err.code(), CODE_AGENT_REQUEST_OUTCOME_UNKNOWN);

    let msg_done = json!({ "text": "sent" });
    let fp = match messages
        .begin_send("agt_1", "m_done", &msg_done, t0)
        .unwrap()
    {
        SendAdmission::Proceed { fingerprint } => fingerprint,
        SendAdmission::AlreadyDelivered => panic!("expected Proceed"),
    };
    messages.complete("agt_1", "m_done", &fp, t0).unwrap();
    assert!(matches!(
        messages
            .begin_send("agt_1", "m_done", &msg_done, t0 + 10)
            .unwrap(),
        SendAdmission::AlreadyDelivered
    ));

    // 6. Prune after 15 days: deletes completed rows, NEVER deletes `in_flight` or `pending`!
    let pruned_creations = creations.prune_expired(after_15_days);
    assert_eq!(pruned_creations, 1);
    assert!(creations.get_by_identity(&done.identity).unwrap().is_none());
    let still_inflight = creations.get_by_identity(&begun.identity).unwrap().unwrap();
    assert_eq!(still_inflight.in_flight, Some(CreationInFlight::Workspace));

    let pruned_messages = messages.prune_expired(after_15_days);
    assert_eq!(pruned_messages, 1);
    assert!(messages.get("agt_1", "m_done").unwrap().is_none());
    assert!(messages.get("agt_1", "m_pending").unwrap().is_some());
}
