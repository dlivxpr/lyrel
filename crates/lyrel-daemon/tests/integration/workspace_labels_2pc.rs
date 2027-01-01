//! Behavioral tests for `workspace-labels` independent sequence journal (`256`) and 2PC recovery.

use std::fs;
use std::sync::Arc;

use lyrel_daemon::atomic_fs::write_json_atomic;
use lyrel_daemon::database::DaemonDatabase;
use lyrel_daemon::workspace_labels::{
    CODE_WORKSPACE_LABEL_STORAGE_UNCERTAIN, LABEL_JOURNAL_LIMIT, WorkspaceLabelDefinition,
    WorkspaceLabelSequence, WorkspaceLabelStore, WorkspaceLabelTransaction, WorkspaceLabelTxPhase,
    labels_file_path, labels_transaction_path,
};
use lyrel_daemon::workspaces::{WorkspaceLabelState, WorkspaceRegistry};
use tempfile::TempDir;

#[test]
fn label_sequence_keeps_256_journal_coalesces_create_remove_and_tracks_renames() {
    assert_eq!(LABEL_JOURNAL_LIMIT, 256);

    let seq = WorkspaceLabelSequence::new("lbl-gen-1".to_owned(), LABEL_JOURNAL_LIMIT);
    let snap = vec![WorkspaceLabelDefinition {
        name: "bug".to_owned(),
        color: "red".to_owned(),
    }];

    // Initial sync returns snapshot.
    let s0 = seq.synchronize(&snap, None, None);
    assert_eq!(s0.mode, "snapshot");
    assert_eq!(s0.generation, "lbl-gen-1");
    assert_eq!(s0.head_seq, 0);

    // Label created and deleted inside the same catch-up window disappears cleanly.
    seq.publish_upsert(
        WorkspaceLabelDefinition {
            name: "temp".to_owned(),
            color: "blue".to_owned(),
        },
        None,
    );
    seq.publish_remove("temp");
    let after_temp = seq.synchronize(&snap, Some("lbl-gen-1"), Some(0));
    assert_eq!(after_temp.mode, "changes");
    assert!(after_temp.labels.is_empty());
    assert!(after_temp.removals.is_empty());
    assert_eq!(after_temp.head_seq, 2);

    // Existing label renamed emits removal of previousName + upsert of new name.
    seq.publish_upsert(
        WorkspaceLabelDefinition {
            name: "defect".to_owned(),
            color: "red".to_owned(),
        },
        Some("bug".to_owned()),
    );
    let after_rename = seq.synchronize(&[], Some("lbl-gen-1"), Some(2));
    assert_eq!(after_rename.mode, "changes");
    assert_eq!(after_rename.labels.len(), 1);
    assert_eq!(after_rename.labels[0].name, "defect");
    assert_eq!(after_rename.removals.len(), 1);
    assert_eq!(after_rename.removals[0].name, "bug");

    // Overflowing the 256-entry journal forces a full snapshot for stale cursors.
    for i in 0..260 {
        seq.publish_upsert(
            WorkspaceLabelDefinition {
                name: format!("l_{i}"),
                color: "gray".to_owned(),
            },
            None,
        );
    }
    let stale = seq.synchronize(&snap, Some("lbl-gen-1"), Some(2));
    assert_eq!(stale.mode, "snapshot");
    assert_eq!(stale.labels, snap);
}

#[test]
fn two_phase_commit_happy_path_assigns_renames_and_deletes_labels() {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let workspaces = Arc::new(WorkspaceRegistry::new(Arc::clone(&db)));
    let ws = workspaces
        .create_directory_workspace(None, dir.path(), Some("Labeled".to_owned()), false, false)
        .unwrap();

    let store = WorkspaceLabelStore::new(home.path().to_path_buf(), Arc::clone(&workspaces));
    store.initialize_and_recover().unwrap();

    // Assign creates label definition + assigns workspace.
    store
        .set_assignment(&ws.workspace_id, "Urgent", true)
        .unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
    assert_eq!(
        workspaces.get(&ws.workspace_id).unwrap().unwrap().labels,
        Some(vec!["Urgent".to_owned()])
    );
    // Transaction file must be cleaned up after commit.
    assert!(!labels_transaction_path(home.path()).exists());

    // Rename & recolor propagates to workspace assignments.
    store
        .update_label(
            "Urgent",
            Some("Critical".to_owned()),
            Some("red".to_owned()),
        )
        .unwrap();
    let labels = store.list().unwrap();
    assert_eq!(labels[0].name, "Critical");
    assert_eq!(labels[0].color, "red");
    assert_eq!(
        workspaces.get(&ws.workspace_id).unwrap().unwrap().labels,
        Some(vec!["Critical".to_owned()])
    );

    // Inspect delete reports affected workspace count; delete removes from both stores.
    assert_eq!(store.inspect_delete("Critical").unwrap(), 1);
    store.delete_label("Critical").unwrap();
    assert!(store.list().unwrap().is_empty());
    assert!(
        workspaces
            .get(&ws.workspace_id)
            .unwrap()
            .unwrap()
            .labels
            .is_none()
    );
}

