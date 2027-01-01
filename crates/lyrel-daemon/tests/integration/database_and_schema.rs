use std::collections::BTreeSet;
use std::time::Duration;

use lyrel_daemon::database::{
    DaemonDatabase, DatabaseError, OFF_THREAD_AUTOCHECKPOINT_BACKSTOP_PAGES,
    SQLITE_DEFAULT_AUTOCHECKPOINT_PAGES,
};
use lyrel_daemon::schema::daemon_schema_modules;

#[test]
fn opens_migrates_all_11_modules_28_tables_and_enforces_pragmas_and_seed() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("lyrel.db");

    let db = DaemonDatabase::open(&db_path).unwrap();

    // Verify exact 28 tables (1 schema_versions + 27 module tables).
    let expected_tables: BTreeSet<&str> = [
        // database (1)
        "schema_versions",
        // timeline (6)
        "timeline_scopes",
        "timeline_rows",
        "timeline_text",
        "timeline_source_ranges",
        "timeline_retirements",
        "timeline_retired_keys",
        // agent_message_queues (2)
        "agent_message_queue_recipients",
        "agent_message_queue_items",
        // agent_subscriptions (1)
        "agent_subscriptions",
        // mcp_server (2)
        "mcp_server_credentials",
        "mcp_server_oauth_keys",
        // access (4)
        "access_policy",
        "accounts",
        "device_credentials",
        "pairing_invitations",
        // workspaces (2)
        "workspaces",
        "workspace_registry_meta",
        // creations (3)
        "creation_receipts",
        "creation_claims",
        "creation_store_meta",
        // message_receipts (2)
        "message_receipts",
        "message_receipts_meta",
        // agents (3)
        "agents",
        "agent_provider_sessions",
        "agent_storage_meta",
        // provider_instances (2)
        "provider_instances",
        "provider_instance_secrets",
    ]
    .into_iter()
    .collect();
    assert_eq!(expected_tables.len(), 28);

    let actual_tables: BTreeSet<String> = db
        .read(|conn| {
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
                .unwrap();
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<BTreeSet<_>, _>>()
                .unwrap();
            Ok(rows)
        })
        .unwrap();
    let expected_owned: BTreeSet<String> =
        expected_tables.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(actual_tables, expected_owned);

    // Verify all 10 versioned modules in schema_versions (plus 'database' module metadata = 11 total modules).
    let modules = daemon_schema_modules();
    assert_eq!(modules.len(), 10);
    let versions: Vec<(String, i64, i64)> = db
        .read(|conn| {
            let mut stmt = conn
                .prepare("SELECT module, version, min_reader_version FROM schema_versions ORDER BY module")
                .unwrap();
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            Ok(rows)
        })
        .unwrap();
    assert_eq!(
        versions,
        vec![
            ("access".to_owned(), 3, 2),
            ("agent_message_queues".to_owned(), 2, 1),
            ("agent_subscriptions".to_owned(), 1, 1),
            ("agents".to_owned(), 2, 1),
            ("creations".to_owned(), 1, 1),
            ("mcp_server".to_owned(), 2, 1),
            ("message_receipts".to_owned(), 1, 1),
            ("provider_instances".to_owned(), 1, 1),
            ("timeline".to_owned(), 2, 2),
            ("workspaces".to_owned(), 1, 1),
        ]
    );

    // Verify access seed: open policy + owner account holding all 9 permissions.
    let (policy_mode, relay_auth, owner_perms_json): (String, i64, String) = db
        .read(|conn| {
            let (mode, relay): (String, i64) = conn.query_row(
                "SELECT mode, relay_requires_auth FROM access_policy WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let perms: String = conn.query_row(
                "SELECT permissions_json FROM accounts WHERE id = 'owner'",
                [],
                |r| r.get(0),
            )?;
            Ok((mode, relay, perms))
        })
        .unwrap();
    assert_eq!(policy_mode, "open");
    assert_eq!(relay_auth, 0);
    let perms: Vec<String> = serde_json::from_str(&owner_perms_json).unwrap();
    assert_eq!(perms.len(), 9);
    assert!(perms.contains(&"daemon.read".to_owned()));
    assert!(perms.contains(&"hub.execute".to_owned()));

    // Verify exact writer PRAGMAs.
    let writer_pragmas = db.writer_pragma_snapshot().unwrap();
    assert_eq!(writer_pragmas.busy_timeout, 5_000);
    assert_eq!(writer_pragmas.auto_vacuum, 2); // INCREMENTAL
    assert_eq!(writer_pragmas.journal_mode.to_lowercase(), "wal");
    assert_eq!(writer_pragmas.synchronous, 1); // NORMAL
    assert_eq!(writer_pragmas.checkpoint_fullfsync, 1);
    assert_eq!(writer_pragmas.foreign_keys, 1);
    assert_eq!(writer_pragmas.temp_store, 2); // MEMORY
    assert_eq!(writer_pragmas.journal_size_limit, 64 * 1024 * 1024);
    assert_eq!(
        writer_pragmas.wal_autocheckpoint,
        OFF_THREAD_AUTOCHECKPOINT_BACKSTOP_PAGES
    );

    // Verify reader pool connection is strictly read-only (`query_only = ON`, `SQLITE_OPEN_READ_ONLY`).
    let reader_write_err = db.read(|conn| {
        let query_only: i64 = conn.query_row("PRAGMA query_only", [], |r| r.get(0))?;
        assert_eq!(query_only, 1);
        conn.execute(
            "INSERT INTO workspace_registry_meta (key, value) VALUES ('bad', 'nope')",
            [],
        )?;
        Ok(())
    });
    assert!(reader_write_err.is_err());

    // Verify write transaction & rollback semantics.
    let err: Result<(), DatabaseError> = db.write(|tx| {
        tx.execute(
            "INSERT INTO workspace_registry_meta (key, value) VALUES ('temp', '1')",
            [],
        )?;
        Err(DatabaseError::Open("abort".to_owned()))
    });
    assert!(err.is_err());
    let count: i64 = db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM workspace_registry_meta WHERE key = 'temp'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(count, 0);

    // Real write commits and is immediately visible to reader pool.
    db.write(|tx| {
        tx.execute(
            "INSERT INTO workspace_registry_meta (key, value) VALUES ('hello', 'world')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let val: String = db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT value FROM workspace_registry_meta WHERE key = 'hello'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(val, "world");

    db.close().unwrap();
    assert!(matches!(db.read(|_| Ok(())), Err(DatabaseError::Closed)));
}

#[test]
fn newer_min_reader_version_fails_closed_without_modifying_pages_or_creating_wal() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future.db");
    let wal_path = dir.path().join("future.db-wal");
    let shm_path = dir.path().join("future.db-shm");

    // Create a standalone DELETE-journal database representing a future Lyrel schema.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE schema_versions (
               module TEXT PRIMARY KEY,
               version INTEGER NOT NULL,
               min_reader_version INTEGER NOT NULL
             );
             INSERT INTO schema_versions (module, version, min_reader_version)
             VALUES ('timeline', 99, 99);",
        )
        .unwrap();
    }
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
    let before_bytes = std::fs::read(&db_path).unwrap();

    let err = DaemonDatabase::open(&db_path).unwrap_err();
    match err {
        DatabaseError::SchemaTooNew {
            module,
            min_reader_version,
            known_version,
            ..
        } => {
            assert_eq!(module, "timeline");
            assert_eq!(min_reader_version, 99);
            assert_eq!(known_version, 2);
        }
        other => panic!("expected SchemaTooNew, got {other:?}"),
    }

    // Must not touch a single byte or create WAL/SHM sidecars.
    let after_bytes = std::fs::read(&db_path).unwrap();
    assert_eq!(before_bytes, after_bytes);
    assert!(!wal_path.exists(), "WAL sidecar must not be created");
    assert!(!shm_path.exists(), "SHM sidecar must not be created");
}

