//! Cross-platform recursive `FileObserverService` backed by `notify`.
//!
//! Architecture:
//! - Single service boundary with awaited barrier semantics for [`FileObserverService::unsubscribe`]
//!   and [`FileObserverService::update_ignore`]: once awaited, no event from an old watch or matching
//!   updated ignore rules can be delivered.
//! - Cancellable [`FileObserverService::subscribe`] with `30s -> 5min -> 1h` (+ up to `20%` random
//!   jitter) backoff ladder on transient failures. `FileObservationLimitError` and invalid roots
//!   fail immediately so callers can downgrade to `precision: "changes"` or surface errors.
//! - **Linux backend**: directory-level `inotify` (`RecursiveMode::NonRecursive` on each non-ignored
//!   directory; never recursive per-file watch) + global [`FsBudget`] separating `Scan` and `Live`
//!   pools with strict non-nested permit acquisition. Initial scan emits zero events; directory
//!   rename triggers scoped subtree repair.
//! - **Windows / macOS backend**: single-root native recursive watcher (`RecursiveMode::Recursive`)
//!   + ignore-pruned inventory capped at `250,000` entries per root (injectable for tests), `32`
//!     concurrent `stat` semaphore, and `30s` post-activity safety audit (`30s` min interval, `5min`
//!     starvation ceiling).
//! - **Windows root-deletion guard**: monitors observed root existence (and directory identity on
//!   Windows) on raw watcher events and a lightweight interval timer; on external deletion,
//!   immediately closes the underlying watcher handle and emits terminal `ENOENT` to prevent tight
//!   `rename` CPU spin loops.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::file_guard::{relative_inside_root, resolve_best_effort};
use crate::fs_budget::{DEFAULT_STAT_CONCURRENCY, FsBudget, FsBudgetError, FsPool};

/// Default per-root inventory entry cap for Windows/macOS recursive observation (`250,000`).
pub const DEFAULT_MAX_INVENTORY_ENTRIES: usize = 250_000;
/// Backoff retry ladder for transient subscription failures: `30s -> 5min -> 1h`.
pub const BACKOFF_LADDER: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(300),
    Duration::from_secs(3600),
];
/// Maximum positive random jitter fraction added to each backoff delay (`+20%`).
pub const BACKOFF_MAX_JITTER_FRACTION: f64 = 0.20;
/// Quiet period after file activity before triggering a safety audit (`30s`).
pub const SAFETY_AUDIT_DEBOUNCE: Duration = Duration::from_secs(30);
/// Minimum interval between consecutive safety audits (`30s`).
pub const SAFETY_AUDIT_MIN_INTERVAL: Duration = Duration::from_secs(30);
/// Starvation ceiling forcing a safety audit under continuous activity (`5min`).
pub const SAFETY_AUDIT_MAX_WAIT: Duration = Duration::from_secs(300);
/// Default periodic root-existence check interval for the Windows root-deletion guard.
pub const DEFAULT_ROOT_CHECK_INTERVAL: Duration = Duration::from_millis(250);
/// Default bounded raw watcher event channel capacity.
pub const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Default ignored directory basenames pruned during recursive observation.
pub const DEFAULT_IGNORED_DIR_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    ".next",
    "vendor",
];

/// Opaque identifier for one active observation subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

impl SubscriptionId {
    /// Returns the numeric identifier value.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for SubscriptionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fobs_{}", self.0)
    }
}

/// Observation precision mode.
///
/// When inventory scanning hits [`FileObservationLimitError`], consumers downgrade to
/// [`Self::Changes`] to continue receiving raw filtered change notifications without maintaining
/// an in-memory directory inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileObservationPrecision {
    /// Full observation maintaining an ignore-pruned directory inventory.
    Full,
    /// Degraded change-only mode skipping directory inventory construction.
    Changes,
}

/// Kind of filesystem change emitted by [`FileObserverService`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileChangeKind {
    /// Entry created.
    Create,
    /// Entry modified (content or metadata).
    Modify,
    /// Entry removed.
    Remove,
    /// Entry renamed/moved.
    Rename,
}

/// Event emitted to a subscription callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileObserverEvent {
    /// Filtered filesystem change normalized to forward-slash paths relative to `root`.
    Change {
        /// Owning subscription.
        subscription_id: SubscriptionId,
        /// Observed canonical root directory.
        root: PathBuf,
        /// Change classification.
        kind: FileChangeKind,
        /// Normalized relative path inside `root`.
        path: String,
        /// Previous relative path for rename events when available.
        old_path: Option<String>,
        /// Whether the target is known to be a directory.
        is_dir: bool,
    },
    /// Completed post-activity safety audit summary.
    Audit {
        /// Owning subscription.
        subscription_id: SubscriptionId,
        /// Observed canonical root directory.
        root: PathBuf,
        /// Entries currently tracked (`0` in degraded `changes` precision).
        entries_observed: usize,
        /// Whether the subscription is running in degraded `precision: "changes"` mode.
        degraded: bool,
    },
    /// Observation error (including fatal `ENOENT` when the observed root is deleted).
    Error {
        /// Owning subscription.
        subscription_id: SubscriptionId,
        /// Observed canonical root directory.
        root: PathBuf,
        /// Stable error code (e.g., `"ENOENT"`, `"file_observation_limit"`, `"watch_error"`).
        code: String,
        /// Human-readable diagnostic message.
        message: String,
        /// When `true`, the underlying watcher handle has been closed and observation stopped.
        fatal: bool,
    },
}

/// Raised when a root's ignore-pruned directory inventory exceeds the configured cap.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("file observation limit exceeded for {root}: observed {observed} entries (limit {limit})")]
pub struct FileObservationLimitError {
    /// Canonical observed root path.
    pub root: PathBuf,
    /// Configured maximum entry count (`250,000` by default).
    pub limit: usize,
    /// Count observed when the limit was breached.
    pub observed: usize,
}

/// Errors returned by [`FileObserverService`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FileObserverError {
    /// Root exceeded the inventory entry cap; downgrade to [`FileObservationPrecision::Changes`].
    #[error(transparent)]
    ObservationLimit(#[from] FileObservationLimitError),
    /// Observed root does not exist or is not a directory.
    #[error("observed root not found: {root}")]
    RootNotFound {
        /// Missing root path.
        root: PathBuf,
    },
    /// Root path syntax is invalid (e.g., NUL byte or `..` traversal).
    #[error("invalid observed root {root}: {reason}")]
    InvalidRoot {
        /// Invalid root path.
        root: PathBuf,
        /// Validation failure description.
        reason: String,
    },
    /// Subscription setup or retry backoff was cancelled.
    #[error("file observer subscription cancelled")]
    Cancelled,
    /// Underlying `notify` watcher failed.
    #[error("file watcher error for {root}: {message}")]
    Watch {
        /// Target root path.
        root: PathBuf,
        /// OS/watcher error message.
        message: String,
    },
    /// `fs-budget` rejected or closed permit acquisition.
    #[error(transparent)]
    Budget(#[from] FsBudgetError),
    /// Referenced subscription does not exist.
    #[error("file observer subscription not found: {0}")]
    SubscriptionNotFound(SubscriptionId),
}

impl FileObserverError {
    /// Stable programmatic error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ObservationLimit(_) => "file_observation_limit",
            Self::RootNotFound { .. } => "ENOENT",
            Self::InvalidRoot { .. } => "invalid_root",
            Self::Cancelled => "cancelled",
            Self::Watch { .. } => "watch_error",
            Self::Budget(_) => "fs_budget_error",
            Self::SubscriptionNotFound(_) => "subscription_not_found",
        }
    }
}

/// Ignore rules controlling inventory pruning, directory-level watches, and event filtering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IgnoreRules {
    /// Directory basenames pruned everywhere in the tree (e.g., `.git`, `node_modules`).
    pub ignored_dir_names: Vec<String>,
    /// Simple relative glob/prefix/exact rules (forward slashes).
    pub ignored_patterns: Vec<String>,
}

