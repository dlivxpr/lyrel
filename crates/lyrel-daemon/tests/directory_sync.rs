//! Behavioral tests for Directory Sync and unified `<prefix>.sync.*` collections.

use lyrel_daemon::directory_sync::{
    BackgroundVisibility, DEFAULT_MAX_TOMBSTONES, DirectorySyncService, RECENT_SEQUENCE_LIMIT,
    SyncCollectionService, VersionedCollection,
};
use lyrel_protocol::session::sync::{SyncCursor, SyncFallbackReason, SyncResponseMode};
use serde_json::json;

#[test]
fn directory_sync_shares_startup_generation_and_isolates_visibility_suffixes() {
    let svc = DirectorySyncService::new("gen-1234".to_owned());
    assert_eq!(
        svc.generation_for(BackgroundVisibility::Exclude),
        "gen-1234"
    );
    assert_eq!(
        svc.generation_for(BackgroundVisibility::Include),
        "gen-1234:background"
    );
    assert_eq!(
        svc.generation_for(BackgroundVisibility::Workspaces),
        "gen-1234:background-workspaces"
    );

    let ws_items = vec![json!({ "id": "ws_1", "title": "Main" })];
    let snap = svc.synchronize_workspaces(
        &ws_items,
        Some("gen-1234"),
        None,
        BackgroundVisibility::Exclude,
    );
    assert_eq!(snap.sync.mode, "snapshot");
    assert_eq!(snap.sync.generation, "gen-1234");
    assert_eq!(snap.sync.head_seq, 1);

    // Passing the Exclude generation into Include scope MUST force a full snapshot.
    let cross_scope = svc.synchronize_workspaces(
        &ws_items,
        Some("gen-1234"),
        Some(1),
        BackgroundVisibility::Include,
    );
    assert_eq!(cross_scope.sync.mode, "snapshot");
    assert_eq!(
        cross_scope.sync.reason.as_deref(),
        Some("generation_changed")
    );
    assert_eq!(cross_scope.sync.generation, "gen-1234:background");

    // Passing the matching Include generation yields incremental changes (empty delta).
    let same_scope = svc.synchronize_workspaces(
        &ws_items,
        Some("gen-1234:background"),
        Some(1),
        BackgroundVisibility::Include,
    );
    assert_eq!(same_scope.sync.mode, "changes");
    assert_eq!(same_scope.sync.head_seq, 1);
    assert!(same_scope.entries.is_empty());
    assert!(same_scope.sync.removals.is_empty());
}

#[test]
fn collections_maintain_independent_monotonic_sequences() {
    let svc = DirectorySyncService::new("gen-seq".to_owned());

    let p1 = svc.synchronize_projects(&[json!({ "projectId": "prj_1" })], None, None);
    assert_eq!(p1.sync.head_seq, 1);

    let w1 = svc.synchronize_workspaces(
        &[json!({ "id": "ws_1" }), json!({ "id": "ws_2" })],
        None,
        None,
        BackgroundVisibility::Exclude,
    );
    assert_eq!(w1.sync.head_seq, 2);

    let a1 = svc.synchronize_agents(
        &[json!({ "agent": { "id": "agt_1" } })],
        None,
        None,
        BackgroundVisibility::Exclude,
    );
    assert_eq!(a1.sync.head_seq, 1);

    // Project sequence did not advance because of workspace/agent mutations.
    let p2 = svc.synchronize_projects(
        &[
            json!({ "projectId": "prj_1" }),
            json!({ "projectId": "prj_2" }),
        ],
        Some("gen-seq"),
        Some(1),
    );
    assert_eq!(p2.sync.mode, "changes");
    assert_eq!(p2.sync.head_seq, 2);
    assert_eq!(p2.projects.len(), 1);
    assert_eq!(p2.projects[0]["syncSeq"], 2);
}

