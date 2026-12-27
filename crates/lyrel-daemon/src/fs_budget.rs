//! Global filesystem concurrency budget (`fs-budget`) for `readdir` and `stat` operations.
//!
//! Separates the **scan pool** (initial walks / broad repairs) from the **live pool** (live event
//! inspection / scoped repair) so heavy directory rewalks never starve live event handling.
//! Enforces strict **no-nested-acquisition** per Tokio task (or OS thread) so a single execution
//! context cannot deadlock waiting on a second permit while already holding one.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Default concurrent `readdir` permits reserved for background scans/rewalks.
pub const DEFAULT_SCAN_CONCURRENCY: usize = 8;
/// Default concurrent `readdir`/`stat` permits reserved for live event handling.
pub const DEFAULT_LIVE_CONCURRENCY: usize = 8;
/// Default concurrent `stat` permits for Windows/macOS inventory and safety audits.
pub const DEFAULT_STAT_CONCURRENCY: usize = 32;

/// Filesystem concurrency pool kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FsPool {
    /// Background directory scans and broad rewalks.
    Scan,
    /// Live event processing and scoped rename repairs.
    Live,
}

/// Errors returned by [`FsBudget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FsBudgetError {
    /// Attempted to acquire a second permit while already holding one on the same task/thread.
    #[error("nested fs-budget permit acquisition is forbidden to prevent deadlocks")]
    NestedAcquisition,
    /// Underlying semaphore was closed.
    #[error("fs-budget semaphore closed")]
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HolderKey {
    TokioTask(tokio::task::Id),
    Thread(ThreadId),
}

struct ActiveHolders {
    tasks: Mutex<HashSet<tokio::task::Id>>,
    threads: Mutex<HashSet<ThreadId>>,
}

impl ActiveHolders {
    fn new() -> Self {
        Self {
            tasks: Mutex::new(HashSet::new()),
            threads: Mutex::new(HashSet::new()),
        }
    }

    fn current_key() -> HolderKey {
        match tokio::task::try_id() {
            Some(id) => HolderKey::TokioTask(id),
            None => HolderKey::Thread(std::thread::current().id()),
        }
    }

    fn is_holding(&self, key: HolderKey) -> bool {
        match key {
            HolderKey::TokioTask(id) => self
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&id),
            HolderKey::Thread(id) => self
                .threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&id),
        }
    }

    fn try_mark_holding(&self, key: HolderKey) -> bool {
        match key {
            HolderKey::TokioTask(id) => self
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id),
            HolderKey::Thread(id) => self
                .threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id),
        }
    }

    fn release(&self, key: HolderKey) {
        match key {
            HolderKey::TokioTask(id) => {
                self.tasks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
            }
            HolderKey::Thread(id) => {
                self.threads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
            }
        }
    }
}

/// Guard holding one `Scan` or `Live` pool permit until dropped.
pub struct FsPermit {
    pool: FsPool,
    holder: HolderKey,
    holders: Arc<ActiveHolders>,
    _permit: OwnedSemaphorePermit,
}

impl std::fmt::Debug for FsPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsPermit")
            .field("pool", &self.pool)
            .finish()
    }
}

impl FsPermit {
    /// Returns the pool this permit belongs to.
    pub fn pool(&self) -> FsPool {
        self.pool
    }
}

impl Drop for FsPermit {
    fn drop(&mut self) {
        self.holders.release(self.holder);
    }
}

/// Guard holding one `stat` semaphore permit until dropped.
#[derive(Debug)]
pub struct StatPermit {
    _permit: OwnedSemaphorePermit,
}

/// Shared concurrency limiter separating scan vs live-event FS pools plus a `stat` semaphore.
#[derive(Clone)]
pub struct FsBudget {
    scan: Arc<Semaphore>,
    live: Arc<Semaphore>,
    stat: Arc<Semaphore>,
    holders: Arc<ActiveHolders>,
    scan_limit: usize,
    live_limit: usize,
    stat_limit: usize,
}

impl Default for FsBudget {
    fn default() -> Self {
        Self::new(
            DEFAULT_SCAN_CONCURRENCY,
            DEFAULT_LIVE_CONCURRENCY,
            DEFAULT_STAT_CONCURRENCY,
        )
    }
}

impl std::fmt::Debug for FsBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsBudget")
            .field("scan_limit", &self.scan_limit)
            .field("live_limit", &self.live_limit)
            .field("stat_limit", &self.stat_limit)
            .finish()
    }
}

impl FsBudget {
    /// Creates a new [`FsBudget`] with explicit pool sizes (each clamped to at least `1`).
    pub fn new(scan_limit: usize, live_limit: usize, stat_limit: usize) -> Self {
        let scan_limit = scan_limit.max(1);
        let live_limit = live_limit.max(1);
        let stat_limit = stat_limit.max(1);
        Self {
            scan: Arc::new(Semaphore::new(scan_limit)),
            live: Arc::new(Semaphore::new(live_limit)),
            stat: Arc::new(Semaphore::new(stat_limit)),
            holders: Arc::new(ActiveHolders::new()),
            scan_limit,
            live_limit,
            stat_limit,
        }
    }

    /// Configured maximum concurrent scan permits.
    pub fn scan_limit(&self) -> usize {
        self.scan_limit
    }

    /// Configured maximum concurrent live-event permits.
    pub fn live_limit(&self) -> usize {
        self.live_limit
    }

    /// Configured maximum concurrent `stat` permits.
    pub fn stat_limit(&self) -> usize {
        self.stat_limit
    }

    /// Acquires a permit from `pool`, rejecting nested acquisitions on the same task/thread.
    pub async fn acquire(&self, pool: FsPool) -> Result<FsPermit, FsBudgetError> {
        let key = ActiveHolders::current_key();
        if self.holders.is_holding(key) {
            return Err(FsBudgetError::NestedAcquisition);
        }

        let sem = match pool {
            FsPool::Scan => Arc::clone(&self.scan),
            FsPool::Live => Arc::clone(&self.live),
        };
        let permit = sem
            .acquire_owned()
            .await
            .map_err(|_| FsBudgetError::Closed)?;

        // Re-check atomically after awaiting in case another branch on the same task won.
        if !self.holders.try_mark_holding(key) {
            drop(permit);
            return Err(FsBudgetError::NestedAcquisition);
        }

        Ok(FsPermit {
            pool,
            holder: key,
            holders: Arc::clone(&self.holders),
            _permit: permit,
        })
    }

    /// Acquires a `stat` admission permit (bounded to `stat_limit`, default `32`).
    pub async fn acquire_stat(&self) -> Result<StatPermit, FsBudgetError> {
        let permit = Arc::clone(&self.stat)
            .acquire_owned()
            .await
            .map_err(|_| FsBudgetError::Closed)?;
        Ok(StatPermit { _permit: permit })
    }
}