impl IgnoreRules {
    /// Creates empty ignore rules (nothing ignored).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Creates default workspace ignore rules pruning heavy generated/VCS directories.
    pub fn default_workspace() -> Self {
        Self {
            ignored_dir_names: DEFAULT_IGNORED_DIR_NAMES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            ignored_patterns: Vec::new(),
        }
    }

    /// Returns `true` if `rel_path` (normalized to forward slashes, relative to root) is ignored.
    pub fn matches(&self, rel_path: &str, is_dir: bool) -> bool {
        let normalized = rel_path.replace('\\', "/");
        let trimmed = normalized.trim_matches('/');
        if trimmed.is_empty() {
            return false;
        }

        // Check ignored directory names against all path segments (or all parent segments for files).
        let segments: Vec<&str> = trimmed.split('/').collect();
        let dir_segments = if is_dir {
            &segments[..]
        } else if segments.len() > 1 {
            &segments[..segments.len() - 1]
        } else {
            &[]
        };
        for seg in dir_segments {
            if self.ignored_dir_names.iter().any(|name| name == seg) {
                return true;
            }
        }

        let file_name = segments.last().copied().unwrap_or(trimmed);
        for raw in &self.ignored_patterns {
            let pat = raw.trim().replace('\\', "/");
            if pat.is_empty() || pat.starts_with('#') {
                continue;
            }
            let dir_only = pat.ends_with('/');
            let pat = pat.trim_start_matches('/').trim_end_matches('/');
            if pat.is_empty() {
                continue;
            }

            if dir_only {
                let matches_dir = trimmed == pat
                    || trimmed.starts_with(&format!("{pat}/"))
                    || (!pat.contains('/') && dir_segments.contains(&pat));
                if matches_dir {
                    return true;
                }
                continue;
            }

            if let Some(prefix) = pat.strip_suffix("/**") {
                if trimmed == prefix || trimmed.starts_with(&format!("{prefix}/")) {
                    return true;
                }
                continue;
            }

            if let Some(prefix) = pat.strip_suffix("/*") {
                if let Some(rest) = trimmed.strip_prefix(&format!("{prefix}/"))
                    && !rest.contains('/')
                {
                    return true;
                }
                continue;
            }

            if let Some(ext) = pat.strip_prefix("*.") {
                if file_name.ends_with(&format!(".{ext}")) {
                    return true;
                }
                continue;
            }

            if let Some(prefix) = pat.strip_suffix('*')
                && !pat.contains('/')
                && file_name.starts_with(prefix)
            {
                return true;
            }

            if trimmed == pat
                || trimmed.starts_with(&format!("{pat}/"))
                || (!pat.contains('/') && file_name == pat)
            {
                return true;
            }
        }

        false
    }
}

/// Configuration knobs for [`FileObserverService`].
#[derive(Debug, Clone)]
pub struct FileObserverConfig {
    /// Maximum ignore-pruned inventory entries per root (default `250,000`).
    pub max_inventory_entries: usize,
    /// Concurrent `stat` limit for inventory scanning and safety audits (default `32`).
    pub stat_concurrency: usize,
    /// Backoff retry ladder for transient subscription errors (default `[30s, 5min, 1h]`).
    pub backoff_ladder: Vec<Duration>,
    /// Maximum positive jitter fraction added on top of backoff delays (default `0.20`).
    pub backoff_max_jitter_fraction: f64,
    /// Quiet period after activity before a safety audit runs (default `30s`).
    pub safety_audit_debounce: Duration,
    /// Minimum spacing between consecutive safety audits (default `30s`).
    pub safety_audit_min_interval: Duration,
    /// Maximum starvation ceiling forcing a safety audit during continuous activity (`5min`).
    pub safety_audit_max_wait: Duration,
    /// Periodic root-existence check interval (Windows root-deletion guard, default `250ms`).
    pub root_check_interval: Duration,
    /// Bounded raw watcher event channel capacity (default `1024`).
    pub event_channel_capacity: usize,
}

impl Default for FileObserverConfig {
    fn default() -> Self {
        Self {
            max_inventory_entries: DEFAULT_MAX_INVENTORY_ENTRIES,
            stat_concurrency: DEFAULT_STAT_CONCURRENCY,
            backoff_ladder: BACKOFF_LADDER.to_vec(),
            backoff_max_jitter_fraction: BACKOFF_MAX_JITTER_FRACTION,
            safety_audit_debounce: SAFETY_AUDIT_DEBOUNCE,
            safety_audit_min_interval: SAFETY_AUDIT_MIN_INTERVAL,
            safety_audit_max_wait: SAFETY_AUDIT_MAX_WAIT,
            root_check_interval: DEFAULT_ROOT_CHECK_INTERVAL,
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
        }
    }
}

/// Options for [`FileObserverService::subscribe`].
#[derive(Debug, Clone)]
pub struct SubscribeOptions {
    /// Directory root to observe recursively.
    pub root: PathBuf,
    /// Initial observation precision (`Full` maintains inventory; `Changes` skips it).
    pub precision: FileObservationPrecision,
    /// Initial ignore rules.
    pub ignore: IgnoreRules,
    /// Cancellation token cancelling initial setup and retry backoff.
    pub cancel: CancellationToken,
    /// Optional cap on total startup attempts (`None` retries until cancelled on transient errors).
    pub max_attempts: Option<usize>,
}

impl SubscribeOptions {
    /// Creates default `Full`-precision options for `root`.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            precision: FileObservationPrecision::Full,
            ignore: IgnoreRules::default_workspace(),
            cancel: CancellationToken::new(),
            max_attempts: None,
        }
    }
}

/// Callback invoked for each observed event.
pub type EventCallback = Arc<dyn Fn(FileObserverEvent) + Send + Sync>;

/// Computes the backoff retry delay for zero-based `attempt` using `ladder` and `jitter_unit`
/// clamped to `0.0..=1.0`, adding up to `max_jitter_fraction` (default `20%`) positive jitter.
pub fn compute_backoff_delay(
    attempt: usize,
    ladder: &[Duration],
    max_jitter_fraction: f64,
    jitter_unit: f64,
) -> Duration {
    if ladder.is_empty() {
        return Duration::ZERO;
    }
    let idx = attempt.min(ladder.len() - 1);
    let base = ladder[idx];
    let jitter_frac = max_jitter_fraction.clamp(0.0, 1.0) * jitter_unit.clamp(0.0, 1.0);
    let extra_secs = base.as_secs_f64() * jitter_frac;
    base.saturating_add(Duration::from_secs_f64(extra_secs))
}

/// Convenience helper computing the default `30s -> 5min -> 1h` (+ up to `20%` jitter) delay.
pub fn backoff_delay(attempt: usize, jitter_unit: f64) -> Duration {
    compute_backoff_delay(
        attempt,
        &BACKOFF_LADDER,
        BACKOFF_MAX_JITTER_FRACTION,
        jitter_unit,
    )
}

fn sample_jitter_unit() -> f64 {
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_err() {
        return 0.0;
    }
    let raw = u64::from_le_bytes(buf);
    (raw as f64) / (u64::MAX as f64)
}

/// Scheduler enforcing post-activity debounce, minimum interval, and starvation ceiling for
/// safety audits on native recursive watchers.
#[derive(Debug, Clone)]
pub struct SafetyAuditScheduler {
    debounce: Duration,
    min_interval: Duration,
    max_wait: Duration,
    pending_since: Option<Instant>,
    last_activity_at: Option<Instant>,
    last_audit_at: Option<Instant>,
}

impl SafetyAuditScheduler {
    /// Creates a new scheduler with explicit timing bounds.
    pub fn new(debounce: Duration, min_interval: Duration, max_wait: Duration) -> Self {
        Self {
            debounce,
            min_interval,
            max_wait,
            pending_since: None,
            last_activity_at: None,
            last_audit_at: None,
        }
    }

