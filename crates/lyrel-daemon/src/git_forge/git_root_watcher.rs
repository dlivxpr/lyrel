//! Global non-recursive `.git` root watcher.
//!
//! Maintains exactly one non-recursive watcher per lexically equivalent active **Project** root
//! (running even with zero connected clients and zero registered projects). Each watcher verifies
//! event liveness with a one-shot canary file inside `.git`; if the canary fails to fire, it
//! automatically degrades to exponential backoff polling (`5s` doubling up to `60s`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::context::SharedDaemonState;
use crate::file_guard::resolve_best_effort;
use crate::file_observer::{
    FileObservationPrecision, FileObserverEvent, FileObserverService, IgnoreRules,
    SubscribeOptions, SubscriptionId as ObserverSubscriptionId,
};
use crate::workspace_git_runtime::WorkspaceGitRuntimeStore;

/// Debounce window coalescing rapid `.git` / worktree root changes before pushing `checkout_status_update`.
pub const DEFAULT_CHECKOUT_STATUS_DEBOUNCE: Duration = Duration::from_millis(80);

/// Initial polling fallback interval (`5s`).
pub const INITIAL_POLL_BACKOFF: Duration = Duration::from_secs(5);

/// Maximum polling fallback interval (`60s`).
pub const MAX_POLL_BACKOFF: Duration = Duration::from_secs(60);

/// Default timeout waiting for the one-shot `.git` canary event (`2s`).
pub const DEFAULT_CANARY_TIMEOUT: Duration = Duration::from_secs(2);

/// Prefix for temporary canary files created and immediately removed inside `.git`.
pub const CANARY_FILE_PREFIX: &str = ".lyrel-watch-canary-";

/// Computes the next polling backoff interval (`current * 2`, capped at `max`).
pub fn next_poll_backoff(current: Duration, max: Duration) -> Duration {
    let doubled = current.saturating_mul(2);
    if doubled > max { max } else { doubled }
}

/// Computes the lexical deduplication key for a **Project** root path.
///
/// Normalizes separators to `/`, removes redundant `.` segments, strips trailing slashes and
/// Windows `\\?\` prefixes, and lowercases on Windows so lexically equivalent paths map to a
/// single `.git` root watcher.
pub fn lexical_project_root_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if cfg!(windows) {
        raw.strip_prefix(r"\\?\")
            .filter(|s| !s.starts_with("UNC\\"))
            .unwrap_or(&raw)
    } else {
        &raw
    };
    let slashed = stripped.replace('\\', "/");
    let has_leading_slash = slashed.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in slashed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        parts.push(seg);
    }
    let mut out = if has_leading_slash {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    };
    if out.len() > 1 {
        while out.ends_with('/') {
            out.pop();
        }
    }
    if cfg!(windows) {
        out = out.to_ascii_lowercase();
    }
    out
}

/// Current operating mode of a `.git` root watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchMode {
    /// Native watcher started; waiting for one-shot canary verification.
    PendingCanary,
    /// Native non-recursive `.git` watch verified live via canary.
    NativeEvent,
    /// Native watching unavailable or canary failed; using exponential backoff polling.
    PollingFallback,
}

/// Source that triggered a [`GitRootChangeEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitChangeSource {
    /// Triggered by a live non-recursive OS watch event on `.git`.
    NativeEvent,
    /// Triggered by a fingerprint change observed during backoff polling.
    PollingFallback,
}

/// Event emitted when a watched `.git` directory changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRootChangeEvent {
    /// Lexical project root key.
    pub root_key: String,
    /// Project root directory path.
    pub root_path: PathBuf,
    /// Watched `.git` directory path.
    pub git_dir: PathBuf,
    /// Active watcher mode at the time of emission.
    pub mode: WatchMode,
    /// Mechanism that detected the change.
    pub source: GitChangeSource,
}

/// Diagnostic snapshot of one active `.git` root watcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRootWatchStatus {
    /// Lexical project root key.
    pub root_key: String,
    /// Project root directory path.
    pub root_path: String,
    /// Watched `.git` directory path (or expected `.git` path for plain directories).
    pub git_dir: String,
    /// Current operating mode.
    pub mode: WatchMode,
    /// Whether the one-shot `.git` canary probe succeeded.
    pub canary_verified: bool,
    /// Current polling backoff interval in milliseconds.
    pub poll_interval_ms: u64,
    /// Number of `.git` change notifications emitted since start.
    pub change_count: u64,
    /// Most recent watcher error or fallback reason, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Handle representing a running non-recursive directory watch. Dropping stops and cleans up.
pub trait WatchHandle: Send + Sync {}

/// Callback invoked by a [`GitRootWatchBackend`] with the optional changed entry filename.
pub type GitWatchEventCallback = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// Pluggable backend for non-recursive watching of a single `.git` directory.
pub trait GitRootWatchBackend: Send + Sync + 'static {
    /// Starts a non-recursive watch on `git_dir` ONLY, invoking `on_event` with the changed
    /// entry name (when reported by the OS backend) on filesystem changes.
    fn start_non_recursive_watch(
        &self,
        git_dir: &Path,
        on_event: GitWatchEventCallback,
    ) -> io::Result<Box<dyn WatchHandle>>;
}

/// Default OS non-recursive `.git` watch backend (Windows `ReadDirectoryChangesW` with
/// `bWatchSubtree = FALSE`, Linux single-directory `inotify`; other platforms degrade cleanly to
/// polling fallback).
#[derive(Debug, Default)]
pub struct SystemGitRootWatchBackend;

impl GitRootWatchBackend for SystemGitRootWatchBackend {
    fn start_non_recursive_watch(
        &self,
        git_dir: &Path,
        on_event: GitWatchEventCallback,
    ) -> io::Result<Box<dyn WatchHandle>> {
        #[cfg(windows)]
        {
            platform_windows::start_watch(git_dir, on_event)
        }
        #[cfg(target_os = "linux")]
        {
            platform_linux::start_watch(git_dir, on_event)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (git_dir, on_event);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native non-recursive .git watcher unsupported on this platform; using polling fallback",
            ))
        }
    }
}

/// Configuration for [`GitRootWatcherManager`].
#[derive(Clone)]
pub struct GitRootWatcherConfig {
    /// Timeout waiting for the one-shot `.git` canary event.
    pub canary_timeout: Duration,
    /// Starting polling backoff interval when degraded.
    pub initial_poll_backoff: Duration,
    /// Upper bound for exponential polling backoff.
    pub max_poll_backoff: Duration,
    /// Non-recursive OS watch backend implementation.
    pub backend: Arc<dyn GitRootWatchBackend>,
}

