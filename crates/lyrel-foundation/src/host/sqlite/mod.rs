//! Read-only SQLite browsing types: the wire values, the request/reply enums
//! and the operation-scoped cancellation token.
//!
//! The read-only engine behind these types — the `rusqlite` connection pool,
//! per-view transaction and sweeper — lives in the standalone GUI-free
//! `lyrel-sqlite` crate; it implements [`SqliteEngine`] and a full local
//! Host gets it injected at construction.
//! The C-free base `LocalHost` carries no engine and reports `Unsupported`,
//! exactly like a transport that cannot browse at all.
//!
//! Ported from Glim `crates/glim-services/src/sqlite/browser.rs` (MIT,
//! `fc2183f2c5f27ddfcdc4badbab6d83d50616831b`): identifier quoting, the
//! single-parameter substring predicate and its parenthesis tree, the
//! deterministic row order, the bounded column window, page rows and the
//! value chunk. Glim's [`crate::host::transfer`] cancellation chain is reused
//! for the one request that asks for a page.
//!
//! Replaced, not imported: Glim's `sqlite.rs::Snapshot` copies `main`, `-wal`
//! and `-journal` into a temp directory and reopens them read-write for
//! recovery. Lyrel opens the source read-only once per read view and keeps one
//! SQLite transaction for the metadata and every page of that view. A page is
//! never stitched from a different database version, and the wire carries only
//! schema metadata, bounded rows and value chunks — never the file.
//!
//! A read view is bounded twice: by idleness and by absolute age. Both are
//! reported in [`SqliteOpened`] so a client can say what it is looking at; an
//! expired view is reported as [`StaleView`], never silently replaced by a
//! newer snapshot halfway through a page. Refreshing opens a new view with a
//! new identity.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use lyrel_wire::host::{
    SqliteCellRead, SqliteColumns, SqliteObject, SqliteObjectKind, SqliteOpened, SqlitePage,
    SqliteQuery, SqliteReply, SqliteRequest, SqliteValue,
};

/// Rows in one page. Glim's `reader-limits.json` value.
pub const PAGE_ROWS: u64 = 500;
/// Columns in one page request. Wider tables are paged horizontally.
pub const COLUMN_WINDOW: u32 = 32;
/// Bytes of a TEXT value kept for a row preview.
pub const TEXT_PREVIEW_BYTES: u64 = 512;
/// Bytes of a BLOB value kept for a row preview.
pub const BLOB_PREVIEW_BYTES: u64 = 16;
/// Bytes in one full-value chunk.
pub const VALUE_CHUNK_BYTES: u64 = 1024 * 1024;
/// Default SQLite query budget, in seconds.
pub const QUERY_SECONDS: u64 = 5;
/// Ceiling for a query budget a client may ask for.
pub const QUERY_SECONDS_MAX: u64 = 60;
/// How long to wait on a busy database before reporting it as busy.
pub const BUSY_MILLIS: u64 = 1_000;
/// Page cache per connection.
pub const CACHE_KIB: u64 = 8 * 1024;
/// A read view no request has touched for this long is retired.
pub const VIEW_IDLE: Duration = Duration::from_secs(30);
/// A read view older than this is retired even while it is being used.
pub const VIEW_MAX_AGE: Duration = Duration::from_secs(180);
/// Read views one process-wide service keeps open at once.
pub const MAX_VIEWS: usize = 64;

/// The read-only SQLite browsing engine a full local Host carries.
///
/// One engine per Host, so a remote control connection tracks and closes only
/// its own view ids. Implementations own the read-only connection pool and
/// the bounded view lifetime; nothing here writes, recovers or changes the
/// journal mode.
pub trait SqliteEngine: Send + Sync {
    /// Open `path` read-only and fix the read view its schema and pages share.
    fn open(&self, path: &Path, cancel: &SqliteCancel) -> io::Result<SqliteOpened>;

    /// The columns of one table or view in an open read view's version.
    fn columns(&self, view: u64, table: &str, cancel: &SqliteCancel) -> io::Result<SqliteColumns>;

    fn count(&self, view: u64, query: &SqliteQuery, cancel: &SqliteCancel) -> io::Result<u64>;

    fn page(&self, view: u64, query: &SqliteQuery, cancel: &SqliteCancel)
    -> io::Result<SqlitePage>;

    /// One complete cell value, in a bounded chunk. TEXT and BLOB return raw
    /// bytes from `offset`; INTEGER and REAL come back whole and exact.
    fn value(
        &self,
        view: u64,
        query: &SqliteQuery,
        cell: SqliteCellRead,
        cancel: &SqliteCancel,
    ) -> io::Result<SqliteValue>;