    /// Records filesystem activity at `now`.
    pub fn record_activity(&mut self, now: Instant) {
        if self.pending_since.is_none() {
            self.pending_since = Some(now);
        }
        self.last_activity_at = Some(now);
    }

    /// Returns the next deadline when a safety audit should execute, if activity is pending.
    pub fn next_deadline(&self) -> Option<Instant> {
        let pending_since = self.pending_since?;
        let last_activity = self.last_activity_at?;
        let debounce_due = last_activity + self.debounce;
        let starvation_due = pending_since + self.max_wait;
        let due = debounce_due.min(starvation_due);
        Some(match self.last_audit_at {
            Some(last_audit) => due.max(last_audit + self.min_interval),
            None => due,
        })
    }

    /// Returns `true` and marks an audit executed if the next deadline has arrived at `now`.
    pub fn poll_due(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.next_deadline() else {
            return false;
        };
        if now >= deadline {
            self.last_audit_at = Some(now);
            self.pending_since = None;
            self.last_activity_at = None;
            true
        } else {
            false
        }
    }
}

/// Metadata stored per entry in the ignore-pruned directory inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryEntry {
    /// Whether this entry is a directory.
    pub is_dir: bool,
    /// File length in bytes (`0` for directories).
    pub len: u64,
    /// Last modification time if available.
    pub modified: Option<SystemTime>,
}

/// Lightweight directory identity snapshot used to detect root deletion or replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootIdentity {
    #[cfg(windows)]
    volume_serial: u32,
    #[cfg(windows)]
    file_index_high: u32,
    #[cfg(windows)]
    file_index_low: u32,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

/// Captures the identity of an existing directory root for external deletion/replacement detection.
pub fn capture_root_identity(root: &Path) -> Option<RootIdentity> {
    let meta = std::fs::metadata(root).ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(RootIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
        };

        let wide: Vec<u16> = root
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated; requesting attribute query only with full sharing so
        // external deletion/rename is never blocked.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `handle` is open and `info` is valid writable memory.
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        // SAFETY: `handle` was opened by `CreateFileW` above.
        unsafe {
            CloseHandle(handle);
        }
        if ok == 0 {
            return None;
        }
        Some(RootIdentity {
            volume_serial: info.dwVolumeSerialNumber,
            file_index_high: info.nFileIndexHigh,
            file_index_low: info.nFileIndexLow,
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        Some(RootIdentity {})
    }
}

/// Checks whether the observed root still exists as the same directory.
pub fn is_root_alive(root: &Path, initial_identity: Option<RootIdentity>) -> bool {
    let Ok(meta) = std::fs::metadata(root) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    if let Some(expected) = initial_identity {
        match capture_root_identity(root) {
            Some(current) => current == expected,
            None => false,
        }
    } else {
        true
    }
}

/// Result of planning directory-level watches (used by Linux `inotify` backend and unit tests).
#[derive(Debug, Clone, Default)]
pub struct DirectoryScanResult {
    /// Non-ignored directories relative to root (includes `""` for root itself).
    pub watched_dirs: HashSet<PathBuf>,
    /// Ignore-pruned inventory keyed by forward-slash relative path.
    pub inventory: HashMap<String, InventoryEntry>,
}

/// Scans `root` (or `start_rel` subtree) using `budget` with strict non-nested permit acquisition.
///
/// Each `read_dir` acquires a single permit from `pool`, reads entry metadata into a local `Vec`,
/// **drops the permit immediately**, and only then enqueues child directories.
/// If `max_entries` is provided and exceeded, returns [`FileObservationLimitError`].
pub async fn scan_directory_tree(
    root: &Path,
    start_abs: &Path,
    ignore: &IgnoreRules,
    budget: &FsBudget,
    pool: FsPool,
    collect_inventory: bool,
    max_entries: Option<usize>,
) -> Result<DirectoryScanResult, FileObserverError> {
    let root_owned = root.to_path_buf();
    let start_owned = resolve_best_effort(start_abs);
    if !start_owned.is_dir() {
        return Err(FileObserverError::RootNotFound { root: root_owned });
    }

    let mut result = DirectoryScanResult::default();
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    if visited.insert(start_owned.clone()) {
        result.watched_dirs.insert(start_owned.clone());
        queue.push_back(start_owned);
    }

    while let Some(dir) = queue.pop_front() {
        // Acquire ONE permit for this directory read only, then drop it BEFORE follow-up work.
        let permit = budget.acquire(pool).await?;
        let dir_for_read = dir.clone();
        let entries = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut out = Vec::new();
            let rd = std::fs::read_dir(&dir_for_read)?;
            for item in rd.flatten() {
                let path = item.path();
                let Ok(ft) = item.file_type() else {
                    continue;
                };
                // Do not traverse symlinks to avoid cycles and root escapes.
                if ft.is_symlink() {
                    continue;
                }
                let is_dir = ft.is_dir();
                out.push((path, is_dir));
            }
            Ok::<_, std::io::Error>(out)
        })
        .await
        .map_err(|e| FileObserverError::Watch {
            root: root_owned.clone(),
            message: format!("scan task join error: {e}"),
        })?;

        let Ok(children) = entries else {
            // Directory may have vanished concurrently during scan; skip without failing root.
            continue;
        };

        for (child_path, is_dir) in children {
            let Some(rel) = relative_inside_root(&root_owned, &child_path) else {
                continue;
            };
            if ignore.matches(&rel, is_dir) {
                continue;
            }

            if collect_inventory {
                // Bounded `stat` concurrency (default 32) on inventory entries.
                let stat_permit = budget.acquire_stat().await?;
                let child_for_stat = child_path.clone();
                let meta_opt = tokio::task::spawn_blocking(move || {
                    let _sp = stat_permit;
                    std::fs::symlink_metadata(&child_for_stat).ok()
                })
                .await
                .ok()
                .flatten();

                let entry = meta_opt
                    .map(|m| InventoryEntry {
                        is_dir: m.is_dir(),
                        len: if m.is_dir() { 0 } else { m.len() },
                        modified: m.modified().ok(),
                    })
                    .unwrap_or(InventoryEntry {
                        is_dir,
                        len: 0,
                        modified: None,
                    });

                let next_count = result.inventory.len() + 1;
                if let Some(limit) = max_entries
                    && next_count > limit
                {
                    return Err(FileObserverError::ObservationLimit(
                        FileObservationLimitError {
                            root: root_owned,
                            limit,
                            observed: next_count,
                        },
                    ));
                }
                result.inventory.insert(rel, entry);
            }

            if is_dir {
                let resolved_child = resolve_best_effort(&child_path);
                if relative_inside_root(&root_owned, &resolved_child).is_some()
                    && visited.insert(resolved_child.clone())
                {
                    result.watched_dirs.insert(resolved_child.clone());
                    queue.push_back(resolved_child);
                }
            }
        }
    }

    Ok(result)
}

/// Computes scoped watch updates after a directory rename without rewalking the entire root.
///
/// Returns `(dirs_to_unwatch, dirs_to_watch, updated_inventory_diff)`.
pub async fn repair_renamed_directory_scope(
    root: &Path,
    old_abs: Option<&Path>,
    new_abs: Option<&Path>,
    watched_dirs: &mut HashSet<PathBuf>,
    ignore: &IgnoreRules,
    budget: &FsBudget,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), FileObserverError> {
    let mut to_unwatch = Vec::new();
    if let Some(old_path) = old_abs {
        let old_norm = resolve_best_effort(old_path);
        let stale: Vec<PathBuf> = watched_dirs
            .iter()
            .filter(|d| *d == &old_norm || d.starts_with(&old_norm))
            .cloned()
            .collect();
        for dir in stale {
            if !dir.is_dir() && watched_dirs.remove(&dir) {
                to_unwatch.push(dir);
            }
        }
    }

    let mut to_watch = Vec::new();
    if let Some(new_path) = new_abs {
        let new_norm = resolve_best_effort(new_path);
        if new_norm.is_dir()
            && let Some(rel) = relative_inside_root(root, &new_norm)
            && !ignore.matches(&rel, true)
        {
            let scanned =
                scan_directory_tree(root, &new_norm, ignore, budget, FsPool::Live, false, None)
                    .await?;
            for dir in scanned.watched_dirs {
                if watched_dirs.insert(dir.clone()) {
                    to_watch.push(dir);
                }
            }
        }
    }

    Ok((to_unwatch, to_watch))
}

