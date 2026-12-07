//! The full local [`Host`]: `lyrel-foundation`'s C-free [`LocalHost`] with
//! `lyrel-host`'s read-only SQLite engine, whole-host metrics sampler,
//! component usage sampler, directory scanner, and local agent history roots.

use std::sync::{Arc, LazyLock};

use lyrel_foundation::host::SharedHost;

pub use lyrel_foundation::host::local::LocalHost;

/// This machine's full [`Host`] with read-only SQLite browsing, whole-host and
/// Lyrel usage samplers, directory scanner, and local agent history roots.
pub fn new() -> SharedHost {
    LocalHost::with_capabilities(
        Some(Arc::new(crate::sqlite::SqliteService::new())),
        Some(crate::metrics::sample_local),
        Some(crate::lyrel_usage::sample_local),
        Some(crate::metrics::sample_local_procs),
        Some(crate::metrics::end_local_host_process),
        Some(crate::disk::scan_local),
        lyrel_foundation::core::agent_history::Roots::local,
    )
}

/// The process-wide full local [`Host`] singleton.
pub fn shared() -> SharedHost {
    static LOCAL: LazyLock<SharedHost> = LazyLock::new(new);
    LOCAL.clone()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::Path;

    use crate::SharedHost;
    use crate::conformance::Sandbox;
    use crate::sqlite::{SqliteCancel, SqliteQuery};

    struct TempSandbox(tempfile::TempDir);

    impl Sandbox for TempSandbox {
        fn path(&self) -> &Path {
            self.0.path()
        }

        fn symlink(&self, target: &Path, link: &Path) -> Option<io::Result<()>> {
            #[cfg(unix)]
            {
                Some(std::os::unix::fs::symlink(target, link))
            }
            #[cfg(not(unix))]
            {
                let _ = (target, link);
                None
            }
        }
    }

    fn sandbox() -> (SharedHost, TempSandbox) {
        (super::new(), TempSandbox(tempfile::TempDir::new().unwrap()))
    }

    crate::host_conformance_suite!(local, sandbox);

    #[test]
    fn full_local_host_browses_sqlite_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.sqlite");
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE t(id INTEGER PRIMARY KEY, body TEXT);\
                 INSERT INTO t VALUES (1, 'hello');",
            )
            .unwrap();
        drop(connection);

        let host = super::new();
        let opened = host.sqlite_open(&path, &SqliteCancel::default()).unwrap();
        assert_eq!(opened.objects.len(), 1);
        assert_eq!(opened.objects[0].name, "t");
        let columns = host
            .sqlite_columns(opened.view, "t", &SqliteCancel::default())
            .unwrap();
        assert_eq!(columns.names, vec!["id", "body"]);
        let count = host
            .sqlite_count(
                opened.view,
                &SqliteQuery {
                    table: "t".into(),
                    columns: columns.names,
                    order: columns.order,
                    ..SqliteQuery::default()
                },
                &SqliteCancel::default(),
            )
            .unwrap();
        assert_eq!(count, 1);
        host.sqlite_close(opened.view);
    }

    #[test]
    fn full_local_host_spawns_lsp_stdio_process() {
        let host = super::new();
        assert!(host.supports_lsp_process());
    }
}
