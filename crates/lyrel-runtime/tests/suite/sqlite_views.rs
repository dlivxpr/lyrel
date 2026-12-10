//! H4 (#653): per-connection SQLite view ownership in `lyrel-runtime`.
//! 1. A read view opened over one push connection belongs to that connection:
//!    another connection cannot query it and cannot close it.
//! 2. Disconnecting the owning connection releases its views immediately, so
//!    the process-wide `MAX_VIEWS` cap is not consumed by dead connections
//!    while the idle sweeper is still far from running.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::PushClient;
use lyrel_foundation::host::sqlite::MAX_VIEWS;
use lyrel_wire::host::{HostRequest, HostResponse, SqliteCellRead, SqliteQuery};
use lyrel_wire::push::HostRpcError;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path) -> Self {
        crate::ensure_sibling_binaries();
        let child = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(8);
        while !state.join("runtime-endpoint.json").exists() {
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        Self { child }
    }

    fn shutdown(mut self, state: &Path) {
        if let Ok(mut client) = PushClient::connect(state) {
            let _ = client.request(lyrel_wire::terminal::ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn fixture_db(work: &Path) -> std::path::PathBuf {
    let db_path = work.join("inspect.sqlite");
    let connection = rusqlite::Connection::open(&db_path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, label TEXT);\
             INSERT INTO items VALUES (1, 'alpha'), (2, 'beta'), (3, 'gamma');",
        )
        .unwrap();
    drop(connection);
    db_path
}

fn open_view(client: &mut PushClient, path: &Path) -> u64 {
    let (response, _) = client
        .host_rpc(HostRequest::SqliteOpen {
            path: path.to_string_lossy().into_owned(),
        })
        .expect("send SqliteOpen")
        .expect("SqliteOpen accepted");
    match response {
        HostResponse::SqliteOpened(opened) => opened.view,
        other => panic!("expected SqliteOpened, got {other:?}"),
    }
}

fn expect_view_error(result: Result<(HostResponse, Option<Vec<u8>>), HostRpcError>, op: &str) {
    let error = result.unwrap_err();
    assert_eq!(
        error.kind,
        lyrel_wire::push::HostRpcErrorKind::NotFound,
        "{op}: expected NotFound, got {error:?}"
    );
    assert!(
        error.message.contains("read view"),
        "{op}: unexpected message: {}",
        error.message
    );
}

#[test]
fn sqlite_views_are_owned_per_connection() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let db_path = fixture_db(&work);
    let runtime = TestRuntime::start(&state);

    let mut a = PushClient::connect(&state).expect("connect A");
    let mut b = PushClient::connect(&state).expect("connect B");
    let view = open_view(&mut a, &db_path);

    // Connection B cannot read A's view: columns, count, page, value and
    // close are all rejected with the stale-read-view error.
    expect_view_error(
        b.host_rpc(HostRequest::SqliteColumns {
            view,
            table: "items".into(),
        })
        .expect("send SqliteColumns"),
        "SqliteColumns",
    );
    let query = SqliteQuery {
        table: "items".into(),
        columns: vec!["id".into(), "label".into()],
        ..SqliteQuery::default()
    };
    expect_view_error(
        b.host_rpc(HostRequest::SqliteCount {
            view,
            query: query.clone(),
        })
        .expect("send SqliteCount"),
        "SqliteCount",
    );
    expect_view_error(
        b.host_rpc(HostRequest::SqlitePage {
            view,
            query: query.clone(),
        })
        .expect("send SqlitePage"),
        "SqlitePage",
    );
    expect_view_error(
        b.host_rpc(HostRequest::SqliteValue {
            view,
            query: query.clone(),
            cell: SqliteCellRead {
                row: 0,
                column: 0,
                offset: 0,
                max_bytes: 1024,
            },
        })
        .expect("send SqliteValue"),
        "SqliteValue",
    );
    // B cannot close A's view either, and the attempt must not retire it.
    expect_view_error(
        b.host_rpc(HostRequest::SqliteClose { view })
            .expect("send SqliteClose"),
        "SqliteClose",
    );

    // A keeps full ownership: the view still answers A after B's probes.
    let (response, _) = a
        .host_rpc(HostRequest::SqliteCount {
            view,
            query: query.clone(),
        })
        .expect("send SqliteCount")
        .expect("SqliteCount accepted");
    match response {
        HostResponse::SqliteCount(count) => assert_eq!(count, 3),
        other => panic!("expected SqliteCount, got {other:?}"),
    }

    // A's own close succeeds and ends the ownership.
    let (response, _) = a
        .host_rpc(HostRequest::SqliteClose { view })
        .expect("send SqliteClose")
        .expect("SqliteClose accepted");
    assert!(matches!(response, HostResponse::Unit));
    expect_view_error(
        a.host_rpc(HostRequest::SqliteCount { view, query })
            .expect("send SqliteCount"),
        "SqliteCount after close",
    );

    drop(a);
    drop(b);
    runtime.shutdown(&state);
}

#[test]
fn disconnect_releases_sqlite_views_immediately() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let db_path = fixture_db(&work);
    let runtime = TestRuntime::start(&state);

    // Connection A opens one view and goes away without closing it. The
    // 30-second idle sweep has not run; if disconnect did not retire the
    // view, it would still count against the process-wide cap below.
    let view = {
        let mut a = PushClient::connect(&state).expect("connect A");
        open_view(&mut a, &db_path)
    };

    // Connection B now fills the service up to the cap. Every open succeeds
    // only if A's leaked view was retired when the connection dropped.
    let mut b = PushClient::connect(&state).expect("connect B");
    for _ in 0..MAX_VIEWS {
        open_view(&mut b, &db_path);
    }
    // Sanity: the cap itself still holds — one more open is rejected.
    let error = b
        .host_rpc(HostRequest::SqliteOpen {
            path: db_path.to_string_lossy().into_owned(),
        })
        .expect("send SqliteOpen")
        .expect_err("opening past MAX_VIEWS is rejected");
    assert!(
        error.message.contains("SQLite read views"),
        "expected the MAX_VIEWS cap error, got {error:?}"
    );
    let _ = view;

    drop(b);
    runtime.shutdown(&state);
}