enum WorkerCommand {
    UpdateIgnore {
        new_ignore: Arc<IgnoreRules>,
        ack: oneshot::Sender<()>,
    },
    Stop,
}

enum RawWatcherMessage {
    Notify(Result<Event, notify::Error>),
}

struct SubscriptionHandle {
    root: PathBuf,
    active: Arc<AtomicBool>,
    raw_stopped: Arc<AtomicBool>,
    ignore: Arc<RwLock<Arc<IgnoreRules>>>,
    generation: Arc<AtomicU64>,
    cancel: CancellationToken,
    cmd_tx: mpsc::Sender<WorkerCommand>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// Cross-platform recursive file observer service with awaited barrier semantics.
pub struct FileObserverService {
    config: FileObserverConfig,
    budget: FsBudget,
    next_id: AtomicU64,
    subscriptions: tokio::sync::Mutex<HashMap<SubscriptionId, Arc<SubscriptionHandle>>>,
}

impl Default for FileObserverService {
    fn default() -> Self {
        Self::new(FileObserverConfig::default())
    }
}

impl FileObserverService {
    /// Creates a new [`FileObserverService`] with an isolated default [`FsBudget`].
    pub fn new(config: FileObserverConfig) -> Self {
        let budget = FsBudget::new(
            crate::fs_budget::DEFAULT_SCAN_CONCURRENCY,
            crate::fs_budget::DEFAULT_LIVE_CONCURRENCY,
            config.stat_concurrency,
        );
        Self::with_budget(config, budget)
    }

    /// Creates a new [`FileObserverService`] sharing a global [`FsBudget`].
    pub fn with_budget(config: FileObserverConfig, budget: FsBudget) -> Self {
        Self {
            config,
            budget,
            next_id: AtomicU64::new(1),
            subscriptions: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Returns the shared [`FsBudget`] used by this service.
    pub fn budget(&self) -> &FsBudget {
        &self.budget
    }

    /// Returns the number of active subscriptions.
    pub async fn active_subscription_count(&self) -> usize {
        self.subscriptions.lock().await.len()
    }

    /// Starts observing `options.root`, retrying transient failures along the backoff ladder
    /// (`30s -> 5min -> 1h` + up to `20%` jitter) until success, cancellation, or `max_attempts`.
    ///
    /// [`FileObserverError::ObservationLimit`] and [`FileObserverError::InvalidRoot`] return
    /// immediately without retrying so callers can downgrade to `precision: "changes"` or report
    /// the error.
    pub async fn subscribe(
        &self,
        options: SubscribeOptions,
        on_event: EventCallback,
    ) -> Result<SubscriptionId, FileObserverError> {
        validate_root_syntax(&options.root)?;

        let mut attempt = 0usize;
        loop {
            if options.cancel.is_cancelled() {
                return Err(FileObserverError::Cancelled);
            }

            let sub_id = SubscriptionId(self.next_id.fetch_add(1, Ordering::Relaxed));
            match self
                .try_start_subscription(sub_id, &options, Arc::clone(&on_event))
                .await
            {
                Ok(handle) => {
                    self.subscriptions.lock().await.insert(sub_id, handle);
                    return Ok(sub_id);
                }
                Err(err @ FileObserverError::ObservationLimit(_))
                | Err(err @ FileObserverError::InvalidRoot { .. })
                | Err(err @ FileObserverError::Budget(_))
                | Err(err @ FileObserverError::Cancelled) => return Err(err),
                Err(err) => {
                    if options
                        .max_attempts
                        .is_some_and(|max| attempt.saturating_add(1) >= max)
                    {
                        return Err(err);
                    }
                    let delay = compute_backoff_delay(
                        attempt,
                        &self.config.backoff_ladder,
                        self.config.backoff_max_jitter_fraction,
                        sample_jitter_unit(),
                    );
                    attempt = attempt.saturating_add(1);
                    tokio::select! {
                        () = options.cancel.cancelled() => {
                            return Err(FileObserverError::Cancelled);
                        }
                        () = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }

    /// Awaited barrier: updates ignore rules for `id` and does not return until queued events
    /// have been drained under the new rules and any in-flight emission has finished.
    pub async fn update_ignore(
        &self,
        id: &SubscriptionId,
        ignore: IgnoreRules,
    ) -> Result<(), FileObserverError> {
        let handle = {
            let guard = self.subscriptions.lock().await;
            guard
                .get(id)
                .cloned()
                .ok_or(FileObserverError::SubscriptionNotFound(*id))?
        };

        let new_ignore = Arc::new(ignore);
        {
            let mut slot = handle.ignore.write().unwrap_or_else(|e| e.into_inner());
            *slot = Arc::clone(&new_ignore);
        }
        handle.generation.fetch_add(1, Ordering::AcqRel);

        let (ack_tx, ack_rx) = oneshot::channel();
        if handle
            .cmd_tx
            .send(WorkerCommand::UpdateIgnore {
                new_ignore,
                ack: ack_tx,
            })
            .await
            .is_ok()
        {
            let _ = ack_rx.await;
        }
        Ok(())
    }

    /// Awaited barrier: stops observation for `id`, closes the underlying watcher handle, and
    /// awaits worker shutdown so no further events can be emitted after this future resolves.
    pub async fn unsubscribe(&self, id: &SubscriptionId) -> bool {
        let handle = self.subscriptions.lock().await.remove(id);
        let Some(handle) = handle else {
            return false;
        };
        stop_subscription_handle(&handle).await;
        true
    }

    /// Unsubscribes all active subscriptions and awaits full shutdown.
    pub async fn shutdown(&self) {
        let handles: Vec<Arc<SubscriptionHandle>> = {
            let mut guard = self.subscriptions.lock().await;
            guard.drain().map(|(_, h)| h).collect()
        };
        for handle in handles {
            stop_subscription_handle(&handle).await;
        }
    }

    /// Awaited catch-all barrier: stops every active [`SubscriptionHandle`] whose `root`
    /// matches or lies inside `cwd` (checking canonical, verbatim-stripped, and raw lexical
    /// forms case-insensitively on Windows) and awaits full watcher handle teardown.
    pub async fn unsubscribe_cwd(&self, cwd: &Path) -> usize {
        let targets = observer_path_forms(cwd);
        let handles: Vec<Arc<SubscriptionHandle>> = {
            let mut guard = self.subscriptions.lock().await;
            let matching_ids: Vec<SubscriptionId> = guard
                .iter()
                .filter_map(|(id, handle)| {
                    observer_path_matches_or_under(&handle.root, &targets).then_some(*id)
                })
                .collect();
            let mut removed = Vec::with_capacity(matching_ids.len());
            for id in matching_ids {
                if let Some(handle) = guard.remove(&id) {
                    removed.push(handle);
                }
            }
            removed
        };
        let count = handles.len();
        for handle in handles {
            stop_subscription_handle(&handle).await;
        }
        count
    }

    async fn try_start_subscription(
        &self,
        sub_id: SubscriptionId,
        options: &SubscribeOptions,
        on_event: EventCallback,
    ) -> Result<Arc<SubscriptionHandle>, FileObserverError> {
        let root_input = options.root.clone();
        let canonical = tokio::task::spawn_blocking(move || {
            let canon = std::fs::canonicalize(&root_input)?;
            if !canon.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    "not a directory",
                ));
            }
            Ok(resolve_best_effort(&canon))
        })
        .await
        .map_err(|e| FileObserverError::Watch {
            root: options.root.clone(),
            message: format!("root validation join error: {e}"),
        })?
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FileObserverError::RootNotFound {
                    root: options.root.clone(),
                }
            } else {
                FileObserverError::Watch {
                    root: options.root.clone(),
                    message: e.to_string(),
                }
            }
        })?;

        let root_for_id = canonical.clone();
        let initial_identity =
            tokio::task::spawn_blocking(move || capture_root_identity(&root_for_id))
                .await
                .ok()
                .flatten();

        let collect_inventory = options.precision == FileObservationPrecision::Full;
        let max_entries = collect_inventory.then_some(self.config.max_inventory_entries);

        // Initial scan populates watches/inventory and emits ZERO events.
        // On Windows/macOS (`RecursiveMode::Recursive`), `Changes` precision does not maintain
        // an inventory or per-directory watch list, so skip the expensive tree pre-walk.
        let initial_scan = if cfg!(not(target_os = "linux")) && !collect_inventory {
            DirectoryScanResult::default()
        } else {
            scan_directory_tree(
                &canonical,
                &canonical,
                &options.ignore,
                &self.budget,
                FsPool::Scan,
                collect_inventory,
                max_entries,
            )
            .await?
        };

        let active = Arc::new(AtomicBool::new(true));
        let raw_stopped = Arc::new(AtomicBool::new(false));
        let root_deleted = Arc::new(AtomicBool::new(false));
        let root_deleted_notify = Arc::new(Notify::new());
        let ignore_arc = Arc::new(RwLock::new(Arc::new(options.ignore.clone())));
        let generation = Arc::new(AtomicU64::new(0));
        let cancel = options.cancel.child_token();

        let (raw_tx, raw_rx) = mpsc::channel(self.config.event_channel_capacity.max(16));
        let (cmd_tx, cmd_rx) = mpsc::channel(64);

        let watcher = create_platform_watcher(
            canonical.clone(),
            initial_identity,
            &initial_scan.watched_dirs,
            Arc::clone(&raw_stopped),
            Arc::clone(&root_deleted),
            Arc::clone(&root_deleted_notify),
            raw_tx,
        )
        .await?;

        let root_for_handle = canonical.clone();
        let ctx = WorkerContext {
            sub_id,
            root: canonical,
            initial_identity,
            degraded: options.precision == FileObservationPrecision::Changes,
            active: Arc::clone(&active),
            raw_stopped: Arc::clone(&raw_stopped),
            root_deleted,
            root_deleted_notify,
            ignore: Arc::clone(&ignore_arc),
            generation: Arc::clone(&generation),
            cancel: cancel.clone(),
            budget: self.budget.clone(),
            config: self.config.clone(),
            on_event,
        };

        let worker = tokio::spawn(run_observer_worker(
            ctx,
            watcher,
            initial_scan,
            raw_rx,
            cmd_rx,
        ));

        Ok(Arc::new(SubscriptionHandle {
            root: root_for_handle,
            active,
            raw_stopped,
            ignore: ignore_arc,
            generation,
            cancel,
            cmd_tx,
            worker: Mutex::new(Some(worker)),
        }))
    }
}

async fn stop_subscription_handle(handle: &SubscriptionHandle) {
    handle.active.store(false, Ordering::Release);
    handle.raw_stopped.store(true, Ordering::Release);
    handle.cancel.cancel();
    let _ = handle.cmd_tx.send(WorkerCommand::Stop).await;
    let join = handle
        .worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(task) = join {
        let _ = task.await;
    }
}

fn validate_root_syntax(root: &Path) -> Result<(), FileObserverError> {
    if let Some(raw) = root.to_str()
        && raw.contains('\0')
    {
        return Err(FileObserverError::InvalidRoot {
            root: root.to_path_buf(),
            reason: "root path contains NUL byte".to_owned(),
        });
    }
    if root.as_os_str().is_empty() {
        return Err(FileObserverError::InvalidRoot {
            root: root.to_path_buf(),
            reason: "root path is empty".to_owned(),
        });
    }
    if root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(FileObserverError::InvalidRoot {
            root: root.to_path_buf(),
            reason: "root path must not contain '..' traversal".to_owned(),
        });
    }
    Ok(())
}