#[test]
fn ring_buffer_serves_recent_deltas_and_tombstones_evict_fifo_at_5000() {
    assert_eq!(RECENT_SEQUENCE_LIMIT, 256);
    assert_eq!(DEFAULT_MAX_TOMBSTONES, 5_000);

    let mut col =
        VersionedCollection::new(|v: &serde_json::Value| v["id"].as_str().unwrap().to_owned());

    // Populate and catch up within the 256-entry ring buffer.
    for i in 0..200 {
        col.replace(json!({ "id": format!("item_{i}"), "n": i }));
    }
    let delta = col.read_after(190);
    assert_eq!(delta.mode, "changes");
    assert_eq!(delta.head_seq, 200);
    assert_eq!(delta.values.len(), 10);
    assert_eq!(delta.values[0].seq, 191);
    assert_eq!(delta.values[9].seq, 200);

    // Remove 5,001 distinct items to overflow max_tombstones = 5,000 FIFO.
    for i in 0..5_001 {
        let id = format!("dead_{i}");
        col.replace(json!({ "id": id, "n": i }));
        col.remove(&id);
    }

    // Cursor before evicted tombstone must fall back to full snapshot.
    let oldest_removed_seq = 200 + 2; // first item replace=201, remove=202
    let expired = col.read_after(oldest_removed_seq - 1);
    assert_eq!(expired.mode, "snapshot");
    assert_eq!(expired.reason.as_deref(), Some("cursor_expired"));

    // Cursor past head_seq also falls back to snapshot (cursor_expired).
    let future = col.read_after(col.head_seq() + 5);
    assert_eq!(future.mode, "snapshot");
    assert_eq!(future.reason.as_deref(), Some("cursor_expired"));

    // Recent cursor still returns incremental removals.
    let recent = col.read_after(col.head_seq() - 4);
    assert_eq!(recent.mode, "changes");
    assert_eq!(recent.removals.len(), 2);
}

#[test]
fn unified_sync_collection_produces_protocol_snapshot_and_delta_payloads() {
    let mut archive_sync = SyncCollectionService::new("ep-1".to_owned(), json!({}));
    archive_sync.replace(json!({ "id": "ws_old", "archivedAt": "2026-01-01T00:00:00.000Z" }));

    let snap = archive_sync.sync_response("req-1".to_owned(), None, None);
    assert!(snap.error.is_none());
    let meta = snap.sync.unwrap();
    assert_eq!(meta.mode, SyncResponseMode::Snapshot);
    assert_eq!(meta.reason, Some(SyncFallbackReason::NoCursor));
    assert_eq!(meta.head_seq, 1);
    assert_eq!(snap.snapshot.unwrap().items.len(), 1);

    let upd = archive_sync
        .remove_with_update("ws_old", Some("sub-1".to_owned()))
        .expect("removal emits update");
    assert_eq!(upd.prev_seq, 1);
    assert_eq!(upd.seq, 2);
    assert_eq!(upd.event.removals.len(), 1);
    assert_eq!(upd.event.removals[0].id, "ws_old");

    let delta = archive_sync.sync_response(
        "req-2".to_owned(),
        Some(SyncCursor {
            epoch: "ep-1".to_owned(),
            after_seq: 1,
        }),
        None,
    );
    let dmeta = delta.sync.unwrap();
    assert_eq!(dmeta.mode, SyncResponseMode::Changes);
    assert_eq!(dmeta.head_seq, 2);
    assert_eq!(delta.delta.unwrap().removals.len(), 1);

    let wrong_epoch = archive_sync.sync_response(
        "req-3".to_owned(),
        Some(SyncCursor {
            epoch: "ep-other".to_owned(),
            after_seq: 1,
        }),
        None,
    );
    let emeta = wrong_epoch.sync.unwrap();
    assert_eq!(emeta.mode, SyncResponseMode::Snapshot);
    assert_eq!(emeta.reason, Some(SyncFallbackReason::EpochChanged));
}