impl Default for GitRootWatcherConfig {
    fn default() -> Self {
        Self {
            canary_timeout: DEFAULT_CANARY_TIMEOUT,
            initial_poll_backoff: INITIAL_POLL_BACKOFF,
            max_poll_backoff: MAX_POLL_BACKOFF,
            backend: Arc::new(SystemGitRootWatchBackend),
        }
    }
}

struct WatchedEntry {
    root_path: PathBuf,
    git_dir: PathBuf,
    project_ids: BTreeSet<String>,
    status: Arc<Mutex<GitRootWatchStatus>>,
    cancel: CancellationToken,
    task_started: bool,
}

/// Global manager maintaining one non-recursive `.git` root watcher per lexically equivalent
/// active **Project** root directory.
pub struct GitRootWatcherManager {
    config: GitRootWatcherConfig,
    runtime_store: Arc<WorkspaceGitRuntimeStore>,
    shutdown: CancellationToken,
    events: broadcast::Sender<GitRootChangeEvent>,
    entries: Mutex<BTreeMap<String, WatchedEntry>>,
    project_to_root_key: Mutex<BTreeMap<String, String>>,
}

impl GitRootWatcherManager {
    /// Creates a new global `.git` root watcher manager bound to `shutdown`.
    ///
    /// Runs even when zero clients are connected and zero projects are registered.
    pub fn new(
        config: GitRootWatcherConfig,
        runtime_store: Arc<WorkspaceGitRuntimeStore>,
        shutdown: CancellationToken,
    ) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            config,
            runtime_store,
            shutdown,
            events,
            entries: Mutex::new(BTreeMap::new()),
            project_to_root_key: Mutex::new(BTreeMap::new()),
        }
    }

    /// Subscribes to `.git` change events emitted by all active root watchers.
    pub fn subscribe(&self) -> broadcast::Receiver<GitRootChangeEvent> {
        self.events.subscribe()
    }

    /// Synchronizes an initial set of `(project_id, root_path)` entries into the watcher map.
    pub fn sync_projects(&self, projects: &[(String, PathBuf)]) {
        for (project_id, root_path) in projects {
            self.watch_project_root(project_id, root_path);
        }
    }

    /// Ensures a single non-recursive `.git` watcher is running for `root_path` on behalf of
    /// `project_id`.
    ///
    /// If a watcher already exists for the same lexical root key, `project_id` is attached without
    /// spawning a duplicate watcher.
    pub fn watch_project_root(&self, project_id: &str, root_path: &Path) -> String {
        let root_key = lexical_project_root_key(root_path);
        let root_buf = root_path.to_path_buf();
        let git_dir = resolve_git_dir_for_root(&root_buf);

        {
            let mut prj_map = self
                .project_to_root_key
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev_key) = prj_map.insert(project_id.to_owned(), root_key.clone())
                && prev_key != root_key
            {
                self.detach_project_from_key(project_id, &prev_key);
            }
        }

        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = entries.get_mut(&root_key) {
            existing.project_ids.insert(project_id.to_owned());
            return root_key;
        }

        let cancel = self.shutdown.child_token();
        let status = Arc::new(Mutex::new(GitRootWatchStatus {
            root_key: root_key.clone(),
            root_path: root_buf.to_string_lossy().into_owned(),
            git_dir: git_dir.to_string_lossy().into_owned(),
            mode: WatchMode::PendingCanary,
            canary_verified: false,
            poll_interval_ms: self.config.initial_poll_backoff.as_millis() as u64,
            change_count: 0,
            last_error: None,
        }));

        let mut project_ids = BTreeSet::new();
        project_ids.insert(project_id.to_owned());
        let handle = tokio::runtime::Handle::try_current().ok();
        let task_started = handle.is_some();
        entries.insert(
            root_key.clone(),
            WatchedEntry {
                root_path: root_buf.clone(),
                git_dir: git_dir.clone(),
                project_ids,
                status: Arc::clone(&status),
                cancel: cancel.clone(),
                task_started,
            },
        );
        drop(entries);

        if let Some(rt) = handle {
            let config = self.config.clone();
            let runtime_store = Arc::clone(&self.runtime_store);
            let events = self.events.clone();
            let key_for_task = root_key.clone();

            rt.spawn(async move {
                run_root_watcher(
                    key_for_task,
                    root_buf,
                    git_dir,
                    config,
                    runtime_store,
                    events,
                    status,
                    cancel,
                )
                .await;
            });
        }

        root_key
    }

    /// Starts watcher tasks for any project roots registered prior to entering a Tokio runtime.
    pub fn ensure_started(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        struct PendingWatchStart {
            key: String,
            root_path: PathBuf,
            git_dir: PathBuf,
            status: Arc<Mutex<GitRootWatchStatus>>,
            cancel: CancellationToken,
        }
        let to_start: Vec<PendingWatchStart> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (key, entry) in entries.iter_mut() {
                if !entry.task_started {
                    entry.task_started = true;
                    out.push(PendingWatchStart {
                        key: key.clone(),
                        root_path: entry.root_path.clone(),
                        git_dir: entry.git_dir.clone(),
                        status: Arc::clone(&entry.status),
                        cancel: entry.cancel.clone(),
                    });
                }
            }
            out
        };
        for item in to_start {
            let config = self.config.clone();
            let runtime_store = Arc::clone(&self.runtime_store);
            let events = self.events.clone();
            rt.spawn(async move {
                run_root_watcher(
                    item.key,
                    item.root_path,
                    item.git_dir,
                    config,
                    runtime_store,
                    events,
                    item.status,
                    item.cancel,
                )
                .await;
            });
        }
    }

    /// Detaches `project_id` from its watcher; stops the watcher only when no remaining active
    /// projects share the same lexical root key.
    pub fn unwatch_project(&self, project_id: &str) -> bool {
        let maybe_key = {
            let mut prj_map = self
                .project_to_root_key
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            prj_map.remove(project_id)
        };
        let Some(key) = maybe_key else {
            return false;
        };
        self.detach_project_from_key(project_id, &key)
    }

    /// Number of unique active non-recursive `.git` root watchers currently maintained.
    pub fn watcher_count(&self) -> usize {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.len()
    }

    /// Returns the status snapshot for the watcher matching `root_path`'s lexical key.
    pub fn status(&self, root_path: &Path) -> Option<GitRootWatchStatus> {
        let key = lexical_project_root_key(root_path);
        let status_arc = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(&entries.get(&key)?.status)
        };
        let guard = status_arc.lock().unwrap_or_else(|e| e.into_inner());
        Some(guard.clone())
    }

    /// Returns status snapshots for all active root watchers sorted by lexical root key.
    pub fn statuses(&self) -> Vec<GitRootWatchStatus> {
        let arcs: Vec<Arc<Mutex<GitRootWatchStatus>>> = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.values().map(|e| Arc::clone(&e.status)).collect()
        };
        arcs.into_iter()
            .map(|a| a.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .collect()
    }

    fn detach_project_from_key(&self, project_id: &str, key: &str) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let should_remove = match entries.get_mut(key) {
            Some(entry) => {
                entry.project_ids.remove(project_id);
                entry.project_ids.is_empty()
            }
            None => return false,
        };
        if should_remove && let Some(entry) = entries.remove(key) {
            entry.cancel.cancel();
            return true;
        }
        false
    }
}