async fn create_platform_watcher(
    root: PathBuf,
    initial_identity: Option<RootIdentity>,
    watched_dirs: &HashSet<PathBuf>,
    raw_stopped: Arc<AtomicBool>,
    root_deleted: Arc<AtomicBool>,
    root_deleted_notify: Arc<Notify>,
    raw_tx: mpsc::Sender<RawWatcherMessage>,
) -> Result<RecommendedWatcher, FileObserverError> {
    let root_for_err = root.clone();
    let dirs_to_watch: Vec<PathBuf> = watched_dirs.iter().cloned().collect();

    tokio::task::spawn_blocking(move || {
        let root_cb = root.clone();
        let mut watcher = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                if raw_stopped.load(Ordering::Acquire) {
                    return;
                }
                // Fast root-deletion guard right inside the notify callback thread to halt
                // tight Windows `rename` CPU spin loops before queueing floods of events.
                let suspect_deleted = match &res {
                    Ok(ev) => is_potential_root_disappearance(&root_cb, ev),
                    Err(_) => true,
                };
                if suspect_deleted && !is_root_alive(&root_cb, initial_identity) {
                    raw_stopped.store(true, Ordering::Release);
                    root_deleted.store(true, Ordering::Release);
                    root_deleted_notify.notify_one();
                    return;
                }
                let _ = raw_tx.try_send(RawWatcherMessage::Notify(res));
            },
            NotifyConfig::default(),
        )
        .map_err(|e| FileObserverError::Watch {
            root: root.clone(),
            message: e.to_string(),
        })?;

        #[cfg(target_os = "linux")]
        {
            // Linux strictly uses directory-level NonRecursive watches (never recursive per-file).
            for dir in dirs_to_watch {
                if let Err(e) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
                    // Tolerate directories that disappeared between scan and watch registration.
                    if dir == root {
                        return Err(FileObserverError::Watch {
                            root: root.clone(),
                            message: e.to_string(),
                        });
                    }
                }
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = dirs_to_watch;
            // Windows / macOS use a single-root native recursive watcher.
            watcher
                .watch(&root, RecursiveMode::Recursive)
                .map_err(|e| FileObserverError::Watch {
                    root: root.clone(),
                    message: e.to_string(),
                })?;
        }

        Ok(watcher)
    })
    .await
    .map_err(|e| FileObserverError::Watch {
        root: root_for_err,
        message: format!("watcher creation join error: {e}"),
    })?
}

fn is_potential_root_disappearance(root: &Path, ev: &Event) -> bool {
    let kind_matches = matches!(
        ev.kind,
        EventKind::Remove(RemoveKind::Folder | RemoveKind::Any)
            | EventKind::Modify(ModifyKind::Name(_))
    );
    if !kind_matches {
        return false;
    }
    if ev.paths.is_empty() {
        return true;
    }
    ev.paths.iter().any(|p| {
        let norm = resolve_best_effort(p);
        norm == root || root.starts_with(&norm)
    })
}

struct WorkerContext {
    sub_id: SubscriptionId,
    root: PathBuf,
    initial_identity: Option<RootIdentity>,
    degraded: bool,
    active: Arc<AtomicBool>,
    raw_stopped: Arc<AtomicBool>,
    root_deleted: Arc<AtomicBool>,
    root_deleted_notify: Arc<Notify>,
    ignore: Arc<RwLock<Arc<IgnoreRules>>>,
    generation: Arc<AtomicU64>,
    cancel: CancellationToken,
    budget: FsBudget,
    config: FileObserverConfig,
    on_event: EventCallback,
}

