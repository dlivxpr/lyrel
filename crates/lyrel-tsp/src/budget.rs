//! Resource caps and global runtime surface memory budget for TSP v1.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Per-terminal settled surface retention cap (64 MiB).
pub const SETTLED_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Per-terminal unsettled active node count cap (200,000).
pub const MAX_ACTIVE_NODES: usize = 200_000;
/// Single chunk reassembly staging cap (24 MiB).
pub const CHUNK_STAGING_MAX_BYTES: usize = 24 * 1024 * 1024;
/// Incomplete chunk reassembly timeout (1 second).
pub const CHUNK_TIMEOUT: Duration = Duration::from_secs(1);
/// Per-terminal Blob retention cap (256 MiB).
pub const BLOB_CAP_BYTES: usize = 256 * 1024 * 1024;
/// Default global runtime TSP surface + blob memory budget (256 MiB).
pub const DEFAULT_GLOBAL_BUDGET_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Limits {
    pub settled_bytes: usize,
    pub max_active_nodes: usize,
    pub chunk_staging_bytes: usize,
    pub chunk_timeout: Duration,
    pub blob_cap_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            settled_bytes: SETTLED_BUDGET_BYTES,
            max_active_nodes: MAX_ACTIVE_NODES,
            chunk_staging_bytes: CHUNK_STAGING_MAX_BYTES,
            chunk_timeout: CHUNK_TIMEOUT,
            blob_cap_bytes: BLOB_CAP_BYTES,
        }
    }
}

/// Shared global runtime memory budget across all terminals.
#[derive(Debug)]
pub struct GlobalBudget {
    limit: usize,
    used: AtomicUsize,
}

impl GlobalBudget {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            used: AtomicUsize::new(0),
        })
    }

    pub fn default_shared() -> Arc<Self> {
        Self::new(DEFAULT_GLOBAL_BUDGET_BYTES)
    }

    pub fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn try_reserve(&self, bytes: usize) -> bool {
        if bytes == 0 {
            return true;
        }
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_add(bytes).filter(|&sum| sum <= self.limit)
            })
            .is_ok()
    }

    pub fn release(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let _ = self
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(bytes))
            });
    }
}