/// Event emitted when a watched workspace working tree (`cwd`) has file edits/creates/deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeChangeEvent {
    /// Lexical directory key for the workspace `cwd`.
    pub root_key: String,
    /// Workspace working directory path.
    pub cwd: PathBuf,
}

#[derive(Default)]
struct WorktreeWatchInner {
    cwds: BTreeMap<String, CwdWatchEntry>,
    workspace_to_cwd_key: BTreeMap<String, String>,
}

struct CwdWatchEntry {
    cwd: PathBuf,
    workspace_ids: BTreeSet<String>,
    observer_id: Option<ObserverSubscriptionId>,
    start_requested: bool,
    cancel: CancellationToken,
}

/// Watches every active workspace's working tree (`cwd`) via [`FileObserverService`] so
/// tracked file edits and untracked file creations push live `checkout_status_update` events.
pub struct WorkspaceCheckoutWatcher {
    observer: Arc<FileObserverService>,
    shutdown: CancellationToken,
    events: broadcast::Sender<WorktreeChangeEvent>,
    inner: Arc<Mutex<WorktreeWatchInner>>,
    lifecycle_lock: tokio::sync::Mutex<()>,
}

impl WorkspaceCheckoutWatcher {
    /// Creates a new working-tree watcher backed by `observer`.
    pub fn new(observer: Arc<FileObserverService>, shutdown: CancellationToken) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            observer,
            shutdown,
            events,
            inner: Arc::new(Mutex::new(WorktreeWatchInner::default())),
            lifecycle_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Subscribes to working-tree file change notifications.
    pub fn subscribe(&self) -> broadcast::Receiver<WorktreeChangeEvent> {
        self.events.subscribe()
    }

    /// Number of unique active workspace working trees currently watched.
    pub fn watched_cwd_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cwds
            .len()
    }

    /// Registers `workspace_id` -> `cwd` and ensures a working-tree watch is started when
    /// running inside a Tokio runtime (deferred entries start on [`Self::ensure_started`]).
    pub fn register_workspace(self: &Arc<Self>, workspace_id: &str, cwd: &Path) {
        let resolved = resolve_best_effort(cwd);
        let key = lexical_project_root_key(&resolved);
        if key.is_empty() {
            return;
        }
        let should_spawn = self.record_workspace_registration(workspace_id, &key, resolved);
        if should_spawn && let Ok(rt) = tokio::runtime::Handle::try_current() {
            let this = Arc::clone(self);
            rt.spawn(async move {
                this.ensure_watch_for_key(&key).await;
            });
        }
    }

    /// Async registration that awaits `FileObserverService::subscribe` so the watch is live
    /// immediately upon return.
    pub async fn register_workspace_async(self: &Arc<Self>, workspace_id: &str, cwd: &Path) {
        let resolved = resolve_best_effort(cwd);
        let key = lexical_project_root_key(&resolved);
        if key.is_empty() {
            return;
        }
        let _ = self.record_workspace_registration(workspace_id, &key, resolved);
        self.ensure_watch_for_key(&key).await;
    }

    fn record_workspace_registration(
        &self,
        workspace_id: &str,
        key: &str,
        resolved: PathBuf,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev_key) = guard
            .workspace_to_cwd_key
            .insert(workspace_id.to_owned(), key.to_owned())
            && prev_key != key
            && let Some(prev_entry) = guard.cwds.get_mut(&prev_key)
        {
            prev_entry.workspace_ids.remove(workspace_id);
        }
        let entry = guard
            .cwds
            .entry(key.to_owned())
            .or_insert_with(|| CwdWatchEntry {
                cwd: resolved,
                workspace_ids: BTreeSet::new(),
                observer_id: None,
                start_requested: false,
                cancel: self.shutdown.child_token(),
            });
        entry.workspace_ids.insert(workspace_id.to_owned());
        if entry.observer_id.is_none()
            && !entry.start_requested
            && tokio::runtime::Handle::try_current().is_ok()
        {
            entry.start_requested = true;
            true
        } else {
            false
        }
    }

    /// Starts watches for any workspace `cwd`s registered prior to entering a Tokio runtime.
    pub fn ensure_started(self: &Arc<Self>) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let keys: Vec<String> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut pending = Vec::new();
            for (key, entry) in &mut guard.cwds {
                if !entry.workspace_ids.is_empty()
                    && entry.observer_id.is_none()
                    && !entry.start_requested
                {
                    entry.start_requested = true;
                    pending.push(key.clone());
                }
            }
            pending
        };
        for key in keys {
            let this = Arc::clone(self);
            rt.spawn(async move {
                this.ensure_watch_for_key(&key).await;
            });
        }
    }

    async fn ensure_watch_for_key(&self, key: &str) {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let maybe_setup = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.cwds.get(key).and_then(|entry| {
                if entry.observer_id.is_some() || entry.workspace_ids.is_empty() {
                    None
                } else {
                    Some((entry.cwd.clone(), entry.cancel.child_token()))
                }
            })
        };
        let Some((cwd, cancel)) = maybe_setup else {
            return;
        };

        let events = self.events.clone();
        let key_owned = key.to_owned();
        let cwd_for_cb = cwd.clone();
        let mut opts = SubscribeOptions::new(cwd);
        opts.precision = FileObservationPrecision::Changes;
        opts.ignore = worktree_watch_ignore_rules();
        opts.cancel = cancel;
        opts.max_attempts = Some(1);

        let cb = Arc::new(move |ev: FileObserverEvent| {
            let FileObserverEvent::Change { path, .. } = ev else {
                return;
            };
            if is_ignored_worktree_checkout_path(&path) {
                return;
            }
            let _ = events.send(WorktreeChangeEvent {
                root_key: key_owned.clone(),
                cwd: cwd_for_cb.clone(),
            });
        });

        match self.observer.subscribe(opts, cb).await {
            Ok(obs_id) => {
                let mut should_unsub = false;
                {
                    let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.cwds.get_mut(key)
                        && !entry.workspace_ids.is_empty()
                    {
                        entry.observer_id = Some(obs_id);
                    } else {
                        should_unsub = true;
                    }
                }
                if should_unsub {
                    let _ = self.observer.unsubscribe(&obs_id).await;
                }
            }
            Err(_) => {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.cwds.get_mut(key) {
                    entry.start_requested = false;
                }
            }
        }
    }

    /// Detaches `workspace_id` and awaits teardown of its `FileObserverService` handle when
    /// no remaining active workspace shares the same `cwd`.
    pub async fn unwatch_workspace(&self, workspace_id: &str) -> bool {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let obs_to_stop = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(key) = guard.workspace_to_cwd_key.remove(workspace_id) else {
                return false;
            };
            let mut obs_id = None;
            let mut remove_entry = false;
            if let Some(entry) = guard.cwds.get_mut(&key) {
                entry.workspace_ids.remove(workspace_id);
                if entry.workspace_ids.is_empty() {
                    entry.cancel.cancel();
                    obs_id = entry.observer_id.take();
                    remove_entry = true;
                }
            }
            if remove_entry {
                guard.cwds.remove(&key);
            }
            obs_id
        };
        if let Some(obs_id) = obs_to_stop {
            let _ = self.observer.unsubscribe(&obs_id).await;
            return true;
        }
        false
    }

    /// Forcefully stops and awaits teardown of any working-tree watch rooted at or inside `cwd`.
    pub async fn unwatch_cwd(&self, cwd: &Path) -> bool {
        let resolved = fs::canonicalize(cwd)
            .map(|p| resolve_best_effort(&p))
            .unwrap_or_else(|_| resolve_best_effort(cwd));
        let target_key = lexical_project_root_key(&resolved);
        let raw_key = lexical_project_root_key(cwd);
        let matches_key = |k: &str| {
            [&target_key, &raw_key]
                .into_iter()
                .any(|tk| !tk.is_empty() && (k == tk || k.starts_with(&format!("{tk}/"))))
        };

        let _lifecycle = self.lifecycle_lock.lock().await;
        let obs_ids: Vec<ObserverSubscriptionId> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let matching_keys: Vec<String> = guard
                .cwds
                .keys()
                .filter(|k| matches_key(k))
                .cloned()
                .collect();
            let mut obs_ids = Vec::new();
            for key in matching_keys {
                if let Some(mut entry) = guard.cwds.remove(&key) {
                    for ws_id in entry.workspace_ids {
                        guard.workspace_to_cwd_key.remove(&ws_id);
                    }
                    entry.cancel.cancel();
                    if let Some(obs_id) = entry.observer_id.take() {
                        obs_ids.push(obs_id);
                    }
                }
            }
            obs_ids
        };
        let removed = !obs_ids.is_empty();
        for obs_id in obs_ids {
            let _ = self.observer.unsubscribe(&obs_id).await;
        }
        removed
    }
}