#[test]
fn startup_recovery_rolls_back_prepared_tx_and_cleans_committed_tx_without_replaying_stale_after_images()
 {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let workspaces = Arc::new(WorkspaceRegistry::new(Arc::clone(&db)));
    let ws = workspaces
        .create_directory_workspace(None, dir.path(), Some("Recover".to_owned()), false, false)
        .unwrap();

    // Scenario A: crash left a `prepared` tx after partially updating labels & workspace.
    let before_label = WorkspaceLabelDefinition {
        name: "alpha".to_owned(),
        color: "blue".to_owned(),
    };
    let after_label = WorkspaceLabelDefinition {
        name: "beta".to_owned(),
        color: "green".to_owned(),
    };
    write_json_atomic(&labels_file_path(home.path()), &vec![after_label.clone()]).unwrap();
    workspaces
        .apply_label_states_tx(&[WorkspaceLabelState {
            workspace_id: ws.workspace_id.clone(),
            labels: Some(vec!["beta".to_owned()]),
            updated_at: "2026-12-26T02:00:00.000Z".to_owned(),
        }])
        .unwrap();
    write_json_atomic(
        &labels_transaction_path(home.path()),
        &WorkspaceLabelTransaction {
            phase: WorkspaceLabelTxPhase::Prepared,
            before_labels: vec![before_label.clone()],
            after_labels: vec![after_label.clone()],
            before_workspaces: vec![WorkspaceLabelState {
                workspace_id: ws.workspace_id.clone(),
                labels: Some(vec!["alpha".to_owned()]),
                updated_at: "2026-12-26T01:00:00.000Z".to_owned(),
            }],
            after_workspaces: vec![WorkspaceLabelState {
                workspace_id: ws.workspace_id.clone(),
                labels: Some(vec!["beta".to_owned()]),
                updated_at: "2026-12-26T02:00:00.000Z".to_owned(),
            }],
        },
    )
    .unwrap();

    let store_a = WorkspaceLabelStore::new(home.path().to_path_buf(), Arc::clone(&workspaces));
    store_a.initialize_and_recover().unwrap();
    assert_eq!(store_a.list().unwrap(), vec![before_label.clone()]);
    assert_eq!(
        workspaces.get(&ws.workspace_id).unwrap().unwrap().labels,
        Some(vec!["alpha".to_owned()])
    );
    assert!(!labels_transaction_path(home.path()).exists());

    // Scenario B: crash left a `committed` tx marker AFTER both files were durable and a newer
    // workspace mutation already changed labels to `["gamma"]`. Recovery MUST NOT replay stale `beta`.
    workspaces
        .apply_label_states_tx(&[WorkspaceLabelState {
            workspace_id: ws.workspace_id.clone(),
            labels: Some(vec!["gamma".to_owned()]),
            updated_at: "2026-12-26T03:00:00.000Z".to_owned(),
        }])
        .unwrap();
    write_json_atomic(
        &labels_file_path(home.path()),
        &vec![WorkspaceLabelDefinition {
            name: "gamma".to_owned(),
            color: "purple".to_owned(),
        }],
    )
    .unwrap();
    write_json_atomic(
        &labels_transaction_path(home.path()),
        &WorkspaceLabelTransaction {
            phase: WorkspaceLabelTxPhase::Committed,
            before_labels: vec![before_label],
            after_labels: vec![after_label],
            before_workspaces: vec![],
            after_workspaces: vec![WorkspaceLabelState {
                workspace_id: ws.workspace_id.clone(),
                labels: Some(vec!["beta".to_owned()]),
                updated_at: "2026-12-26T02:00:00.000Z".to_owned(),
            }],
        },
    )
    .unwrap();

    let store_b = WorkspaceLabelStore::new(home.path().to_path_buf(), Arc::clone(&workspaces));
    store_b.initialize_and_recover().unwrap();
    assert_eq!(store_b.list().unwrap()[0].name, "gamma");
    assert_eq!(
        workspaces.get(&ws.workspace_id).unwrap().unwrap().labels,
        Some(vec!["gamma".to_owned()])
    );
    assert!(!labels_transaction_path(home.path()).exists());
}

#[test]
fn corrupt_transaction_file_fails_closed_with_workspace_label_storage_uncertain() {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
    let workspaces = Arc::new(WorkspaceRegistry::new(Arc::clone(&db)));
    fs::create_dir_all(labels_transaction_path(home.path()).parent().unwrap()).unwrap();
    fs::write(labels_transaction_path(home.path()), "{corrupt json").unwrap();

    let store = WorkspaceLabelStore::new(home.path().to_path_buf(), Arc::clone(&workspaces));
    let err = store
        .initialize_and_recover()
        .expect_err("corrupt tx file must fail closed");
    assert_eq!(err.code(), CODE_WORKSPACE_LABEL_STORAGE_UNCERTAIN);
    assert_eq!(err.code(), "workspace_label_storage_uncertain");
    assert!(workspaces.is_mutations_blocked());

    // Subsequent workspace mutations MUST also fail closed with workspace_label_storage_uncertain.
    let ws_err = workspaces
        .create_directory_workspace(None, dir.path(), None, false, false)
        .expect_err("workspace mutations blocked after uncertain label recovery");
    assert_eq!(ws_err.code(), "workspace_label_storage_uncertain");
}