#[test]
fn wal_autocheckpoint_resets_to_1000_when_checkpointer_exits() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("lyrel.db");

    let db = DaemonDatabase::open(&db_path).unwrap();
    // Trigger checkpointer startup with a committed write.
    db.write(|tx| {
        tx.execute(
            "INSERT INTO workspace_registry_meta (key, value) VALUES ('k', 'v')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        db.writer_pragma_snapshot().unwrap().wal_autocheckpoint,
        OFF_THREAD_AUTOCHECKPOINT_BACKSTOP_PAGES
    );
    assert!(db.is_checkpointer_running());

    // Trigger an unexpected checkpointer exit and verify writer falls back to 1000.
    db.halt_checkpointer();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let pages = db.writer_pragma_snapshot().unwrap().wal_autocheckpoint;
        if pages == SQLITE_DEFAULT_AUTOCHECKPOINT_PAGES {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "expected wal_autocheckpoint to reset to {SQLITE_DEFAULT_AUTOCHECKPOINT_PAGES}, stayed {pages}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    db.close().unwrap();
}

#[cfg(unix)]
#[test]
fn database_and_sidecars_are_tightened_to_0600_on_posix() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("lyrel.db");
    let db = DaemonDatabase::open(&db_path).unwrap();
    db.write(|tx| {
        tx.execute(
            "INSERT INTO workspace_registry_meta (key, value) VALUES ('a', 'b')",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    for path in [
        db_path.clone(),
        dir.path().join("lyrel.db-wal"),
        dir.path().join("lyrel.db-shm"),
    ] {
        if path.exists() {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 on {}", path.display());
        }
    }
    db.close().unwrap();
}