async fn run_observer_worker(
    mut ctx: WorkerContext,
    watcher: RecommendedWatcher,
    mut scan_state: DirectoryScanResult,
    mut raw_rx: mpsc::Receiver<RawWatcherMessage>,
    mut cmd_rx: mpsc::Receiver<WorkerCommand>,
) {
    let mut watcher_opt = Some(watcher);
    let mut initial_snapshot: HashMap<String, InventoryEntry> = if ctx.degraded {
        HashMap::new()
    } else {
        scan_state.inventory.clone()
    };
    let mut audit_scheduler = SafetyAuditScheduler::new(
        ctx.config.safety_audit_debounce,
        ctx.config.safety_audit_min_interval,
        ctx.config.safety_audit_max_wait,
    );
    let mut root_check_tick = tokio::time::interval(
        ctx.config
            .root_check_interval
            .max(Duration::from_millis(20)),
    );
    root_check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if ctx.root_deleted.load(Ordering::Acquire) {
            emit_root_deleted_and_close(&ctx, &mut watcher_opt).await;
            return;
        }

        let next_audit_sleep = async {
            match audit_scheduler.next_deadline() {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => {
                break;
            }
            () = ctx.root_deleted_notify.notified() => {
                emit_root_deleted_and_close(&ctx, &mut watcher_opt).await;
                return;
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(WorkerCommand::Stop) | None => break,
                    Some(WorkerCommand::UpdateIgnore { new_ignore, ack }) => {
                        // Drain queued raw events under the NEW ignore rules so no stale event
                        // matching the new rules can slip through after the barrier returns.
                        let mut queued = Vec::new();
                        while let Ok(msg) = raw_rx.try_recv() {
                            queued.push(msg);
                        }
                        if let Some(ref mut w) = watcher_opt {
                            #[cfg(target_os = "linux")]
                            {
                                reconcile_linux_watches_for_ignore(
                                    &ctx,
                                    w,
                                    &mut scan_state.watched_dirs,
                                    &new_ignore,
                                )
                                .await;
                            }
                            let _ = w;
                        }
                        if !ctx.degraded {
                            scan_state.inventory.retain(|rel, entry| !new_ignore.matches(rel, entry.is_dir));
                        }
                        for msg in queued {
                            if handle_raw_message(
                                &ctx,
                                &mut watcher_opt,
                                &mut scan_state,
                                &mut initial_snapshot,
                                &mut audit_scheduler,
                                msg,
                                &new_ignore,
                            )
                            .await
                            {
                                let _ = ack.send(());
                                drop_watcher(watcher_opt.take(), &ctx.root).await;
                                return;
                            }
                        }
                        let _ = ack.send(());
                    }
                }
            }
            maybe_raw = raw_rx.recv() => {
                let Some(msg) = maybe_raw else {
                    break;
                };
                let ignore_snapshot = ctx
                    .ignore
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if handle_raw_message(
                    &ctx,
                    &mut watcher_opt,
                    &mut scan_state,
                    &mut initial_snapshot,
                    &mut audit_scheduler,
                    msg,
                    &ignore_snapshot,
                )
                .await
                {
                    break;
                }
            }
            _ = root_check_tick.tick() => {
                let root_chk = ctx.root.clone();
                let id_chk = ctx.initial_identity;
                let alive = tokio::task::spawn_blocking(move || is_root_alive(&root_chk, id_chk))
                    .await
                    .unwrap_or(false);
                if !alive {
                    emit_root_deleted_and_close(&ctx, &mut watcher_opt).await;
                    return;
                }
            }
            () = next_audit_sleep => {
                if audit_scheduler.poll_due(Instant::now()) && ctx.active.load(Ordering::Acquire) {
                    if !ctx.degraded {
                        let ignore_snapshot = ctx
                            .ignore
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        match scan_directory_tree(
                            &ctx.root,
                            &ctx.root,
                            &ignore_snapshot,
                            &ctx.budget,
                            FsPool::Scan,
                            true,
                            Some(ctx.config.max_inventory_entries),
                        )
                        .await
                        {
                            Ok(refreshed) => {
                                scan_state.inventory = refreshed.inventory;
                            }
                            Err(FileObserverError::ObservationLimit(limit_err)) => {
                                ctx.degraded = true;
                                scan_state.inventory.clear();
                                emit_event(&ctx, FileObserverEvent::Error {
                                    subscription_id: ctx.sub_id,
                                    root: ctx.root.clone(),
                                    code: "file_observation_limit".to_owned(),
                                    message: limit_err.to_string(),
                                    fatal: false,
                                });
                            }
                            Err(_) => {}
                        }
                    }
                    emit_event(&ctx, FileObserverEvent::Audit {
                        subscription_id: ctx.sub_id,
                        root: ctx.root.clone(),
                        entries_observed: if ctx.degraded { 0 } else { scan_state.inventory.len() },
                        degraded: ctx.degraded,
                    });
                }
            }
        }
    }

    ctx.active.store(false, Ordering::Release);
    ctx.raw_stopped.store(true, Ordering::Release);
    drop_watcher(watcher_opt.take(), &ctx.root).await;
}

