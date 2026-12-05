use super::*;
use crate::core::machine::Axis;
use crate::core::machine::workbench::WorkbenchBlock;

fn split(revision: u64, anchor: Option<Uuid>, id: Uuid) -> WorkbenchLayoutChange {
    WorkbenchLayoutChange {
        op_id: Uuid::new_v4(),
        expected_layout_rev: revision,
        operation: WorkbenchLayoutOp::Split {
            anchor,
            id,
            block: WorkbenchBlock::new(
                "future-renderer".into(),
                "{ \"nested\": [null, 9] }".into(),
            ),
            axis: Axis::Horizontal,
            first: false,
        },
        mandatory: vec![],
    }
}

#[test]
fn layout_receipts_bind_clients_and_survive_restart_and_legacy_edits() {
    let (store, _dir) = super::super::super::test_support::store();
    let workspace = store.workspace_create(None, None, None).unwrap().id;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let initial = split(0, None, first);
    let expected = store
        .change_workbench_layout(workspace, "client-a", initial.clone(), None)
        .unwrap();
    assert_eq!(
        expected,
        WorkbenchReceipt {
            result: WorkbenchResult::Applied,
            revision: 1
        }
    );
    let mut same_identifier = split(1, Some(first), second);
    same_identifier.op_id = initial.op_id;
    assert_eq!(
        store
            .change_workbench_layout(workspace, "client-a", same_identifier.clone(), None)
            .unwrap()
            .result,
        WorkbenchResult::IdentifierReused
    );
    assert_eq!(
        store
            .change_workbench_layout(workspace, "client-b", same_identifier, None)
            .unwrap()
            .result,
        WorkbenchResult::Applied
    );
    let stale = WorkbenchLayoutChange {
        op_id: Uuid::new_v4(),
        expected_layout_rev: 1,
        operation: WorkbenchLayoutOp::Close { id: second },
        mandatory: vec![],
    };
    assert_eq!(
        store
            .change_workbench_layout(workspace, "client-a", stale.clone(), None)
            .unwrap(),
        WorkbenchReceipt {
            result: WorkbenchResult::Stale,
            revision: 2
        }
    );
    let mut constrained = split(2, Some(second), Uuid::new_v4());
    constrained
        .mandatory
        .push("require-future-atomic-backend".into());
    assert_eq!(
        store
            .change_workbench_layout(workspace, "client-a", constrained, None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    // Workspace rename still uses the original Machine document. It cannot
    // rewrite opaque workbench payloads or the replay evidence beside it.
    store
        .workspace_rename(workspace, Some("renamed".into()), None)
        .unwrap();
    let path = store.path().to_path_buf();
    drop(store);
    let store = MachineStore::open(path);
    assert_eq!(
        store
            .change_workbench_layout(workspace, "client-a", initial, None)
            .unwrap(),
        expected
    );
    let snapshot = store.workbench_layout(workspace).unwrap();
    assert_eq!(snapshot.layout.revision, 2);
    assert_eq!(snapshot.layout.root.unwrap().pane_ids(), [first, second]);
    let block = &snapshot.layout.blocks[&first];
    assert_eq!(block.kind(), "future-renderer");
    assert_eq!(block.raw_payload(), "{ \"nested\": [null, 9] }");
}

#[test]
fn layout_receipts_expire_by_age_and_by_count_across_restart() {
    let (store, _dir) = super::super::super::test_support::store();
    let workspace = store.workspace_create(None, None, None).unwrap().id;
    let block = Uuid::new_v4();
    let first = split(0, None, block);
    let applied = store
        .change_workbench_layout_at(workspace, "writer", first.clone(), None, 100)
        .unwrap();
    let path = store.path().to_path_buf();
    drop(store);
    let store = MachineStore::open(&path);
    assert_eq!(
        store
            .change_workbench_layout_at(
                workspace,
                "writer",
                first.clone(),
                None,
                99 + LAYOUT_RECEIPT_TTL_SECONDS
            )
            .unwrap(),
        applied
    );
    assert_eq!(
        store
            .change_workbench_layout_at(
                workspace,
                "writer",
                first.clone(),
                None,
                100 + LAYOUT_RECEIPT_TTL_SECONDS
            )
            .unwrap()
            .result,
        WorkbenchResult::Unknown
    );

    let now = 100 + LAYOUT_RECEIPT_TTL_SECONDS;
    let mut changes = (0..=LAYOUT_RECEIPT_LIMIT).map(|_| split(4, Some(block), Uuid::new_v4()));
    let evicted = changes.next().unwrap();
    let oldest_retained = changes.next().unwrap();
    for change in [evicted.clone(), oldest_retained.clone()]
        .into_iter()
        .chain(changes)
    {
        assert_eq!(
            store
                .change_workbench_layout_at(workspace, "writer", change, None, now)
                .unwrap()
                .result,
            WorkbenchResult::Stale
        );
    }
    drop(store);
    let store = MachineStore::open(path);
    assert_eq!(
        store
            .change_workbench_layout_at(workspace, "writer", evicted, None, now)
            .unwrap()
            .result,
        WorkbenchResult::Unknown
    );
    assert_eq!(
        store
            .change_workbench_layout_at(workspace, "writer", oldest_retained, None, now)
            .unwrap()
            .result,
        WorkbenchResult::Stale
    );
    let snapshot = store.workbench_layout(workspace).unwrap();
    assert_eq!(
        (snapshot.receipt_limit, snapshot.receipt_ttl_seconds),
        (1024, 86400)
    );
    assert_eq!(snapshot.layout.revision, 1);
}