fn worktree_watch_ignore_rules() -> IgnoreRules {
    IgnoreRules {
        ignored_dir_names: vec![
            "node_modules".to_owned(),
            "target".to_owned(),
            ".nsh".to_owned(),
        ],
        ignored_patterns: vec![
            ".git/objects/**".to_owned(),
            ".git/objects".to_owned(),
            ".git/index.lock".to_owned(),
            ".git/*.lock".to_owned(),
            "node_modules/**".to_owned(),
            "target/**".to_owned(),
            ".nsh/**".to_owned(),
        ],
    }
}

fn is_ignored_worktree_checkout_path(raw_rel: &str) -> bool {
    let norm = raw_rel.trim().replace('\\', "/");
    let norm = norm.trim_matches('/');
    if norm.is_empty() {
        return true;
    }
    if norm == ".git/objects"
        || norm.starts_with(".git/objects/")
        || norm == ".git/index.lock"
        || (norm.starts_with(".git/") && norm.ends_with(".lock"))
        || norm.starts_with(".git/.lyrel-watch-canary-")
    {
        return true;
    }
    for seg in norm.split('/') {
        if matches!(seg, "node_modules" | "target" | ".nsh") {
            return true;
        }
    }
    false
}

/// Spawns a debounced background forwarder translating [`GitRootChangeEvent`]s (and
/// [`WorktreeChangeEvent`]s from active workspace working trees) into `checkout_status_update`
/// broadcasts on [`SharedDaemonState`].
pub fn spawn_debounced_checkout_status_forwarder(
    state: Arc<SharedDaemonState>,
    debounce: Duration,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    enum PendingCheckoutSource {
        Root(GitRootChangeEvent),
        Cwd(WorktreeChangeEvent),
    }

    let mut root_rx = state.git_root_watcher.subscribe();
    let mut cwd_rx = state.checkout_worktree_watcher.subscribe();
    tokio::spawn(async move {
        let mut pending: BTreeMap<String, (PendingCheckoutSource, tokio::time::Instant)> =
            BTreeMap::new();
        loop {
            let next_flush = pending.values().map(|(_, at)| *at).min();
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                evt = root_rx.recv() => match evt {
                    Ok(ev) => {
                        let deadline = tokio::time::Instant::now() + debounce;
                        let key = format!("root:{}", ev.root_key);
                        pending.insert(key, (PendingCheckoutSource::Root(ev), deadline));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                evt = cwd_rx.recv() => match evt {
                    Ok(ev) => {
                        let deadline = tokio::time::Instant::now() + debounce;
                        let key = format!("cwd:{}", ev.root_key);
                        pending.insert(key, (PendingCheckoutSource::Cwd(ev), deadline));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = async {
                    match next_flush {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let now = tokio::time::Instant::now();
                    let due_keys: Vec<String> = pending
                        .iter()
                        .filter_map(|(k, (_, at))| (*at <= now).then_some(k.clone()))
                        .collect();
                    for key in due_keys {
                        if let Some((source, _)) = pending.remove(&key) {
                            match source {
                                PendingCheckoutSource::Root(ev) => {
                                    dispatch_checkout_status_for_root(&state, &ev);
                                }
                                PendingCheckoutSource::Cwd(ev) => {
                                    dispatch_checkout_status_for_cwd(&state, &ev.cwd);
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// Resolves active workspaces matching `cwd`, bumps their checkout revision, and broadcasts
/// `checkout_status_update`.
pub fn dispatch_checkout_status_for_cwd(state: &SharedDaemonState, cwd: &Path) {
    let target_key = lexical_project_root_key(&resolve_best_effort(cwd));
    state.git_runtime_store.mark_stale(cwd);
    let mut targets: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for (ws_id, resolved_cwd, rev) in state.git_runtime_store.bump_revision_for_cwd(cwd) {
        targets.insert(ws_id, (resolved_cwd, rev));
    }

    if let Ok(active_ws) = state.workspaces.list(true, false) {
        for ws in active_ws {
            if targets.contains_key(&ws.workspace_id) {
                continue;
            }
            let ws_path = Path::new(&ws.cwd);
            let ws_key = lexical_project_root_key(&resolve_best_effort(ws_path));
            if ws_key == target_key {
                state
                    .git_runtime_store
                    .register_workspace(&ws.workspace_id, ws_path);
                let bumped = state.git_runtime_store.bump_revision_for_cwd(ws_path);
                if let Some((_, resolved_cwd, rev)) =
                    bumped.into_iter().find(|(id, _, _)| id == &ws.workspace_id)
                {
                    targets.insert(ws.workspace_id, (resolved_cwd, rev));
                }
            }
        }
    }

    let summary = serde_json::json!({
        "stale": true,
        "source": "worktree_file_event",
    });
    for (ws_id, (resolved_cwd, rev)) in targets {
        state.broadcast_checkout_status_update(&ws_id, &resolved_cwd, rev, summary.clone());
    }
}

/// Resolves active workspaces belonging to `ev.root_path` (either directly under `root_path`
/// or linked worktrees referencing `root_path` as `repo_root`) and broadcasts
/// `checkout_status_update` for each.
pub fn dispatch_checkout_status_for_root(state: &SharedDaemonState, ev: &GitRootChangeEvent) {
    let mut targets: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for (ws_id, cwd, rev) in state
        .git_runtime_store
        .bump_revision_under_root(&ev.root_path)
    {
        targets.insert(ws_id, (cwd, rev));
    }

    if let Ok(active_ws) = state.workspaces.list(true, false) {
        for ws in active_ws {
            if targets.contains_key(&ws.workspace_id) {
                continue;
            }
            let matches_repo = ws
                .repo_root
                .as_deref()
                .is_some_and(|rr| lexical_project_root_key(Path::new(rr)) == ev.root_key);
            let matches_cwd = lexical_project_root_key(Path::new(&ws.cwd)) == ev.root_key;
            if matches_repo || matches_cwd {
                let ws_path = Path::new(&ws.cwd);
                let entries = state.git_runtime_store.bump_revision_for_cwd(ws_path);
                if let Some((_, cwd, rev)) = entries
                    .into_iter()
                    .find(|(id, _, _)| id == &ws.workspace_id)
                {
                    targets.insert(ws.workspace_id, (cwd, rev));
                } else {
                    state
                        .git_runtime_store
                        .register_workspace(&ws.workspace_id, ws_path);
                    let bumped = state.git_runtime_store.bump_revision_for_cwd(ws_path);
                    if let Some((_, cwd, rev)) =
                        bumped.into_iter().find(|(id, _, _)| id == &ws.workspace_id)
                    {
                        targets.insert(ws.workspace_id, (cwd, rev));
                    }
                }
            }
        }
    }

    let source_str = match ev.source {
        GitChangeSource::NativeEvent => "native_event",
        GitChangeSource::PollingFallback => "polling_fallback",
    };
    let summary = serde_json::json!({
        "stale": true,
        "source": source_str,
    });
    for (ws_id, (cwd, rev)) in targets {
        state.broadcast_checkout_status_update(&ws_id, &cwd, rev, summary.clone());
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_root_watcher(
    root_key: String,
    root_path: PathBuf,
    initial_git_dir: PathBuf,
    config: GitRootWatcherConfig,
    runtime_store: Arc<WorkspaceGitRuntimeStore>,
    events: broadcast::Sender<GitRootChangeEvent>,
    status: Arc<Mutex<GitRootWatchStatus>>,
    cancel: CancellationToken,
) {
    let git_dir = if initial_git_dir.is_dir() {
        initial_git_dir
    } else {
        // Non-Git project root: degrade cleanly to polling until `.git` appears.
        set_polling_status(
            &status,
            config.initial_poll_backoff,
            Some("no .git directory found; polling".to_owned()),
        );
        run_polling_loop(
            &root_key,
            &root_path,
            &initial_git_dir,
            &config,
            &runtime_store,
            &events,
            &status,
            &cancel,
        )
        .await;
        return;
    };

    let event_notify = Arc::new(Notify::new());
    let canary_pending = Arc::new(AtomicBool::new(true));
    let canary_fired = Arc::new(AtomicBool::new(false));
    let canary_notify = Arc::new(Notify::new());

    let on_event = {
        let event_notify = Arc::clone(&event_notify);
        let canary_pending = Arc::clone(&canary_pending);
        let canary_fired = Arc::clone(&canary_fired);
        let canary_notify = Arc::clone(&canary_notify);
        Arc::new(move |entry_name: Option<&str>| {
            let is_canary = entry_name.is_some_and(|n| n.starts_with(CANARY_FILE_PREFIX));
            if canary_pending.load(Ordering::Acquire) {
                canary_fired.store(true, Ordering::Release);
                canary_notify.notify_one();
                return;
            }
            if is_canary {
                // Ignore trailing delete/metadata events for our own one-shot canary marker.
                return;
            }
            event_notify.notify_one();
        })
    };

    let watch_handle = match config.backend.start_non_recursive_watch(&git_dir, on_event) {
        Ok(h) => h,
        Err(err) => {
            set_polling_status(&status, config.initial_poll_backoff, Some(err.to_string()));
            run_polling_loop(
                &root_key,
                &root_path,
                &git_dir,
                &config,
                &runtime_store,
                &events,
                &status,
                &cancel,
            )
            .await;
            return;
        }
    };

    // Execute one-shot canary write/remove strictly inside `.git`.
    let canary_path = git_dir.join(format!("{CANARY_FILE_PREFIX}{}", Uuid::new_v4().simple()));
    let canary_guard = CanaryFileGuard(canary_path.clone());
    let canary_write_ok = tokio::task::spawn_blocking(move || {
        fs::write(&canary_path, b"1").and_then(|()| fs::remove_file(&canary_path))
    })
    .await
    .is_ok_and(|res| res.is_ok());

    let verified = if canary_write_ok {
        if canary_fired.load(Ordering::Acquire) {
            true
        } else {
            tokio::select! {
                () = cancel.cancelled() => {
                    drop(canary_guard);
                    drop(watch_handle);
                    return;
                }
                () = canary_notify.notified() => true,
                () = tokio::time::sleep(config.canary_timeout) => false,
            }
        }
    } else {
        false
    };
    drop(canary_guard);
    canary_pending.store(false, Ordering::Release);

    if !verified {
        // Canary failed to fire — tear down native handle and degrade to backoff polling.
        drop(watch_handle);
        let reason = if canary_write_ok {
            format!(
                ".git canary event timed out after {}ms; degraded to polling",
                config.canary_timeout.as_millis()
            )
        } else {
            ".git canary probe could not write/remove marker; degraded to polling".to_owned()
        };
        set_polling_status(&status, config.initial_poll_backoff, Some(reason));
        run_polling_loop(
            &root_key,
            &root_path,
            &git_dir,
            &config,
            &runtime_store,
            &events,
            &status,
            &cancel,
        )
        .await;
        return;
    }

    {
        let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
        st.mode = WatchMode::NativeEvent;
        st.canary_verified = true;
        st.last_error = None;
    }

    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            () = event_notify.notified() => {
                // Keep native watching alive while `.git` exists; fall back if removed.
                if !git_dir.exists() {
                    drop(watch_handle);
                    set_polling_status(
                        &status,
                        config.initial_poll_backoff,
                        Some(".git directory no longer exists".to_owned()),
                    );
                    run_polling_loop(
                        &root_key,
                        &root_path,
                        &git_dir,
                        &config,
                        &runtime_store,
                        &events,
                        &status,
                        &cancel,
                    )
                    .await;
                    return;
                }
                emit_change(
                    &root_key,
                    &root_path,
                    &git_dir,
                    WatchMode::NativeEvent,
                    GitChangeSource::NativeEvent,
                    &runtime_store,
                    &events,
                    &status,
                );
            }
        }
    }
    drop(watch_handle);
}

#[allow(clippy::too_many_arguments)]
async fn run_polling_loop(
    root_key: &str,
    root_path: &Path,
    git_dir: &Path,
    config: &GitRootWatcherConfig,
    runtime_store: &WorkspaceGitRuntimeStore,
    events: &broadcast::Sender<GitRootChangeEvent>,
    status: &Arc<Mutex<GitRootWatchStatus>>,
    cancel: &CancellationToken,
) {
    let mut interval = config.initial_poll_backoff;
    let mut last_fingerprint = snapshot_git_dir_fingerprint(git_dir);

    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(interval) => {
                let git_dir_for_task = git_dir.to_path_buf();
                let next_fp = tokio::task::spawn_blocking(move || {
                    snapshot_git_dir_fingerprint(&git_dir_for_task)
                })
                .await
                .unwrap_or_default();

                if next_fp != last_fingerprint {
                    last_fingerprint = next_fp;
                    interval = config.initial_poll_backoff;
                    {
                        let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
                        st.poll_interval_ms = interval.as_millis() as u64;
                    }
                    emit_change(
                        root_key,
                        root_path,
                        git_dir,
                        WatchMode::PollingFallback,
                        GitChangeSource::PollingFallback,
                        runtime_store,
                        events,
                        status,
                    );
                } else {
                    interval = next_poll_backoff(interval, config.max_poll_backoff);
                    let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
                    st.poll_interval_ms = interval.as_millis() as u64;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_change(
    root_key: &str,
    root_path: &Path,
    git_dir: &Path,
    mode: WatchMode,
    source: GitChangeSource,
    runtime_store: &WorkspaceGitRuntimeStore,
    events: &broadcast::Sender<GitRootChangeEvent>,
    status: &Arc<Mutex<GitRootWatchStatus>>,
) {
    runtime_store.mark_stale_under_root(root_path);
    {
        let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
        st.change_count = st.change_count.saturating_add(1);
    }
    let _ = events.send(GitRootChangeEvent {
        root_key: root_key.to_owned(),
        root_path: root_path.to_path_buf(),
        git_dir: git_dir.to_path_buf(),
        mode,
        source,
    });
}

fn set_polling_status(
    status: &Arc<Mutex<GitRootWatchStatus>>,
    initial_backoff: Duration,
    reason: Option<String>,
) {
    let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
    st.mode = WatchMode::PollingFallback;
    st.canary_verified = false;
    st.poll_interval_ms = initial_backoff.as_millis() as u64;
    st.last_error = reason;
}

fn resolve_git_dir_for_root(root: &Path) -> PathBuf {
    let dot_git = root.join(".git");
    if let Ok(meta) = fs::symlink_metadata(&dot_git)
        && meta.is_file()
        && let Ok(raw) = fs::read_to_string(&dot_git)
        && let Some(target) = raw.trim().strip_prefix("gitdir:").map(str::trim)
    {
        let candidate = Path::new(target);
        if candidate.is_absolute() {
            return resolve_best_effort(candidate);
        }
        return resolve_best_effort(&root.join(candidate));
    }
    dot_git
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct GitDirFingerprint {
    entries: Vec<(String, u64, Option<SystemTime>)>,
}

fn snapshot_git_dir_fingerprint(git_dir: &Path) -> GitDirFingerprint {
    const WATCHED_ITEMS: &[&str] = &[
        "HEAD",
        "index",
        "packed-refs",
        "config",
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "refs/heads",
        "refs/remotes",
        "reftable/tables.list",
    ];
    let mut entries = Vec::with_capacity(WATCHED_ITEMS.len());
    for item in WATCHED_ITEMS {
        let p = git_dir.join(item);
        if let Ok(meta) = fs::metadata(&p) {
            entries.push(((*item).to_owned(), meta.len(), meta.modified().ok()));
        }
    }
    GitDirFingerprint { entries }
}

struct CanaryFileGuard(PathBuf);

impl Drop for CanaryFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(windows)]
mod platform_windows {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::thread::{self, JoinHandle};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, ERROR_FILE_NOT_FOUND,
        ERROR_IO_PENDING, ERROR_PATH_NOT_FOUND, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
        WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING, ReadDirectoryChangesW,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
    };

    use super::WatchHandle;

    #[derive(Clone, Copy)]
    struct SendHandle(HANDLE);
    // SAFETY: Windows event handles are kernel objects safe to signal across threads.
    unsafe impl Send for SendHandle {}
    unsafe impl Sync for SendHandle {}

    pub struct WindowsNonRecursiveWatch {
        stop_event: SendHandle,
        thread: Option<JoinHandle<()>>,
    }

    impl WatchHandle for WindowsNonRecursiveWatch {}

    impl Drop for WindowsNonRecursiveWatch {
        fn drop(&mut self) {
            unsafe {
                let _ = SetEvent(self.stop_event.0);
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            unsafe {
                let _ = CloseHandle(self.stop_event.0);
            }
        }
    }

    pub fn start_watch(
        git_dir: &Path,
        on_event: super::GitWatchEventCallback,
    ) -> io::Result<Box<dyn WatchHandle>> {
        let wide: Vec<u16> = OsStr::new(git_dir)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dir_handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        if dir_handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }

        let io_event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if io_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = CloseHandle(dir_handle);
            }
            return Err(err);
        }
        let stop_event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = CloseHandle(io_event);
                let _ = CloseHandle(dir_handle);
            }
            return Err(err);
        }

        let dir_send = SendHandle(dir_handle);
        let io_send = SendHandle(io_event);
        let stop_send = SendHandle(stop_event);

        let thread = thread::Builder::new()
            .name("lyrel-git-root-watch".to_owned())
            .spawn(move || {
                // Capture `SendHandle` wrappers whole rather than projecting raw pointers.
                let dir_handle = dir_send;
                let io_handle = io_send;
                let stop_handle = stop_send;
                // Ensure `dir_handle` and `io_handle` are always closed on thread exit.
                struct Cleanup(SendHandle, SendHandle);
                impl Drop for Cleanup {
                    fn drop(&mut self) {
                        unsafe {
                            let _ = CloseHandle(self.0.0);
                            let _ = CloseHandle(self.1.0);
                        }
                    }
                }
                let _cleanup = Cleanup(dir_handle, io_handle);

                let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE;
                // 4-byte aligned buffer for `FILE_NOTIFY_INFORMATION`.
                let mut buffer = vec![0u32; 4096];
                let buf_bytes = (buffer.len() * std::mem::size_of::<u32>()) as u32;
                let wait_handles = [stop_handle.0, io_handle.0];

                loop {
                    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
                    overlapped.hEvent = io_handle.0;
                    unsafe {
                        let _ = ResetEvent(io_handle.0);
                    }

                    let issued = unsafe {
                        ReadDirectoryChangesW(
                            dir_handle.0,
                            buffer.as_mut_ptr().cast(),
                            buf_bytes,
                            0, // FALSE: strictly non-recursive (.git root only)
                            filter,
                            null_mut(),
                            &mut overlapped,
                            None,
                        )
                    };
                    if issued == 0 {
                        let code = unsafe { GetLastError() };
                        if code != ERROR_IO_PENDING {
                            break;
                        }
                    }

                    let wait_res =
                        unsafe { WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, INFINITE) };
                    if wait_res == WAIT_OBJECT_0 {
                        // Stop signaled: cancel pending IO and wait for completion before dropping buffer.
                        unsafe {
                            let _ = CancelIoEx(dir_handle.0, &overlapped);
                            let mut bytes = 0u32;
                            let _ = GetOverlappedResult(dir_handle.0, &overlapped, &mut bytes, 1);
                        }
                        break;
                    }
                    if wait_res != WAIT_OBJECT_0 + 1 {
                        break;
                    }

                    let mut bytes_returned = 0u32;
                    let ok = unsafe {
                        GetOverlappedResult(dir_handle.0, &overlapped, &mut bytes_returned, 0)
                    };
                    if ok == 0 {
                        let code = unsafe { GetLastError() };
                        if matches!(
                            code,
                            ERROR_ACCESS_DENIED
                                | ERROR_FILE_NOT_FOUND
                                | ERROR_PATH_NOT_FOUND
                                | ERROR_DELETE_PENDING
                        ) {
                            break;
                        }
                        continue;
                    }
                    let byte_slice = unsafe {
                        std::slice::from_raw_parts(
                            buffer.as_ptr().cast::<u8>(),
                            (bytes_returned as usize).min(buf_bytes as usize),
                        )
                    };
                    dispatch_notify_buffer(byte_slice, &*on_event);
                }
            })?;

        Ok(Box::new(WindowsNonRecursiveWatch {
            stop_event: stop_send,
            thread: Some(thread),
        }))
    }

    /// Safely parses `FILE_NOTIFY_INFORMATION` records from a bounded byte slice.
    fn dispatch_notify_buffer(bytes: &[u8], on_event: &dyn Fn(Option<&str>)) {
        const HEADER_SIZE: usize = 12; // NextEntryOffset (4) + Action (4) + FileNameLength (4)
        let mut offset = 0usize;
        let mut emitted = false;
        while offset + HEADER_SIZE <= bytes.len() {
            let next_offset = u32::from_le_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]) as usize;
            let name_len = u32::from_le_bytes([
                bytes[offset + 8],
                bytes[offset + 9],
                bytes[offset + 10],
                bytes[offset + 11],
            ]) as usize;
            let name_start = offset + HEADER_SIZE;
            let name_end = name_start.saturating_add(name_len);
            if name_end <= bytes.len() && name_len.is_multiple_of(2) {
                let utf16: Vec<u16> = bytes[name_start..name_end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let name = String::from_utf16_lossy(&utf16);
                on_event(Some(&name));
                emitted = true;
            }
            if next_offset == 0 {
                break;
            }
            let Some(next) = offset.checked_add(next_offset) else {
                break;
            };
            offset = next;
        }
        if !emitted {
            on_event(None);
        }
    }
}

#[cfg(target_os = "linux")]
mod platform_linux {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::thread::{self, JoinHandle};

    use super::WatchHandle;

    pub struct LinuxNonRecursiveWatch {
        wake_w: libc::c_int,
        thread: Option<JoinHandle<()>>,
    }

    impl WatchHandle for LinuxNonRecursiveWatch {}

    impl Drop for LinuxNonRecursiveWatch {
        fn drop(&mut self) {
            let b: [u8; 1] = [1];
            unsafe {
                let _ = libc::write(self.wake_w, b.as_ptr().cast(), 1);
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            unsafe {
                let _ = libc::close(self.wake_w);
            }
        }
    }

    pub fn start_watch(
        git_dir: &Path,
        on_event: super::GitWatchEventCallback,
    ) -> io::Result<Box<dyn WatchHandle>> {
        let c_path = CString::new(git_dir.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in .git path"))?;

        let ifd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if ifd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mask = libc::IN_MODIFY
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_CLOSE_WRITE
            | libc::IN_ATTRIB;
        let wd = unsafe { libc::inotify_add_watch(ifd, c_path.as_ptr(), mask) };
        if wd < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = libc::close(ifd);
            }
            return Err(err);
        }

        let mut pipe_fds = [0 as libc::c_int; 2];
        if unsafe { libc::pipe2(pipe_fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = libc::close(ifd);
            }
            return Err(err);
        }
        let wake_r = pipe_fds[0];
        let wake_w = pipe_fds[1];

        let thread = thread::Builder::new()
            .name("lyrel-git-root-watch".to_owned())
            .spawn(move || {
                struct Cleanup(libc::c_int, libc::c_int);
                impl Drop for Cleanup {
                    fn drop(&mut self) {
                        unsafe {
                            let _ = libc::close(self.0);
                            let _ = libc::close(self.1);
                        }
                    }
                }
                let _cleanup = Cleanup(ifd, wake_r);
                let mut buf = [0u8; 4096];

                loop {
                    let mut fds = [
                        libc::pollfd {
                            fd: ifd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: wake_r,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
                    if rc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if fds[1].revents != 0 {
                        break;
                    }
                    if fds[0].revents & libc::POLLIN != 0 {
                        let n = unsafe { libc::read(ifd, buf.as_mut_ptr().cast(), buf.len()) };
                        if n > 0 {
                            dispatch_inotify_buffer(&buf[..n as usize], &*on_event);
                        }
                    }
                    if fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                        break;
                    }
                }
            })?;

        Ok(Box::new(LinuxNonRecursiveWatch {
            wake_w,
            thread: Some(thread),
        }))
    }

    fn dispatch_inotify_buffer(bytes: &[u8], on_event: &dyn Fn(Option<&str>)) {
        let header_size = std::mem::size_of::<libc::inotify_event>();
        let mut offset = 0usize;
        let mut emitted = false;
        while offset + header_size <= bytes.len() {
            let len_bytes = &bytes[offset + 12..offset + 16];
            let name_len =
                u32::from_ne_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]])
                    as usize;
            let name_start = offset + header_size;
            let Some(name_end) = name_start.checked_add(name_len) else {
                break;
            };
            if name_end > bytes.len() {
                break;
            }
            if name_len > 0 {
                let raw = &bytes[name_start..name_end];
                let trimmed = raw
                    .iter()
                    .position(|b| *b == 0)
                    .map_or(raw, |idx| &raw[..idx]);
                let name = String::from_utf8_lossy(trimmed);
                on_event(Some(&name));
            } else {
                on_event(None);
            }
            emitted = true;
            offset = name_end;
        }
        if !emitted {
            on_event(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::access::{
        AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
    };
    use crate::database::DaemonDatabase;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use tempfile::TempDir;

    #[tokio::test]
    async fn worktree_file_edit_and_untracked_create_emit_checkout_status_update() {
        let home = TempDir::new().expect("temp home");
        let repo_dir = home.path().join("repo");
        fs::create_dir_all(repo_dir.join("src")).expect("create repo src");
        let readme = repo_dir.join("README.md");
        fs::write(&readme, "initial\n").expect("write README");

        let init = Command::new(crate::git_cli::resolved_git_executable())
            .args(["init"])
            .current_dir(&repo_dir)
            .output()
            .expect("git init");
        assert!(init.status.success(), "git init failed: {init:?}");
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["config", "user.email", "test@lyrel.dev"])
            .current_dir(&repo_dir)
            .output();
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["config", "user.name", "Lyrel Test"])
            .current_dir(&repo_dir)
            .output();
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["add", "README.md"])
            .current_dir(&repo_dir)
            .output();
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["commit", "-m", "initial"])
            .current_dir(&repo_dir)
            .output();

        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).unwrap());
        let keypair = DaemonKeyPair::load_or_generate(home.path()).unwrap();
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_watch_test".to_owned(),
            keypair,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
            )
            .expect("init state"),
        );

        let ws = state
            .workspaces
            .create_directory_workspace_with_id(
                Some("ws_worktree_live_1".to_owned()),
                Some("prj_1".to_owned()),
                &repo_dir,
                Some("Live Worktree".to_owned()),
                false,
                false,
            )
            .expect("create workspace");
        state
            .git_runtime_store
            .register_workspace(&ws.workspace_id, &repo_dir);
        state
            .checkout_worktree_watcher
            .register_workspace_async(&ws.workspace_id, &repo_dir)
            .await;

        let shutdown = CancellationToken::new();
        let fwd = spawn_debounced_checkout_status_forwarder(
            Arc::clone(&state),
            Duration::from_millis(25),
            shutdown.clone(),
        );
        let mut rx = state.subscribe_checkout_status();

        // 1. Create an untracked file in the worktree without touching `.git/`.
        let untracked = repo_dir.join("src").join("new_untracked.rs");
        fs::write(&untracked, "pub fn hello() {}\n").expect("write untracked file");

        let ev1 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let v = rx.recv().await.expect("recv checkout_status_update");
                if v["workspaceId"] == "ws_worktree_live_1" && v["source"] == "worktree_file_event"
                {
                    break v;
                }
            }
        })
        .await
        .expect("timed out waiting for checkout_status_update on untracked file create");
        let rev1 = ev1["revision"].as_u64().expect("revision");
        assert!(rev1 >= 1);
        assert_eq!(ev1["stale"], true);

        // 2. Modify the tracked file in the worktree without touching `.git/`.
        fs::write(&readme, "initial\nedited\n").expect("edit README");

        let ev2 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let v = rx.recv().await.expect("recv second checkout_status_update");
                if v["workspaceId"] == "ws_worktree_live_1"
                    && v["revision"].as_u64().unwrap_or(0) > rev1
                {
                    break v;
                }
            }
        })
        .await
        .expect("timed out waiting for checkout_status_update on tracked file edit");
        assert!(ev2["revision"].as_u64().unwrap_or(0) > rev1);

        assert!(
            state
                .checkout_worktree_watcher
                .unwatch_workspace(&ws.workspace_id)
                .await
        );
        shutdown.cancel();
        let _ = fwd.await;
    }
}