/// Returns `true` if the worker should terminate immediately (e.g., fatal root deletion).
async fn handle_raw_message(
    ctx: &WorkerContext,
    watcher_opt: &mut Option<RecommendedWatcher>,
    scan_state: &mut DirectoryScanResult,
    initial_snapshot: &mut HashMap<String, InventoryEntry>,
    audit_scheduler: &mut SafetyAuditScheduler,
    msg: RawWatcherMessage,
    ignore: &IgnoreRules,
) -> bool {
    match msg {
        RawWatcherMessage::Notify(Err(err)) => {
            let root_chk = ctx.root.clone();
            let id_chk = ctx.initial_identity;
            let alive = tokio::task::spawn_blocking(move || is_root_alive(&root_chk, id_chk))
                .await
                .unwrap_or(false);
            if !alive {
                emit_root_deleted_and_close(ctx, watcher_opt).await;
                return true;
            }
            emit_event(
                ctx,
                FileObserverEvent::Error {
                    subscription_id: ctx.sub_id,
                    root: ctx.root.clone(),
                    code: "watch_error".to_owned(),
                    message: err.to_string(),
                    fatal: false,
                },
            );
            false
        }
        RawWatcherMessage::Notify(Ok(ev)) => {
            if is_potential_root_disappearance(&ctx.root, &ev) {
                let root_chk = ctx.root.clone();
                let id_chk = ctx.initial_identity;
                let alive = tokio::task::spawn_blocking(move || is_root_alive(&root_chk, id_chk))
                    .await
                    .unwrap_or(false);
                if !alive {
                    emit_root_deleted_and_close(ctx, watcher_opt).await;
                    return true;
                }
            }

            let Some(kind) = map_event_kind(ev.kind) else {
                return false;
            };

            let mut had_non_ignored_activity = false;

            // For rename events with 2 paths (`[from, to]`), handle scoped Linux repair & emit once.
            if matches!(
                ev.kind,
                EventKind::Modify(ModifyKind::Name(RenameMode::Both))
            ) && ev.paths.len() == 2
            {
                let old_abs = &ev.paths[0];
                let new_abs = &ev.paths[1];
                let old_rel = relative_inside_root(&ctx.root, &resolve_best_effort(old_abs));
                let new_rel = relative_inside_root(&ctx.root, &resolve_best_effort(new_abs));
                let is_dir = new_abs.is_dir()
                    || old_rel
                        .as_deref()
                        .and_then(|r| scan_state.inventory.get(r))
                        .is_some_and(|e| e.is_dir);

                let old_ignored = old_rel.as_deref().is_none_or(|r| ignore.matches(r, is_dir));
                let new_ignored = new_rel.as_deref().is_none_or(|r| ignore.matches(r, is_dir));
                if let Some(ref r) = old_rel {
                    initial_snapshot.remove(r);
                }
                if let Some(ref r) = new_rel {
                    initial_snapshot.remove(r);
                }

                #[cfg(target_os = "linux")]
                if is_dir
                    && let Some(ref mut w) = *watcher_opt
                    && let Ok((unwatch, watch)) = repair_renamed_directory_scope(
                        &ctx.root,
                        Some(old_abs.as_path()),
                        Some(new_abs.as_path()),
                        &mut scan_state.watched_dirs,
                        ignore,
                        &ctx.budget,
                    )
                    .await
                {
                    apply_linux_watch_delta(w, unwatch, watch).await;
                }

                if !(old_ignored && new_ignored) {
                    if let Some(rel) = new_rel.filter(|_| !new_ignored) {
                        had_non_ignored_activity = true;
                        let _ = update_inventory_entry(
                            ctx,
                            scan_state,
                            initial_snapshot,
                            &rel,
                            new_abs,
                            kind,
                            is_dir,
                        )
                        .await;
                        emit_event(
                            ctx,
                            FileObserverEvent::Change {
                                subscription_id: ctx.sub_id,
                                root: ctx.root.clone(),
                                kind: FileChangeKind::Rename,
                                path: rel,
                                old_path: old_rel.filter(|_| !old_ignored),
                                is_dir,
                            },
                        );
                    } else if let Some(rel) = old_rel.filter(|_| !old_ignored) {
                        had_non_ignored_activity = true;
                        scan_state.inventory.remove(&rel);
                        emit_event(
                            ctx,
                            FileObserverEvent::Change {
                                subscription_id: ctx.sub_id,
                                root: ctx.root.clone(),
                                kind: FileChangeKind::Remove,
                                path: rel,
                                old_path: None,
                                is_dir,
                            },
                        );
                    }
                }
            } else {
                for raw_path in &ev.paths {
                    let resolved = resolve_best_effort(raw_path);
                    let Some(rel) = relative_inside_root(&ctx.root, &resolved) else {
                        continue;
                    };
                    if rel.is_empty() {
                        continue;
                    }
                    let is_dir = matches!(
                        ev.kind,
                        EventKind::Create(CreateKind::Folder)
                            | EventKind::Remove(RemoveKind::Folder)
                    ) || raw_path.is_dir()
                        || scan_state
                            .inventory
                            .get(&rel)
                            .is_some_and(|entry| entry.is_dir);

                    if ignore.matches(&rel, is_dir) {
                        continue;
                    }

                    #[cfg(target_os = "linux")]
                    if is_dir
                        && matches!(
                            kind,
                            FileChangeKind::Create
                                | FileChangeKind::Rename
                                | FileChangeKind::Remove
                        )
                        && let Some(ref mut w) = *watcher_opt
                    {
                        let exists_now = raw_path.is_dir();
                        let old_opt = (kind == FileChangeKind::Remove || !exists_now)
                            .then_some(raw_path.as_path());
                        let new_opt = (kind != FileChangeKind::Remove && exists_now)
                            .then_some(raw_path.as_path());
                        if let Ok((unwatch, watch)) = repair_renamed_directory_scope(
                            &ctx.root,
                            old_opt,
                            new_opt,
                            &mut scan_state.watched_dirs,
                            ignore,
                            &ctx.budget,
                        )
                        .await
                        {
                            apply_linux_watch_delta(w, unwatch, watch).await;
                        }
                    }

                    let stale_initial_event = update_inventory_entry(
                        ctx,
                        scan_state,
                        initial_snapshot,
                        &rel,
                        raw_path,
                        kind,
                        is_dir,
                    )
                    .await;
                    if stale_initial_event {
                        continue;
                    }
                    had_non_ignored_activity = true;
                    emit_event(
                        ctx,
                        FileObserverEvent::Change {
                            subscription_id: ctx.sub_id,
                            root: ctx.root.clone(),
                            kind,
                            path: rel,
                            old_path: None,
                            is_dir,
                        },
                    );
                }
            }

            if had_non_ignored_activity {
                audit_scheduler.record_activity(Instant::now());
            }
            false
        }
    }
}

/// Updates the in-memory inventory for `rel`.
/// Returns `true` if this was a `Create` or `Modify` event for an entry that still matches the
/// pre-subscription `initial_snapshot` on `(is_dir, len, modified)` (e.g. buffered macOS
/// FSEvents replay of files written just before `subscribe`).
async fn update_inventory_entry(
    ctx: &WorkerContext,
    scan_state: &mut DirectoryScanResult,
    initial_snapshot: &mut HashMap<String, InventoryEntry>,
    rel: &str,
    abs: &Path,
    kind: FileChangeKind,
    is_dir: bool,
) -> bool {
    if ctx.degraded {
        return false;
    }
    if kind == FileChangeKind::Remove {
        scan_state.inventory.remove(rel);
        initial_snapshot.remove(rel);
        if is_dir {
            let prefix = format!("{rel}/");
            scan_state.inventory.retain(|k, _| !k.starts_with(&prefix));
            initial_snapshot.retain(|k, _| !k.starts_with(&prefix));
        }
        return false;
    }
    let Ok(stat_permit) = ctx.budget.acquire_stat().await else {
        return false;
    };
    let abs_owned = abs.to_path_buf();
    let meta = tokio::task::spawn_blocking(move || {
        let _sp = stat_permit;
        std::fs::symlink_metadata(&abs_owned).ok()
    })
    .await
    .ok()
    .flatten();
    if let Some(m) = meta {
        let new_entry = InventoryEntry {
            is_dir: m.is_dir(),
            len: if m.is_dir() { 0 } else { m.len() },
            modified: m.modified().ok(),
        };
        if matches!(kind, FileChangeKind::Create | FileChangeKind::Modify) {
            if let Some(prev) = initial_snapshot.get(rel)
                && prev.is_dir == new_entry.is_dir
                && prev.len == new_entry.len
                && prev.modified.is_some()
                && prev.modified == new_entry.modified
            {
                return true;
            }
            initial_snapshot.remove(rel);
        }
        if scan_state.inventory.contains_key(rel)
            || scan_state.inventory.len() < ctx.config.max_inventory_entries
        {
            scan_state.inventory.insert(rel.to_owned(), new_entry);
        }
    }
    false
}

async fn emit_root_deleted_and_close(
    ctx: &WorkerContext,
    watcher_opt: &mut Option<RecommendedWatcher>,
) {
    ctx.raw_stopped.store(true, Ordering::Release);
    ctx.active.store(false, Ordering::Release);
    // Close and drop the underlying OS watcher handle BEFORE emitting ENOENT so callers observe
    // that the handle is already released when ENOENT arrives.
    drop_watcher(watcher_opt.take(), &ctx.root).await;
    (ctx.on_event)(FileObserverEvent::Error {
        subscription_id: ctx.sub_id,
        root: ctx.root.clone(),
        code: "ENOENT".to_owned(),
        message: format!("observed root was deleted: {}", ctx.root.display()),
        fatal: true,
    });
}

async fn drop_watcher(watcher: Option<RecommendedWatcher>, root: &Path) {
    if let Some(mut w) = watcher {
        let root_owned = root.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = w.unwatch(&root_owned);
            drop(w);
        })
        .await;
    }
}