    /// Close a read view early. Unknown ids are already closed; this must not
    /// block the caller and must never be a write.
    fn close(&self, view: u64);
}

/// A read view that was closed, replaced by a refresh, retired for idleness
/// or age, or lost with its connection.
///
/// This is its own error so a client can say "this view expired; refresh reads
/// a new one" instead of presenting a stale page as the current database.
#[derive(Debug)]
pub struct StaleView {
    pub message: String,
}

impl fmt::Display for StaleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StaleView {}

pub fn stale_view(view: u64) -> io::Error {
    stale_view_message(format!(
        "read view {view} is no longer open; refresh to read a new one"
    ))
}

/// Rebuild the [`StaleView`] marker after it crossed the wire.
pub fn stale_view_message(message: impl Into<String>) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        StaleView {
            message: message.into(),
        },
    )
}

pub fn is_stale_view(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.downcast_ref::<StaleView>().is_some())
}

struct CancelInner {
    cancelled: AtomicBool,
    next_hook: AtomicU64,
    hooks: Mutex<Vec<(u64, Box<dyn FnOnce() + Send + 'static>)>>,
}

/// Cancellation bound to one operation, not to a read view.
///
/// A page query keeps its own token: cancelling the column request that came
/// before it, or the page it replaced, cannot reach this one. A remote caller
/// registers a hook that posts the wire `CANCEL` for exactly the request in
/// flight; the Host side registers the connection's interrupt handle, so a
/// `sqlite3_interrupt` stops the statement even between progress callbacks.
#[derive(Clone, Default)]
pub struct SqliteCancel {
    inner: Arc<CancelInner>,
}

impl Default for CancelInner {
    fn default() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            next_hook: AtomicU64::new(1),
            hooks: Mutex::new(Vec::new()),
        }
    }
}

impl SqliteCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Trip the token and run every registered hook once.
    pub fn cancel(&self) {
        if self.inner.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        let hooks = {
            let mut hooks = self.inner.hooks.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *hooks)
        };
        for (_, hook) in hooks {
            hook();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Acquire)
    }

    pub fn check(&self) -> io::Result<()> {
        if self.is_cancelled() {
            // The same wording the rest of the Host uses for a cancelled
            // transfer, so callers can treat them alike.
            return Err(crate::host::transfer::Cancelled.into_io());
        }
        Ok(())
    }

    /// Run `hook` when the token trips, or immediately when it already has.
    ///
    /// The returned guard unregisters a hook that has not fired; a consumer
    /// drops it when its operation ends, so a later cancellation cannot post a
    /// `CANCEL` for a request the peer already answered.
    pub fn on_cancel<F: FnOnce() + Send + 'static>(&self, hook: F) -> CancelHook {
        let id = self.inner.next_hook.fetch_add(1, Ordering::Relaxed);
        if self.is_cancelled() {
            hook();
            return CancelHook {
                inner: Arc::clone(&self.inner),
                id: None,
            };
        }
        let mut hooks = self.inner.hooks.lock().unwrap_or_else(|e| e.into_inner());
        // Re-check under the lock: `cancel` marks first and drains after, so
        // a hook installed after the mark would otherwise be lost.
        if self.is_cancelled() {
            drop(hooks);
            hook();
            return CancelHook {
                inner: Arc::clone(&self.inner),
                id: None,
            };
        }
        hooks.push((id, Box::new(hook)));
        CancelHook {
            inner: Arc::clone(&self.inner),
            id: Some(id),
        }
    }
}

impl fmt::Debug for SqliteCancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteCancel")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

/// Removes one cancellation hook when dropped.
#[must_use = "dropping this guard unregisters the hook"]
pub struct CancelHook {
    inner: Arc<CancelInner>,
    id: Option<u64>,
}

impl Drop for CancelHook {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        self.inner
            .hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(hook_id, _)| *hook_id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::SqliteCancel;
    use std::sync::mpsc::channel;

    #[test]
    fn cancellation_only_reaches_registered_operations() {
        let token = SqliteCancel::new();
        let (send, receive) = channel();
        let ended = send.clone();
        drop(token.on_cancel(move || ended.send("finished").unwrap()));
        let _live = token.on_cancel(move || send.send("active").unwrap());

        token.cancel();

        assert_eq!(receive.try_iter().collect::<Vec<_>>(), ["active"]);
    }
}