fn normalize_observer_cmp_key(path: &Path) -> String {
    let resolved = resolve_best_effort(path);
    let raw = resolved.to_string_lossy();
    let stripped = if cfg!(windows) {
        raw.strip_prefix(r"\\?\")
            .filter(|s| !s.starts_with("UNC\\"))
            .unwrap_or(&raw)
    } else {
        &raw
    };
    let mut slashed = stripped.replace('\\', "/");
    while slashed.len() > 1 && slashed.ends_with('/') {
        if cfg!(windows) && slashed.len() == 3 && slashed.as_bytes()[1] == b':' {
            break;
        }
        slashed.pop();
    }
    if cfg!(windows) {
        slashed.to_ascii_lowercase()
    } else {
        slashed
    }
}

fn observer_path_forms(path: &Path) -> Vec<String> {
    let mut forms = Vec::new();
    let raw_key = normalize_observer_cmp_key(path);
    if !raw_key.is_empty() {
        forms.push(raw_key);
    }
    if let Ok(canon) = std::fs::canonicalize(path) {
        let canon_key = normalize_observer_cmp_key(&canon);
        if !canon_key.is_empty() && !forms.contains(&canon_key) {
            forms.push(canon_key);
        }
    }
    forms
}

fn observer_path_matches_or_under(candidate: &Path, target_forms: &[String]) -> bool {
    let cand_forms = observer_path_forms(candidate);
    for cand in &cand_forms {
        for target in target_forms {
            if cand == target {
                return true;
            }
            let prefix = if target.ends_with('/') {
                target.clone()
            } else {
                format!("{target}/")
            };
            if cand.starts_with(&prefix) {
                return true;
            }
        }
    }
    false
}

fn emit_event(ctx: &WorkerContext, event: FileObserverEvent) {
    if !ctx.active.load(Ordering::Acquire) {
        return;
    }
    // Re-check ignore rules right before emission as a final barrier guard.
    if let FileObserverEvent::Change {
        ref path,
        ref old_path,
        is_dir,
        ..
    } = event
    {
        let ignore = ctx.ignore.read().unwrap_or_else(|e| e.into_inner());
        let path_ignored = ignore.matches(path, is_dir);
        let old_ignored = old_path
            .as_deref()
            .is_none_or(|p| ignore.matches(p, is_dir));
        if path_ignored && old_ignored {
            return;
        }
    }
    let _gen = ctx.generation.load(Ordering::Acquire);
    (ctx.on_event)(event);
}

fn map_event_kind(kind: EventKind) -> Option<FileChangeKind> {
    match kind {
        EventKind::Create(_) => Some(FileChangeKind::Create),
        EventKind::Modify(ModifyKind::Name(_)) => Some(FileChangeKind::Rename),
        EventKind::Modify(_) => Some(FileChangeKind::Modify),
        EventKind::Remove(_) => Some(FileChangeKind::Remove),
        EventKind::Access(_) | EventKind::Any | EventKind::Other => None,
    }
}

#[cfg(target_os = "linux")]
async fn apply_linux_watch_delta(
    watcher: &mut RecommendedWatcher,
    to_unwatch: Vec<PathBuf>,
    to_watch: Vec<PathBuf>,
) {
    for dir in to_unwatch {
        let _ = watcher.unwatch(&dir);
    }
    for dir in to_watch {
        let _ = watcher.watch(&dir, RecursiveMode::NonRecursive);
    }
}

#[cfg(target_os = "linux")]
async fn reconcile_linux_watches_for_ignore(
    ctx: &WorkerContext,
    watcher: &mut RecommendedWatcher,
    watched_dirs: &mut HashSet<PathBuf>,
    new_ignore: &IgnoreRules,
) {
    let to_unwatch: Vec<PathBuf> = watched_dirs
        .iter()
        .filter(|d| {
            relative_inside_root(&ctx.root, d)
                .is_some_and(|rel| !rel.is_empty() && new_ignore.matches(&rel, true))
        })
        .cloned()
        .collect();
    for dir in &to_unwatch {
        watched_dirs.remove(dir);
    }
    let mut to_watch = Vec::new();
    if let Ok(scanned) = scan_directory_tree(
        &ctx.root,
        &ctx.root,
        new_ignore,
        &ctx.budget,
        FsPool::Scan,
        false,
        None,
    )
    .await
    {
        for dir in scanned.watched_dirs {
            if watched_dirs.insert(dir.clone()) {
                to_watch.push(dir);
            }
        }
    }
    apply_linux_watch_delta(watcher, to_unwatch, to_watch).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn ignore_rules_normalize_windows_backslashes_and_prune_heavy_dirs() {
        let rules = IgnoreRules {
            ignored_dir_names: vec!["node_modules".to_owned(), "target".to_owned()],
            ignored_patterns: vec![".git/objects/**".to_owned(), ".nsh/**".to_owned()],
        };
        assert!(rules.matches(r"node_modules\pkg\index.js", false));
        assert!(rules.matches(r".git\objects\aa\bbcc", false));
        assert!(rules.matches(r".nsh\types\lyrel-native.d.ts", false));
        assert!(!rules.matches(r"src\explorer\ExplorerSidebar.tsx", false));
    }

    #[test]
    fn safety_audit_scheduler_enforces_debounce_and_starvation_ceiling() {
        let mut sched = SafetyAuditScheduler::new(
            Duration::from_millis(30),
            Duration::from_millis(30),
            Duration::from_millis(100),
        );
        let t0 = Instant::now();
        sched.record_activity(t0);
        assert!(!sched.poll_due(t0 + Duration::from_millis(10)));
        sched.record_activity(t0 + Duration::from_millis(90));
        // Starvation ceiling at t0 + 100ms triggers even under continuous activity.
        assert!(sched.poll_due(t0 + Duration::from_millis(105)));
    }

    #[tokio::test]
    async fn recursive_changes_observer_emits_nested_changes_and_stops_on_unsubscribe() {
        let dir = TempDir::new().unwrap();
        let nested = dir.path().join("src").join("nested");
        std::fs::create_dir_all(&nested).unwrap();

        let service = FileObserverService::new(FileObserverConfig::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cb: EventCallback = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });

        let mut opts = SubscribeOptions::new(dir.path().to_path_buf());
        opts.precision = FileObservationPrecision::Changes;
        opts.max_attempts = Some(1);
        let sub_id = service.subscribe(opts, cb).await.unwrap();

        let file = nested.join("watch_test.ts");
        std::fs::write(&file, "export const v = 1;\n").unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut saw_nested = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
                && let FileObserverEvent::Change { path, .. } = ev
                && path == "src/nested/watch_test.ts"
            {
                saw_nested = true;
                break;
            }
        }
        assert!(saw_nested, "expected src/nested/watch_test.ts change event");

        assert!(service.unsubscribe(&sub_id).await);
        while rx.try_recv().is_ok() {}
        std::fs::write(&file, "export const v = 2;\n").unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            rx.try_recv().is_err(),
            "no events should arrive after awaited unsubscribe barrier"
        );
    }

    #[tokio::test]
    async fn unsubscribe_cwd_stops_matching_and_nested_watches_for_windows_variants() {
        let dir = TempDir::new().unwrap();
        let wt_dir = dir.path().join("wt_target");
        let nested_dir = wt_dir.join("src");
        let sibling_dir = dir.path().join("wt_target_other");
        std::fs::create_dir_all(&nested_dir).unwrap();
        std::fs::create_dir_all(&sibling_dir).unwrap();

        let service = FileObserverService::new(FileObserverConfig::default());
        let noop: EventCallback = Arc::new(|_| {});

        let mut opts_root = SubscribeOptions::new(wt_dir.clone());
        opts_root.precision = FileObservationPrecision::Changes;
        opts_root.max_attempts = Some(1);
        let _ = service
            .subscribe(opts_root, Arc::clone(&noop))
            .await
            .unwrap();

        let mut opts_nested = SubscribeOptions::new(nested_dir.clone());
        opts_nested.precision = FileObservationPrecision::Changes;
        opts_nested.max_attempts = Some(1);
        let _ = service
            .subscribe(opts_nested, Arc::clone(&noop))
            .await
            .unwrap();

        let mut opts_sibling = SubscribeOptions::new(sibling_dir.clone());
        opts_sibling.precision = FileObservationPrecision::Changes;
        opts_sibling.max_attempts = Some(1);
        let sibling_id = service.subscribe(opts_sibling, noop).await.unwrap();

        assert_eq!(service.active_subscription_count().await, 3);

        // Pass canonical / mixed-slash variant and verify both `wt_target` and `wt_target/src`
        // stop while `wt_target_other` remains untouched.
        let query_path = std::fs::canonicalize(&wt_dir).unwrap_or(wt_dir.clone());
        let stopped = service.unsubscribe_cwd(&query_path).await;
        assert_eq!(stopped, 2);
        assert_eq!(service.active_subscription_count().await, 1);

        // Brief settle on Windows before removing the unwatched worktree directory.
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::fs::remove_dir_all(&wt_dir).expect("remove unwatched directory cleanly");
        assert!(!wt_dir.exists());

        assert!(service.unsubscribe(&sibling_id).await);
    }
}
